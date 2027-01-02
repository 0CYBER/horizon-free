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

use super::geysers::{self, Run};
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

/// The client ticks after a told end of a use ([`ToldUse`]) that cost nothing while the server has
/// the client using an item again, if the server's word of that is as far behind the end: a client
/// starts a use before it hears the end of the last one only within its ping, here up to 600 ms.
const TOLD_GAP: u64 = 12;

/// What each tick after those, up to [`USE_WINDOW`] past the server's word, takes from
/// [`Replay::lag_credit`] where the use would slow it. A longer or uneven ping needs a few of them
/// at a time, and answers that keep coming late are bounded by the credit.
const TOLD_COST: u32 = 4 * LAG_COST;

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

/// What the server told the client of its item use ([`Change::Using`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ToldUse {
    pub using: bool,
    /// The server tick that sent it.
    pub sent: u64,
    /// For an end: the client ticks it has played unslowed since, while the server had the client
    /// using an item, and the server ticks until the server told it of that use, or until now.
    pub ticks: u64,
    pub gap: u64,
    /// For a start that followed an end: the replay's ticks played before it, where the client's
    /// use began anew with no packet of its own.
    pub began: Option<u64>,
    /// For an end: the client has clicked since, so a use of its own may be what it goes on with.
    pub clicked: bool,
}

impl ToldUse {
    fn new(sent: u64, using: bool) -> Self {
        Self {
            using,
            sent,
            ticks: 0,
            gap: 0,
            began: None,
            clicked: false,
        }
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
    /// What the server last told the client of its item use ([`Change::Using`]), until the client's
    /// next use or release.
    told: Option<ToldUse>,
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
    /// The server ticks a lid near the client moved in lately ([`Record::lids`]), and the one of
    /// the lids it met last.
    lids: Option<(u64, u64)>,
    lid_met: u64,
    /// The last server tick the client had answered for at the end of the last tick played.
    heard: Option<u64>,
    /// The body's upward speed before the tick being played, had its client ticked the geysers
    /// in another order than [`Replay::blow`].
    blown: Vec<f64>,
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
            told: None,
            lids: None,
            lid_met: 0,
            heard: None,
            blown: Vec::new(),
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
        self.told = (record.told_use(self.applied, self.played))
            .map(|(sent, using)| ToldUse::new(sent, using));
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
        for &(sent, change) in changes.take(left) {
            self.apply(sent, change, record.worn(self.applied, change), server);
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
        self.lids = record.lids;
        // A tick of this catch-up already counted: the client has been displaced by its lie, so a
        // tick that agrees from there must not replace the setback point (#5132).
        let mut counted = false;
        let mut changes = record.changes_since(self.applied)?.peekable();
        let new = usize::try_from(ended.saturating_sub(self.played)).ok()?;
        for tick in record.since(self.played)?.take(new) {
            // Upward, without the geysers' push.
            let mut plain = self.body.velocity.y;
            self.blow(&record.geysers);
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
                self.apply(sent, change, record.worn(self.applied, change), server);
                match change {
                    Change::Velocity(v) => plain = v[1],
                    Change::Knockback(k) => plain += k[1],
                    _ => {}
                }
                self.applied += 1;
                changes.next();
            }
            self.blow_otherwise(&record.geysers, plain, tick.seen);
            if let Some(told) = self.told.as_mut().filter(|told| !told.using) {
                let again = (changes.clone())
                    .find(|(_, change)| *change == Change::Using(true))
                    .map(|&(sent, _)| sent);
                let until = again.or(record.pinged).unwrap_or(told.sent);
                told.gap = until.saturating_sub(told.sent);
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

    /// The geysers `runs` push the body after its last tick, as its client's did it: block entities
    /// tick after the player (`Level.tickBlockEntities`), before the next packets are handled. A
    /// teleport took the speed since.
    fn blow(&mut self, runs: &[Run]) {
        if runs.is_empty() || self.fresh {
            return;
        }
        let up = self.body.velocity.y;
        let heard = self.heard.unwrap_or(u64::MAX);
        let (met, blown) = geysers::push(runs, heard, &self.body, up, false);
        self.body.velocity.y = blown;
        // Entity.checkFallDistanceAccumulation.
        if met && up > -0.5 {
            self.body.fall_distance = self.body.fall_distance.min(1.0);
        }
    }

    /// The upward speeds the client may have had before the tick that heard server tick `seen`:
    /// its block entities and packets needn't fall in the server's order. `plain` is the speed
    /// without a push since the last tick.
    fn blow_otherwise(&mut self, runs: &[Run], plain: f64, seen: Option<u64>) {
        self.blown.clear();
        let last = std::mem::replace(&mut self.heard, seen);
        if runs.is_empty() {
            return;
        }
        let own = self.body.velocity.y;
        // What the server sent added to the speed, or replaced it (and any push before).
        let heard = [last, seen].map(|tick| tick.unwrap_or(u64::MAX));
        let (from, to) = (heard[0].min(heard[1]), heard[0].max(heard[1]));
        let nearby = [
            heard[0],
            heard[1],
            from.saturating_sub(1),
            to.saturating_add(1),
        ];
        for tick in nearby {
            for turned in [false, true] {
                let (_, up) = geysers::push(runs, tick, &self.body, plain, turned);
                if up != own && !self.blown.contains(&up) {
                    self.blown.push(up);
                }
            }
        }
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

    /// One more client tick that the server has using an item, after the client was told its use is
    /// over: whether it uses nothing still. That lasts until the server's word of the use reaches
    /// it, as many ticks as lay between the two and the [`USE_WINDOW`] of an uneven ping, of which
    /// those past [`TOLD_GAP`] are paid for ([`TOLD_COST`]). Nothing is paid for a tick the use
    /// doesn't slow (`slows`).
    fn told_to_stop(&mut self, slows: bool) -> bool {
        let Some(told) = self.told.as_mut().filter(|told| !told.using) else {
            return false;
        };
        told.ticks += 1;
        if told.ticks <= told.gap.min(TOLD_GAP) {
            return true;
        }
        if told.ticks <= told.gap + u64::from(USE_WINDOW) && self.lag_credit >= TOLD_COST {
            self.lag_credit -= if slows { TOLD_COST } else { 0 };
            return true;
        }
        false
    }

    /// Whether the client's charge began anew less than a full one ago, with the use the server told
    /// it of: what it lets go of in the tick being played launches nothing, though the use it sent
    /// is long enough ago.
    fn recharging(&self) -> bool {
        (self.told.and_then(|told| told.began))
            .is_some_and(|began| self.played - 1 < began + launch::CHARGE)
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
    fn apply(&mut self, sent: u64, change: Change, worn: Option<&Worn>, server: &PlayerMotion) {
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
            Change::Using(using) => {
                let ended = self.told.is_some_and(|told| !told.using && !told.clicked);
                let began = match self.told {
                    Some(told) if told.using => told.began,
                    _ => ended.then_some(self.played),
                };
                self.told = Some(ToldUse {
                    began: began.filter(|_| using),
                    ..ToldUse::new(sent, using)
                });
            }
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
        if let Some((strength, lift)) = tick
            .launch
            .filter(|&(strength, _)| strength.is_finite() && strength > 0.0)
            .filter(|_| !self.recharging())
        {
            let launch = launch::Launch::new(strength, tick.yaw, tick.pitch, lift);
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
            // Its clicks come after the packets it handled before the tick. A click that started no
            // use (a pearl thrown) leaves a told end as it was.
            if tick.used == Some(false)
                || tick.slowed.is_some()
                || self.told.is_some_and(|told| told.using)
            {
                self.told = None;
            } else if let Some(told) = self.told.as_mut() {
                told.clicked = true;
            }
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
        // Told since that its use is over, it uses nothing, though the server has it using: the end
        // of a meal reaches a client that has raised its shield meanwhile, and stops that.
        let slows = tick.input & 0x0f != 0 && server_use.is_some_and(|speed| speed < 1.0);
        let (marked, server_use) = if server_use.is_some() && self.told_to_stop(slows) {
            (None, None)
        } else {
            (marked, server_use)
        };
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
        // Told since its release that it uses an item, it has started again, and is slowed by it
        // until it lets go (a screen is open) or is told of the end.
        let restarted = server_use.is_none() && self.told.is_some_and(|told| told.using);
        if restarted && self.used.is_none() {
            self.used = self.seen_use.map(|(speed, _)| speed);
        }
        let used = self.used;
        let use_unsure = using != server_use
            || (self.use_window > 0 || restarted) && server_use.is_none() && used.is_some();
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
        let before_lids = self.lids.map(|span| (span, self.body.clone()));
        let before_blown = (!self.blown.is_empty()).then(|| self.body.clone());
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
        // The client met the lids of its own boxes, which are behind the server's: an older place of
        // theirs, and the push they gave on their way there. Never one before the last it met, and
        // each push once.
        let mut met = None;
        if offset > AGREED
            && let Some(((first, newest), before)) = before_lids
        {
            let heard = tick
                .seen
                .map_or(first, |seen| seen.saturating_sub(super::lids::EARLY));
            for at in first.max(heard).max(self.lid_met)..=newest {
                let mut body = before.clone();
                body.lids = Some((at, at > self.lid_met));
                if run(&mut body, keys, sprinting).is_ok() && landing(&body) <= AGREED {
                    met = Some(landing(&body));
                    self.lid_met = at;
                    self.body = body;
                    break;
                }
            }
        }
        // The geysers' push as the client's own had it.
        if offset > AGREED
            && met.is_none()
            && let Some(before) = before_blown
        {
            for &up in &self.blown {
                let mut body = before.clone();
                body.velocity.y = up;
                if run(&mut body, keys, sprinting).is_ok() && landing(&body) <= AGREED {
                    met = Some(landing(&body));
                    self.body = body;
                    break;
                }
            }
        }
        let (offset, candidate) = met.map_or((offset, candidate), |off| (off, 0));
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
            (
                body.fluids.was_touching_water || body.mod_fluid().is_some(),
                Played::WATER,
            ),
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
mod tests;
