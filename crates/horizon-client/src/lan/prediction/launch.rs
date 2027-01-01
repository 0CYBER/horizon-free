//! A Riptide launch the client made, as its own packets tell it.
//!
//! The trident's push is the client's: `TridentItem.releaseUsing` adds it on the client and the
//! server sends nothing for it. The server's copy of the player decides for itself whether it
//! spins, from a water contact a tick old and its own count of the charge, and refuses launches
//! the client made in good faith (it entered the water on the tick of the use; its ten ticks
//! were heard in nine). So the launch is told from what the server received instead: a use and a
//! release of a Riptide trident, a charge of [`CHARGE`] client ticks, a position that is wet by
//! the server's own blocks or rain. The record keeps it with the client tick of the release
//! (`Record::launched`). The replay gives its body the push the client gave itself
//! ([`Launch::push`]), so the push's tick and the spin's play by the movement code as the
//! client's did (a floor or a wall stops what it stops, the water slows it). What the replay
//! can't play is the lift off the ground, a self move before the tick: [`Launch::allows`] judges
//! the push's tick and the [`SPIN`] ticks after it one by one, with the lift's room on the first
//! and what it leaves on the next two. Nothing more.

/// The client ticks a charge lasts at least (`TridentItem.releaseUsing` launches nothing below).
/// A client says when each of its ticks ends, so the ticks between the use and the release are
/// counted as it counts them, however many of the server's they are heard in.
pub const CHARGE: u64 = 10;

/// The same for a client before 1.21.2, which says no tick's end: only its moves tell its ticks,
/// so a tick in which it neither moved nor turned goes unheard. Nine forgives one such tick of a
/// ten-tick charge; a player who stands still for longer is still heard too short.
pub const CHARGE_BY_MOVES: u64 = 9;

/// The client ticks a launch may explain (`Player.startAutoSpinAttack(20, ..)`).
pub const SPIN: u8 = 20;

/// `player.move(SELF, (0, 1.1999999, 0))` of a launch from the ground.
pub const LIFT: f64 = 1.199_999_9_f32 as f64;

/// What the push's tick may be off besides the lift.
const MARGIN: f64 = 0.1;

/// How close a body lifted the whole way must land to the client for the lift to be taken as
/// whole: no ceiling cut it.
pub const LIFTED: f64 = 0.25;

/// How much of what the push's tick was off the tick after it may still be (the replay takes the
/// velocity the client ended the push's tick with, less the drag of that tick: a fifth in water,
/// a third with the lift), what the tick after that may be, and the ones after.
const AFTER: f64 = 0.45;
const SETTLING: f64 = 0.3;
const REST: f64 = 0.1;

/// What a launch heard in a burst may stray from its path, in all, on each tick since the
/// release: the keys' push and the tick's margin.
const ASIDE: f64 = 0.3;

/// Gravity's pull below the path: 0.08 more on each tick in the air, at most `FALL * n * (n + 1)`
/// after `n` ticks.
const FALL: f64 = 0.04;

/// What the air leaves of a velocity each tick, up and down, and across: a launch's path through
/// it bends toward the vertical.
const AIR_UP: f64 = 0.98;
const AIR_ACROSS: f64 = 0.91;

/// A Riptide trident raised, as the use packet told: the client's ticks ended when it came,
/// the spin strength its component gave, the hand, and whether the player may have been wet
/// then.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Charge {
    pub since: u64,
    pub strength: f64,
    pub off_hand: bool,
    pub wet: bool,
}

impl Charge {
    /// Whether a release heard when `ended` client ticks had ended lets go of a full charge.
    /// `ends_ticks`: the client says when its ticks end.
    pub fn full(&self, ended: u64, ends_ticks: bool) -> bool {
        let least = if ends_ticks { CHARGE } else { CHARGE_BY_MOVES };
        ended.saturating_sub(self.since) >= least
    }
}

/// The stock Riptide formula, for old recordings that stored a level: 1.5, and 0.75 for
/// each level above the first.
pub fn stock_strength(level: u8) -> f64 {
    1.5 + 0.75 * (f64::from(level.max(1)) - 1.0)
}

fn length(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

/// A launch told to the hub, for its own limit on a move (`moved too quickly`): the client ticks
/// ended when the release came, the trident's spin strength and the lift, where the release
/// found the player, and the look the launch's own move came with (the replay's), once the hub
/// has it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Told {
    pub at: u64,
    pub strength: f64,
    pub lift: bool,
    pub from: [f64; 3],
    pub look: Option<[f64; 3]>,
}

impl Told {
    /// Whether the spin is over when `ended` client ticks have ended.
    pub fn over(&self, ended: u64) -> bool {
        ended.saturating_sub(self.at) >= u64::from(SPIN)
    }

    /// Whether the launch explains the player at `to` by the tick being heard when `ended` client
    /// ticks have ended: on the line of the look from where the release found it, no farther
    /// than the push's speed on each tick since (it only slows after the push), with the lift
    /// above that line and gravity's pull below it ([`FALL`]), the vertical part of the push
    /// lasting longer in the air than the rest, and the keys and the margin beside it
    /// ([`ASIDE`]). Nothing before the launch's own move, which its look comes with, nor after
    /// its spin ([`Self::over`]): a burst heard with the spin's ticks may go on past them, before
    /// the hub forgets the launch.
    pub fn explains(&self, ended: u64, to: [f64; 3]) -> bool {
        let Some(look) = self.look.filter(|_| ended >= self.at && !self.over(ended)) else {
            return false;
        };
        let n = (ended - self.at + 1) as f64;
        let moved = [0, 1, 2].map(|k| to[k] - self.from[k]);
        let speed = self.strength + MARGIN;
        let kept = |drag: f64| (1.0 - drag.powf(n)) / (1.0 - drag);
        let bend = look[1].abs() * speed * (kept(AIR_UP) - kept(AIR_ACROSS));
        let (mut low, mut high) = (-FALL * n * (n + 1.0), if self.lift { LIFT } else { 0.0 });
        if look[1] > 0.0 {
            high += bend;
        } else {
            low -= bend;
        }
        off_path(moved, look, speed * n, low, high) <= ASIDE * n
    }
}

/// How far `p` is from the points `t` up and `s` along `u` (a unit vector), for `t` in
/// `low..=high` and `s` in `0..=far`.
fn off_path(p: [f64; 3], u: [f64; 3], far: f64, low: f64, high: f64) -> f64 {
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let off = |t: f64, s: f64| length([p[0] - s * u[0], p[1] - t - s * u[1], p[2] - s * u[2]]);
    // The closest point of the plane the two directions span, where it is one of those.
    let across = 1.0 - u[1] * u[1];
    if across > 1e-9 {
        let along = dot(p, u);
        let (t, s) = (
            (p[1] - u[1] * along) / across,
            (along - u[1] * p[1]) / across,
        );
        if (low..=high).contains(&t) && (0.0..=far).contains(&s) {
            return off(t, s);
        }
    }
    // Else one on their edge.
    let up = |s: f64| off((p[1] - s * u[1]).clamp(low, high), s);
    let along = |t: f64| off(t, dot([p[0], p[1] - t, p[2]], u).clamp(0.0, far));
    up(0.0).min(up(far)).min(along(low)).min(along(high))
}

/// The client's own view vector (`Entity.calculateViewVector`, as `TridentItem` takes it).
pub fn view(yaw: f32, pitch: f32) -> [f64; 3] {
    let (yaw, pitch) = (f64::from(yaw).to_radians(), f64::from(pitch).to_radians());
    [
        -yaw.sin() * pitch.cos(),
        -pitch.sin(),
        yaw.cos() * pitch.cos(),
    ]
}

/// A launch the replay is playing: the ticks from the release on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Launch {
    pub look: [f64; 3],
    pub strength: f64,
    pub lift: bool,
    /// Ticks judged so far.
    pub ticks: u8,
    /// How far the push's tick was off.
    pub pushed: f64,
}

impl Launch {
    /// A launch of a trident with spin `strength`, let go looking along `yaw` and `pitch`,
    /// standing on the ground (`lift`) or not.
    pub fn new(strength: f64, yaw: f32, pitch: f32, lift: bool) -> Self {
        Self {
            look: view(yaw, pitch),
            strength,
            lift,
            ticks: 0,
            pushed: 0.0,
        }
    }

    /// The velocity `TridentItem.releaseUsing` adds: the look, times the strength.
    pub fn push(&self) -> [f64; 3] {
        self.look.map(|v| v * self.strength)
    }

    /// Nothing is left of it to explain a tick.
    pub fn over(&self) -> bool {
        self.ticks >= SPIN
    }

    /// Whether the launch explains a client tick that ended `off` where the replay, pushed as the
    /// client was, did. Each call is one tick of the client's, the release's first. A tick it
    /// doesn't explain ends it.
    pub fn allows(&mut self, off: [f64; 3]) -> bool {
        if self.over() {
            return false;
        }
        let far = length(off);
        let tick = self.ticks;
        self.ticks += 1;
        let fits = match tick {
            // The lift, up to a ceiling, where it stood; nothing else.
            0 => {
                let lift = if self.lift { LIFT } else { 0.0 };
                let up = off[1].clamp(0.0, lift);
                self.pushed = far;
                length([off[0], off[1] - up, off[2]]) <= MARGIN
            }
            1 => far <= AFTER * self.pushed.max(LIFT * f64::from(u8::from(self.lift))) + REST,
            2 => far <= SETTLING,
            _ => far <= REST,
        };
        if !fits {
            self.ticks = SPIN;
        }
        fits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Level III let go looking up from the water, and from the ground in shallow water: the push
    /// is the replay's, so the client's ticks are off by nothing but the lift and what it leaves
    /// (MarlBerry, 2026-11-30 00:09:52: 2.985 from the ground, of which 1.2 the lift).
    #[test]
    fn the_live_launches_fit_their_level() {
        let launch = Launch::new(3.0, 20.0, -80.0, false);
        let push = launch.push();
        assert!((length(push) - 3.0).abs() < 1e-9 && push[1] > 2.9);
        let mut launch = launch;
        assert!(launch.allows([0.004, -0.002, 0.003]));
        for _ in 1..SPIN {
            assert!(!launch.over());
            assert!(launch.allows([0.006, 0.0, -0.017]));
        }
        assert!(launch.over());
        assert!(!launch.allows([0.0, 0.0, 0.0]), "the spin is over");
        let mut ground = Launch::new(3.0, 20.0, -80.0, true);
        assert!(ground.allows([0.01, 1.2, -0.02]));
        assert!(ground.allows([0.0, -0.54, 0.0]));
        assert!(ground.allows([0.0, 0.2, 0.0]));
        // Under a ceiling, part of the lift.
        assert!(Launch::new(3.0, 20.0, -80.0, true).allows([0.0, 0.4, 0.0]));
    }

    /// A launch stronger than the level's, one not along the look, a second push, and a flight
    /// kept up after the push are not the trident's: past the replay's push, they are off.
    #[test]
    fn what_a_launch_does_not_explain() {
        let up = |strength| Launch::new(strength, 0.0, -90.0, false);
        // Strength 3's push is the replay's; strength 1.5's tick with 3 blocks is 1.5 off.
        assert!(!up(1.5).allows([0.0, 1.5, 0.0]));
        assert!(!up(3.0).allows([0.0, 3.0, 0.0]));
        // Looking up, pushed across.
        assert!(!up(3.0).allows([2.8, -2.8, 0.0]));
        assert!(!up(3.0).allows([0.3, 0.0, 0.0]));
        // The lift is only from the ground, and only up.
        assert!(!up(3.0).allows([0.0, 1.2, 0.0]));
        assert!(Launch::new(3.0, 0.0, -90.0, true).allows([0.0, 1.2, 0.0]));
        assert!(!Launch::new(3.0, 0.0, -90.0, true).allows([0.0, -1.2, 0.0]));
        // The push again on the next tick, and on a later one.
        let mut launch = up(3.0);
        assert!(launch.allows([0.0, 0.0, 0.0]));
        assert!(!launch.allows([0.0, 3.0, 0.0]));
        assert!(launch.over());
        let mut launch = Launch::new(3.0, 0.0, -90.0, true);
        assert!(launch.allows([0.0, 1.2, 0.0]) && launch.allows([0.0, -0.6, 0.0]));
        assert!(launch.allows([0.0, 0.1, 0.0]) && launch.allows([0.0, 0.0, 0.0]));
        assert!(
            !launch.allows([0.0, 0.4, 0.0]),
            "0.4 more on a tick of the spin"
        );
        assert!(launch.over() && !launch.allows([0.0, 0.0, 0.0]));
    }

    #[test]
    fn a_charge_is_ten_client_ticks_and_the_hub_follows_the_path() {
        let charge = Charge {
            since: 40,
            strength: 3.0,
            off_hand: false,
            wet: true,
        };
        assert!(!charge.full(49, true) && charge.full(50, true) && charge.full(60, true));
        assert!(!charge.full(48, false) && charge.full(49, false));
        assert_eq!(stock_strength(1), 1.5);
        assert_eq!(stock_strength(3), 3.0);
        let told = Told {
            at: 100,
            strength: 3.0,
            lift: false,
            from: [10.0, 60.0, 10.0],
            look: Some(view(0.0, -90.0)),
        };
        // Six ticks of a launch heard at once went 13.4 blocks up on the bench.
        assert!(told.explains(105, [10.0, 73.4, 10.0]));
        assert!(
            !told.explains(105, [10.0, 86.0, 10.0]),
            "farther than six pushes"
        );
        assert!(!told.explains(99, [10.0, 60.1, 10.0]), "before the release");
        let unseen = Told { look: None, ..told };
        assert!(!unseen.explains(105, [10.0, 61.0, 10.0]), "before its move");
        // Across from the ground: the lift and the push, not a rise, nor another way across.
        let across = Told {
            lift: true,
            look: Some(view(0.0, 0.0)),
            ..told
        };
        assert!(across.explains(103, [10.0, 61.2, 19.0]));
        assert!(!across.explains(103, [10.0, 69.0, 10.0]));
        assert!(!across.explains(103, [16.0, 61.2, 16.0]));
        // Down and across: the drop gains on the rest in the air.
        let down = Told {
            look: Some(view(0.0, 45.0)),
            ..told
        };
        assert!(down.explains(103, [10.0, 52.4, 17.0]));
        assert!(told.over(120) && !told.over(119));
        // The spin's last tick, and the one after it: the path still has room, the spin doesn't.
        assert!(told.explains(119, [10.0, 100.0, 10.0]));
        assert!(!told.explains(120, [10.0, 100.0, 10.0]), "after the spin");
    }
}
