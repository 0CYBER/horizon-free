//! The movement prediction's replay (docs/anticheat.md): each client tick a player's record holds
//! ([`Record`]) is played again with the client's own movement code,
//! from where the last one ended, and compared with where the client said it went.
//!
//! The inputs are known exactly: a vanilla client sends ServerboundPlayerInputPacket after its tick's
//! aiStep (auto-jump included), its sprinting just before the move, and its item use from the key
//! handling before the tick. So nothing about them is guessed: a candidate that sprinted or skipped
//! the item-use slowdown where the client said otherwise would let speed and no-slowdown cheats
//! through. What the server can't know is tried, every combination of it, the tick as heard first,
//! keeping the closest outcome: whether the client stood on something on the first tick after a
//! start (a teleport), and on the tick where the server's item use changed, the use as it was before
//! (the server ends a use on its own tick, the client on its own).
//!
//! The replay then goes on from where the client said it is, so a small error never builds up, and a
//! client that lies a little each tick is measured against its own last position.
//!
//! A tick that lands farther than the check's tolerance counts against the player, unless the server
//! excuses it ([`Replay::excuse`]: something the replay can't play yet was near), and then the ticks
//! after it too, until the moves agree again or [`DRIFT`] ticks have gone by: a push the replay missed
//! leaves the client's velocity off for a few ticks.

use std::collections::VecDeque;

pub mod excuse;
pub mod launch;
pub mod record;
pub mod setback;
pub mod turn;
pub mod window;

use horizon_core::geometry::Vec3;
use record::{Change, ClientTick, KEPT, Record, Restart, Worn};

use super::guest::Guest;
use crate::motion::PlayerMotion;
use crate::sprint::Keys;

/// A move shorter than this isn't sent (LocalPlayer.sendPosition: 2.0E-4).
const UNSENT: f64 = 2.0e-4;

/// Below this the replay and the client agree (float noise).
pub const EXACT: f64 = 1e-6;

/// The most ticks an excuse covers after the tick it was for.
pub const DRIFT: u8 = 40;

/// The most a single tick weighs, in tolerances.
const MOST_WEIGHT: f64 = 5.0;

/// Ticks after the server's item use ends during which the client may still be slowed by it: half a
/// second. The client finishes a use on its own ticks and the server on its own (food eaten one after
/// another with the key held), and the server stops one for its own reasons (a shield disabled):
/// the client's ends a few ticks later, more with an uneven ping. Slower than its keys allow is no
/// advantage; the other way round (a use the server has and the client may not) would let a no-slow
/// walk, so a start counts at once, as the client's use packet comes before its tick's move.
const USE_WINDOW: u8 = 10;

/// The ticks of a catch-up that landed farther than the tolerance, none of them excused.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Over {
    pub ticks: u32,
    /// The farthest of them, in blocks.
    pub worst: f64,
    /// Each one's offset in tolerances, at most 5 a tick, added up.
    pub weight: f32,
    /// The farthest tick, as played: what the log tells of it.
    pub at_worst: Option<Played>,
    /// One of them came with a move.
    pub moved: bool,
    /// Gross speed/flight ticks in this catch-up (for `Check::Blatant`).
    pub gross: u32,
    /// Their [`gross_severity`] added up: what blatant's shadow score weighs them.
    pub gross_weight: f32,
    /// Whether any gross tick in this catch-up was airborne flight (`is_gross_air_fly`).
    pub gross_air: bool,
    /// Where the client was just before the current gross streak began (setback target).
    pub gross_from: Option<[f64; 3]>,
    /// Worst gross tick in this catch-up, for logging.
    pub gross_worst: Option<Played>,
}

/// The blocks a player may go faster than the replay on the ground with no direction key told
/// before such ticks are gross, and how much of that comes back each tick (a block a second). The
/// live server's log has honest players sliding so for up to seven ticks in a row, 0.7 blocks a
/// tick at most; a speed cheat that tells no keys goes on.
pub(crate) const SLIDE: f64 = 6.0;
pub(crate) const SLIDE_BACK: f64 = 0.05;

/// Airborne ticks with almost no vertical movement and a replay that is already well below the
/// client indicate a flight client hovering at normal speed. A short run avoids treating a jump
/// apex or one knockback tick as flight.
const AIR_HOVER_TICKS: u8 = 10;

/// Ticks within the tolerance in a row after which a replay that lands off takes the client's
/// velocity ([`Replay::meet`]): half a second.
const STEADY: u8 = 10;

/// The most velocity a replay takes from the client at once, in blocks a tick (a jump is 0.42).
const MOST_MET: f64 = 0.5;

/// Below this the moves agree again after an excuse: within the tolerance is not enough, as the
/// replay's velocity is still being brought to the client's.
const AGREED: f64 = 1e-3;

/// How much farther off a tick the replay ended in water (or swimming) may be *up or down* than
/// the tolerance before it counts: the client's fluid contact is its own, sampled from the blocks
/// it had when its tick ran, while the replay has the server's blocks then, its own guess of the
/// sprint flag and of the pose the fluid box is measured with. One tick's worth covers the
/// buoyancy impulse (0.04), the drag difference a sprint heard a tick late makes and the
/// falling adjustment (gravity/16), and a replay that keeps sinking a little each tick settles by
/// the drag at around 0.09 off (the official server's water lines were 0.03 to 0.09). Across, the
/// input and the current are the replay's own, and a speed lie there still counts as before; a
/// teleport is far beyond the slack either way.
pub(crate) const WATER_SLACK: f64 = 0.125;

/// The client ticks after a push from the server during which a move shorter than the replay's
/// counts as any other ([`Replay::short`]): a second, a knockback's whole flight and slide; longer
/// while the body is still in the air.
const SHOVED: u8 = 20;
/// The least of a push across, in blocks a tick, that a client could fall short of by ignoring it.
const SHOVE: f64 = 0.01;

/// How many of the server's pings a client tick may be behind the last one before it counts as a
/// lag spike's backlog: a second of them ([`Replay::lag_credit`]).
pub(crate) const LAG_PINGS: u64 = 20;

/// What a backlog tick off the replay takes from [`Replay::lag_credit`], and so does each tick
/// off it that the backlog's excuse covers after it (until the moves agree); the most the credit
/// holds is 200 such ticks.
pub(crate) const LAG_COST: u32 = 68;
/// What a tick earns back that agrees with the replay and answered a newer ping than the last
/// tick that earned, however far behind (short of [`record::UNANSWERED`]): one excused tick for
/// about five. So a slow connection always recovers, and a client that delays its answers on
/// purpose has at most about a sixth of its time excused. One that stops answering earns nothing.
const LAG_EARN: u32 = LAG_COST / 5;
const LAG_CREDIT: u32 = 200 * LAG_COST;

/// What a respawn, a level change or a reconnect tops a player's backlog credit up to, at most
/// once in [`LAG_FLOOR_EVERY`]: one honest lag burst where clients lag most, 100 pings behind
/// (the most the replay waits for before it flags the pings left unanswered) and the 40 ticks of
/// drift after it. Riding and sleeping, which a client can repeat at will, top nothing up.
pub(crate) const LAG_FLOOR: u32 = 140 * LAG_COST;
/// Hub ticks between two top-ups to [`LAG_FLOOR`] (10 minutes at 20 a second), and how long a
/// player who left keeps its credit for a reconnect. A client that dies, changes level or
/// reconnects on purpose gets at most 140 more excused ticks in 12,000 (one in 86), in addition
/// to the one in five or so that agreeing ticks earn back; one away for longer comes back as a new player.
pub(crate) const LAG_FLOOR_EVERY: u64 = 12_000;

/// A player's backlog credit while no replay plays: kept on its [`Record`] through riding,
/// sleeping, a respawn and a level change, and by the anticheat through a reconnect, so dropping
/// the replay never hands a client a new one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LagCredit {
    /// What the last replay had left; None: no replay has spent any (the full credit).
    pub left: Option<u32>,
    /// The hub tick of the last top-up to [`LAG_FLOOR`].
    pub topped_up: Option<u64>,
}

impl LagCredit {
    /// A respawn, a level change or a reconnect at hub tick `now`: a credit below [`LAG_FLOOR`]
    /// rises to it, unless it already did within [`LAG_FLOOR_EVERY`].
    pub fn top_up(&mut self, now: u64) {
        let left = self.left.unwrap_or(LAG_CREDIT);
        if left < LAG_FLOOR
            && self
                .topped_up
                .is_none_or(|at| now.saturating_sub(at) >= LAG_FLOOR_EVERY)
        {
            self.left = Some(LAG_FLOOR);
            self.topped_up = Some(now);
        }
    }

    /// A guest's credit as it stands: its replay's, or the one its record keeps.
    pub fn of(replay: Option<&Replay>, record: Option<&Record>) -> Self {
        let kept = record.map(|r| r.lag).unwrap_or_default();
        Self {
            left: replay.map(|r| r.lag_credit).or(kept.left),
            topped_up: kept.topped_up,
        }
    }

    /// Guest `g`, the same player's other connection, goes on at hub tick `now` with what `lag`,
    /// the credit of the one that left, and its own come to together: the lower credit and the
    /// later top-up, then topped up as a reconnect is. Neither connection hands the other a new
    /// top-up time.
    pub fn at_most(g: &mut Guest, lag: Self, now: u64) {
        let own = Self::of(g.replay.as_deref(), g.record.as_deref());
        let full = |l: Option<u32>| l.unwrap_or(LAG_CREDIT);
        let mut merged = Self {
            left: Some(full(own.left).min(full(lag.left))),
            topped_up: own.topped_up.max(lag.topped_up),
        };
        merged.top_up(now);
        let record = g.record.get_or_insert_default();
        if let Some(replay) = g.replay.as_deref_mut() {
            // A playing replay holds the credit itself; the record keeps only the top-up time.
            replay.lag_credit = full(merged.left);
            merged.left = None;
        }
        record.set_lag(merged);
    }

    /// Drops guest `g`'s replay for a respawn or a level change at hub tick `now`, its credit
    /// kept on the record and topped up.
    pub fn park(g: &mut Guest, now: u64) {
        let replay = g.replay.take();
        if let Some(record) = g.record.as_deref_mut() {
            let mut lag = Self::of(replay.as_deref(), Some(record));
            lag.top_up(now);
            record.set_lag(lag);
        }
    }
}

/// What a tick that lands `offset` blocks off the replay weighs: its offset in tolerances, at most
/// [`MOST_WEIGHT`].
fn weight(offset: f64, tolerance: f64) -> f32 {
    (offset / tolerance).min(MOST_WEIGHT) as f32
}

/// Whether a tick's offset from the replay (`off`: where the client said it went, less where
/// the replay ended, on each axis) is within what `tolerance` allows it: the whole offset, or in
/// water (or swimming) the across part within the tolerance and the vertical one `WATER_SLACK`
/// more.
fn within_tolerance(off: [f64; 3], tolerance: f64, state: u8) -> bool {
    let offset = off[0].hypot(off[1]).hypot(off[2]);
    if offset <= tolerance {
        return true;
    }
    let water = state & (Played::WATER | Played::SWIMMING) != 0;
    water && off[0].hypot(off[2]) <= tolerance && off[1].abs() <= tolerance + WATER_SLACK
}

/// Whether the block at `block` is near enough a player at `at` to change its next moves, `slack`
/// blocks farther for a fast one (see [`slack`]).
pub fn near(at: [f64; 3], block: [i32; 3], slack: f64) -> bool {
    let d = |i: usize| f64::from(block[i]) + 0.5 - at[i];
    let r = 4.5 + slack;
    d(0).abs() <= r && d(2).abs() <= r && (-4.5 - slack..=6.5 + slack).contains(&d(1))
}

/// How much farther to look around a player that moves `moved` in a tick: two ticks of it, as the
/// server's view of what is around it (a firework flying with it) is a tick or so behind.
pub fn slack(moved: [f64; 3]) -> f64 {
    (2.0 * moved.iter().map(|v| v * v).sum::<f64>().sqrt()).min(16.0)
}

/// The smallest box (min, max corners) holding every block in `positions`. Empty: min above max,
/// which [`reaches`] rejects.
pub fn bounds(positions: &[(i32, i32, i32)]) -> ([i32; 3], [i32; 3]) {
    positions
        .iter()
        .fold(([i32::MAX; 3], [i32::MIN; 3]), |(lo, hi), &(x, y, z)| {
            let b = [x, y, z];
            (
                std::array::from_fn(|i| lo[i].min(b[i])),
                std::array::from_fn(|i| hi[i].max(b[i])),
            )
        })
}

/// Whether a block of `bounds` can be [`near`] `at` with this `slack`: the same reach as `near`,
/// tested on the box's corners. The offset from `at` grows monotonically with the block, so a box
/// whose nearest corner is out of reach holds no near block, and a box holding one is never
/// rejected.
fn reaches(at: [f64; 3], slack: f64, (lo, hi): ([i32; 3], [i32; 3])) -> bool {
    let d = |i: usize, b: i32| f64::from(b) + 0.5 - at[i];
    let r = 4.5 + slack;
    d(0, hi[0]) >= -r
        && d(0, lo[0]) <= r
        && d(2, hi[2]) >= -r
        && d(2, lo[2]) <= r
        && d(1, hi[1]) >= -4.5 - slack
        && d(1, lo[1]) <= 6.5 + slack
}

/// Records, as [`Record::changed_near`] during server tick `tick`, the blocks of `positions` (one
/// section, `bounds` its [`bounds`]) that are [`near`] guest `g`, in their order.
pub fn note_changes(
    g: &mut Guest,
    tick: u64,
    bounds: ([i32; 3], [i32; 3]),
    positions: &[(i32, i32, i32)],
) {
    let Some(record) = g.record.as_deref_mut() else {
        return;
    };
    let slack = slack(std::array::from_fn(|i| {
        g.position[i] - g.previous_position[i]
    }));
    if !reaches(g.position, slack, bounds) {
        return;
    }
    for &(x, y, z) in positions {
        if near(g.position, [x, y, z], slack) {
            record.changed_near(tick, [x, y, z]);
        }
    }
}

/// One client tick played again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Played {
    /// How far the closest outcome ended from where the client said.
    pub offset: f64,
    /// Which of the unknowns it took: 1, the ground the other way (the first tick after a start); 2,
    /// the item use before the server's change; 4, the jump delay the other way (a jump held soon
    /// after an excuse). 0 is the tick as the server heard it.
    pub candidate: u8,
    /// The replay and the client agree about the ground (the move's flag 1).
    pub ground: bool,
    /// Where the client said it went less where the replay ended, in blocks.
    pub off: [f64; 3],
    /// How far the client said it went in the tick.
    pub moved: f64,
    /// The client's displacement in this tick (`said - last`), in blocks.
    pub client: [f64; 3],
    /// What the replayed body was doing when the tick ended ([`Played::state`]).
    pub state: u8,
    /// The tick's keys (ServerboundPlayerInputPacket's flags).
    pub input: u8,
    /// Where the client said it ended the tick.
    pub at: [f64; 3],
    /// The replay's velocity at the end of the tick, in blocks a tick.
    pub velocity: [f64; 3],
}

impl Played {
    /// Bits of [`Played::state`].
    pub const GROUND: u8 = 1;
    pub const WATER: u8 = 2;
    pub const GLIDING: u8 = 4;
    pub const SPRINTING: u8 = 8;
    pub const SNEAKING: u8 = 16;
    pub const SWIMMING: u8 = 32;
    pub const FLYING: u8 = 64;
    pub const RIDING: u8 = 128;

    /// What a log line says of the tick, so a flag can be found again in the world and played:
    /// `off +0.000 +0.173 +0.000, moved 0.281, air sprinting, keys forward jump, at 12.30 64.00
    /// -5.50, velocity +0.000 -0.078 +0.000`.
    pub fn describe(&self) -> String {
        let names = [
            (Self::WATER, "water"),
            (Self::GLIDING, "gliding"),
            (Self::SPRINTING, "sprinting"),
            (Self::SNEAKING, "sneaking"),
            (Self::SWIMMING, "swimming"),
            (Self::FLYING, "flying"),
            (Self::RIDING, "riding"),
        ];
        let mut state = String::from(if self.state & Self::GROUND != 0 {
            "ground"
        } else {
            "air"
        });
        for (bit, name) in names {
            if self.state & bit != 0 {
                state.push(' ');
                state.push_str(name);
            }
        }
        let [x, y, z] = self.off;
        let keys = [
            "forward", "backward", "left", "right", "jump", "shift", "sprint",
        ]
        .into_iter()
        .enumerate()
        .filter(|&(bit, _)| self.input & (1 << bit) != 0)
        .map(|(_, name)| name)
        .collect::<Vec<_>>();
        let keys = if keys.is_empty() {
            "none".to_owned()
        } else {
            keys.join(" ")
        };
        let [cx, cy, cz] = self.client;
        let [ax, ay, az] = self.at;
        let [vx, vy, vz] = self.velocity;
        format!(
            "off {x:+.3} {y:+.3} {z:+.3}, moved {:.3}, client {cx:+.3} {cy:+.3} {cz:+.3}, {state}, keys {keys}, at {ax:.2} {ay:.2} {az:.2}, velocity {vx:+.3} {vy:+.3} {vz:+.3}",
            self.moved
        )
    }
}

/// A player as its client moves it.
#[derive(Clone)]
pub struct Replay {
    /// The player at the end of the last tick played.
    body: Box<PlayerMotion>,
    /// Where the client last said it was.
    said: Vec3,
    /// Where the client was when its moves last agreed (or were excused): where a setback sends it.
    agreed: Vec3,
    /// Ticks an excuse still covers.
    drift: u8,
    /// A Riptide launch being played ([`launch`]): its ticks are judged by what it gives.
    launch: Option<launch::Launch>,
    /// Whether the client's last use packet played was a use (true) or a release (false).
    held: Option<bool>,
    /// What the client's last use played slows, as the server judged it when it heard the use (the
    /// speed, and whether it stops a sprint).
    seen_use: Option<(f32, bool)>,
    /// The record's ticks played so far.
    played: u64,
    /// The record's server changes applied so far.
    applied: u64,
    /// No tick played since the start: whether the client stood on something is unknown.
    fresh: bool,
    /// The body played the client's ticks up to the teleport it starts again at: it stands or falls
    /// as the client did, which keeps both through a teleport ([`Replay::finish`]).
    kept: bool,
    /// The server's item-use slowdown at the last tick played.
    using: Option<f32>,
    /// The one it had before its last change, and the ticks left in which the client may still be
    /// slowed by it after it ended ([`USE_WINDOW`]).
    used: Option<f32>,
    use_window: u8,
    /// Ticks the client's jump delay is unknown: under an excuse the replay may have jumped where the
    /// client couldn't (on a block it hadn't received), or the other way round.
    jump_unsure: u8,
    /// The last tick played: whether the client said it sprinted, and whether its keys pushed it
    /// forward (for [`Replay::sprints`]).
    claimed: bool,
    forward: bool,
    /// Ticks in a row within the tolerance, at most [`STEADY`].
    steady: u8,
    /// The velocity the client's last tick left it with, less the replay's.
    missed: Vec3,
    /// The next tick also tries this velocity added ([`Replay::meet`]).
    meeting: Option<Vec3>,
    /// What the body has fallen after the last tick if it moved as the client did: the body's own
    /// fall where the two agreed, else its fall before the tick and the client's drop in it.
    fell: f64,
    /// How far the client has slid: gone faster than the replay on the ground with no direction
    /// key told ([`is_slide`]), less what came back since.
    slid: f64,
    /// Client position immediately before the current `Check::Blatant` streak started.
    gross_from: Option<Vec3>,
    /// Live bookkeeping only. The recorder needs the positions and verdicts, not queue IDs.
    boundaries: ReplayBoundaries,
    /// Ticks since the last gross ground-speed tick (clears `gross_from` at 20).
    gross_quiet: u8,
    /// Consecutive airborne hover candidates, for the blatant flight check.
    air_hover_ticks: u8,
    /// What is left of the backlog ticks it may excuse, in [`LAG_COST`]s.
    pub(crate) lag_credit: u32,
    /// The excuse in force (`drift`) is a backlog's: the ticks it covers are paid from the credit.
    pub(crate) lag_drift: bool,
    /// The ping answered by the last tick that earned credit back: only a newer one earns again.
    paid: Option<u64>,
    /// Client ticks left in which a push from the server still moves the player ([`SHOVED`]).
    shoved: u8,
    /// The last ticks played, oldest first, at most [`KEPT`].
    pub ticks: VecDeque<Played>,
}

/// The record counts ended client ticks monotonically. A teleport can be confirmed between
/// two reports without ending a tick, so confirmation has its own kind of boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveBoundary {
    /// The end of the last movement report in this client tick, including positionless reports.
    Report(u64),
    Teleport(u64),
}

#[derive(Clone, Debug, Default)]
struct ReplayBoundaries {
    said: Option<MoveBoundary>,
    agreed: Option<MoveBoundary>,
    gross: Option<MoveBoundary>,
    reported: Option<MoveBoundary>,
}

impl Replay {
    /// A replay that starts at a teleport
    /// changes the record heard after it. `server` is the server's own copy of the player.
    pub fn new(server: &PlayerMotion, restart: &Restart) -> Self {
        let mut body = Box::new(server.clone());
        let at = Vec3::new(restart.at[0], restart.at[1], restart.at[2]);
        (body.position, body.old_position, body.velocity) = (at, at, Vec3::ZERO);
        body.fall_distance = 0.0;
        // A mod-held pose (`EntityRef::set_pose` with `hold`) is the server's alone: the replay
        // plays the client's own movement, whose pose the client computes itself, so the copied
        // hold must not freeze it (`update_player_pose` would keep the held pose every tick).
        body.held_pose = false;
        body.events.clear();
        // The server's body carries the sprint modifier while the player sprints, but its flag only
        // while the game handles the player: the replay's first tick sprints as the client did.
        let _ = body.set_sprint_modifier(body.sprinting);
        Self {
            body,
            said: at,
            agreed: at,
            drift: 0,
            played: restart.ended,
            applied: restart.changed,
            fresh: true,
            kept: false,
            using: server.item_use_speed,
            used: server.item_use_speed,
            use_window: 0,
            jump_unsure: 0,
            claimed: false,
            forward: false,
            steady: STEADY,
            missed: Vec3::ZERO,
            meeting: None,
            fell: 0.0,
            slid: 0.0,
            gross_from: None,
            boundaries: ReplayBoundaries::default(),
            gross_quiet: 0,
            air_hover_ticks: 0,
            lag_credit: LAG_CREDIT,
            lag_drift: false,
            paid: None,
            shoved: 0,
            launch: None,
            held: None,
            seen_use: None,
            ticks: VecDeque::new(),
        }
    }

    /// A replay that goes on after the record lost what it hadn't played (a server that stalled for
    /// seconds, more changes than it keeps, a tick that couldn't be played): it starts again at `at`,
    /// the server's own position for the player, standing still, from the record's present. What the
    /// client did in the gap is unknown, so the replay is excused ([`Replay::excuse`]) until its moves
    /// agree with the client's again, at most [`DRIFT`] ticks of them off; after that a lie counts.
    pub fn rebased(server: &PlayerMotion, at: [f64; 3], record: &Record) -> Self {
        let restart = Restart {
            at,
            kept_motion: false,
            flying: None,
            ended: record.ended(),
            // What the server sent that the client hadn't handled yet still reaches it: a knockback
            // among it moves the client after the replay's moves agree with it again.
            changed: record.changes_seen(),
        };
        let mut replay = Self::new(server, &restart).dressed(record);
        replay.excuse();
        replay
    }

    /// A replay made from the server's copy of the player has on what the server has by now. The
    /// client had what it had handled, with changes sent since still to reach it (a teleport is
    /// accepted ticks after it was sent): the replay takes what the last change before those
    /// carried, and they are applied as they reach the client. Played with the later one's from
    /// the start, a potion drunk as a ride ended had the replay ahead of the client on every tick
    /// until the client had it too.
    #[must_use]
    pub fn dressed(mut self, record: &Record) -> Self {
        for worn in record.worn_at(self.applied) {
            self.wear(worn, None);
        }
        self
    }

    /// What a change carried, on the body. ClientPacketListener.handleUpdateAttributes: the client
    /// takes the modifiers of the attributes sent, the sprint modifier included (`sprint`: whether
    /// the packet had it, None when it left the movement speed out), and goes on sprinting or not
    /// as it was (a sprint modifier gone while it sprints stays gone until it stops); an attribute
    /// not sent keeps its own.
    fn wear(&mut self, worn: &Worn, sprint: Option<bool>) {
        let body = &mut self.body;
        match worn {
            Worn::Attributes(attributes) => {
                let sprint = sprint.unwrap_or_else(|| body.has_sprint_modifier());
                body.attributes = (**attributes).clone();
                let _ = body.set_sprint_modifier(sprint);
            }
            Worn::Effects(status) => body.status = status.clone(),
        }
    }

    /// Goes on from another teleport the client accepted: what the client keeps through it (its jump
    /// delay, a glide) stays as the replay had it; it stands still at the new place.
    pub fn restart(&mut self, restart: &Restart) {
        let at = Vec3::new(restart.at[0], restart.at[1], restart.at[2]);
        let body = &mut self.body;
        (body.position, body.old_position, body.velocity) = (at, at, Vec3::ZERO);
        // At a teleport the client keeps the flight it had (`handleMovePlayer` moves it only),
        // recorded at the accept before any post-teleport toggle in the same burst. Setting it
        // here heals a replay that missed a may-fly player's flight without absorbing a later
        // toggle that the replay still has to play.
        if let Some(flying) = restart.flying {
            body.flying = flying;
        }
        // A client keeps what it has fallen through a teleport (powder snow holds a fall of 2.5
        // blocks up, and a sneak stops at no edge after one): the body that played it has it.
        if !self.kept {
            body.fall_distance = 0.0;
        }
        self.fell = body.fall_distance;
        (self.said, self.agreed, self.drift) = (at, at, 0);
        let boundary = Some(MoveBoundary::Teleport(restart.ended));
        self.boundaries = ReplayBoundaries {
            said: boundary,
            agreed: boundary,
            ..ReplayBoundaries::default()
        };
        (self.played, self.applied, self.fresh) = (restart.ended, restart.changed, true);
        self.steady = STEADY;
        self.gross_from = None;
        self.gross_quiet = 0;
        self.air_hover_ticks = 0;
    }

    /// Plays the record's ticks it hasn't, each after what the server had changed by then (the
    /// changes of the server ticks the client had seen when the tick ended), and returns those that
    /// landed farther than `tolerance`. None when the record no longer keeps them, or a tick couldn't
    /// be played: the replay starts again ([`Replay::rebased`]).
    pub fn catch_up(
        &mut self,
        record: &Record,
        server: &PlayerMotion,
        tolerance: f64,
        run: impl FnMut(&mut PlayerMotion, Keys, bool) -> crate::Result<()>,
    ) -> Option<Over> {
        self.catch_up_with(record, server, tolerance, 0.25, run)
    }

    pub fn catch_up_with(
        &mut self,
        record: &Record,
        server: &PlayerMotion,
        tolerance: f64,
        blatant_speed: f64,
        run: impl FnMut(&mut PlayerMotion, Keys, bool) -> crate::Result<()>,
    ) -> Option<Over> {
        self.play_to(
            record,
            server,
            record.ended(),
            tolerance,
            blatant_speed,
            run,
        )
    }

    /// Plays the ticks the client ended before it accepted a teleport, which the replay hasn't yet
    /// (a burst of them came with the accept): what they did to the body (its jump delay) goes on
    /// through the teleport. Then applies the changes the server sent before the teleport that those
    /// ticks hadn't seen: the client had them all when it accepted it. Nothing counts. False when the
    /// record no longer keeps them: what the client keeps through the teleport is then unknown, and
    /// the replay is excused, as the one that starts at the teleport must be ([`Replay::excused`]).
    pub fn finish(
        &mut self,
        record: &Record,
        server: &PlayerMotion,
        restart: &Restart,
        run: impl FnMut(&mut PlayerMotion, Keys, bool) -> crate::Result<()>,
    ) -> bool {
        if self
            .play_to(
                record,
                server,
                restart.ended,
                f64::INFINITY,
                f64::INFINITY,
                run,
            )
            .is_none()
        {
            self.excuse();
            return false;
        }
        let Some(changes) = record.changes_since(self.applied) else {
            self.excuse();
            return false;
        };
        let left = usize::try_from(restart.changed.saturating_sub(self.applied)).unwrap_or(0);
        for &(_, change) in changes.take(left) {
            self.apply(change, record.worn(self.applied, change), server);
            self.applied += 1;
        }
        self.kept = true;
        true
    }

    fn play_to(
        &mut self,
        record: &Record,
        server: &PlayerMotion,
        ended: u64,
        tolerance: f64,
        blatant_speed: f64,
        mut run: impl FnMut(&mut PlayerMotion, Keys, bool) -> crate::Result<()>,
    ) -> Option<Over> {
        let mut over = Over::default();
        self.boundaries.reported = None;
        // A tick of this catch-up already counted: the client has been displaced by its lie, so a
        // tick that agrees from there must not replace the setback point (#5132).
        let mut counted = false;
        let mut changes = record.changes_since(self.applied)?.peekable();
        let new = usize::try_from(ended.saturating_sub(self.played)).ok()?;
        for tick in record.since(self.played)?.take(new) {
            while let Some(&&(sent, change)) = changes.peek()
                && tick.seen.is_some_and(|seen| sent <= seen)
            {
                // The velocity the push leaves across; a sweet berry bush's hurt leaves none,
                // which a client that ignores it outruns rather than falls short of.
                if let Change::Velocity(v) | Change::Knockback(v) = change
                    && v[0].hypot(v[2]) > SHOVE
                {
                    self.shoved = SHOVED;
                }
                self.apply(change, record.worn(self.applied, change), server);
                self.applied += 1;
                changes.next();
            }
            let agreed_before = self.agreed;
            let boundary_before = self.boundaries.agreed;
            let before_use = record.before_use(self.played);
            let release_ahead = record.released_at().is_some_and(|at| at > self.played);
            let stood = self.body.ground.on_ground;
            let played = self.play(tick, server, before_use, release_ahead, tolerance, &mut run)?;
            let offset = played.offset;
            // Only effects already applied to this replay tick can excuse it. Future effect
            // packets remain queued until the corresponding client tick has seen them.
            let hover_exempt = self.body.status.slow_falling
                || self.body.status.levitation.is_some()
                || self.body.on_climbable
                || self.body.in_powder_snow
                || self.body.stuck_multiplier != Vec3::ZERO
                || self.body.is_in_lava();
            let hover_candidate = is_air_hover_candidate(&played, hover_exempt);
            self.air_hover_ticks = air_hover_streak(self.air_hover_ticks, hover_candidate);
            // A tick the client ended a second or more of pings behind the server: a lag spike's
            // backlog, heard and played at once. What the server sent meanwhile reached the client
            // late and all together, so the tick says nothing of a cheat: it is excused, and the
            // ticks after it are until the moves agree again. A client that keeps its pongs back
            // to stay that far behind runs out of the credit, and is judged as any other.
            let behind = record
                .pinged
                .zip(tick.seen)
                .is_some_and(|(pinged, seen)| pinged.saturating_sub(seen) >= LAG_PINGS);
            let lagged = behind && self.lag_credit >= LAG_COST;
            // A tick of a Riptide launch: excused when it is what the launch gives, and counted
            // when it is more, whatever else would excuse it. With the launch, its excuse ends.
            let launched = self.launch.as_mut().map(|l| l.allows(played.off));
            if self.launch.is_some_and(|l| l.over()) {
                self.launch = None;
                (self.drift, self.jump_unsure) = (0, 0);
            }
            // The server changed the player's abilities, or something near it, after what the
            // client had seen: the tick had the new ones where the client had the old. A client
            // that stays behind, by late or withheld pongs, would renew that excuse with every
            // change near it: once the backlog credit is spent it gets none until it catches up.
            let unseen = |replay: &Self| {
                if behind && replay.lag_credit < LAG_COST {
                    return false;
                }
                let at = [replay.said.x, replay.said.y, replay.said.z];
                let v = replay.body.velocity;
                let slack = slack([v.x, v.y, v.z]);
                changes
                    .clone()
                    .any(|&(_, change)| change == Change::Abilities)
                    || record.unseen_near(tick.seen, |block| near(at, block, slack))
            };
            // A tick of the launch's off by such a change (water poured in its path that the
            // client hasn't heard of): it says nothing of the launch, and is excused as any other
            // tick off by one, whatever the prediction's tolerance (none with the check off).
            let unheard = launched == Some(false) && self.drift == 0 && unseen(self);
            let beyond = launched == Some(false) && !unheard;
            if beyond {
                // What the excuse had the body take of the client's velocity on this tick was
                // no launch's: the body keeps its own, and what the client flies on counts.
                let v = played.velocity;
                self.body.velocity = Vec3::new(v[0], v[1], v[2]);
                self.body.auto_spin_attack_ticks = 0;
            }
            // A tick that agrees only with the velocity the last one left: that tick lied, or slipped
            // (Replay::meet), and the setback point stays before it.
            let met = played.candidate & 8 != 0;
            let steady = self.steady;
            self.steady = if within_tolerance(played.off, tolerance, played.state) {
                steady.saturating_add(1).min(STEADY)
            } else {
                0
            };
            let lagged = lagged && offset > AGREED;
            if !lagged && self.lag_drift && self.drift > 0 && offset > AGREED {
                // A tick off that a backlog's excuse covers is paid as a backlog tick: once the
                // credit is spent the excuse ends, and this tick and the ones after count.
                if self.lag_credit >= LAG_COST {
                    self.lag_credit -= LAG_COST;
                } else {
                    (self.drift, self.lag_drift) = (0, false);
                }
            }
            let mut exempted = false;
            if lagged {
                self.lag_credit -= LAG_COST;
                self.excuse();
                self.lag_drift = true;
                exempted = true;
            } else if offset <= AGREED {
                if !counted && !met {
                    self.agree();
                }
                self.drift = 0;
            } else if unheard {
                self.excuse();
                exempted = true;
            } else if within_tolerance(played.off, tolerance, played.state) {
                if !counted && !met {
                    self.agree();
                }
                self.drift = self.drift.saturating_sub(1);
                // What the launch explains the blatant check doesn't count either, whatever the
                // tolerance (none with the prediction's check off).
                exempted = launched == Some(true);
            } else if launched == Some(true) {
                self.agree();
                exempted = true;
            } else if !beyond && self.drift == 0 && unseen(self) {
                self.excuse();
                exempted = true;
            } else if !beyond && self.drift > 0 {
                self.drift -= 1;
                self.agree();
                exempted = true;
            } else if let Some(share) = self.short(&played, stood, tolerance).filter(|_| !beyond) {
                // Less than it may move is no advantage, and no setback. The body keeps only
                // the share of its own velocity across that the client used, as the client's
                // does: what it did not move is not there to move later.
                if !counted && !met {
                    self.agree();
                }
                let v = self.body.velocity;
                self.body.velocity = Vec3::new(v.x * share, v.y, v.z * share);
            } else {
                counted = true;
                over.ticks += 1;
                over.moved |= tick.position.is_some();
                if offset > over.worst {
                    over.at_worst = self.ticks.back().copied();
                }
                over.worst = over.worst.max(offset);
                over.weight += weight(offset, tolerance);
                if steady == STEADY {
                    self.meet();
                }
            }
            if self.drift == 0 {
                self.lag_drift = false;
            }
            if exempted {
                self.air_hover_ticks = 0;
            }
            // A push wears off a tick at a time, but not in the air; a current pushes on for a
            // while after the body left it.
            if played.state & Played::WATER != 0 || self.body.is_in_lava() {
                self.shoved = SHOVED;
            } else if self.shoved > 1 || played.state & Played::GROUND != 0 {
                self.shoved = self.shoved.saturating_sub(1);
            }
            let hover_fly = self.air_hover_ticks >= AIR_HOVER_TICKS;
            let answered = record
                .pinged
                .zip(tick.seen)
                .filter(|&(pinged, seen)| pinged.saturating_sub(seen) < record::UNANSWERED)
                .is_some_and(|(_, seen)| self.paid.is_none_or(|paid| seen > paid));
            if answered && offset <= AGREED {
                self.paid = tick.seen;
                self.lag_credit = (self.lag_credit + LAG_EARN).min(LAG_CREDIT);
            }
            // Evaluate Blatant independently of `tolerance` (still respecting shared exemptions).
            self.slid = (self.slid - SLIDE_BACK).max(0.0);
            let gross_ground = blatant_speed.is_finite()
                && is_gross_ground_speed(&played, blatant_speed)
                && !is_slide(&played, &mut self.slid);
            let gross_air = !gross_ground
                && blatant_speed.is_finite()
                && (is_gross_air_fly(&played, blatant_speed) || hover_fly);
            if !exempted
                && self.drift == 0
                && tick.position.is_some()
                && (gross_ground || gross_air || beyond)
            {
                // General Prediction may already have advanced the agreement on this tick.
                if self.gross_from.is_none() {
                    self.boundaries.gross = boundary_before;
                }
                let from = *self.gross_from.get_or_insert(agreed_before);
                self.boundaries.reported = self.boundaries.gross;
                self.gross_quiet = 0;
                over.gross += 1;
                over.gross_weight += gross_severity(&played, blatant_speed);
                over.gross_air |= gross_air || beyond;
                over.moved = true;
                over.gross_from = Some([from.x, from.y, from.z]);
                if over.gross_worst.is_none_or(|worst| offset > worst.offset) {
                    over.gross_worst = Some(played);
                }
            } else {
                self.gross_quiet = self.gross_quiet.saturating_add(1);
                if self.gross_quiet >= 20 {
                    self.gross_from = None;
                }
            }
            // A launch from the ground: vanilla's lift ends the client's ground, and a client that
            // keeps it slows on the push's tick as on the ground. The tick after it takes the
            // client's velocity, that tick alone.
            self.drift = match self.launch {
                Some(l) if l.lift && l.ticks == 1 => 1,
                Some(l) if l.ticks == 2 => 0,
                _ => self.drift,
            };
        }
        Some(over)
    }

    /// The share of the replay's move across that `played` went, where the client only fell
    /// short of it: at the same height, no farther than the replay the way it went (within
    /// `tolerance`), or not at all. None after a push from the server, where moving less is
    /// ignoring it, and where the move carries on by itself (water, lava, a glide, a launch). In
    /// the air (`stood`: the body was on the ground before the tick) momentum carries it on too,
    /// and a client that dropped it for a tick could brake and turn round: there, only what was
    /// lost along an axis the replay hit something on is forgiven. Ice and slime carry it as the
    /// air does.
    fn short(&self, played: &Played, stood: bool, tolerance: f64) -> Option<f64> {
        const CARRIED: u8 =
            Played::WATER | Played::GLIDING | Played::SWIMMING | Played::FLYING | Played::RIDING;
        if self.shoved > 0
            || self.launch.is_some()
            || played.state & CARRIED != 0
            || self.body.is_in_lava()
            || played.off[1].abs() > AGREED
        {
            return None;
        }
        let [x, _, z] = played.client;
        let grounded = stood && played.state & Played::GROUND != 0 && !self.body.slippery;
        let v = self.body.velocity;
        let hit = |off: f64, v: f64| off.abs() <= AGREED || v == 0.0;
        if !grounded
            && !(self.body.ground.horizontal_collision
                && hit(played.off[0], v.x)
                && hit(played.off[2], v.z))
        {
            return None;
        }
        let (px, pz) = (x - played.off[0], z - played.off[2]);
        let square = px * px + pz * pz;
        let share = if square > 0.0 {
            ((x * px + z * pz) / square).clamp(0.0, 1.0)
        } else {
            0.0
        };
        ((x - share * px).hypot(z - share * pz) <= tolerance).then_some(share)
    }

    /// The ticks just caught up landed off for a reason the replay can't play yet: they count for
    /// nothing, and neither do the ones after until the moves agree again (at most [`DRIFT`]).
    pub fn excuse(&mut self) {
        self.agree();
        (self.drift, self.jump_unsure) = (DRIFT, DRIFT);
        // The client's fall is as long as its own moves made it, not the ones the replay played
        // instead: where the two differ a landing does too (powder snow holds a fall of more than
        // 2.5 blocks, and lets a shorter one through).
        self.body.fall_distance = self.fell;
        self.gross_from = None;
        self.gross_quiet = 0;
    }

    /// The first tick off after the moves agreed for a while: the next tick also tries the velocity
    /// the client was left with (up to [`MOST_MET`], across only), and keeps it if it lands closer. A
    /// single slip (a hit the replay missed) then counts once, not on every tick its velocity
    /// takes to die out; a single lie about the position (a blink) leaves the velocity as it was. A
    /// client that lies on every tick is off on every tick all the same: nothing is tried again until
    /// the moves have agreed for [`STEADY`] ticks.
    fn meet(&mut self) {
        let m = self.missed;
        let length = (m.x * m.x + m.y * m.y + m.z * m.z).sqrt();
        let scale = if length > MOST_MET {
            MOST_MET / length
        } else {
            1.0
        };
        self.meeting = Some(Vec3::new(m.x * scale, m.y * scale, m.z * scale));
    }

    /// Whether an excuse still covers the ticks.
    pub fn excused(&self) -> bool {
        self.drift > 0
    }

    /// The record's ticks played so far.
    pub fn played(&self) -> u64 {
        self.played
    }

    fn agree(&mut self) {
        self.agreed = self.said;
        self.boundaries.agreed = self.boundaries.said;
    }

    /// The movement boundary at the Blatant anchor returned by the latest catch-up.
    pub fn blatant_boundary(&self) -> Option<MoveBoundary> {
        self.boundaries.reported
    }

    /// Where the client was when its moves last agreed.
    pub fn agreed(&self) -> [f64; 3] {
        [self.agreed.x, self.agreed.y, self.agreed.z]
    }

    /// The client handling a change the server sent, with what it carried (`worn`): the server's
    /// own by now where that isn't kept. Two changes of the player's effects two ticks apart,
    /// both on their way to the client, each gave the replay the later one's: Slow Falling the
    /// client didn't have yet, a landing a tick late and the jump from it missed, which is gross.
    fn apply(&mut self, change: Change, worn: Option<&Worn>, server: &PlayerMotion) {
        match (change, worn) {
            (Change::Attributes { sprint }, Some(worn @ Worn::Attributes(_))) => {
                return self.wear(worn, sprint);
            }
            (Change::Effects, Some(worn @ Worn::Effects(_))) => return self.wear(worn, None),
            _ => {}
        }
        let body = &mut self.body;
        let vector = |v: [f64; 3]| Vec3::new(v[0], v[1], v[2]);
        match change {
            Change::Velocity(v) => body.velocity = vector(v),
            Change::Knockback(k) => body.velocity = body.velocity.add_vector(vector(k)),
            Change::Attributes { sprint } => {
                let sprint = sprint.unwrap_or_else(|| body.has_sprint_modifier());
                body.attributes = server.attributes.clone();
                let _ = body.set_sprint_modifier(sprint);
            }
            // ClientPacketListener.handleSetEntityData: the flag alone. A sprint the tick goes on
            // with is then started again (`MotionWorld::replayed_tick`), its modifier with it, as
            // LocalPlayer.aiStep does when the sprint key is held ([`Replay::sprints`]).
            Change::Sprinting(sprinting) => body.sprinting = sprinting,
            // The glide is the server's to end ([`sync`]): the body glides on until this.
            Change::Gliding(gliding) => body.fall_flying = gliding,
            Change::Effects => body.status = server.status.clone(),
            // `sync` takes them every tick, but for the flight of a player that may fly, which the
            // client takes as sent (ClientPacketListener.handlePlayerAbilities).
            Change::Abilities => body.flying = server.flying,
            // Never kept (`Record::changed`).
            Change::Teleport => {}
        }
    }

    /// Whether the client sprints in `tick`: as it said (ServerboundPlayerCommandPacket), but for a
    /// sprint the server stopped (its flag, [`Change::Sprinting`]) that the client says goes on. That
    /// client never said STOP: its LocalPlayer.aiStep started the sprint again, which takes the sprint
    /// key held, or forward pressed again (a double tap). Without either it would have stopped and
    /// said so: one that sprints on is played walking, until it holds the key or says STOP.
    fn sprints(&mut self, tick: &ClientTick, keys: Keys) -> bool {
        let restarted = tick.sprinting && self.claimed && !self.body.sprinting;
        self.claimed = tick.sprinting;
        let forward = std::mem::replace(&mut self.forward, keys.direction()[1] > 1.0e-5);
        tick.sprinting && (!restarted || keys.sprint || !forward)
    }

    /// Plays `tick` again. `server` is the server's copy of the player, for what the server decides
    /// (abilities, effects, attributes); `run` moves a body one client tick with these keys and
    /// sprinting (`MotionWorld::replayed_tick`). None when no candidate could be played.
    ///
    /// `before_use`: the tick ended before the client's last use of an item. The server hears the
    /// ticks of a burst together and starts the use before any of them is played: the ones from
    /// before the use weren't slowed by it. Played slowed, a sprint's ticks all landed off, the
    /// fastest of them grossly.
    ///
    /// `release_ahead`: the client lets go of an item on a later tick of the record. From a use
    /// the tick's packets mark to that release the client uses the item, though the server, which
    /// handled the release before the replay played these ticks, uses none by then, or only a
    /// later use's.
    ///
    /// A tick that lands farther than `tolerance` after the moves agreed for a while, with the
    /// jump key held, is played once more with the jump the other way (its wait, or the ground it
    /// starts from): where that lands as the client did, the body goes on from there. The tick
    /// counts all the same, once. Left as it was, the body hopped out of step with the client from
    /// then on, a tick late or early at every landing, and each hop counted: on the live server one
    /// missed jump took a player who kept the key down to the prediction's highest level.
    fn play(
        &mut self,
        tick: &ClientTick,
        server: &PlayerMotion,
        before_use: bool,
        release_ahead: bool,
        tolerance: f64,
        run: &mut impl FnMut(&mut PlayerMotion, Keys, bool) -> crate::Result<()>,
    ) -> Option<Played> {
        self.played += 1;
        sync(&mut self.body, server);
        self.body.yaw = tick.yaw;
        self.body.head_yaw = tick.yaw;
        self.body.pitch = tick.pitch;
        // A Riptide launch the tick's packets told of: the push is the client's own, so the
        // tick and its spin's are excused, each by what the launch gives ([`launch::Launch`]),
        // and the body spins as the client's does (`Player.startAutoSpinAttack`: a third as
        // tall, it passes under what the standing body would hit).
        let mut lifting = false;
        if let Some((level, lift)) = tick.launch {
            let launch = launch::Launch::new(level, tick.yaw, tick.pitch, lift);
            let push = launch.push();
            self.body.velocity = self
                .body
                .velocity
                .add_vector(Vec3::new(push[0], push[1], push[2]));
            // `player.move(SELF, (0, 1.1999999, 0))` from the ground, before the tick: the body
            // starts where the client did, out of the shallow water it stood in (whose drag would
            // slow the push's tick). A ceiling stops the lift short: where the lifted body doesn't
            // land as the client did, it stays down and the launch's first tick allows the lift.
            // Older clients kept ground contact for the launch tick. Play both
            // candidates and take the one that lands closer (below).
            lifting = lift && self.body.ground.on_ground;
            self.launch = Some(launch);
            // Without the drift: the body's velocity is the push's, played. Taking the client's
            // move as velocity would take the lift too, which is a step and no speed.
            self.excuse();
            self.drift = 0;
            self.body.auto_spin_attack_ticks = i32::from(launch::SPIN);
        }
        // The first tick after a start guesses the ground from the client's move; the replay finds
        // it after that. A body that played the ticks before a teleport stands as the client did,
        // which is the better guess where the tick lands the same either way (no keys held): the
        // ground it started on slows the tick after it.
        let fresh = std::mem::take(&mut self.fresh);
        let kept = fresh && std::mem::take(&mut self.kept);
        if fresh && !kept {
            self.body.ground.on_ground = tick.flags.is_some_and(|f| f & 1 != 0);
        }
        // The client's own use packets, tick by tick: after a release it uses nothing until it
        // uses again, though the server, which heard the ticks together or plays them late, has
        // the next use already.
        if tick.used.is_some() {
            self.held = tick.used;
        }
        // What that use slows, as the server judged it when it heard it: an earlier use's own item,
        // not the one the server has by the time it plays a burst.
        if tick.used == Some(true) {
            self.seen_use = tick.slowed;
        }
        let marked = self.seen_use.filter(|_| {
            (server.item_use_speed.is_none() || before_use)
                && self.held == Some(true)
                && release_ahead
        });
        let server_use = server
            .item_use_speed
            .filter(|_| (self.using.is_some() || !before_use) && self.held != Some(false))
            .or(marked.map(|(speed, _)| speed));
        if let Some((speed, slows)) = marked {
            (self.body.item_use_speed, self.body.item_use_slows_sprint) = (Some(speed), slows);
        } else if server_use.is_none() {
            (self.body.item_use_speed, self.body.item_use_slows_sprint) = (None, false);
        }
        let using = std::mem::replace(&mut self.using, server_use);
        if using != server_use {
            (self.used, self.use_window) = (using, USE_WINDOW);
        } else {
            self.use_window = self.use_window.saturating_sub(1);
        }
        let used = self.used;
        let use_unsure =
            using != server_use || self.use_window > 0 && server_use.is_none() && used.is_some();
        let said = tick.position.map(|p| Vec3::new(p[0], p[1], p[2]));
        let keys = keys(tick.input);
        let sprinting = self.sprints(tick, keys);
        // The lift's candidates, with the spin, the sprint and the use the tick is played with.
        if lifting {
            let lifted = [false, true]
                .into_iter()
                .filter_map(|ground| {
                    let p = tick.position?;
                    let mut lifted = self.body.clone();
                    lifted.position.y += launch::LIFT;
                    lifted.ground.on_ground = ground;
                    let mut probe = lifted.clone();
                    run(&mut probe, keys, sprinting).ok()?;
                    let off = probe.position.distance(Vec3::new(p[0], p[1], p[2]));
                    (off <= launch::LIFTED).then_some((off, lifted))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, lifted)) = lifted {
                self.body = lifted;
            }
        }
        let last = self.said;
        let offset = |body: &PlayerMotion| match said {
            Some(p) => body.position.distance(p),
            // No move: the client is within 2.0E-4 of where it last said.
            None => (body.position.distance(last) - UNSENT).max(0.0),
        };
        let meeting = self.meeting.take();
        let fallen = self.body.fall_distance;
        // The body before the tick, where a slip in it may be a jump out of step.
        let rejoin = (self.steady == STEADY && keys.jump && tolerance.is_finite())
            .then(|| self.body.clone());
        let landing = offset;
        let jump_unsure = self.jump_unsure > 0 && keys.jump;
        self.jump_unsure = self.jump_unsure.saturating_sub(1);
        let unknown = |candidate: u8| {
            candidate & 1 != 0 && fresh
                || candidate & 2 != 0 && use_unsure
                || candidate & 4 != 0 && jump_unsure
                || candidate & 8 != 0 && meeting.is_some()
        };
        let (offset, candidate) = if ![1, 2, 4, 8].into_iter().any(unknown) {
            // Nothing to try (most ticks): the body itself plays the tick.
            run(&mut self.body, keys, sprinting).ok()?;
            (offset(&self.body), 0)
        } else {
            let mut best: Option<(f64, u8, Box<PlayerMotion>)> = None;
            let mut last_won: Option<(f64, u8)> = None;
            // The first to land exactly is taken, and two can: on the ground and using an item,
            // a client starts to walk by as much as one in the air that uses none (a tenth of a
            // block a tick, slowed to a fifth, is the air's 0.02), and only the tick after tells
            // them apart, by the ground's friction. A body that played the ticks before the
            // teleport stands as the client did: the guesses that keep its ground come first.
            let mut candidates = (0..16u8)
                .filter(|c| !kept || c & 1 == 0)
                .chain((0..16u8).filter(|c| kept && c & 1 != 0))
                .filter(|&c| c == 0 || [1, 2, 4, 8].into_iter().all(|b| c & b == 0 || unknown(b)))
                .peekable();
            while let Some(candidate) = candidates.next() {
                let last_candidate = candidates.peek().is_none();
                let apply_candidate = |body: &mut PlayerMotion| {
                    if candidate & 1 != 0 {
                        body.ground.on_ground = !body.ground.on_ground;
                    }
                    if candidate & 2 != 0 {
                        body.item_use_speed = used;
                    }
                    if candidate & 4 != 0 {
                        // The jump the other way. The wait is counted down before the jump, so a
                        // wait of 1 holds no jump back: 2 does, for this tick.
                        body.no_jump_delay = if body.no_jump_delay > 1 { 0 } else { 2 };
                    }
                    if let Some(met) = meeting.filter(|_| candidate & 8 != 0) {
                        body.velocity = body.velocity.add_vector(met);
                    }
                };
                if last_candidate {
                    apply_candidate(&mut self.body);
                    if run(&mut self.body, keys, sprinting).is_ok() {
                        let off = offset(&self.body);
                        if best.as_ref().is_none_or(|b| off < b.0) {
                            last_won = Some((off, candidate));
                        }
                    }
                } else {
                    let mut body = self.body.clone();
                    apply_candidate(&mut body);
                    if run(&mut body, keys, sprinting).is_err() {
                        continue;
                    }
                    let off = offset(&body);
                    if best.as_ref().is_none_or(|b| off < b.0) {
                        best = Some((off, candidate, body));
                    }
                    if off <= EXACT {
                        break;
                    }
                }
            }
            match last_won {
                Some((off, candidate)) => (off, candidate),
                None => {
                    let (off, candidate, body) = best?;
                    self.body = body;
                    (off, candidate)
                }
            }
        };
        let body = &mut self.body;
        let end = said.unwrap_or(last);
        // The replay's own velocity, before an excuse brings it to the client's.
        let velocity = body.velocity;
        let off = [
            end.x - body.position.x,
            end.y - body.position.y,
            end.z - body.position.z,
        ];
        let moved = said.map_or(0.0, |p| p.distance(last));
        let client = [end.x - last.x, end.y - last.y, end.z - last.z];
        // The velocity the client's tick left it with, less the replay's, across: the move it missed,
        // slowed as the replay's own move was each way (its drag or friction). Not up and down: there
        // the drag (0.98) is so slight that a client rising a little each tick on its own (a slow
        // fly) would look like one that slipped once for a second or more.
        let slowed = |missed: f64, moved: f64, left: f64| {
            if moved.abs() > 1e-3 {
                missed * (left / moved).clamp(0.0, 1.0)
            } else {
                missed * 0.91
            }
        };
        self.missed = Vec3::new(
            slowed(off[0], body.position.x - last.x, body.velocity.x),
            0.0,
            slowed(off[2], body.position.z - last.z, body.velocity.z),
        );
        let state = [
            (body.ground.on_ground, Played::GROUND),
            (body.fluids.was_touching_water, Played::WATER),
            (body.fall_flying, Played::GLIDING),
            (body.sprinting, Played::SPRINTING),
            (body.shift_key_down, Played::SNEAKING),
            (body.swimming, Played::SWIMMING),
            (body.flying, Played::FLYING),
            (body.is_passenger, Played::RIDING),
        ]
        .into_iter()
        .filter(|&(on, _)| on)
        .fold(0, |bits, (_, bit)| bits | bit);
        body.events.clear();
        body.item_use_speed = server_use;
        // Under an excuse the client's velocity is off by about what its move was: take it, and the
        // replay meets the client again within a few ticks. A client that sent no move stayed
        // where it last said (on a boat, say, which the replay doesn't stand on).
        self.fell = if offset <= EXACT {
            body.fall_distance
        } else if tick.flags.is_some_and(|f| f & 1 != 0) {
            0.0
        } else {
            fallen + (last.y - end.y).max(0.0)
        };
        if self.drift > 0 && offset > 0.0 {
            let p = said.unwrap_or(last);
            // A block that holds the body (a cobweb, a berry bush, powder snow) leaves it no
            // velocity after its move, and the client none either: there is nothing to take. Taken
            // all the same, the hold makes its own of it on the next move (powder snow half as
            // much again, up and down), the other way: the replay then swung wider around the
            // client on each tick and never met it.
            if body.stuck_multiplier == Vec3::ZERO {
                body.velocity = body.velocity.add_vector(p.subtract(body.position));
            }
            body.fall_distance = self.fell;
        }
        match said {
            Some(p) => {
                body.position = p;
                self.said = p;
            }
            None if offset > 0.0 => body.position = self.said,
            None => {}
        }
        if tick.flags.is_some() {
            self.boundaries.said = Some(MoveBoundary::Report(self.played));
        }
        let ground = tick
            .flags
            .is_none_or(|f| (f & 1 != 0) == self.body.ground.on_ground);
        let velocity = [velocity.x, velocity.y, velocity.z];
        let played = Played {
            offset,
            candidate,
            ground,
            off,
            moved,
            client,
            state,
            input: tick.input,
            at: [end.x, end.y, end.z],
            velocity,
        };
        if self.ticks.len() == KEPT {
            self.ticks.pop_front();
        }
        self.ticks.push_back(played);
        if let Some(before) = rejoin
            && offset > tolerance
        {
            for way in [4u8, 1, 5] {
                let mut body = before.clone();
                if way & 1 != 0 {
                    body.ground.on_ground = !body.ground.on_ground;
                }
                if way & 4 != 0 {
                    body.no_jump_delay = if body.no_jump_delay > 1 { 0 } else { 2 };
                }
                if run(&mut body, keys, sprinting).is_ok() && landing(&body) <= AGREED {
                    body.events.clear();
                    body.item_use_speed = server_use;
                    body.position = end;
                    self.fell = body.fall_distance;
                    self.body = body;
                    break;
                }
            }
        }
        Some(played)
    }
}

/// Whether `played` is a gross ground-speed excess over the replay (`Check::Blatant`):
/// horizontal move exceeding replay by `min_excess`, horizontal offset at least 0.22, on ground,
/// not in water/gliding/swimming/flying/riding. With no direction key told it counts once it is
/// more than a slide ([`is_slide`]). However fast: the rule
/// stopped at 1.5 blocks a tick, and nothing was left to count a run faster than that, up to the
/// 10 blocks at which the server's own limit answers with a teleport (`moved too quickly`: while
/// that one awaits its accept, no tick counts).
pub(crate) fn is_gross_ground_speed(played: &Played, min_excess: f64) -> bool {
    const EXCLUDED: u8 =
        Played::WATER | Played::GLIDING | Played::SWIMMING | Played::FLYING | Played::RIDING;
    if played.state & EXCLUDED != 0 || played.state & Played::GROUND == 0 {
        return false;
    }
    let client_h = played.client[0].hypot(played.client[2]);
    let replay_h = (played.client[0] - played.off[0]).hypot(played.client[2] - played.off[2]);
    let off_h = played.off[0].hypot(played.off[2]);
    client_h - replay_h >= min_excess && off_h >= 0.22
}

/// Whether a gross ground tick is a slide: no direction key told, and with what it went faster than
/// the replay added to `slid`, no more than [`SLIDE`] blocks. Such ticks never counted at all: a
/// client that told the server no keys (ServerboundPlayerInputPacket withheld) ran at any speed
/// with no gross tick, up to the 10 blocks a tick the server's own limit refuses.
pub(crate) fn is_slide(played: &Played, slid: &mut f64) -> bool {
    if played.input & 0b1111 != 0 {
        return false;
    }
    let client_h = played.client[0].hypot(played.client[2]);
    let replay_h = (played.client[0] - played.off[0]).hypot(played.client[2] - played.off[2]);
    *slid += client_h - replay_h;
    *slid <= SLIDE
}

/// Whether `played` is gross non-gliding airborne flight over the replay (`Check::Blatant`):
/// either horizontal air speed exceeding replay by `max(min_excess + 0.35, 0.60)` with horizontal
/// offset at least 0.55, or upward air ascent `>= 0.65` blocks/tick with vertical offset `>= 0.55`
/// (well above a normal `+0.42` jump). Excludes ground, water, gliding, swimming, creative flying,
/// and riding. However fast, as on the ground: on the live server the flights at 5.025 blocks a
/// tick across, 100 blocks a second, were the ones no rule here counted.
pub(crate) fn is_gross_air_fly(played: &Played, min_excess: f64) -> bool {
    const EXCLUDED: u8 = Played::GROUND
        | Played::WATER
        | Played::GLIDING
        | Played::SWIMMING
        | Played::FLYING
        | Played::RIDING;
    if played.state & EXCLUDED != 0 {
        return false;
    }
    let client_h = played.client[0].hypot(played.client[2]);
    let replay_h = (played.client[0] - played.off[0]).hypot(played.client[2] - played.off[2]);
    let off_h = played.off[0].hypot(played.off[2]);
    let horiz_excess = (min_excess + 0.35).max(0.60);
    let horiz_fly = client_h - replay_h >= horiz_excess && off_h >= 0.55;
    let vertical_fly = played.client[1] >= 0.65 && played.off[1] >= 0.55;
    horiz_fly || vertical_fly
}

/// Whether one airborne tick looks like a player holding altitude after the replay has fallen.
/// The caller requires a short consecutive run before treating it as blatant flight.
fn is_air_hover_candidate(played: &Played, exempt: bool) -> bool {
    !exempt
        && played.state
            & (Played::WATER
                | Played::GLIDING
                | Played::SWIMMING
                | Played::FLYING
                | Played::RIDING)
            == 0
        // The replay may have landed while the client is still airborne. The move's ground flag
        // distinguishes that case from a player who is actually standing on the replay's floor.
        && !played.ground
        && played.client[1] >= -0.02
        && played.client[1] <= 0.10
        && played.off[1] >= 0.55
}

fn air_hover_streak(previous: u8, candidate: bool) -> u8 {
    if candidate {
        previous.saturating_add(1)
    } else {
        previous.saturating_sub(1)
    }
}

/// How many times its limit a gross tick went over by, from 1 to 5: what blatant's shadow score
/// (`horizon_anticheat::shadow`) weighs it. On the ground the limit is `min_excess` faster than the
/// replay; in the air, [`is_gross_air_fly`]'s speed across, or 0.65 blocks up.
pub(crate) fn gross_severity(played: &Played, min_excess: f64) -> f32 {
    let client_h = played.client[0].hypot(played.client[2]);
    let replay_h = (played.client[0] - played.off[0]).hypot(played.client[2] - played.off[2]);
    let faster = client_h - replay_h;
    let over = if played.state & Played::GROUND != 0 {
        faster / min_excess
    } else {
        (faster / (min_excess + 0.35).max(0.60)).max(played.client[1] / 0.65)
    };
    if over.is_nan() {
        return 1.0;
    }
    over.clamp(1.0, 5.0) as f32
}

/// ServerboundPlayerInputPacket's flags as keys.
fn keys(input: u8) -> Keys {
    let key = |bit: u8| input & bit != 0;
    Keys {
        forward: key(1),
        backward: key(2),
        left: key(4),
        right: key(8),
        jump: key(16),
        shift: key(32),
        sprint: key(64),
        ..Keys::default()
    }
}

/// What the server decides about the player, from its own copy (its attributes and effects come
/// with the changes the server sent): the rest is the client's.
fn sync(body: &mut PlayerMotion, server: &PlayerMotion) {
    // A player that may fly toggles its flight itself (LocalPlayer.aiStep: a double jump, and a
    // landing that ends it) and tells the server with ServerboundPlayerAbilitiesPacket before the
    // tick ends, so the server's flag already has the tick's own toggle: the replay plays it from the
    // keys instead. What the server changes itself comes as abilities ([`Change::Abilities`]).
    if !server.may_fly {
        body.flying = server.flying;
    }
    (body.may_fly, body.flying_speed) = (server.may_fly, server.flying_speed);
    (body.invulnerable, body.spectator, body.sleeping) =
        (server.invulnerable, server.spectator, server.sleeping);
    body.glider = server.glider;
    body.no_gravity = server.no_gravity;
    (body.item_use_speed, body.item_use_slows_sprint) =
        (server.item_use_speed, server.item_use_slows_sprint);
    (
        body.leather_boots,
        body.freeze_immune,
        body.burn_from_stepping_immune,
    ) = (
        server.leather_boots,
        server.freeze_immune,
        server.burn_from_stepping_immune,
    );
    body.border = server.border.clone();
    // The keys already hold the client's auto-jump.
    (body.auto_jump_enabled, body.auto_jump_time) = (false, 0);
    (body.client_side, body.server_copy) = (true, false);
    // A client of a server ends no glide of its own: the server's flag does ([`Change::Gliding`]),
    // ticks after the landing that made the server end it.
    body.server_owns_glide = true;
}

#[cfg(test)]
mod tests {
    use super::record::Record;
    use super::*;
    use crate::{motion::MotionWorld, world::World};

    mod corpus;
    mod fuzz;
    mod lag_credit;
    mod rejoin;
    mod stealth;
    mod windows;

    /// Keys for each tick: 20 walking, 12 sprint-jumping, 12 strafing while turning, 6 still.
    fn script() -> Vec<(u8, f32)> {
        let mut ticks = Vec::new();
        ticks.extend((0..20).map(|_| (1, 0.0)));
        ticks.extend((0..12).map(|_| (1 | 16 | 64, 0.0)));
        ticks.extend((0..12).map(|i| (1 | 4, 3.0 * i as f32)));
        ticks.extend((0..6).map(|_| (0, 36.0)));
        ticks
    }

    #[test]
    fn replay_keyframes_keep_the_air_hover_streak() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        let at = Vec3::new(20.5, 5.0, 20.5);
        let body = PlayerMotion::new(&fixture.motion, at).unwrap();
        let mut record = Record::default();
        record.teleported([at.x, at.y, at.z], false);
        let mut replay = Replay::new(&body, &record.take_restart().unwrap());
        replay.air_hover_ticks = AIR_HOVER_TICKS - 1;
        let mut encoded = window::codec::W::default();
        window::codec::put_replay(&mut encoded, &replay);
        let restored = window::codec::get_replay(
            &mut window::codec::R::new(&encoded.0),
            PlayerMotion::new(&fixture.motion, Vec3::ZERO).unwrap(),
        )
        .unwrap();
        assert_eq!(restored.air_hover_ticks, AIR_HOVER_TICKS - 1);
    }

    /// A velocity the client gets on a tick of the script: whether the server sent it (`heard`),
    /// whether the server excuses the ticks it is off (`excused`), and whether the client takes it.
    struct Push {
        tick: usize,
        velocity: [f64; 3],
        heard: bool,
        excused: bool,
        taken: bool,
    }

    /// One tick of the script as the server saw it.
    struct Step {
        played: Played,
        /// Every tick of this step's catch-up, `played` the last.
        every: Vec<Played>,
        over: Over,
        /// Where the client said it was, and where the replay last agreed.
        said: [f64; 3],
        agreed: [f64; 3],
    }

    /// The offsets of a client that walks `script` in the test scene, its moves passed through
    /// `cheat` (the position it sends and stays at, from the one before and the honest one). Each
    /// tick of the script is a server tick too, whose ping the client answers before its own.
    fn offsets(cheat: impl Fn(Vec3, Vec3) -> Vec3, push: Option<Push>) -> Option<Vec<Played>> {
        Some(
            steps(|_, before, honest| cheat(before, honest), push)?
                .into_iter()
                .map(|s| s.played)
                .collect(),
        )
    }

    /// Where the client starts in the test scene and what it plays.
    struct Run {
        start: Vec3,
        /// Keys and yaw for each tick.
        script: Vec<(u8, f32)>,
        pitch: f32,
        /// An elytra on.
        glider: bool,
        /// From tick `.0` on, the ticks come in a burst that the server only plays at tick `.1`,
        /// when the client accepts a teleport back to where the burst began.
        teleport: Option<(usize, usize)>,
        /// Ticks `.0 .. .1` arrive together: the server plays them all at tick `.1`, in one
        /// catch-up, as it does when its tick lags the client's.
        burst: Option<(usize, usize)>,
        /// Ticks `.0 .. .1` are never played, and the record keeps fewer than the gap: at tick `.1`
        /// the replay can't catch up and starts again ([`Replay::rebased`]) where the client is.
        gap: Option<(usize, usize)>,
        /// Blocks set in the scene after the floor.
        blocks: Vec<([i32; 3], &'static str)>,
        /// On tick `.0`, the server sends the player attributes (the server's body has no sprint
        /// modifier): `.1` as in [`Change::Attributes`], which the client takes.
        attributes: Option<(usize, Option<bool>)>,
        /// On each tick `.0`, the client handles what the server sent when it heard the client's
        /// sprint `.1`: the shared flags with that sprinting bit, and the movement speed with the
        /// sprint modifier or without ([`Change::Sprinting`], [`Change::Attributes`]).
        server_sprint: Vec<(usize, bool)>,
        /// The client ignores the sprinting flag and movement speed the server sends (a cheat that
        /// keeps its sprint through a hit).
        keep_sprint: bool,
        /// The first ticks the client is on its loading screen: it ends them without moving or
        /// sending a move.
        frozen: usize,
        /// The ticks the client uses an item (slowed to 0.2, no sprint), and those the server thinks
        /// it does.
        item_use: Option<(std::ops::Range<usize>, std::ops::Range<usize>)>,
        /// The use in `item_use` starts through a block (ServerboundUseItemOnPacket: food that
        /// plants, a brush), with no use packet.
        use_on: bool,
        /// Uses on blocks that start nothing, heard behind the one in `item_use`, before the game
        /// judges any of them.
        refused: usize,
        /// The client lets go of an item on this tick.
        released: Option<usize>,
        /// On ticks `.0` the client goes only the share `.1` of its move across, and keeps only
        /// that of its velocity, as a client slower than the replay does.
        short: Option<(std::ops::Range<usize>, f64)>,
        /// The share of a push across that the client takes (all of it, unless it cheats).
        takes: f64,
        /// The player may fly (creative, or flight given): its client toggles flight with a double
        /// jump and stops flying when it lands, and tells the server, which takes it with the tick.
        may_fly: bool,
        /// On this tick the server stops the player's flight (ClientboundPlayerAbilitiesPacket, a
        /// mod refusing it, say), which the client takes.
        grounded: Option<usize>,
        /// Slow Falling on, for the client and the server alike.
        slow_falling: bool,
    }

    impl Run {
        /// [`script`] on the floor.
        fn walk() -> Self {
            Self {
                start: Vec3::new(20.5, 5.0, 20.5),
                script: script(),
                pitch: 0.0,
                glider: false,
                teleport: None,
                burst: None,
                gap: None,
                blocks: Vec::new(),
                attributes: None,
                server_sprint: Vec::new(),
                keep_sprint: false,
                frozen: 0,
                item_use: None,
                use_on: false,
                refused: 0,
                released: None,
                short: None,
                takes: 1.0,
                may_fly: false,
                grounded: None,
                slow_falling: false,
            }
        }
    }

    /// [`offsets`], with what the check makes of each tick; `cheat` also gets the tick's index.
    fn steps(cheat: impl Fn(usize, Vec3, Vec3) -> Vec3, push: Option<Push>) -> Option<Vec<Step>> {
        steps_in(Run::walk(), cheat, push)
    }

    /// [`steps`] for any [`Run`].
    fn steps_in(
        run: Run,
        cheat: impl Fn(usize, Vec3, Vec3) -> Vec3,
        push: Option<Push>,
    ) -> Option<Vec<Step>> {
        let fixture = crate::test_fixtures::vanilla()?;
        let (assets, binding, resources) = (&fixture.assets, &fixture.collision, &fixture.motion);
        let mut scene = World::test_scene(assets, &fixture.render, 2).unwrap();
        // A clean stone floor with its top at y 5, and a slab on the walk to step up on.
        let stone = assets.registry.default_state("minecraft:stone").unwrap();
        let air = assets.registry.default_state("minecraft:air").unwrap();
        for x in 10..=30 {
            for z in 10..=40 {
                scene.set(x, 4, z, stone).unwrap();
                for y in 5..=12 {
                    scene.set(x, y, z, air).unwrap();
                }
            }
        }
        let slab = assets
            .registry
            .default_state("minecraft:smooth_stone_slab")
            .unwrap();
        scene.set(20, 5, 23, slab).unwrap();
        for &(at, block) in &run.blocks {
            let state = assets.registry.default_state(block).unwrap();
            scene.set(at[0], at[1], at[2], state).unwrap();
        }
        let start = run.start;
        let mut client = PlayerMotion::new(resources, start).unwrap();
        client.client_side = true;
        let mut server = PlayerMotion::new(resources, start).unwrap();
        (client.may_fly, server.may_fly) = (run.may_fly, run.may_fly);
        (client.glider, server.glider) = (run.glider, run.glider);
        (client.status.slow_falling, server.status.slow_falling) =
            (run.slow_falling, run.slow_falling);
        client.pitch = run.pitch;
        let mut world = |player: &mut PlayerMotion, f: &mut dyn FnMut(&mut MotionWorld)| {
            f(&mut MotionWorld {
                entities: &[],
                player,
                scene: &mut scene,
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
                tag_items: None,
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
            })
        };
        // Settle on the floor first (or fall for a while).
        for _ in 0..10 {
            world(&mut client, &mut |w| {
                w.controlled_simulation_tick(Keys::default()).unwrap()
            });
        }
        // The start is a teleport: the client goes on from there, standing still.
        client.velocity = Vec3::ZERO;
        let at = client.position;
        let mut record = Record::default();
        record.teleported([at.x, at.y, at.z], false);
        let mut replay = Replay::new(&server, &record.take_restart().unwrap());
        let mut played = Vec::new();
        let run_teleport = run.teleport;
        let run_burst = run.burst;
        let run_gap = run.gap;
        let run_attributes = run.attributes;
        let run_frozen = run.frozen;
        let run_item_use = run.item_use;
        let mut back = start;
        for (i, (input, yaw)) in run.script.into_iter().enumerate() {
            let tick = i as u64;
            if let Some(push) = push.as_ref().filter(|p| p.tick == i) {
                let velocity = horizon_protocol::buf::LpVec3::quantize(push.velocity);
                if push.heard {
                    record.changed(tick, Change::Velocity(velocity));
                }
                if push.taken {
                    let t = run.takes;
                    client.velocity = Vec3::new(velocity[0] * t, velocity[1], velocity[2] * t);
                }
            }
            if let Some((_, sprint)) = run_attributes.filter(|&(at, _)| at == i) {
                record.changed(tick, Change::Attributes { sprint });
                if let Some(kept) = sprint {
                    client.set_sprint_modifier(kept).unwrap();
                }
            }
            for &(_, sprint) in run.server_sprint.iter().filter(|&&(at, _)| at == i) {
                record.changed(tick, Change::Sprinting(sprint));
                record.changed(
                    tick,
                    Change::Attributes {
                        sprint: Some(sprint),
                    },
                );
                if !run.keep_sprint {
                    client.sprinting = sprint;
                    client.set_sprint_modifier(sprint).unwrap();
                }
            }
            if run.grounded == Some(i) {
                (client.flying, server.flying) = (false, false);
                record.changed(tick, Change::Abilities);
            }
            record.pong(tick, tick);
            let before = client.position;
            if run_teleport.is_some_and(|(burst, _)| burst == i) {
                back = before;
            }
            client.yaw = yaw;
            if let Some((ref on_client, ref on_server)) = run_item_use {
                let speed = |r: &std::ops::Range<usize>| r.contains(&i).then_some(0.2);
                (client.item_use_speed, server.item_use_speed) =
                    (speed(on_client), speed(on_server));
                (client.item_use_slows_sprint, server.item_use_slows_sprint) =
                    (on_client.contains(&i), on_server.contains(&i));
                if on_client.start == i {
                    if run.use_on {
                        record.block_used(i as i32);
                    } else {
                        record.used(i as i32);
                    }
                    let refused = || (1000..).take(run.refused);
                    refused().for_each(|s| record.block_used(s));
                    record.judged(i as i32, Some((0.2, true)));
                    refused().for_each(|s| record.judged(s, None));
                }
            }
            if run.released == Some(i) {
                record.released();
            }
            if i >= run_frozen {
                world(&mut client, &mut |w| {
                    w.controlled_simulation_tick(keys(input)).unwrap()
                });
                if let Some((_, share)) = run.short.as_ref().filter(|(at, _)| at.contains(&i)) {
                    let to = client.position;
                    client.position.x = before.x + (to.x - before.x) * share;
                    client.position.z = before.z + (to.z - before.z) * share;
                    client.velocity.x *= share;
                    client.velocity.z *= share;
                }
                client.position = cheat(i, before, client.position);
                // ServerboundPlayerAbilitiesPacket, heard before the tick's end.
                server.flying = client.flying;
                let p = client.position;
                let ground = u8::from(client.ground.on_ground);
                record.moved(Some([p.x, p.y, p.z]), Some((yaw, run.pitch)), ground);
            }
            let p = client.position;
            record.tick_end(input, client.sprinting);
            // A burst: the server hears these ticks now and plays them together at the last one.
            if run_burst.is_some_and(|(from, to)| (from..to).contains(&i)) {
                continue;
            }
            if run_gap.is_some_and(|(from, to)| (from..to).contains(&i)) {
                continue;
            }
            let mut run = |body: &mut PlayerMotion, keys, sprinting| {
                let mut result = Ok(());
                world(body, &mut |w| result = w.replayed_tick(keys, sprinting));
                result
            };
            if run_teleport.is_some_and(|(burst, at)| (burst..at).contains(&i)) {
                continue;
            }
            if run_teleport.is_some_and(|(_, at)| at == i) {
                record.teleported([back.x, back.y, back.z], false);
                (client.position, client.velocity) = (back, Vec3::ZERO);
                let restart = record.take_restart().unwrap();
                assert!(replay.finish(&record, &server, &restart, &mut run));
                replay.restart(&restart);
            }
            if run_gap.is_some_and(|(_, to)| to == i) {
                assert!(replay.catch_up(&record, &server, 0.03, &mut run).is_none());
                replay = Replay::rebased(&server, [p.x, p.y, p.z], &record);
                continue;
            }
            let from = replay.played();
            let over = replay.catch_up(&record, &server, 0.03, run).unwrap();
            let new = (replay.played() - from) as usize;
            if over.ticks > 0 && push.as_ref().is_some_and(|p| p.excused) {
                replay.excuse();
            }
            played.push(Step {
                played: *replay.ticks.back().unwrap(),
                every: replay
                    .ticks
                    .range(replay.ticks.len() - new..)
                    .copied()
                    .collect(),
                over,
                said: [p.x, p.y, p.z],
                agreed: replay.agreed(),
            });
        }
        Some(played)
    }

    #[test]
    fn blatant_setback_keeps_the_position_before_the_flagged_tick() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        let start = [20.5, 5.0, 20.5];
        let trusted = [20.625, 5.0, 20.5];
        let reported = [20.875, 5.0, 20.5];
        let body =
            PlayerMotion::new(&fixture.motion, Vec3::new(start[0], start[1], start[2])).unwrap();
        let mut record = Record::default();
        record.teleported(start, false);
        let restart = record.take_restart().unwrap();
        let mut replay = Replay::new(&body, &restart);
        record.moved(Some(trusted), None, 1);
        record.tick_end(1, false);
        record.moved(Some(reported), None, 1);
        record.tick_end(1, false);

        // A simplified model that agrees with the first normal step but misses the second.
        // General Prediction is off, and Blatant still needs its own pre-flag position.
        let over = replay
            .catch_up_with(&record, &body, f64::INFINITY, 0.25, |body, _, _| {
                body.ground.on_ground = true;
                body.position.x = trusted[0];
                Ok(())
            })
            .unwrap();
        assert_eq!(over.gross, 1);
        assert_eq!(over.gross_from, Some(trusted));
        assert_eq!(replay.blatant_boundary(), Some(MoveBoundary::Report(1)));
        assert_eq!(replay.agreed(), reported);
    }

    /// A mod-held pose on the server's body (`EntityRef::set_pose` with `hold`) is not the
    /// client's: a fresh replay starts from the client's own pose prediction, so it must not
    /// carry the hold `Replay::new` copied (`update_player_pose` would keep it every tick).
    #[test]
    fn a_replay_does_not_carry_the_servers_held_pose() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        let start = [20.5, 5.0, 20.5];
        let mut body =
            PlayerMotion::new(&fixture.motion, Vec3::new(start[0], start[1], start[2])).unwrap();
        body.set_held_pose(crate::pose::Pose::Swimming, true)
            .unwrap();
        assert!(body.held_pose);
        let mut record = Record::default();
        record.teleported(start, false);
        let restart = record.take_restart().unwrap();
        let replay = Replay::new(&body, &restart);
        assert!(
            !replay.body.held_pose,
            "the replay follows the client's own pose, not the server's hold"
        );
        assert!(body.held_pose, "the authoritative body keeps its hold");
    }

    /// A lag spike's backlog: ticks the client ended while a second or more of the server's pings
    /// behind are heard and played at once. Off the replay (what the server sent meanwhile reached
    /// the client late), they count for nothing, the blatant check's included. Once the client is
    /// caught up, a tick off counts again; and a client that falls that far behind a tick at a time,
    /// over and over, is judged again once its credit is spent.
    #[test]
    fn a_backlog_heard_at_once_counts_only_once_the_credit_is_spent() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        let start = [20.5, 5.0, 20.5];
        let body =
            PlayerMotion::new(&fixture.motion, Vec3::new(start[0], start[1], start[2])).unwrap();
        let mut record = Record::default();
        record.teleported(start, false);
        let restart = record.take_restart().unwrap();
        let mut replay = Replay::new(&body, &restart);
        // The replay stands still on the ground; the client moves 0.6 blocks a tick across.
        let model = |body: &mut PlayerMotion, _: Keys, _: bool| {
            body.ground.on_ground = true;
            Ok(())
        };
        let mut x = start[0];
        let mut step = |record: &mut Record| {
            x += 0.6;
            record.moved(Some([x, start[1], start[2]]), None, 1);
            record.tick_end(1, false);
        };
        // The server pings each tick; the client answered the first, then nothing for 30 ticks.
        record.pinged(1);
        assert!(record.pong(1, 1));
        for tick in 2..=31 {
            record.pinged(tick);
        }
        for _ in 0..3 {
            step(&mut record);
        }
        let over = replay
            .catch_up_with(&record, &body, f64::INFINITY, 0.25, model)
            .unwrap();
        assert_eq!((over.ticks, over.gross), (0, 0), "the backlog: {over:?}");
        // Caught up: the same move counts, once the ticks the last excuse covers are spent.
        assert!(record.pong(31, 31));
        let first = (0..=usize::from(DRIFT)).find(|_| {
            step(&mut record);
            let over = replay
                .catch_up_with(&record, &body, f64::INFINITY, 0.25, model)
                .unwrap();
            over.gross > 0
        });
        assert!(first.is_some(), "caught up, the moves count again");
        // One tick in thirty heard 25 pings behind, caught up the tick after: each such tick and
        // the ticks its excuse covers are paid from the credit, which ticks off the replay never
        // earn back. Once it is spent (200 ticks at most), every tick counts.
        let mut sent = 31;
        let counted: Vec<usize> = (0..400)
            .filter(|i| {
                if i % 30 == 0 {
                    for _ in 0..25 {
                        sent += 1;
                        record.pinged(sent);
                    }
                } else if i % 30 == 1 {
                    assert!(record.pong(sent, sent));
                }
                step(&mut record);
                let over = replay
                    .catch_up_with(&record, &body, f64::INFINITY, 0.25, model)
                    .unwrap();
                over.gross > 0
            })
            .collect();
        let first = counted.first().copied();
        let most = (LAG_CREDIT / LAG_COST) as usize;
        assert!(first.is_some_and(|first| first < most), "{first:?}");
        assert_eq!(
            counted.len(),
            400 - first.unwrap(),
            "every tick after the credit counts"
        );
    }

    /// A stone floor with its top at y 5 and air over it.
    fn floor(fixture: &crate::test_fixtures::Vanilla) -> World {
        let assets = &fixture.assets;
        let mut scene = World::test_scene(assets, &fixture.render, 2).unwrap();
        let stone = assets.registry.default_state("minecraft:stone").unwrap();
        let air = assets.registry.default_state("minecraft:air").unwrap();
        for x in 10..=30 {
            for z in 10..=40 {
                scene.set(x, 4, z, stone).unwrap();
                for y in 5..=12 {
                    scene.set(x, y, z, air).unwrap();
                }
            }
        }
        scene
    }

    /// `f` on `player` in `scene`: one tick of the client's body, or of the replay's.
    fn within<R>(
        fixture: &crate::test_fixtures::Vanilla,
        scene: &mut World,
        player: &mut PlayerMotion,
        f: impl FnOnce(&mut MotionWorld) -> R,
    ) -> R {
        let resources = &fixture.motion;
        f(&mut MotionWorld {
            entities: &[],
            player,
            scene,
            assets: &fixture.assets,
            collision_binding: &fixture.collision,
            resources,
            health: &resources.health,
            tag_items: None,
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
        })
    }

    /// A knockback the server sent after a teleport and before it heard the client accept it (an
    /// explosion right after a setback or a `/home`): the client takes the teleport first, then the
    /// knockback, and flies from where the teleport put it. The replay does the same.
    #[test]
    fn a_knockback_sent_before_a_teleports_accept_is_played_after_it() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        let mut scene = floor(fixture);
        let start = Vec3::new(20.5, 5.0, 12.5);
        let mut client = PlayerMotion::new(&fixture.motion, start).unwrap();
        client.client_side = true;
        let server = PlayerMotion::new(&fixture.motion, start).unwrap();
        let mut record = Record::default();
        record.teleported([start.x, start.y, start.z], false);
        let mut replay = Replay::new(&server, &record.take_restart().unwrap());
        let (to, knockback) = (Vec3::new(20.5, 5.0, 30.5), [0.9, 0.5, -0.4]);
        let mut highest = 0.0_f64;
        for tick in 0..30u64 {
            // The server: the teleport on tick 10, the knockback on tick 11.
            if tick == 10 {
                record.changed(tick, Change::Teleport);
            }
            if tick == 11 {
                record.changed(tick, Change::Knockback(knockback));
            }
            record.pinged(tick);
            // The client handles a server tick three ticks after it: the server hears it accept the
            // teleport on tick 13, after it sent the knockback.
            if let Some(handled) = tick.checked_sub(3) {
                if handled == 10 {
                    (client.position, client.velocity) = (to, Vec3::ZERO);
                    record.teleported([to.x, to.y, to.z], false);
                    let restart = record.take_restart().unwrap();
                    assert!(
                        replay.finish(&record, &server, &restart, |b, keys, sprinting| {
                            within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
                        })
                    );
                    replay.restart(&restart);
                }
                if handled == 11 {
                    let knockback = Vec3::new(knockback[0], knockback[1], knockback[2]);
                    client.velocity = client.velocity.add_vector(knockback);
                }
                assert!(record.pong(handled, tick));
            }
            within(fixture, &mut scene, &mut client, |w| {
                w.controlled_simulation_tick(keys(1)).unwrap()
            });
            let p = client.position;
            highest = highest.max(p.y - to.y);
            let ground = u8::from(client.ground.on_ground);
            record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
            record.tick_end(1, client.sprinting);
            let over = replay
                .catch_up(&record, &server, 0.03, |b, keys, sprinting| {
                    within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
                })
                .unwrap();
            let played = replay.ticks.back().unwrap().describe();
            assert_eq!(over, Over::default(), "tick {tick}: {played}");
        }
        assert!(highest > 0.5, "the knockback threw the client {highest} up");
    }

    /// Jump Boost given and taken away again two server ticks later, with the client three ticks
    /// behind: it jumps with the effect on the two ticks between its handling of the two. The
    /// replay took the server's effects as they were by then, without it, and jumped lower than
    /// the client (the fuzzer's seed 55 at 50000 steps: Slow Falling a tick early, a landing late
    /// and a jump missed, 0.41 off and gross). Whenever the two come, every tick is exact.
    #[test]
    fn effects_changed_twice_on_the_way_to_the_client_are_each_played_as_sent() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        for given in 8..22u64 {
            let mut scene = floor(fixture);
            let start = Vec3::new(20.5, 5.0, 12.5);
            let mut client = PlayerMotion::new(&fixture.motion, start).unwrap();
            client.client_side = true;
            let mut server = PlayerMotion::new(&fixture.motion, start).unwrap();
            let mut record = Record::default();
            record.teleported([start.x, start.y, start.z], false);
            let mut replay = Replay::new(&server, &record.take_restart().unwrap());
            for tick in 0..40u64 {
                for (at, boost) in [(given, Some(1)), (given + 2, None)] {
                    if tick == at {
                        server.status.jump_boost = boost;
                        record.changed(tick, Change::Effects);
                        record.wore(Worn::Effects(server.status.clone()));
                    }
                    if tick == at + 3 {
                        client.status.jump_boost = boost;
                    }
                }
                record.pinged(tick);
                if let Some(handled) = tick.checked_sub(3) {
                    assert!(record.pong(handled, tick));
                }
                // Forward and jump held.
                within(fixture, &mut scene, &mut client, |w| {
                    w.controlled_simulation_tick(keys(17)).unwrap()
                });
                let p = client.position;
                let ground = u8::from(client.ground.on_ground);
                record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
                record.tick_end(17, client.sprinting);
                let over = replay
                    .catch_up(&record, &server, 0.03, |b, keys, sprinting| {
                        within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
                    })
                    .unwrap();
                let played = replay.ticks.back().unwrap();
                assert!(
                    over == Over::default() && played.offset <= EXACT,
                    "given on tick {given}, tick {tick}: {}",
                    played.describe()
                );
            }
        }
    }

    /// A potion drunk as a ride ends: the dismount's teleport goes out on tick 10 and Speed II's
    /// modifier on tick 12; the client, three ticks behind, accepts the teleport on tick 13 and
    /// has the speed from tick 15. The game keeps no replay through a ride and makes one at the
    /// accept from the server's copy of the player, which has the speed by then: it walked the two
    /// ticks between faster than the client did, and they counted.
    #[test]
    fn attributes_sent_before_a_teleports_accept_are_played_once_the_client_has_them() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        let mut scene = floor(fixture);
        let (start, to) = (Vec3::new(20.5, 5.0, 12.5), Vec3::new(20.5, 5.0, 20.5));
        let mut client = PlayerMotion::new(&fixture.motion, start).unwrap();
        client.client_side = true;
        let mut server = PlayerMotion::new(&fixture.motion, start).unwrap();
        let mut record = Record::default();
        record.start(Worn::Attributes(Box::new(server.attributes.clone())));
        let mut replay = None::<Replay>;
        for tick in 0..30u64 {
            // The server: the teleport on tick 10, the attributes with Speed II's modifier on
            // tick 12.
            if tick == 10 {
                record.changed(tick, Change::Teleport);
            }
            if tick == 12 {
                let (speed, id) = ("minecraft:movement_speed", "minecraft:effect.speed");
                server
                    .set_modifier(speed, id, 0.4, "add_multiplied_total", true)
                    .unwrap();
                let sprint = Some(false);
                record.changed(tick, Change::Attributes { sprint });
                record.wore(Worn::Attributes(Box::new(server.attributes.clone())));
            }
            record.pinged(tick);
            if let Some(handled) = tick.checked_sub(3) {
                if handled == 10 {
                    (client.position, client.velocity) = (to, Vec3::ZERO);
                    record.teleported([to.x, to.y, to.z], false);
                    let restart = record.take_restart().unwrap();
                    // As the game makes the replay at a teleport it kept none up to
                    // (Game::guest_replay).
                    let mut new = Replay::new(&server, &restart).dressed(&record);
                    new.restart(&restart);
                    replay = Some(new);
                }
                if handled == 12 {
                    client.attributes = server.attributes.clone();
                }
                assert!(record.pong(handled, tick));
            }
            // It walks on from where the teleport put it.
            let input = u8::from(replay.is_some());
            within(fixture, &mut scene, &mut client, |w| {
                w.controlled_simulation_tick(keys(input)).unwrap()
            });
            let p = client.position;
            let ground = u8::from(client.ground.on_ground);
            record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
            record.tick_end(input, client.sprinting);
            let Some(replay) = replay.as_mut() else {
                continue;
            };
            let over = replay
                .catch_up(&record, &server, 0.03, |b, keys, sprinting| {
                    within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
                })
                .unwrap();
            let played = replay.ticks.back().unwrap();
            assert!(
                over == Over::default() && played.offset <= EXACT,
                "tick {tick}: {}",
                played.describe()
            );
        }
        assert!(client.position.z > to.z + 2.0, "the client walked on");
    }

    /// The teleports of `teleport` (the tick, where to, and a knockback sent right after it) on a
    /// client that holds no key: each tick's `Over`, and the client at each tick's end.
    fn teleported_about(
        fixture: &crate::test_fixtures::Vanilla,
        scene: &mut World,
        start: Vec3,
        teleport: impl Fn(u64, &PlayerMotion) -> Option<(Vec3, Option<[f64; 3]>)>,
    ) -> Vec<(Over, PlayerMotion)> {
        let mut client = PlayerMotion::new(&fixture.motion, start).unwrap();
        client.client_side = true;
        let server = PlayerMotion::new(&fixture.motion, start).unwrap();
        let mut record = Record::default();
        record.teleported([start.x, start.y, start.z], false);
        let mut replay = Replay::new(&server, &record.take_restart().unwrap());
        let mut ticks = Vec::new();
        for tick in 0..60u64 {
            let teleport = teleport(tick, &client);
            if let Some((_, knockback)) = teleport {
                record.changed(tick, Change::Teleport);
                if let Some(knockback) = knockback {
                    record.changed(tick, Change::Knockback(knockback));
                }
            }
            record.pinged(tick);
            if let Some((to, knockback)) = teleport {
                // The client keeps where it stood and what it fell (handleMovePlayer moves it only).
                let k = knockback.unwrap_or_default();
                (client.position, client.velocity) = (to, Vec3::new(k[0], k[1], k[2]));
                record.teleported([to.x, to.y, to.z], false);
            }
            assert!(record.pong(tick, tick));
            within(fixture, scene, &mut client, |w| {
                w.controlled_simulation_tick(keys(0)).unwrap()
            });
            let p = client.position;
            let ground = u8::from(client.ground.on_ground);
            record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
            record.tick_end(0, false);
            let mut run = |b: &mut PlayerMotion, keys, sprinting| {
                within(fixture, scene, b, |w| w.replayed_tick(keys, sprinting))
            };
            if let Some(restart) = record.take_restart() {
                // As the game starts the replay again at a teleport (Game::guest_replay).
                assert!(replay.finish(&record, &server, &restart, &mut run));
                replay.restart(&restart);
            }
            let over = replay.catch_up(&record, &server, 0.03, &mut run).unwrap();
            ticks.push((over, client.clone()));
        }
        ticks
    }

    /// A client that fell 2.5 blocks or more lands on powder snow, and it keeps what it fell through
    /// a teleport: teleported over powder snow in a fall, it lands on it where one that hadn't
    /// fallen sinks in.
    #[test]
    fn a_fall_kept_through_a_teleport_lands_on_the_powder_snow_under_it() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        let mut scene = floor(fixture);
        let snow = fixture
            .assets
            .registry
            .default_state("minecraft:powder_snow");
        for x in 19..=21 {
            for z in 29..=31 {
                scene.set(x, 5, z, snow.unwrap()).unwrap();
            }
        }
        let over = Vec3::new(20.5, 6.2, 30.5);
        let ticks = teleported_about(fixture, &mut scene, Vec3::new(20.5, 11.5, 12.5), |_, c| {
            (c.fall_distance > 3.0 && c.position.z < 20.0).then_some((over, None))
        });
        for (tick, (over, client)) in ticks.iter().enumerate() {
            assert_eq!(*over, Over::default(), "tick {tick}: {:?}", client.position);
        }
        let landed = |(_, c): &(Over, PlayerMotion)| c.ground.on_ground && c.position.y > 5.89;
        assert!(
            ticks.iter().any(landed),
            "the client never stood on the snow"
        );
    }

    /// A client keeps the ground it stood on through a teleport. Thrown by a knockback that came
    /// with the teleport, with no key held, its first tick lands the same from the ground or not:
    /// the ground's friction on what it was thrown with shows in the tick after.
    #[test]
    fn the_ground_kept_through_a_teleport_slows_a_throw_that_came_with_it() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        let mut scene = floor(fixture);
        let to = Vec3::new(20.5, 5.0, 30.5);
        let ticks = teleported_about(
            fixture,
            &mut scene,
            Vec3::new(20.5, 5.0, 12.5),
            |tick, _| (tick == 8).then_some((to, Some([0.6, 0.4, 0.0]))),
        );
        for (tick, (over, client)) in ticks.iter().enumerate() {
            assert_eq!(*over, Over::default(), "tick {tick}: {:?}", client.position);
        }
        // The throw of 0.6 a tick, after the ground's friction (0.6 by 0.91) and not the air's.
        let moved = ticks[9].1.position.x - ticks[8].1.position.x;
        assert!((moved - 0.6 * 0.6 * 0.91).abs() < 0.01, "moved {moved}");
    }

    /// A teleport accepted in a stall longer than the record keeps: the ticks before it can't be
    /// played, so the wait after the client's last jump, which it keeps through the teleport, isn't
    /// known. A client holding the jump key waits it out on the ground; the replay that starts at the
    /// teleport is excused, and tries the jump both ways.
    #[test]
    fn a_jump_wait_kept_through_a_teleport_in_a_long_stall_is_not_flagged() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        let mut scene = floor(fixture);
        let start = Vec3::new(20.5, 5.0, 12.5);
        let mut client = PlayerMotion::new(&fixture.motion, start).unwrap();
        client.client_side = true;
        let server = PlayerMotion::new(&fixture.motion, start).unwrap();
        let mut record = Record::default();
        record.teleported([start.x, start.y, start.z], false);
        let mut replay = Replay::new(&server, &record.take_restart().unwrap());
        let (mut teleported, mut waited, mut highest) = (false, 0, 0.0_f64);
        for tick in 0..90u64 {
            // Forward, and from the stall on the jump key too.
            let input = if tick < 10 { 1 } else { 17 };
            // Two ticks after a jump, the server's teleport brings the client back to the start.
            let teleport = !teleported && tick >= 40 && client.no_jump_delay == 8;
            if teleport {
                record.changed(tick, Change::Teleport);
            }
            record.pinged(tick);
            if teleport {
                teleported = true;
                (client.position, client.velocity) = (start, Vec3::ZERO);
                record.teleported([start.x, start.y, start.z], false);
            }
            assert!(record.pong(tick, tick));
            within(fixture, &mut scene, &mut client, |w| {
                w.controlled_simulation_tick(keys(input)).unwrap()
            });
            let p = client.position;
            if teleported {
                waited += u32::from(client.ground.on_ground && client.no_jump_delay > 0);
                highest = highest.max(p.y - start.y);
            }
            let ground = u8::from(client.ground.on_ground);
            record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
            record.tick_end(input, client.sprinting);
            // The stall: ticks 10 to 59 are heard together, more of them than the record keeps.
            if (10..60).contains(&tick) {
                continue;
            }
            if let Some(restart) = record.take_restart() {
                // As the game starts the replay again at a teleport (Game::guest_replay).
                let finished = replay.finish(&record, &server, &restart, |b, keys, sprinting| {
                    within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
                });
                assert!(!finished, "the ticks before the teleport are still kept");
                let excused = replay.excused();
                replay = Replay::new(&server, &restart);
                replay.restart(&restart);
                if excused {
                    replay.excuse();
                }
            }
            let caught_up = replay.catch_up(&record, &server, 0.03, |b, keys, sprinting| {
                within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
            });
            let played = replay.ticks.back().unwrap().describe();
            assert_eq!(caught_up, Some(Over::default()), "tick {tick}: {played}");
        }
        assert!(
            teleported && waited >= 3,
            "the client waited {waited} ticks"
        );
        assert!(
            highest > 1.0,
            "the client jumped {highest} high after its wait"
        );
    }

    /// A stall longer than the record keeps: the replay starts again from the record's present. A
    /// knockback the server sent just before, which the client hadn't handled yet, reaches it after
    /// the replay's moves agree with it again, and the replay takes it then too.
    #[test]
    fn a_knockback_not_yet_handled_is_played_after_the_replay_starts_again() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        let mut scene = floor(fixture);
        let start = Vec3::new(20.5, 5.0, 12.5);
        let mut client = PlayerMotion::new(&fixture.motion, start).unwrap();
        client.client_side = true;
        let server = PlayerMotion::new(&fixture.motion, start).unwrap();
        let mut record = Record::default();
        record.teleported([start.x, start.y, start.z], false);
        let mut replay = Replay::new(&server, &record.take_restart().unwrap());
        let knockback = [0.9, 0.5, -0.4];
        let mut highest = 0.0_f64;
        for tick in 0..90u64 {
            // The knockback goes out on the last tick of the stall.
            if tick == 59 {
                record.changed(tick, Change::Knockback(knockback));
            }
            record.pinged(tick);
            // The client handles a server tick sixteen ticks after it.
            if let Some(handled) = tick.checked_sub(16) {
                if handled == 59 {
                    let knockback = Vec3::new(knockback[0], knockback[1], knockback[2]);
                    client.velocity = client.velocity.add_vector(knockback);
                }
                assert!(record.pong(handled, tick));
            }
            within(fixture, &mut scene, &mut client, |w| {
                w.controlled_simulation_tick(keys(1)).unwrap()
            });
            let p = client.position;
            highest = highest.max(p.y - start.y);
            let ground = u8::from(client.ground.on_ground);
            record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
            record.tick_end(1, client.sprinting);
            // The stall: ticks 10 to 59 are heard together, more of them than the record keeps.
            if (10..60).contains(&tick) {
                continue;
            }
            let caught_up = replay.catch_up(&record, &server, 0.03, |b, keys, sprinting| {
                within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
            });
            let Some(over) = caught_up else {
                assert_eq!(tick, 60);
                replay = Replay::rebased(&server, [p.x, p.y, p.z], &record);
                continue;
            };
            let played = replay.ticks.back().unwrap().describe();
            assert_eq!(over, Over::default(), "tick {tick}: {played}");
        }
        assert!(highest > 0.5, "the knockback threw the client {highest} up");
    }

    /// A glide that lands: the server ends it when it hears the landing, and its flag reaches the
    /// client some ticks later. Until then the client glides on along the ground, without the
    /// ground's friction (a vanilla client ends no glide of its own), and so does the replay.
    #[test]
    fn a_landed_glide_goes_on_until_the_servers_flag_reaches_the_client() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        let mut scene = floor(fixture);
        let start = Vec3::new(20.5, 10.0, 12.5);
        let mut client = PlayerMotion::new(&fixture.motion, start).unwrap();
        (client.client_side, client.server_owns_glide) = (true, true);
        let mut server = PlayerMotion::new(&fixture.motion, start).unwrap();
        (client.glider, server.glider) = (true, true);
        client.pitch = 12.0;
        let mut record = Record::default();
        record.teleported([start.x, start.y, start.z], false);
        let mut replay = Replay::new(&server, &record.take_restart().unwrap());
        // The server's flag for the glide, the server tick it ended it on, and the ticks the client
        // slid along the floor still gliding.
        let (mut gliding, mut ended, mut slid) = (false, None::<u64>, 0);
        for tick in 0..60u64 {
            // The flag goes out with the data of the tick after the one that ended the glide.
            if ended.is_some_and(|ended| tick == ended + 1) {
                record.changed(tick, Change::Gliding(false));
            }
            record.pinged(tick);
            // The client handles a server tick four ticks after it.
            if let Some(handled) = tick.checked_sub(4) {
                if ended.is_some_and(|ended| handled == ended + 1) {
                    client.fall_flying = false;
                }
                assert!(record.pong(handled, tick));
            }
            // A jump in the fall starts the glide; forward all along.
            let input = if tick == 2 { 1 | 16 } else { 1 };
            let (before, landed) = (client.position, client.ground.on_ground);
            within(fixture, &mut scene, &mut client, |w| {
                w.controlled_simulation_tick(keys(input)).unwrap()
            });
            let p = client.position;
            slid += u32::from(landed && client.fall_flying && p.z - before.z > 0.3);
            let ground = u8::from(client.ground.on_ground);
            record.moved(Some([p.x, p.y, p.z]), Some((0.0, client.pitch)), ground);
            record.tick_end(input, client.sprinting);
            // ServerboundPlayerCommandPacket START_FALL_FLYING, and Player.updateFallFlying.
            if client.fall_flying && !gliding && ended.is_none() {
                gliding = true;
                record.changed(tick, Change::Gliding(true));
            } else if gliding && client.ground.on_ground {
                (gliding, ended) = (false, Some(tick));
            }
            server.fall_flying = gliding;
            let over = replay
                .catch_up(&record, &server, 0.03, |b, keys, sprinting| {
                    within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
                })
                .unwrap();
            let played = replay.ticks.back().unwrap().describe();
            assert_eq!(over, Over::default(), "tick {tick}: {played}");
        }
        assert!(ended.is_some(), "the glide landed");
        assert!(slid >= 3, "the client slid {slid} ticks along the floor");
    }

    /// A client still loading the level (#5849) neither moves nor sends a move, while the replay
    /// falls from where it joined: those ticks are over, but none with a move, which is what lets
    /// the server excuse them. Its first move after them counts as any other.
    #[test]
    #[ignore = "daily"]
    fn a_client_on_its_loading_screen_is_over_without_a_move() {
        let run = Run {
            start: Vec3::new(20.5, 12.0, 20.5),
            script: vec![(0, 0.0); 20],
            frozen: 7,
            ..Run::walk()
        };
        let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
            return;
        };
        let (frozen, after) = steps.split_at(7);
        assert!(frozen.iter().any(|s| s.over.ticks > 0), "the replay falls");
        assert!(frozen.iter().all(|s| !s.over.moved));
        assert!(after.iter().all(|s| s.over.ticks == 0 || s.over.moved));
    }

    /// Walking forward the whole script.
    /// The ticks of `run` that counted, `cheat` moving the client on top of it.
    fn counted_ticks(
        run: Run,
        cheat: impl Fn(usize, Vec3, Vec3) -> Vec3,
        push: Option<Push>,
    ) -> Option<Vec<usize>> {
        let steps = steps_in(run, cheat, push)?;
        Some(
            (0..steps.len())
                .filter(|&i| steps[i].over.ticks > 0 || steps[i].over.gross > 0)
                .collect(),
        )
    }

    /// A client that goes the way the replay does, but less far or not at all, is never counted:
    /// walking, sneaking, sprinting and backing off on the ground.
    #[test]
    fn a_move_shorter_than_the_replays_is_not_counted() {
        let keys = [1, 1 | 32, 1 | 64, 2, 4];
        for (keys, share) in keys
            .into_iter()
            .flat_map(|k| [0.0, 0.2, 0.5].map(|share| (k, share)))
        {
            let run = Run {
                start: Vec3::new(25.5, 5.0, 16.5),
                script: vec![(keys, 0.0); 40],
                short: Some((10..40, share)),
                ..Run::walk()
            };
            let Some(counted) = counted_ticks(run, |_, _, honest| honest, None) else {
                return;
            };
            assert_eq!(counted, [0usize; 0], "keys {keys}, share {share}");
        }
    }

    /// A client that takes none, half or nine tenths of a knockback across, and all of its
    /// lift, moves less than the replay all the way: that still counts.
    #[test]
    fn a_knockback_taken_short_still_counts() {
        for takes in [0.0, 0.5, 0.9] {
            let run = Run {
                start: Vec3::new(25.5, 5.0, 16.5),
                script: vec![(0, 0.0); 50],
                takes,
                ..Run::walk()
            };
            let push = Push {
                tick: 10,
                velocity: [0.0, 0.4, 0.6],
                heard: true,
                taken: true,
                excused: false,
            };
            let Some(counted) = counted_ticks(run, |_, _, honest| honest, Some(push)) else {
                return;
            };
            assert!(counted.contains(&10), "takes {takes}: {counted:?}");
        }
    }

    /// A sprint-jump that stops dead for a tick in the air, to drop its momentum, and then backs
    /// off counts.
    #[test]
    fn a_stop_and_turn_in_the_air_counts() {
        let mut script = vec![(1 | 64, 0.0); 12];
        script.push((1 | 16 | 64, 0.0));
        script.extend([(1 | 64, 0.0); 3]);
        script.extend([(2, 0.0); 14]);
        let run = Run {
            start: Vec3::new(25.5, 5.0, 11.5),
            script,
            short: Some((16..17, 0.0)),
            ..Run::walk()
        };
        let Some(counted) = counted_ticks(run, |_, _, honest| honest, None) else {
            return;
        };
        // The tick after may take the client's velocity ([`Replay::meet`]): the stop counts.
        assert!(counted.contains(&16), "{counted:?}");
    }

    /// A sprint that stops dead for a tick and backs off: counted on ice, which would carry it
    /// on, and not on stone.
    #[test]
    fn a_stop_and_turn_on_ice_counts() {
        for (ground, counts) in [("minecraft:ice", true), ("minecraft:stone", false)] {
            let mut script = vec![(1 | 64, 0.0); 20];
            script.extend([(2, 0.0); 14]);
            let blocks = (24..=26)
                .flat_map(|x| (10..=30).map(move |z| ([x, 4, z], ground)))
                .collect();
            let run = Run {
                start: Vec3::new(25.5, 5.0, 11.5),
                script,
                blocks,
                short: Some((20..21, 0.0)),
                ..Run::walk()
            };
            let Some(counted) = counted_ticks(run, |_, _, honest| honest, None) else {
                return;
            };
            assert_eq!(counted.contains(&20), counts, "{ground}: {counted:?}");
        }
    }

    /// Stopping dead in a knockback's flight counts; a second after landing, standing still is
    /// forgiven again.
    #[test]
    fn a_move_cut_short_right_after_a_hit_counts() {
        for (stop, lift, counts) in [(13, 0.4, true), (12, 0.0, true), (45, 0.4, false)] {
            let run = Run {
                start: Vec3::new(25.5, 5.0, 11.5),
                script: vec![(1, 0.0); 60],
                short: Some((stop..60, 0.0)),
                ..Run::walk()
            };
            let push = Push {
                tick: 10,
                velocity: [0.0, lift, -0.6],
                heard: true,
                taken: true,
                excused: false,
            };
            let Some(counted) = counted_ticks(run, |_, _, honest| honest, Some(push)) else {
                return;
            };
            assert_eq!(
                counted.contains(&stop),
                counts,
                "stop at {stop}: {counted:?}"
            );
        }
    }

    /// A sneaking client stops at an edge, as the replay does; one that says it sneaks and walks
    /// on past it counts.
    #[test]
    fn sneaking_stops_at_an_edge() {
        let run = || Run {
            start: Vec3::new(20.5, 5.0, 39.5),
            script: vec![(1 | 32, 0.0); 40],
            ..Run::walk()
        };
        let Some(counted) = counted_ticks(run(), |_, _, honest| honest, None) else {
            return;
        };
        assert_eq!(counted, [0usize; 0]);
        let walks_on = |i: usize, before: Vec3, honest: Vec3| match i {
            0..25 => honest,
            _ => Vec3::new(before.x, before.y, before.z + 0.065),
        };
        let counted = counted_ticks(run(), walks_on, None).unwrap();
        assert!(counted.len() > 10, "{counted:?}");
    }

    /// A hundred ticks of standing with the key held save up nothing: neither a leap nor the
    /// speed of a walk under way.
    #[test]
    fn short_ticks_save_nothing_up() {
        for leap in [0.216, 0.6, 2.0] {
            let run = Run {
                start: Vec3::new(25.5, 5.0, 11.5),
                script: vec![(1, 0.0); 115],
                short: Some((5..105, 0.0)),
                ..Run::walk()
            };
            let cheat = move |i: usize, before: Vec3, honest: Vec3| match i {
                105 => Vec3::new(before.x, before.y, before.z + leap),
                _ => honest,
            };
            let Some(counted) = counted_ticks(run, cheat, None) else {
                return;
            };
            assert_eq!(counted.first(), Some(&105), "leap {leap}: {counted:?}");
        }
    }

    /// Short ticks among too long ones: only the long ones count.
    #[test]
    fn a_long_tick_among_short_ones_counts() {
        let run = Run {
            start: Vec3::new(25.5, 5.0, 11.5),
            script: vec![(1, 0.0); 50],
            short: Some((5..50, 0.3)),
            ..Run::walk()
        };
        let cheat = |i: usize, _: Vec3, honest: Vec3| match i {
            20 | 35 => Vec3::new(honest.x, honest.y, honest.z + 0.3),
            _ => honest,
        };
        let Some(counted) = counted_ticks(run, cheat, None) else {
            return;
        };
        assert!(
            counted.contains(&20) && counted.contains(&35),
            "{counted:?}"
        );
        assert!(
            counted.iter().all(|i| [20, 21, 35, 36].contains(i)),
            "{counted:?}"
        );
    }

    fn forward() -> Vec<(u8, f32)> {
        vec![(1, 0.0); 70]
    }

    /// Food eaten one after another with the key held, walking (#5860): the client finishes each a
    /// few ticks after the server does. Nothing counts.
    #[test]
    #[ignore = "daily"]
    fn item_uses_a_few_ticks_apart_from_the_servers_are_played() {
        let run = Run {
            script: forward(),
            item_use: Some((5..40, 5..37)),
            ..Run::walk()
        };
        let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
            return;
        };
        assert!(steps.iter().all(|s| s.over.ticks == 0));
        let run = Run {
            script: forward(),
            item_use: Some((10..42, 10..33)),
            ..Run::walk()
        };
        let steps = steps_in(run, |_, _, honest| honest, None).unwrap();
        assert!(steps.iter().all(|s| s.over.ticks == 0));
    }

    /// A meal started through a block (a carrot that can't be planted here, a brush) after the
    /// client once let go of an item: it is slowed all the same. The release stood for good, so
    /// the replay walked such a meal at full speed: most of the live log's flags of a client that
    /// moved less than the replay.
    #[test]
    fn a_use_started_on_a_block_after_a_release_is_slowed() {
        let run = Run {
            script: forward(),
            released: Some(5),
            item_use: Some((20..60, 20..60)),
            use_on: true,
            ..Run::walk()
        };
        let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
            return;
        };
        // The replay itself, not only the verdict: a meal walked at full speed is forgiven as
        // a move shorter than the replay's.
        for (i, step) in steps.iter().enumerate() {
            assert!(step.played.offset <= 1e-3, "step {i}: {:?}", step.played);
        }
    }

    /// A click that starts a meal and forty more on blocks, all heard in one tick: the meal is
    /// still the one the game's judgement finds.
    #[test]
    fn refused_uses_behind_a_meal_do_not_push_it_out() {
        let run = Run {
            script: forward(),
            item_use: Some((20..60, 20..60)),
            use_on: true,
            refused: 40,
            released: Some(5),
            ..Run::walk()
        };
        let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
            return;
        };
        for (i, step) in steps.iter().enumerate() {
            assert!(step.played.offset <= 1e-3, "step {i}: {:?}", step.played);
        }
    }

    /// A release and a new meal through a block heard together: the server shows the new use
    /// when the ticks are played, and the release must end on the tick of the block packet.
    #[test]
    fn a_release_and_a_block_use_in_one_catch_up_are_each_played_from_their_tick() {
        let run = Run {
            script: forward(),
            burst: Some((1, 12)),
            released: Some(3),
            item_use: Some((5..30, 5..30)),
            use_on: true,
            ..Run::walk()
        };
        let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
            return;
        };
        let every: Vec<Played> = steps.into_iter().flat_map(|s| s.every).collect();
        assert_eq!(every.len(), 70);
        for (i, played) in every.iter().enumerate() {
            assert!(played.offset <= 1e-3, "tick {i}: {played:?}");
        }
    }

    /// A second of lag while sprint-jumping, and a meal started at its end: the server hears the
    /// ticks together, the use with them, and starts it before the replay plays any. The ticks
    /// from before the use weren't slowed by it. Played slowed, 23 of the 25 landed off, by up to
    /// 0.235 blocks, and a faster one was gross (the fuzzer's: a landing at 0.34 blocks a tick).
    #[test]
    fn a_burst_that_ends_with_a_use_is_played_at_full_speed_before_it() {
        // Also a use started on a block, after the client once let go of an item.
        for (released, use_on) in [(None, false), (Some(5), true)] {
            let run = Run {
                start: Vec3::new(25.5, 5.0, 11.5),
                script: vec![(1 | 16 | 64, 0.0); 50],
                burst: Some((10, 35)),
                item_use: Some((35..50, 35..50)),
                released,
                use_on,
                ..Run::walk()
            };
            let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
                return;
            };
            for (i, step) in steps.iter().enumerate() {
                assert_eq!(
                    (step.over.ticks, step.over.gross),
                    (0, 0),
                    "step {i}: {:?}",
                    step.over
                );
            }
        }
    }

    /// A push the server never sent (a riptide, excused) takes a falling client up while the replay
    /// falls on for that tick: the replay's fall was then longer than the client's, and where the
    /// client's fall onto powder snow ended just short of the 2.5 blocks the snow holds, the replay
    /// stood on the snow and the client was in it (the fuzzer's seed 21 at 50000 steps). Whatever
    /// the push, nothing counts after it.
    #[test]
    fn a_fall_after_an_excused_push_is_as_long_as_the_clients() {
        let snow =
            (24..=26).flat_map(|x| (15..=34).map(move |z| ([x, 5, z], "minecraft:powder_snow")));
        for up in (40..=80).map(|v| f64::from(v) / 100.0) {
            let mut script = vec![(1 | 16, 0.0)];
            script.resize(60, (1, 0.0));
            let run = Run {
                start: Vec3::new(25.5, 5.0, 12.5),
                script,
                blocks: snow.clone().collect(),
                ..Run::walk()
            };
            let push = Push {
                tick: 9,
                velocity: [0.0, up, 0.2],
                heard: false,
                excused: true,
                taken: true,
            };
            let Some(steps) = steps_in(run, |_, _, honest| honest, Some(push)) else {
                return;
            };
            for (i, step) in steps.iter().enumerate().filter(|&(i, _)| i != 9) {
                assert_eq!(
                    step.over.ticks, 0,
                    "a push of {up} up, tick {i}: {:?}",
                    step.played
                );
            }
        }
    }

    /// A teleport accepted while the client uses an item the server's use of has just ended: the
    /// tick after it, the client starts to walk on the ground, slowed by the use, by exactly as
    /// much as it would in the air without one. The replay took the air, the first of the two it
    /// tried, and was a hundredth of a block off on the ticks after, without the ground's
    /// friction; with a sprint or a jump begun then, a tenth and more, which counted (the
    /// fuzzer's seeds 1, 34 and 55 at 50000 steps). Whenever the use ends, every tick is exact.
    #[test]
    fn a_use_through_a_teleport_is_played_on_the_ground() {
        for end in 22..=26 {
            let run = Run {
                script: vec![(1 | 64, 0.0); 45],
                item_use: Some((10..end, 10..21)),
                teleport: Some((18, 21)),
                ..Run::walk()
            };
            let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
                return;
            };
            for (i, step) in steps.iter().enumerate() {
                assert!(
                    step.played.offset <= EXACT,
                    "a use until {end}, step {i}: {:?}",
                    step.played
                );
            }
        }
    }

    /// A push the server never sent (a riptide, excused) just above powder snow, under Slow
    /// Falling: the client sinks into the snow with the replay still a little off, and for a
    /// second or more (without the effect it is through the snow sooner). The replay took what
    /// each move was off by for its velocity, which the snow's hold made half as much again of on
    /// the next move, the other way: it swung wider around the client on every tick, never met it,
    /// and its ticks counted once the excuse ran out (the fuzzer's seed 34 at 50000 steps, off by
    /// up to a block; here from 8.685, a quarter of a block off at tick 50). From however high the
    /// client comes, the replay is with it again within a few ticks of the push.
    #[test]
    fn an_excused_push_into_powder_snow_is_met_again() {
        let snow = (24..=26).flat_map(|x| {
            (12..=15).flat_map(move |z| (5..=7).map(move |y| ([x, y, z], "minecraft:powder_snow")))
        });
        for height in (0..=40).map(|k| 8.6 + f64::from(k) / 200.0) {
            let run = Run {
                start: Vec3::new(25.5, height, 13.5),
                script: vec![(0, 0.0); 70],
                blocks: snow.clone().collect(),
                slow_falling: true,
                ..Run::walk()
            };
            let push = Push {
                tick: 9,
                velocity: [0.05, 0.05, 0.02],
                heard: false,
                excused: true,
                taken: true,
            };
            let Some(steps) = steps_in(run, |_, _, honest| honest, Some(push)) else {
                return;
            };
            for (i, step) in steps.iter().enumerate().filter(|&(i, _)| i != 9) {
                assert_eq!(
                    step.over.ticks, 0,
                    "from {height}, tick {i}: {:?}",
                    step.played
                );
                assert!(
                    i < 14 || step.played.offset < 1.0e-4,
                    "from {height}, tick {i}: {:?}",
                    step.played
                );
            }
        }
    }

    /// A client that tells the server no keys (ServerboundPlayerInputPacket withheld) and runs half
    /// a block a tick: gross on every tick once it has gone 6 blocks farther than the replay, within
    /// a second. Six such ticks are a slide, and never gross.
    #[test]
    fn a_run_with_no_keys_told_is_gross_once_it_is_no_slide() {
        for ticks in [40, 6] {
            let run = Run {
                start: Vec3::new(25.5, 5.0, 12.5),
                script: vec![(0, 0.0); 50],
                ..Run::walk()
            };
            let cheat = |i: usize, before: Vec3, honest: Vec3| {
                if i < ticks {
                    Vec3::new(honest.x, honest.y, before.z + 0.5)
                } else {
                    honest
                }
            };
            let Some(steps) = steps_in(run, cheat, None) else {
                return;
            };
            let counted: Vec<usize> = steps
                .iter()
                .enumerate()
                .filter(|(_, s)| s.over.gross > 0)
                .map(|(i, _)| i)
                .collect();
            if ticks == 6 {
                assert!(counted.is_empty(), "a slide: {counted:?}");
                continue;
            }
            let first = counted.first().copied().unwrap_or(usize::MAX);
            assert!((12..=20).contains(&first), "{counted:?}");
            assert_eq!(counted, (first..ticks).collect::<Vec<_>>());
        }
    }

    /// A client that keeps walking at full speed through a use the server started (a no-slow) is
    /// caught once the window has passed.
    #[test]
    #[ignore = "daily"]
    fn a_use_without_its_slowdown_is_caught() {
        let run = Run {
            script: forward(),
            item_use: Some((0..0, 5..65)),
            ..Run::walk()
        };
        let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
            return;
        };
        let counted =
            |r: std::ops::Range<usize>| steps[r].iter().filter(|s| s.over.ticks > 0).count();
        assert!(counted(17..65) >= 40, "{}", counted(17..65));
    }

    #[test]
    fn a_played_tick_tells_its_offset_and_state() {
        let played = Played {
            offset: 0.173,
            candidate: 0,
            ground: true,
            off: [0.0, 0.1729, -0.001],
            moved: 0.2806,
            client: [0.0, 0.125, -0.251],
            state: Played::SPRINTING | Played::WATER,
            input: 1 | 16 | 64,
            at: [12.3, 63.004, -5.5],
            velocity: [0.0, 0.0412, -0.25],
        };
        assert_eq!(
            played.describe(),
            "off +0.000 +0.173 -0.001, moved 0.281, client +0.000 +0.125 -0.251, air water sprinting, keys forward jump sprint, at 12.30 63.00 -5.50, velocity +0.000 +0.041 -0.250"
        );
    }

    #[test]
    fn gross_ground_speed_distinguishes_speed_cheats_from_vertical_drift() {
        let base = Played {
            offset: 0.35,
            candidate: 0,
            ground: true,
            off: [0.35, 0.0, 0.0],
            moved: 0.55,
            client: [0.55, 0.0, 0.0],
            state: Played::GROUND,
            input: 1, // forward
            at: [0.0, 64.0, 0.0],
            velocity: [0.2, 0.0, 0.0],
        };
        assert!(is_gross_ground_speed(&base, 0.25));
        // Vertical fall-through drift in air must not trigger.
        assert!(!is_gross_ground_speed(
            &Played {
                off: [0.0, 3.0, 0.0],
                client: [0.22, 0.0, 0.0],
                state: 0,
                ..base
            },
            0.25
        ));
        // Water or gliding must not trigger.
        assert!(!is_gross_ground_speed(
            &Played {
                state: Played::GROUND | Played::WATER,
                ..base
            },
            0.25
        ));
        assert!(!is_gross_ground_speed(
            &Played {
                state: Played::GROUND | Played::GLIDING,
                ..base
            },
            0.25
        ));
        // No direction key: a slide while the slides come to 6 blocks, then gross as any tick.
        let keyless = Played { input: 0, ..base };
        assert!(is_gross_ground_speed(&keyless, 0.25));
        let mut slid = 0.0;
        assert!(is_slide(&keyless, &mut slid) && (slid - 0.35).abs() < 1.0e-9);
        slid = SLIDE;
        assert!(!is_slide(&keyless, &mut slid));
        assert!(!is_slide(&base, &mut slid));
    }

    /// No speed is too fast to be gross. The rules stopped at 1.5 blocks a tick on the ground and
    /// 3.5 in the air, and the live server's log holds what flew past them: 2687 lines of flight at
    /// 5.025 blocks a tick across (or 5 across and 2 up) from 11 players, and runs at 3 to 5 on the
    /// ground, none of them counted. These are ticks of that log.
    #[test]
    fn no_speed_is_too_fast_to_be_gross() {
        let tick = |off: [f64; 3], client: [f64; 3], state: u8, input: u8| Played {
            offset: (off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt(),
            candidate: 0,
            ground: true,
            off,
            moved: (client[0] * client[0] + client[1] * client[1] + client[2] * client[2]).sqrt(),
            client,
            state,
            input,
            at: [0.0, 70.0, 0.0],
            velocity: [0.0, -0.078, 0.0],
        };
        // "off -0.727 +0.970 +4.953, moved 5.025, client -0.730 +0.000 +4.972, air, keys forward"
        let level = tick([-0.727, 0.970, 4.953], [-0.730, 0.0, 4.972], 0, 1);
        assert!(is_gross_air_fly(&level, 0.25));
        // "off +0.645 +2.445 +4.964, moved 5.409, client +0.648 +2.000 +4.984, air, keys forward jump"
        let climbing = tick([0.645, 2.445, 4.964], [0.648, 2.0, 4.984], 0, 1 | 16);
        assert!(is_gross_air_fly(&climbing, 0.25));
        // "off -0.038 +3.587 -0.008, moved 3.752, client -0.020 +3.752 -0.004, air, keys jump"
        let up = tick([-0.038, 3.587, -0.008], [-0.020, 3.752, -0.004], 0, 16);
        assert!(is_gross_air_fly(&up, 0.25));
        // "off -1.069 +0.177 -1.948, moved 3.000, client -1.437 +0.000 -2.633, ground sprinting, keys forward"
        let run = tick(
            [-1.069, 0.177, -1.948],
            [-1.437, 0.0, -2.633],
            Played::GROUND | Played::SPRINTING,
            1,
        );
        assert!(is_gross_ground_speed(&run, 0.25));
        // As far as a move goes before the server's own limit refuses it.
        let far = tick([9.5, 0.0, 0.0], [9.9, 0.0, 0.0], Played::GROUND, 1);
        assert!(is_gross_ground_speed(&far, 0.25));
        assert!(is_gross_air_fly(&Played { state: 0, ..far }, 0.25));
        // A tick that fast which the replay plays too (a glide's landing, a blast it heard of)
        // stays clean.
        let agreed = tick([0.01, 0.0, 0.0], [3.9, 0.0, 0.0], Played::GROUND, 1);
        assert!(!is_gross_ground_speed(&agreed, 0.25));
        assert!(!is_gross_air_fly(&Played { state: 0, ..agreed }, 0.25));
    }

    #[test]
    fn gross_air_fly_catches_midair_flight_but_ignores_normal_jumps_and_gliding() {
        let air = Played {
            offset: 2.0,
            candidate: 0,
            ground: false,
            off: [1.96, 0.30, 0.0],
            moved: 2.0,
            client: [2.0, 0.0, 0.0],
            state: 0,
            input: 1,
            at: [0.0, 90.0, 0.0],
            velocity: [0.04, -0.08, 0.0],
        };
        assert!(is_gross_air_fly(&air, 0.25));
        // The real-client trace rose at roughly flight speed while remaining airborne. Its
        // vertical movement is already gross even before the sustained-hover rule is needed.
        assert!(is_gross_air_fly(
            &Played {
                client: [0.0, 1.5, 1.5],
                off: [0.0, 1.4, 1.4],
                ..air
            },
            0.25
        ));
        // Upward air fly (+1.0 b/t with +0.9 offset, even with no direction keys).
        assert!(is_gross_air_fly(
            &Played {
                client: [0.0, 1.0, 0.0],
                off: [0.0, 0.9, 0.0],
                input: 0,
                ..air
            },
            0.25
        ));
        // Normal +0.42 jump desync must NOT trigger upward fly.
        assert!(!is_gross_air_fly(
            &Played {
                client: [0.0, 0.42, 0.0],
                off: [0.0, 0.79, 0.0],
                ..air
            },
            0.25
        ));
        // Ground, gliding, water, creative flying, and riding are excluded.
        for bit in [
            Played::GROUND,
            Played::GLIDING,
            Played::WATER,
            Played::SWIMMING,
            Played::FLYING,
            Played::RIDING,
        ] {
            assert!(!is_gross_air_fly(&Played { state: bit, ..air }, 0.25));
        }

        // A normal-speed hover is caught once its replay has fallen far enough. A jump apex,
        // supported states and movement effects stay outside the candidate set.
        let hover = Played {
            client: [0.0, 0.0, 0.0],
            off: [0.0, 0.60, 0.0],
            ..air
        };
        assert!(is_air_hover_candidate(&hover, false));
        assert!(!is_air_hover_candidate(
            &Played {
                client: [0.0, 0.42, 0.0],
                ..hover
            },
            false
        ));
        assert!(!is_air_hover_candidate(&hover, true));
        assert!(is_air_hover_candidate(
            &Played {
                ground: false,
                state: Played::GROUND,
                ..hover
            },
            false
        ));
        for bit in [
            Played::WATER,
            Played::GLIDING,
            Played::SWIMMING,
            Played::FLYING,
            Played::RIDING,
        ] {
            assert!(!is_air_hover_candidate(
                &Played {
                    state: bit,
                    ..hover
                },
                false
            ));
        }
        assert!(!is_air_hover_candidate(
            &Played {
                ground: true,
                state: Played::GROUND,
                ..hover
            },
            false
        ));

        let mut hover_ticks = 0;
        for _ in 0..AIR_HOVER_TICKS - 1 {
            hover_ticks = air_hover_streak(hover_ticks, true);
            assert!(hover_ticks < AIR_HOVER_TICKS);
        }
        hover_ticks = air_hover_streak(hover_ticks, true);
        assert_eq!(hover_ticks, AIR_HOVER_TICKS);
        hover_ticks = air_hover_streak(hover_ticks, false);
        assert_eq!(hover_ticks, AIR_HOVER_TICKS - 1);
        for _ in 0..8 {
            hover_ticks = air_hover_streak(hover_ticks, true);
        }
        hover_ticks = air_hover_streak(hover_ticks, false);
        assert_eq!(hover_ticks, AIR_HOVER_TICKS + 6);
    }

    #[test]
    fn normal_speed_air_hover_becomes_gross_after_a_short_run() {
        let Some(steps) = steps_in(
            Run {
                script: vec![(16, 0.0); 40],
                ..Run::walk()
            },
            |i, _, honest| {
                if i >= 10 {
                    Vec3::new(honest.x, 8.0, honest.z)
                } else {
                    honest
                }
            },
            None,
        ) else {
            return;
        };

        let first = steps.iter().position(|step| step.over.gross > 0);
        assert!(first.is_some_and(|tick| tick >= 10));
        assert!(
            steps[first.unwrap_or(0)..]
                .iter()
                .any(|step| step.over.gross_air)
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_cheats_worst_tick_is_kept_with_its_offset() {
        let Some(steps) = steps(
            |i, _, honest| honest.add_vector(Vec3::new(if i == 10 { 1.0 } else { 0.0 }, 0.0, 0.0)),
            None,
        ) else {
            return;
        };
        let worst = steps[10].over.at_worst.expect("the lying tick is kept");
        assert!((worst.off[0] - 1.0).abs() < 0.05, "{worst:?}");
        assert!(worst.off[1].abs() < 1e-6 && worst.moved > 0.9, "{worst:?}");
        assert!(
            worst.describe().starts_with("off +1.0"),
            "{}",
            worst.describe()
        );
    }

    /// A tick weighs its offset in tolerances, and at most 5 however far it lands
    /// (docs/anticheat.md): one blink can't kick on its own.
    #[test]
    fn a_tick_weighs_its_offset_in_tolerances_at_most_5() {
        assert_eq!(weight(0.06, 0.03), 2.0);
        assert_eq!(weight(0.1, 0.05), 2.0);
        assert_eq!(weight(0.3, 0.03), 5.0);
        assert_eq!(weight(100.0, 0.03), 5.0);
    }

    /// A tick the replay ended in water (or swimming) is allowed [`WATER_SLACK`] more up and
    /// down than the tolerance before it counts: an honest water traversal off by the buoyancy or
    /// the drag is accepted, while across it counts as before (a speed lie), a teleport is far
    /// beyond it either way, and out of water the tolerance is all there is.
    #[test]
    fn a_water_tick_is_allowed_more_slack_up_and_down_and_a_teleport_is_not() {
        let tolerance = 0.03;
        // The official server's water lines were 0.03 to 0.09 off, up or down.
        assert!(within_tolerance([0.0, 0.09, 0.0], tolerance, Played::WATER));
        assert!(within_tolerance(
            [0.0, -0.089, 0.0],
            tolerance,
            Played::WATER | Played::SPRINTING
        ));
        assert!(within_tolerance(
            [0.0, 0.09, 0.0],
            tolerance,
            Played::SWIMMING
        ));
        // Across, the input and the current are the replay's own: a speed lie counts as before.
        assert!(!within_tolerance(
            [0.0, 0.0, 0.05],
            tolerance,
            Played::WATER
        ));
        assert!(!within_tolerance(
            [0.05, 0.05, 0.0],
            tolerance,
            Played::WATER
        ));
        // Past the slack a water tick counts again.
        assert!(!within_tolerance(
            [0.0, tolerance + WATER_SLACK + 1e-9, 0.0],
            tolerance,
            Played::WATER
        ));
        // A teleport is many slacks beyond.
        assert!(!within_tolerance([0.0, 2.0, 0.0], tolerance, Played::WATER));
        assert!(!within_tolerance([2.0, 0.0, 0.0], tolerance, Played::WATER));
        // Out of water the tolerance is all there is.
        assert!(!within_tolerance(
            [0.0, 0.09, 0.0],
            tolerance,
            Played::GROUND
        ));
        assert!(!within_tolerance(
            [0.0, 0.09, 0.0],
            tolerance,
            Played::GROUND | Played::GLIDING
        ));
    }

    /// An excuse covers the ticks after it until the moves agree again, at most 40 of them (two
    /// seconds, docs/anticheat.md): a client that never agrees again counts again from the 41st.
    #[test]
    fn an_excuse_lasts_40_ticks_at_most() {
        let push = Push {
            tick: 5,
            velocity: [0.3, 0.0, 0.0],
            heard: false,
            excused: true,
            taken: true,
        };
        // From the push on, a zigzag across that the replay never meets.
        let zigzag = |i: usize, _: Vec3, honest: Vec3| {
            let x = match i {
                0..=5 => 0.0,
                _ if i.is_multiple_of(2) => 0.2,
                _ => -0.2,
            };
            honest.add_vector(Vec3::new(x, 0.0, 0.0))
        };
        let Some(steps) = steps(zigzag, Some(push)) else {
            return;
        };
        let counted: Vec<usize> = steps
            .iter()
            .enumerate()
            .filter(|(_, s)| s.over.ticks > 0)
            .map(|(i, _)| i)
            .collect();
        // The push's own tick counts and is excused; the 40 ticks after it don't count; the 41st
        // does (the ones after it only every other tick: the replay tries the velocity it missed).
        assert_eq!(counted.get(..2), Some(&[5, 46][..]), "{counted:?}");
    }

    #[test]
    #[ignore = "daily"]
    fn an_honest_client_is_played_again_exactly() {
        let Some(played) = offsets(|_, honest| honest, None) else {
            return;
        };
        assert_eq!(played.len(), script().len());
        for (i, p) in played.iter().enumerate() {
            assert!(p.offset <= EXACT, "tick {i}: {p:?}");
            assert!(p.ground, "tick {i}: {p:?}");
            assert!(p.candidate == 0 || i == 0, "tick {i}: {p:?}");
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_faster_or_flying_client_is_not() {
        let Some(speed) = offsets(
            |before, honest| {
                let d = honest.subtract(before);
                before.add_vector(Vec3::new(d.x * 1.3, d.y, d.z * 1.3))
            },
            None,
        ) else {
            return;
        };
        let far = speed.iter().filter(|p| p.offset > 0.01).count();
        assert!(far > 30, "{far} of {} ticks off: {speed:?}", speed.len());
        let fly = offsets(
            |_, honest| honest.add_vector(Vec3::new(0.0, 0.1, 0.0)),
            None,
        )
        .unwrap();
        assert!(fly.iter().all(|p| p.offset > 0.05), "{fly:?}");
    }

    /// Attributes sent mid sprint-jump: one without the movement speed leaves the client's sprint
    /// modifier alone (the server's body, which never sprinted here, has none to copy); one with the
    /// movement speed but no sprint modifier takes it away while the client sprints on.
    #[test]
    #[ignore = "daily"]
    fn attributes_sent_mid_sprint_are_played_as_the_client_takes_them() {
        for sprint in [None, Some(false), Some(true)] {
            let run = Run {
                attributes: Some((25, sprint)),
                ..Run::walk()
            };
            let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
                return;
            };
            for (i, s) in steps.iter().enumerate() {
                assert!(
                    s.played.offset <= EXACT,
                    "{sprint:?}, tick {i}: {:?}",
                    s.played
                );
            }
        }
    }

    /// A walk along a wall with the sprint key held: every tick the client starts a sprint and
    /// stops it again (LocalPlayer.aiStep: it may start one, and must stop one against a wall),
    /// and tells the server neither. Attributes that come with the sprint modifier then (sent
    /// while the server still had the player sprinting) lose it in the client's next tick. The
    /// replay kept it, and slid along the wall faster than the client until the next attributes
    /// came (the fuzzer's seeds 3 and 8 at 50000 steps: a tick or two counted, 0.03 to 0.04 off).
    #[test]
    fn a_sprint_modifier_sent_to_a_client_at_a_wall_goes_in_its_next_tick() {
        let mut run = Run::walk();
        // Forward and sprint, half toward the wall.
        run.script = vec![(65, -45.0); 40];
        run.blocks = (15..=35)
            .flat_map(|z| [5, 6].map(|y| ([22, y, z], "minecraft:stone")))
            .collect();
        run.attributes = Some((20, Some(true)));
        let Some(steps) = steps_in(run, |_, _, to| to, None) else {
            return;
        };
        let slid = steps[39].said[2] - steps[20].said[2];
        assert!(slid > 1.0, "the client slid {slid} along the wall");
        for (i, step) in steps.iter().enumerate() {
            let played = step.played;
            assert!(
                step.over == Over::default() && played.offset <= EXACT,
                "tick {i}: {}",
                played.describe()
            );
        }
    }

    /// A knockback (ClientboundSetEntityMotionPacket) mid-walk: the replay applies it on the first
    /// client tick that had seen the server tick that sent it.
    #[test]
    #[ignore = "daily"]
    fn a_push_is_played_on_the_tick_the_client_took_it() {
        let push = |taken| Push {
            tick: 25,
            velocity: [0.3, 0.42, -0.5],
            heard: true,
            excused: false,
            taken,
        };
        let Some(honest) = offsets(|_, honest| honest, Some(push(true))) else {
            return;
        };
        for (i, p) in honest.iter().enumerate() {
            assert!(p.offset <= EXACT && p.ground, "tick {i}: {p:?}");
        }
        // Anti-knockback: a client that ignores the push.
        let ignored = offsets(|_, honest| honest, Some(push(false))).unwrap();
        assert!(ignored[..25].iter().all(|p| p.offset <= EXACT));
        assert!(ignored[25].offset > 0.3, "{:?}", ignored[25]);
    }

    /// A client that starts flying mid-walk: each tick it flies counts, weighed by how far it is off,
    /// and the setback point stays where it last walked honestly.
    #[test]
    #[ignore = "daily"]
    fn a_cheat_counts_from_where_it_started() {
        let Some(steps) = steps(
            |i, _, honest| honest.add_vector(Vec3::new(0.0, if i >= 20 { 0.06 } else { 0.0 }, 0.0)),
            None,
        ) else {
            return;
        };
        for (i, s) in steps.iter().enumerate() {
            if i < 20 {
                assert_eq!(s.over, Over::default(), "tick {i}");
                assert_eq!(s.agreed, s.said, "tick {i}");
            } else {
                assert_eq!(s.over.ticks, 1, "tick {i}: {:?}", s.over);
                assert!(s.over.weight > 1.9, "tick {i}: {:?}", s.over);
                assert_eq!(s.agreed, steps[19].said, "tick {i}");
            }
        }
    }

    /// Ticks that arrive together when the server's tick lags the client's are played in one
    /// catch-up: a lie on the first makes the replay stand at the client's spot, and the honest
    /// tick after it must not become the setback point (#5132).
    #[test]
    #[ignore = "daily"]
    fn a_burst_keeps_the_setback_before_its_lie() {
        let Some(steps) = steps_in(
            Run {
                burst: Some((20, 21)),
                ..Run::walk()
            },
            |i, _, honest| {
                if i == 20 {
                    honest.add_vector(Vec3::new(3.0, 0.0, 0.0))
                } else {
                    honest
                }
            },
            None,
        ) else {
            return;
        };
        // Ticks 0-19 each play on their own; tick 20's lie arrives with tick 21, so the burst's
        // single step is the 21st: the lie counts once, and the setback point stays where the walk
        // agreed, before it.
        assert_eq!(
            steps.len(),
            script().len() - 1,
            "one catch-up for the burst"
        );
        let burst = &steps[20];
        assert_eq!(burst.over.ticks, 1, "{:?}", burst.over);
        assert!(burst.over.worst > 2.9, "{:?}", burst.over);
        assert_eq!(
            burst.agreed, steps[19].said,
            "the setback point must be the last honest spot"
        );
    }

    /// A push the server never sent (another entity's): excused, the replay takes the client's
    /// velocity, is back within the tolerance in a few ticks, and nothing counts.
    #[test]
    #[ignore = "daily"]
    fn an_excused_push_is_caught_up_with() {
        let push = Push {
            tick: 25,
            velocity: [0.3, 0.42, -0.5],
            heard: false,
            excused: true,
            taken: true,
        };
        let Some(steps) = steps(|_, _, honest| honest, Some(push)) else {
            return;
        };
        assert!(steps[25].played.offset > 0.3, "{:?}", steps[25].played);
        assert_eq!(steps[25].over.ticks, 1);
        for (i, s) in steps.iter().enumerate().skip(26) {
            assert_eq!(s.over, Over::default(), "tick {i}");
        }
        let met = steps[26..].iter().position(|s| s.played.offset <= 0.03);
        assert!(
            met.is_some_and(|t| t < 6),
            "{:?}",
            steps.iter().map(|s| s.played.offset).collect::<Vec<_>>()
        );
    }

    /// A push across the server never sent and doesn't excuse (a hit the replay missed): the replay
    /// tries the velocity it left on the next tick, so it counts once, not on each tick it takes to
    /// die out.
    #[test]
    #[ignore = "daily"]
    fn a_missed_push_counts_once() {
        for velocity in [[0.3, 0.0, -0.2], [-0.25, 0.0, 0.1], [0.0, 0.0, 0.4]] {
            // The client's alone: the record never has it, and nothing excuses it.
            let push = Push {
                tick: 25,
                velocity,
                heard: false,
                excused: false,
                taken: true,
            };
            let Some(steps) = steps(|_, _, honest| honest, Some(push)) else {
                return;
            };
            let counted: Vec<usize> = steps
                .iter()
                .enumerate()
                .filter(|(_, s)| s.over.ticks > 0)
                .map(|(i, _)| i)
                .collect();
            assert_eq!(
                counted,
                vec![25],
                "{velocity:?}: {:?}",
                steps.iter().map(|s| s.played.offset).collect::<Vec<_>>()
            );
        }
    }

    /// The catch-up of [`a_missed_push_counts_once`] takes at most half a block a tick
    /// ([`MOST_MET`]): a client that gives itself more on its own (a velocity cheat, a dash) still
    /// counts on the ticks after, while the rest of its velocity dies out, not on its first tick
    /// only.
    #[test]
    fn a_push_over_half_a_block_counts_until_it_dies_out() {
        for velocity in [[1.0, 0.0, 0.0], [0.0, 0.0, -1.5]] {
            let push = Push {
                tick: 25,
                velocity,
                heard: false,
                excused: false,
                taken: true,
            };
            let Some(steps) = steps(|_, _, honest| honest, Some(push)) else {
                return;
            };
            let counted: Vec<usize> = steps
                .iter()
                .enumerate()
                .filter(|(_, s)| s.over.ticks > 0)
                .map(|(i, _)| i)
                .collect();
            // Measured: ticks 25 to 36 count at 1 block a tick, 25 to 37 at 1.5.
            assert!(
                counted.starts_with(&(25..=33).collect::<Vec<_>>()),
                "{velocity:?}: {counted:?}"
            );
        }
    }

    /// What the catch-up of [`a_missed_push_counts_once`] costs: a small speed lie kept up on every
    /// tick of a sprint-jump (a twentieth of a block a tick) goes uncounted only while the velocity
    /// the replay took from its first tick still hides it; then it counts on every tick.
    #[test]
    #[ignore = "daily"]
    fn a_small_speed_lie_kept_up_still_counts() {
        let run = Run {
            script: vec![(1 | 16 | 64, 0.0); 60],
            ..Run::walk()
        };
        let Some(steps) = steps_in(
            run,
            |i, _, honest| honest.add_vector(Vec3::new(0.0, 0.0, if i >= 20 { 0.05 } else { 0.0 })),
            None,
        ) else {
            return;
        };
        let counted: Vec<usize> = steps
            .iter()
            .enumerate()
            .filter(|(_, s)| s.over.ticks > 0)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(counted.first(), Some(&20), "{counted:?}");
        assert!(counted.iter().all(|&i| i >= 20), "{counted:?}");
        // Measured: ticks 21 to 25 go uncounted, 35 of the 40 count.
        assert!(counted.len() >= 30, "{} of 40: {counted:?}", counted.len());
    }

    /// A sprint stopped for one tick (forward let go) and started again: the server hears the STOP
    /// and the START in two of its ticks, and sends each back (the shared flags and the movement
    /// speed). The STOP's reach the client `late` ticks after it sprints again: its flag cleared, it
    /// starts the sprint again in its next aiStep, its modifier with it, and says nothing. The
    /// START's come one tick later (the live server's `ground sprinting` flags, 0.045 off).
    fn sprint_restarted(late: usize, gap: usize) -> Run {
        let mut script = vec![(1 | 64, 0.0); 20];
        script.push((0, 0.0));
        script.extend(vec![(1 | 64, 0.0); 20]);
        Run {
            script,
            server_sprint: vec![(21 + late, false), (21 + late + gap, true)],
            ..Run::walk()
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_sprint_the_server_cleared_is_started_again() {
        for (late, gap) in [(1, 1), (2, 1), (3, 2)] {
            let Some(steps) = steps_in(sprint_restarted(late, gap), |_, _, honest| honest, None)
            else {
                return;
            };
            for (i, s) in steps.iter().enumerate() {
                assert!(
                    s.played.offset <= EXACT && s.over == Over::default(),
                    "late {late}, gap {gap}, tick {i}: {:?}",
                    s.played
                );
            }
        }
    }

    /// The same with a speed lie (a twentieth of a block a tick) from the tick the STOP's packets
    /// reach the client: it counts from that tick on.
    #[test]
    #[ignore = "daily"]
    fn a_speed_lie_through_a_sprint_restart_still_counts() {
        let Some(steps) = steps_in(
            sprint_restarted(2, 1),
            |i, _, honest| honest.add_vector(Vec3::new(0.0, 0.0, if i >= 23 { 0.05 } else { 0.0 })),
            None,
        ) else {
            return;
        };
        let counted: Vec<usize> = steps
            .iter()
            .enumerate()
            .filter(|(_, s)| s.over.ticks > 0)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(counted.first(), Some(&23), "{counted:?}");
        assert!(counted.len() >= 10, "{} of 18: {counted:?}", counted.len());
    }

    /// A sprint the server stopped after a hit (Player.causeExtraKnockback), which the client's own
    /// attack on a mob doesn't: the server's flag and movement speed reach the client on tick 14.
    /// Forward is held throughout, the sprint key for the first 10 ticks, and for the rest if `key`.
    /// The client's own commands say what it does: with the key it starts the sprint again in its
    /// next aiStep and says nothing (the live server's `ground, keys forward sprint` flags, where
    /// the record took the server's player and played the rest of the sprint as a walk); without it
    /// it stops and says STOP. `water`: the same swimming across a pool, toward its surface.
    fn sprint_hit(key: bool, water: bool) -> Run {
        let sprint = if key { 64 } else { 0 };
        let mut script = vec![(1 | 64, 0.0); 10];
        script.extend(vec![(1 | sprint, 0.0); 40]);
        let mut blocks = Vec::new();
        if water {
            for x in 14..=26 {
                for y in 5..=7 {
                    for z in 14..=40 {
                        blocks.push(([x, y, z], "minecraft:water"));
                    }
                }
            }
        }
        Run {
            script,
            pitch: if water { -8.0 } else { 0.0 },
            blocks,
            server_sprint: vec![(14, false)],
            ..Run::walk()
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_sprint_the_server_stopped_after_a_hit_is_the_clients() {
        for (key, water) in [(true, false), (false, false), (true, true), (false, true)] {
            let Some(steps) = steps_in(sprint_hit(key, water), |_, _, honest| honest, None) else {
                return;
            };
            for (i, s) in steps.iter().enumerate() {
                assert!(
                    s.played.offset <= EXACT && s.over == Over::default(),
                    "key {key}, water {water}, tick {i}: {:?}",
                    s.played
                );
            }
            // The client sprints on after the hit only with the key.
            let last = steps.last().unwrap().played.state;
            assert_eq!(
                last & Played::SPRINTING != 0,
                key,
                "water {water}: {last:b}"
            );
        }
    }

    /// A client that sprints on through the server's stop without the sprint key, which vanilla's
    /// starts again only with it, is played walking from the tick the stop reaches it; one that
    /// holds the key and moves a twentieth of a block a tick too far counts from there too.
    #[test]
    #[ignore = "daily"]
    fn a_sprint_kept_without_the_key_or_sped_up_after_a_hit_counts() {
        for water in [false, true] {
            let kept = Run {
                keep_sprint: true,
                ..sprint_hit(false, water)
            };
            let fast = |i: usize, _, honest: Vec3| {
                honest.add_vector(Vec3::new(0.0, 0.0, if i >= 14 { 0.05 } else { 0.0 }))
            };
            for (name, steps) in [
                ("kept", steps_in(kept, |_, _, honest| honest, None)),
                ("fast", steps_in(sprint_hit(true, water), fast, None)),
            ] {
                let Some(steps) = steps else {
                    return;
                };
                let counted: Vec<usize> = steps
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.over.ticks > 0)
                    .map(|(i, _)| i)
                    .collect();
                assert!(
                    counted.first().is_some_and(|&i| (14..=16).contains(&i)),
                    "{name}, water {water}: {counted:?}"
                );
                assert!(
                    counted.len() >= 25,
                    "{name}, water {water}: {} of 36: {counted:?}",
                    counted.len()
                );
            }
        }
    }

    /// An elytra: a jump while falling starts a glide, played again exactly.
    #[test]
    #[ignore = "daily"]
    fn a_glide_is_played_again_exactly() {
        let mut script = vec![(0, 0.0); 4];
        script.push((16, 0.0));
        script.extend(vec![(0, 0.0); 25]);
        let run = Run {
            start: Vec3::new(20.5, 40.0, 12.5),
            script,
            pitch: 10.0,
            glider: true,
            ..Run::walk()
        };
        let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
            return;
        };
        let offsets: Vec<f64> = steps.iter().map(|s| s.played.offset).collect();
        assert!(offsets.iter().all(|&o| o <= EXACT), "{offsets:?}");
        // It glided: forward, not just down.
        let forward = steps.last().unwrap().said[2] - steps[4].said[2];
        assert!(forward > 5.0, "{forward}");
    }

    /// A teleport accepted after a burst of ticks the server hadn't played yet: the replay plays
    /// them first, so the jump delay they started goes on through the teleport as the client's does.
    #[test]
    #[ignore = "daily"]
    fn a_burst_before_a_teleport_is_played_first() {
        let mut run = Run::walk();
        // The burst holds the first sprint-jump (tick 20). Back on the floor at tick 23, the client
        // holds jump but its jump delay (10 ticks from 20) holds it until tick 30.
        run.teleport = Some((19, 23));
        let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
            return;
        };
        let offsets: Vec<f64> = steps.iter().map(|s| s.played.offset).collect();
        assert!(offsets.iter().all(|&o| o <= EXACT), "{offsets:?}");
        assert!(steps.iter().all(|s| s.over == Over::default()));
    }

    /// A server that couldn't catch up (a stall longer than the record keeps) goes on from the
    /// client's place, excused until the moves agree, instead of leaving the player unchecked.
    /// `cheat_from`: the tick from which the client moves 0.3 blocks farther each tick.
    fn after_a_gap(cheat_from: Option<usize>) -> Option<Vec<Step>> {
        // 90 ticks walking +z from z 10.5 stay on the floor (z 10 to 40); ticks 3 to 43 are never
        // played, and at tick 44 the record has 42 unplayed (it keeps 40): the rebase, which plays
        // nothing.
        let run = Run {
            start: Vec3::new(15.5, 5.0, 10.5),
            script: vec![(1, 0.0); 90],
            gap: Some((3, 44)),
            ..Run::walk()
        };
        steps_in(
            run,
            |i, _, honest| match cheat_from {
                Some(from) if i >= from => Vec3::new(honest.x, honest.y, honest.z + 0.3),
                _ => honest,
            },
            None,
        )
    }

    /// Ticks the replay lost (a gap) are not accused of anything: the client is played again from
    /// where the server has it, and nothing counts.
    #[test]
    #[ignore = "daily"]
    fn an_honest_client_after_a_history_gap_is_never_over() {
        let Some(steps) = after_a_gap(None) else {
            return;
        };
        assert_eq!(steps.len(), 90 - 41 - 1);
        assert!(steps.iter().all(|s| s.over == Over::default()));
    }

    /// The check resumes after the gap without a teleport: a client that starts lying once the
    /// excuse has run out (at most [`DRIFT`] ticks after the rebase) is counted on its first
    /// lying tick, and none before it is.
    #[test]
    #[ignore = "daily"]
    fn a_cheat_after_a_history_gap_is_counted_again() {
        // Tick 44 is the rebase: the 40 ticks after it spend the excuse, the cheat starts at tick 85.
        let Some(steps) = after_a_gap(Some(85)) else {
            return;
        };
        let first = steps.iter().position(|s| s.over.ticks > 0);
        // Steps hold ticks 0 to 2, then 45 on.
        assert_eq!(first, Some(85 - 42), "{:?}", steps[first.unwrap_or(0)].over);
    }

    /// A client walking 40 ticks towards +z, over the slab, into `blocks`, its moves passed through
    /// `cheat`: the tick the cheat starts counts, and none before it does.
    fn caught(blocks: Vec<([i32; 3], &'static str)>, cheat: impl Fn(Vec3, Vec3) -> Option<Vec3>) {
        let run = Run {
            script: vec![(1, 0.0); 40],
            blocks,
            ..Run::walk()
        };
        let started = std::cell::Cell::new(None);
        let Some(steps) = steps_in(
            run,
            |i, before, honest| match cheat(before, honest) {
                Some(p) => {
                    started.set(started.get().or(Some(i)));
                    p
                }
                None => honest,
            },
            None,
        ) else {
            return;
        };
        let start = started.get().expect("the cheat never started");
        for (i, s) in steps.iter().enumerate().take(start) {
            assert_eq!(s.over, Over::default(), "tick {i}");
        }
        assert_eq!(steps[start].over.ticks, 1, "{:?}", steps[start].played);
        let counted = steps[start..].iter().filter(|s| s.over.ticks > 0).count();
        assert!(counted > 0, "{counted}");
    }

    /// A wall at z 25 (from y 5 up), which the walk runs into at z 24.7.
    fn wall(height: i32) -> Vec<([i32; 3], &'static str)> {
        (19..=21)
            .flat_map(|x| (5..5 + height).map(move |y| ([x, y, 25], "minecraft:stone")))
            .collect()
    }

    /// Step: up onto a full block without a jump (the most a walk steps up is 0.6).
    #[test]
    #[ignore = "daily"]
    fn a_step_is_caught() {
        caught(wall(1), |before, honest| {
            (honest.z > 24.6 && before.y < 6.0).then(|| Vec3::new(honest.x, 6.0, 25.1))
        });
    }

    /// Spider: up a wall, 0.2 a tick, with no ladder or vine.
    #[test]
    #[ignore = "daily"]
    fn a_spider_is_caught() {
        caught(wall(4), |before, honest| {
            (honest.z > 24.6).then(|| Vec3::new(honest.x, before.y + 0.2, honest.z))
        });
    }

    /// Jesus: walking on water as on the ground.
    #[test]
    #[ignore = "daily"]
    fn a_jesus_is_caught() {
        let water = (19..=21)
            .flat_map(|x| (25..=40).map(move |z| ([x, 4, z], "minecraft:water")))
            .collect();
        caught(water, |before, honest| {
            (honest.z > 25.4 && honest.y < before.y)
                .then(|| Vec3::new(honest.x, before.y, honest.z))
        });
    }

    /// Double jump, up, hover, then down to the floor: flight toggled by the client.
    fn fly_script() -> Vec<(u8, f32)> {
        let mut s: Vec<(u8, f32)> = (0..5).map(|_| (1, 0.0)).collect();
        s.extend([(16, 0.0), (0, 0.0), (16, 0.0)]);
        s.extend((0..10).map(|_| (16, 0.0)));
        s.extend((0..6).map(|_| (1, 0.0)));
        s.extend((0..30).map(|_| (32, 0.0)));
        s.extend((0..6).map(|_| (1, 0.0)));
        s
    }

    /// A player that may fly double-jumps into flight, rises, hovers, comes down and lands, which
    /// ends the flight: its client tells the server of each toggle before the tick ends, so the
    /// server's flag already has it when the tick is played. Played again exactly, one tick at a
    /// time and with the toggle's ticks heard together; and a player that may not fly still can't.
    #[test]
    fn a_flight_toggled_by_its_client_is_played_again_exactly() {
        // The server may stop the flight too (tick 12, while it rises): the client takes that.
        for (burst, grounded) in [(None, None), (Some((6, 8)), None), (None, Some(12))] {
            let run = Run {
                script: fly_script(),
                may_fly: true,
                burst,
                grounded,
                ..Run::walk()
            };
            let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
                return;
            };
            assert!(
                steps.iter().any(|s| s.played.state & Played::FLYING != 0),
                "it flew"
            );
            for (i, s) in steps.iter().enumerate() {
                assert!(
                    s.played.offset <= EXACT,
                    "{burst:?} {grounded:?} tick {i}: {:?}",
                    s.played
                );
            }
        }
        let fly = |_: usize, _: Vec3, honest: Vec3| honest.add_vector(Vec3::new(0.0, 0.1, 0.0));
        let steps = steps_in(
            Run {
                script: fly_script(),
                ..Run::walk()
            },
            fly,
            None,
        )
        .unwrap();
        assert!(steps.iter().all(|s| s.played.state & Played::FLYING == 0));
        assert!(steps.iter().filter(|s| s.over.ticks > 0).count() > 30);
    }

    /// A client teleported into midair at tick 20 while flying: `may_fly` is whether the server
    /// lets it fly. The replay starts with `flying` false (having missed the flight before the
    /// teleport); at the teleport the hub records `may_fly` as the accepted flight. With `may_fly`
    /// false the client still hovers in midair (`client +0 +0 +0`), reproducing the live hover
    /// symptom.
    fn teleported_fly_case(
        fixture: &crate::test_fixtures::Vanilla,
        may_fly: bool,
    ) -> Vec<(Option<Over>, Option<Played>)> {
        let mut scene = floor(fixture);
        let start = Vec3::new(20.5, 40.5, 12.5);
        let to = Vec3::new(20.5, 40.5, 30.5);
        let mut client = PlayerMotion::new(&fixture.motion, start).unwrap();
        client.client_side = true;
        (client.may_fly, client.flying) = (true, true);
        let mut server = PlayerMotion::new(&fixture.motion, start).unwrap();
        server.may_fly = may_fly;
        let mut record = Record::default();
        record.teleported([start.x, start.y, start.z], false);
        let mut replay: Option<Box<Replay>> = None;
        let mut out = Vec::new();
        for tick in 0..45u64 {
            record.pinged(tick);
            if tick == 20 {
                record.changed(tick, Change::Teleport);
                server.flying = may_fly;
                (client.position, client.velocity) = (to, Vec3::ZERO);
                record.teleported_with_flight([to.x, to.y, to.z], false, may_fly);
            }
            assert!(record.pong(tick, tick));
            let input = if may_fly && tick >= 30 { 16 } else { 0 };
            within(fixture, &mut scene, &mut client, |w| {
                w.controlled_simulation_tick(keys(input)).unwrap()
            });
            let p = client.position;
            let ground = u8::from(client.ground.on_ground);
            record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
            record.tick_end(input, client.sprinting);
            let over = super::turn::turn(
                &mut record,
                &mut replay,
                &server,
                super::turn::Turn {
                    held: false,
                    waiting: false,
                    position: [p.x, p.y, p.z],
                    tolerance: 0.03,
                    blatant_speed: 0.25,
                },
                |b, keys, sprinting| {
                    within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
                },
            )
            .0;
            if tick >= 20 {
                out.push((
                    over,
                    replay.as_deref().and_then(|r| r.ticks.back().copied()),
                ));
            }
        }
        out
    }

    /// Teleported into midair while flying (creative, or flight a mod gave it): the client
    /// keeps its flight through the teleport, hovers and climbs on jump — no tick lands off
    /// after it, though the replay missed the flight before the teleport. A non-flying may-fly
    /// player who double-taps jump in the same packet burst right after accepting a teleport
    /// also stays clean, because the restart carries the pre-toggle flight (`false`) instead of
    /// the post-burst `server.flying` (`true`). A survival player hovering in midair after a
    /// teleport still lands off the replay.
    #[test]
    fn a_flying_player_teleported_into_midair_is_clean_but_a_survival_one_is_flagged() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        let flown = teleported_fly_case(fixture, true);
        assert!(
            flown
                .iter()
                .any(|(_, p)| p.is_some_and(|p| p.state & Played::FLYING != 0)),
            "the client flew"
        );
        for (tick, (over, played)) in flown.iter().enumerate() {
            assert!(
                over.is_none(),
                "tick {} after the teleport: {over:?} {played:?}",
                tick + 20
            );
        }

        // Non-flying may-fly player accepts a teleport and double-taps jump in the same batch
        // before the replay runs, so `server.flying` is already true when `turn` executes.
        let mut scene = floor(fixture);
        let start = Vec3::new(20.5, 40.5, 12.5);
        let to = Vec3::new(20.5, 40.5, 30.5);
        let mut client = PlayerMotion::new(&fixture.motion, start).unwrap();
        client.client_side = true;
        client.may_fly = true;
        let mut server = PlayerMotion::new(&fixture.motion, start).unwrap();
        server.may_fly = true;
        let mut record = Record::default();
        record.teleported_with_flight([start.x, start.y, start.z], false, false);
        let mut replay: Option<Box<Replay>> = None;
        let mut burst_flew = false;
        for tick in 0..30u64 {
            record.pinged(tick);
            if tick == 20 {
                record.changed(tick, Change::Teleport);
                (client.position, client.velocity) = (to, Vec3::ZERO);
                record.teleported_with_flight([to.x, to.y, to.z], false, false);
            }
            assert!(record.pong(tick, tick));
            let input = if tick == 18 || tick == 20 { 16 } else { 0 };
            within(fixture, &mut scene, &mut client, |w| {
                w.controlled_simulation_tick(keys(input)).unwrap()
            });
            // Hub processes S::PlayerAbilities from the same tick burst before guest_replay runs.
            server.flying = client.flying;
            let p = client.position;
            let ground = u8::from(client.ground.on_ground);
            record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
            record.tick_end(input, client.sprinting);
            let over = super::turn::turn(
                &mut record,
                &mut replay,
                &server,
                super::turn::Turn {
                    held: false,
                    waiting: false,
                    position: [p.x, p.y, p.z],
                    tolerance: 0.03,
                    blatant_speed: 0.25,
                },
                |b, keys, sprinting| {
                    within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
                },
            )
            .0;
            if tick >= 20 {
                burst_flew |= replay
                    .as_deref()
                    .and_then(|r| r.ticks.back())
                    .is_some_and(|p| p.state & Played::FLYING != 0);
                assert!(
                    over.is_none(),
                    "same-burst toggle flagged at tick {tick}: {over:?}"
                );
            }
        }
        assert!(burst_flew, "same-burst double-tap should enter flight");

        let hovered = teleported_fly_case(fixture, false);
        assert!(
            hovered
                .iter()
                .any(|(over, _)| over.is_some_and(|o| o.ticks > 0)),
            "a survival player hovering in midair after a teleport is still flagged: {hovered:?}"
        );
    }

    /// A small deterministic generator for the reach tests (the crate has no rand dependency).
    struct Xorshift(u64);

    impl Xorshift {
        fn next_u64(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        /// In [0, 1).
        fn unit(&mut self) -> f64 {
            (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    /// For random viewers and random sections, a section with a block near the viewer is never
    /// rejected by its box, and a section with none may be.
    #[test]
    fn reach_box_never_rejects_a_near_block() {
        let mut rng = Xorshift(0x9E37_79B9_7F4A_7C15);
        let mut near_sections = 0;
        assert!(
            !reaches([0.5; 3], 0.0, bounds(&[])),
            "an empty section reaches nobody"
        );
        for _ in 0..20_000 {
            let at: [f64; 3] = std::array::from_fn(|_| (rng.unit() - 0.5) * 200.0);
            let slack = rng.unit() * 16.0;
            // Blocks out to the reach of `near` and a little past it, on every side.
            let span = 2.0 * (4.5 + slack + 2.0);
            let count = 1 + (rng.next_u64() % 16) as usize;
            let mut positions = Vec::with_capacity(count);
            for _ in 0..count {
                let b: [i32; 3] =
                    std::array::from_fn(|i| (at[i] + (rng.unit() - 0.5) * span).floor() as i32);
                positions.push((b[0], b[1], b[2]));
            }
            if positions
                .iter()
                .any(|&(x, y, z)| near(at, [x, y, z], slack))
            {
                near_sections += 1;
                assert!(
                    reaches(at, slack, bounds(&positions)),
                    "rejected {at:?} with slack {slack} and {positions:?}"
                );
            }
        }
        assert!(
            near_sections > 1_000,
            "only {near_sections} sections were near"
        );
    }

    /// Every single block around a viewer, one at a time, on the edge of the reach included.
    #[test]
    fn reach_box_keeps_every_block_on_the_edge() {
        let mut rng = Xorshift(0xD1B5_4A32_D192_ED03);
        let mut near_blocks = 0;
        for _ in 0..60 {
            let at: [f64; 3] = std::array::from_fn(|_| (rng.unit() - 0.5) * 64.0);
            let slack = rng.unit() * 16.0;
            let base = at.map(|v| v.floor() as i32);
            let span = (4.5 + slack).ceil() as i32 + 2;
            for dx in -span..=span {
                for dy in -span..=span {
                    for dz in -span..=span {
                        let b = (base[0] + dx, base[1] + dy, base[2] + dz);
                        if near(at, [b.0, b.1, b.2], slack) {
                            near_blocks += 1;
                            assert!(
                                reaches(at, slack, bounds(&[b])),
                                "rejected {at:?} with slack {slack} and {b:?}"
                            );
                        }
                    }
                }
            }
        }
        assert!(near_blocks > 1_000, "only {near_blocks} blocks were near");
    }

    /// A Riptide launch from the ground under an overhang: the lift stops at it, short of the
    /// full lift, and the push's tick lands that much higher than the replay's body, whose lifted
    /// tries miss. The launch explains the tick, and the blatant check doesn't count it, with the
    /// prediction's check on or off (no tolerance).
    #[test]
    fn a_lift_an_overhang_clipped_is_not_blatant_with_the_prediction_off() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        let at = [0.5, 64.0, 0.5];
        let server = PlayerMotion::new(&fixture.motion, Vec3::new(at[0], at[1], at[2])).unwrap();
        // Blocks play no part: each run moves the body by its velocity, standing on y 64.
        let run = |body: &mut PlayerMotion, _: Keys, _: bool| {
            body.position = body.position.add_vector(body.velocity);
            body.ground.on_ground = body.position.y <= at[1];
            Ok(())
        };
        let push = launch::Launch::new(3, 0.0, -80.0, true).push();
        // 0.7 of the lift, then the push's tick.
        let to = [at[0] + push[0], at[1] + 0.7 + push[1], at[2] + push[2]];
        for tolerance in [0.03, f64::INFINITY] {
            let mut record = Record::default();
            record.teleported(at, false);
            let mut replay = Replay::new(&server, &record.take_restart().unwrap());
            record.moved(Some(at), Some((0.0, -80.0)), 1);
            record.tick_end(0, false);
            record.released();
            record.moved(Some(to), None, 0);
            record.tick_end(0, false);
            record.launched(3, true);
            let over = replay
                .catch_up_with(&record, &server, tolerance, 0.25, run)
                .unwrap();
            assert_eq!((over.ticks, over.gross), (0, 0), "tolerance {tolerance}");
        }
    }
}
