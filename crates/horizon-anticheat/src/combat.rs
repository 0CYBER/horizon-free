//! Combat: attacks vanilla's client can't send (docs/anticheat.md).
//!
//! Vanilla's client sends ServerboundAttackPacket from one place only, `Minecraft.startAttack`, run from
//! `handleKeybinds` once per client tick. It attacks the entity of the tick's `hitResult`, which
//! `Minecraft.tick` picks once before the keys are handled, so every attack of one client tick is on the
//! same entity. And each attack swings the arm (ServerboundPunchPacket) in the same call, so a client
//! tick never has more attacks than swings: a tick that does comes from a kill aura hiding its swing.
//! The swing is counted before or after the attack, as older clients behind a version proxy swing
//! first; a swing without an attack (a miss, a block) is fine. An attack whose swing is still missing
//! when the next attack comes is counted then, not when the tick ends: a client that never ends its
//! ticks (ServerboundClientTickEndPacket withheld) was never counted at all.

/// What breaks vanilla's way of attacking.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Foul {
    /// A client tick with more attacks than swings: how many more.
    NoSwing(u32),
    /// A second entity attacked in the same client tick: the first one and this one.
    TwoTargets(i32, i32),
}

/// The attacks of the client tick being heard.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Attacks {
    /// The entity this tick attacked first.
    target: Option<i32>,
    attacks: u32,
    swings: u32,
    /// Attacks without a swing already counted, before the tick's end.
    counted: u32,
    /// Pending unswung attacks carried across a packet-coalescing boundary.
    pending_unswung: u32,
    grace_ticks_left: u8,
}

impl Attacks {
    /// ServerboundAttackPacket on entity `target`.
    pub fn attack(&mut self, target: i32) -> Option<Foul> {
        self.attacks = self.attacks.saturating_add(1);
        let first = *self.target.get_or_insert(target);
        if first != target {
            return Some(Foul::TwoTargets(first, target));
        }
        // This attack's swing may still come; the swings of the ones before it had to.
        let unswung = self
            .attacks
            .saturating_sub(self.swings.saturating_add(1))
            .saturating_sub(self.counted);
        self.counted = self.counted.saturating_add(unswung);
        (unswung > 0).then_some(Foul::NoSwing(unswung))
    }

    /// ServerboundPunchPacket: the arm swung.
    pub fn swing(&mut self) {
        self.swings = self.swings.saturating_add(1);
    }

    /// ServerboundClientTickEndPacket: the tick's attacks are counted immediately (no grace).
    pub fn tick_end(&mut self) -> Option<Foul> {
        self.tick_end_with_grace(0)
    }

    /// ServerboundClientTickEndPacket with `grace_ticks` of swing-packet boundary tolerance so a
    /// swing arriving in the next client tick does not false-flag under jitter/coalescing.
    pub fn tick_end_with_grace(&mut self, grace_ticks: u8) -> Option<Foul> {
        let total_attacks = self.attacks.saturating_add(self.pending_unswung);
        let unswung = total_attacks
            .saturating_sub(self.swings)
            .saturating_sub(self.counted);
        self.target = None;
        self.attacks = 0;
        self.swings = 0;
        self.counted = 0;
        if unswung == 0 {
            self.pending_unswung = 0;
            self.grace_ticks_left = 0;
            return None;
        }
        if self.pending_unswung == 0 && grace_ticks > 0 {
            self.pending_unswung = unswung;
            self.grace_ticks_left = grace_ticks;
            return None;
        }
        if self.grace_ticks_left > 1 {
            self.pending_unswung = unswung;
            self.grace_ticks_left -= 1;
            return None;
        }
        self.pending_unswung = 0;
        self.grace_ticks_left = 0;
        Some(Foul::NoSwing(unswung))
    }
}

/// Parameters for server-side reach validation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReachInput {
    pub attacker_eye: [f64; 3],
    pub target_pos: [f64; 3],
    pub target_half_width: f64,
    pub target_height: f64,
    pub creative: bool,
    pub ping_ms: u16,
}

/// Result when a combat hit exceeds the allowed latency-compensated reach.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReachFoul {
    pub observed: f64,
    pub allowed: f64,
    /// The target's pose `observed` was measured to: with lag compensation a past one, which the
    /// aim has to be judged against too.
    pub target_pos: [f64; 3],
    pub target_half_width: f64,
    pub target_height: f64,
}

impl ReachFoul {
    /// [`check_hitbox_ray`] against the pose the distance was measured to.
    pub fn hitbox_ray(
        &self,
        attacker_eye: [f64; 3],
        yaw_deg: f32,
        pitch_deg: f32,
        max_miss_blocks: f64,
    ) -> Option<HitboxFoul> {
        check_hitbox_ray(
            attacker_eye,
            yaw_deg,
            pitch_deg,
            self.target_pos,
            self.target_half_width,
            self.target_height,
            max_miss_blocks,
        )
    }
}

/// Result when attacker's look ray misses the target's expanded hitbox.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HitboxFoul {
    pub ray_miss_blocks: f64,
}

/// One historical target pose sample for lag-compensated reach/hitbox checks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TargetPosSample {
    pub tick: u64,
    pub pos: [f64; 3],
    pub half_width: f64,
    pub height: f64,
}

const TARGET_HISTORY_CAP: usize = 20;

/// Zero-allocation 1-second ring buffer of target positions for lag-compensated reach.
#[derive(Clone, Copy, Debug)]
pub struct TargetHistory {
    samples: [TargetPosSample; TARGET_HISTORY_CAP],
    head: usize,
    len: usize,
}

impl Default for TargetHistory {
    fn default() -> Self {
        Self {
            samples: [TargetPosSample::default(); TARGET_HISTORY_CAP],
            head: 0,
            len: 0,
        }
    }
}

impl TargetHistory {
    pub fn push(&mut self, sample: TargetPosSample) {
        if self.len < TARGET_HISTORY_CAP {
            let idx = (self.head + self.len) % TARGET_HISTORY_CAP;
            self.samples[idx] = sample;
            self.len += 1;
        } else {
            self.samples[self.head] = sample;
            self.head = (self.head + 1) % TARGET_HISTORY_CAP;
        }
    }

    /// Reach against where the attacker saw the target, one ping ago: the nearest of its poses in
    /// the ticks `[now_tick - ping_ticks - 1 ..= now_tick - ping_ticks + 1]`, of equally near ones
    /// the one closest to `now_tick - ping_ticks`.
    ///
    /// A target that stands still sends almost no moves, so that window can be empty: it was where
    /// its newest pose before the window has it. Something else may have moved it since then (a
    /// vehicle, the server), so its pose `now` counts too, and the nearer of the two is taken.
    pub fn check_reach_lag_comp(
        &self,
        attacker_eye: [f64; 3],
        now: TargetPosSample,
        ping_ms: u16,
        creative: bool,
        attribute_reach: Option<f64>,
        config: &crate::ReachConfig,
    ) -> Option<ReachFoul> {
        let seen_tick = now.tick.saturating_sub(u64::from(ping_ms) / 50);
        let window = seen_tick.saturating_sub(1)..=seen_tick.saturating_add(1);
        let samples = || (0..self.len).map(|k| self.samples[(self.head + k) % TARGET_HISTORY_CAP]);
        let (before, now) = if samples().any(|s| window.contains(&s.tick)) {
            (None, None)
        } else {
            let before = samples().rfind(|s| s.tick < *window.start());
            (before, Some(now))
        };
        let seen = samples().filter(|s| window.contains(&s.tick));
        let mut nearest: Option<(ReachFoul, u64)> = None;
        for s in seen.chain(before).chain(now) {
            // In reach of any of them: a fair hit.
            let foul = check_reach_with_attr(
                ReachInput {
                    attacker_eye,
                    target_pos: s.pos,
                    target_half_width: s.half_width,
                    target_height: s.height,
                    creative,
                    ping_ms,
                },
                attribute_reach,
                config,
            )?;
            let off = s.tick.abs_diff(seen_tick);
            if nearest.is_none_or(|(n, n_off)| {
                foul.observed < n.observed || (foul.observed == n.observed && off < n_off)
            }) {
                nearest = Some((foul, off));
            }
        }
        nearest.map(|(foul, _)| foul)
    }
}

/// Minimum distance from a ray `(origin, unit_dir)` (`t >= 0`) to an AABB `[min, max]`.
fn ray_aabb_distance(origin: [f64; 3], dir: [f64; 3], min: [f64; 3], max: [f64; 3]) -> f64 {
    // First check slab intersection for t >= 0.
    let mut t_min = 0.0_f64;
    let mut t_max = f64::INFINITY;
    for a in 0..3 {
        if dir[a].abs() < 1e-12 {
            if origin[a] < min[a] || origin[a] > max[a] {
                t_max = -1.0;
                break;
            }
        } else {
            let inv = 1.0 / dir[a];
            let mut t1 = (min[a] - origin[a]) * inv;
            let mut t2 = (max[a] - origin[a]) * inv;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            t_min = t_min.max(t1);
            t_max = t_max.min(t2);
            if t_min > t_max {
                break;
            }
        }
    }
    if t_min <= t_max && t_max >= 0.0 {
        return 0.0;
    }

    // Otherwise minimize the piecewise-quadratic squared distance across all ray intervals
    // delimited by the 6 axis slab crossings (plus t = 0).
    let eval_t = |t: f64| -> f64 {
        let t = t.max(0.0);
        let mut sq = 0.0;
        for a in 0..3 {
            let p = origin[a] + dir[a] * t;
            let d = if p < min[a] {
                min[a] - p
            } else if p > max[a] {
                p - max[a]
            } else {
                0.0
            };
            sq += d * d;
        }
        sq
    };
    let mut knots = [0.0_f64; 7];
    let mut n_knots = 1usize;
    for a in 0..3 {
        if dir[a].abs() >= 1e-12 {
            let ta = (min[a] - origin[a]) / dir[a];
            let tb = (max[a] - origin[a]) / dir[a];
            if ta > 0.0 && ta.is_finite() {
                knots[n_knots] = ta;
                n_knots += 1;
            }
            if tb > 0.0 && tb.is_finite() {
                knots[n_knots] = tb;
                n_knots += 1;
            }
        }
    }
    knots[..n_knots].sort_by(|a, b| a.total_cmp(b));
    let mut best_sq = eval_t(0.0);
    for idx in 0..n_knots {
        let t_lo = knots[idx];
        best_sq = best_sq.min(eval_t(t_lo));
        let t_hi = if idx + 1 < n_knots {
            knots[idx + 1]
        } else {
            f64::INFINITY
        };
        let t_mid = if t_hi.is_finite() {
            0.5 * (t_lo + t_hi)
        } else {
            t_lo + 1.0
        };
        if (t_hi - t_lo) <= 1e-12 {
            continue;
        }
        // On (t_lo, t_hi) the active clamped axes are constant, so d^2(t) = a*t^2 + 2*b*t + c.
        let mut qa = 0.0;
        let mut qb = 0.0;
        for a in 0..3 {
            let p_mid = origin[a] + dir[a] * t_mid;
            let bound = if p_mid < min[a] {
                Some(min[a])
            } else if p_mid > max[a] {
                Some(max[a])
            } else {
                None
            };
            if let Some(b_val) = bound {
                qa += dir[a] * dir[a];
                qb += (origin[a] - b_val) * dir[a];
            }
        }
        if qa > 1e-12 {
            let t_star = (-qb / qa).clamp(t_lo, t_hi);
            if t_star.is_finite() {
                best_sq = best_sq.min(eval_t(t_star));
            }
        }
    }
    best_sq.sqrt()
}

/// Checks whether a ray from `attacker_eye` along `(yaw_deg, pitch_deg)` misses the target's
/// expanded AABB by more than `max_miss_blocks` (independent `HitboxAngle` signal).
pub fn check_hitbox_ray(
    attacker_eye: [f64; 3],
    yaw_deg: f32,
    pitch_deg: f32,
    target_pos: [f64; 3],
    target_half_width: f64,
    target_height: f64,
    max_miss_blocks: f64,
) -> Option<HitboxFoul> {
    if !yaw_deg.is_finite() || !pitch_deg.is_finite() {
        return None;
    }
    let yaw = f64::from(yaw_deg).to_radians();
    let pitch = f64::from(pitch_deg).to_radians();
    let dir = [
        -yaw.sin() * pitch.cos(),
        -pitch.sin(),
        yaw.cos() * pitch.cos(),
    ];
    let hw = target_half_width + 0.15;
    let min = [target_pos[0] - hw, target_pos[1] - 0.15, target_pos[2] - hw];
    let max = [
        target_pos[0] + hw,
        target_pos[1] + target_height + 0.15,
        target_pos[2] + hw,
    ];
    let miss = ray_aabb_distance(attacker_eye, dir, min, max);
    (miss > max_miss_blocks).then_some(HitboxFoul {
        ray_miss_blocks: miss,
    })
}

/// Two-tier server-side combat reach check:
/// - **Fast-path (O(1)):** squared center distance check; clearly in-range hits return `None`
///   without AABB clamping.
/// - **Slow-path:** exact point-to-AABB distance from `attacker_eye` to the target hitbox
///   (inflated by vanilla's `0.1` pick radius + `base_margin` + ping-scaled margin).
///
/// Returns `None` silently if any coordinate or hitbox dimension is missing/non-finite.
pub fn check_reach(input: ReachInput, config: &crate::ReachConfig) -> Option<ReachFoul> {
    check_reach_with_attr(input, None, config)
}

pub fn check_reach_with_attr(
    input: ReachInput,
    attribute_reach: Option<f64>,
    config: &crate::ReachConfig,
) -> Option<ReachFoul> {
    if !input.attacker_eye.iter().all(|v| v.is_finite())
        || !input.target_pos.iter().all(|v| v.is_finite())
        || !input.target_half_width.is_finite()
        || !input.target_height.is_finite()
        || input.target_half_width <= 0.0
        || input.target_height <= 0.0
    {
        return None;
    }

    let default_reach = if input.creative {
        config.creative_reach
    } else {
        config.survival_reach
    };
    let base_reach = attribute_reach
        .filter(|r| r.is_finite() && *r > 0.0)
        .map_or(default_reach, |r| r.max(default_reach));
    let lat_margin = ((f64::from(input.ping_ms) / 100.0) * config.latency_margin_per_100ms)
        .clamp(0.0, config.max_latency_margin);
    let allowed = base_reach + config.base_margin + lat_margin;

    // Fast-path: squared distance to target center. If clearly within base_reach, skip AABB math.
    let cx = input.target_pos[0];
    let cy = input.target_pos[1] + input.target_height * 0.5;
    let cz = input.target_pos[2];
    let dx_c = input.attacker_eye[0] - cx;
    let dy_c = input.attacker_eye[1] - cy;
    let dz_c = input.attacker_eye[2] - cz;
    let fast_threshold = (base_reach - 0.5).max(0.5);
    if dx_c * dx_c + dy_c * dy_c + dz_c * dz_c <= fast_threshold * fast_threshold {
        return None;
    }

    // Slow-path: exact distance from attacker_eye to target AABB (+ 0.1 vanilla pick inflation).
    let hw = input.target_half_width + 0.1;
    let min_x = input.target_pos[0] - hw;
    let max_x = input.target_pos[0] + hw;
    let min_y = input.target_pos[1] - 0.1;
    let max_y = input.target_pos[1] + input.target_height + 0.1;
    let min_z = input.target_pos[2] - hw;
    let max_z = input.target_pos[2] + hw;

    let clamp_dist = |p: f64, lo: f64, hi: f64| -> f64 {
        if p < lo {
            lo - p
        } else if p > hi {
            p - hi
        } else {
            0.0
        }
    };
    let dx = clamp_dist(input.attacker_eye[0], min_x, max_x);
    let dy = clamp_dist(input.attacker_eye[1], min_y, max_y);
    let dz = clamp_dist(input.attacker_eye[2], min_z, max_z);
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();

    (dist > allowed).then_some(ReachFoul {
        observed: dist,
        allowed,
        target_pos: input.target_pos,
        target_half_width: input.target_half_width,
        target_height: input.target_height,
    })
}

/// The way up and down since the ground last held the player, for `criticals`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Hop {
    at: Option<HopAt>,
}

#[derive(Clone, Copy, Debug)]
struct HopAt {
    /// Where the ground was, and the client tick it was first claimed on.
    ground: f64,
    since: u64,
    /// How far above it the player rose, and where they are.
    rise: f64,
    y: f64,
    in_air: bool,
}

impl Hop {
    /// A move to height `y` (none: only turned), claiming the ground or not, in client tick `tick`.
    pub fn moved(&mut self, y: Option<f64>, on_ground: bool, tick: u64) {
        let Some(y) = y.or(self.at.map(|at| at.y)) else {
            return;
        };
        if on_ground {
            let since = (self.at)
                .filter(|at| !at.in_air)
                .map_or(tick, |at| at.since);
            self.at = Some(HopAt {
                ground: y,
                since,
                rise: 0.0,
                y,
                in_air: false,
            });
        } else if let Some(at) = &mut self.at {
            // Off the ground the tick after it was met: thrown up by it (slime, a bed).
            if !at.in_air && tick.saturating_sub(at.since) < 2 {
                self.at = None;
                return;
            }
            (at.in_air, at.y) = (true, y);
            at.rise = at.rise.max(y - at.ground);
        }
    }

    /// The player was moved by something else than their legs: nothing is known until they land.
    pub fn forget(&mut self) {
        self.at = None;
    }

    /// How far the player rose, when they fell again from less than `max_hop` and are not below
    /// the ground they left: the hop a client makes up to have its hit called critical. Vanilla's
    /// jump rises 0.42 in its first tick, and a player who walks off an edge doesn't rise.
    pub fn faked(&self, max_hop: f64) -> Option<f64> {
        let at = self.at.filter(|at| at.in_air)?;
        let fell = at.y < at.ground + at.rise;
        (at.rise > 0.0 && at.rise < max_hop && fell && at.y >= at.ground).then_some(at.rise)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A target out of reach walks sideways while the attack is on its way: the aim was on it
    /// where the attacker saw it, and is off it where it is now.
    #[test]
    fn the_aim_is_judged_where_the_reach_was_measured() {
        let (eye, half_width, height) = ([0.0, 1.62, 0.0], 0.3, 1.8);
        let mut history = TargetHistory::default();
        for tick in 0..=10 {
            history.push(TargetPosSample {
                tick,
                pos: [(tick as f64 - 6.0) * 0.28, 0.0, 6.0],
                half_width,
                height,
            });
        }
        let now = TargetPosSample {
            tick: 10,
            pos: [4.0 * 0.28, 0.0, 6.0],
            half_width,
            height,
        };
        let config = crate::ReachConfig::default();
        // 200 ms ago, tick 6, it stood straight ahead (yaw 0 looks along +Z).
        let foul = history
            .check_reach_lag_comp(eye, now, 200, false, None, &config)
            .expect("6 blocks away is out of reach");
        assert_eq!(foul.target_pos, [0.0, 0.0, 6.0]);
        assert_eq!(foul.hitbox_ray(eye, 0.0, 0.0, 0.45), None);
        assert!(check_hitbox_ray(eye, 0.0, 0.0, now.pos, half_width, height, 0.45).is_some());
        // An aim off the pose it was measured to still counts as a miss.
        assert!(foul.hitbox_ray(eye, 45.0, 0.0, 0.45).is_some());
    }

    /// A target that stood still sent nothing for the ticks the attacker saw, then sprinted off.
    #[test]
    fn a_target_that_stood_still_is_judged_where_it_stood() {
        let pose = |tick, z| TargetPosSample {
            tick,
            pos: [0.0, 0.0, z],
            half_width: 0.3,
            height: 1.8,
        };
        let (eye, config) = ([0.0, 1.62, 0.0], crate::ReachConfig::default());
        // Still at full reach (3 blocks to its box) since tick 5; away from tick 92 on, 2.2 blocks
        // by tick 100. With 500 ms of ping the attacker saw tick 90.
        let run = |stood: f64| {
            let mut history = TargetHistory::default();
            history.push(pose(5, stood));
            for tick in 92..=100 {
                history.push(pose(tick, stood + (tick - 92) as f64 * 0.28));
            }
            let now = pose(100, stood + 8.0 * 0.28);
            history.check_reach_lag_comp(eye, now, 500, false, None, &config)
        };
        assert_eq!(run(3.4), None);
        // Out of reach where it stood too: the distance is the one to there.
        let foul = run(6.0).expect("out of reach");
        assert_eq!(foul.target_pos, [0.0, 0.0, 6.0]);
        // Carried here by a boat since its last own move: where it is now counts.
        let mut carried = TargetHistory::default();
        carried.push(pose(5, 60.0));
        let near = carried.check_reach_lag_comp(eye, pose(100, 3.0), 100, false, None, &config);
        assert_eq!(near, None);
        // Nothing known of the past.
        let unknown = TargetHistory::default();
        let far = unknown.check_reach_lag_comp(eye, pose(100, 6.0), 100, false, None, &config);
        assert!(far.is_some());
    }

    #[test]
    fn a_vanilla_tick_is_clean() {
        let mut a = Attacks::default();
        // Two clicks in one tick on the same entity, each swung for.
        for _ in 0..2 {
            assert_eq!(a.attack(7), None);
            a.swing();
        }
        assert_eq!(a.tick_end(), None);
        // The next tick may attack another entity, swinging first (an older client).
        a.swing();
        assert_eq!(a.attack(8), None);
        assert_eq!(a.tick_end(), None);
        // A swing on its own (a miss, a block) is fine.
        a.swing();
        assert_eq!(a.tick_end(), None);
    }

    #[test]
    fn an_attack_not_swung_for_is_caught() {
        let mut a = Attacks::default();
        a.attack(7);
        assert_eq!(a.tick_end(), Some(Foul::NoSwing(1)));
        // A swing in the tick before doesn't count for this one.
        a.swing();
        a.tick_end();
        // The first attack's swing is missing when the second comes: counted then, once.
        assert_eq!(a.attack(7), None);
        assert_eq!(a.attack(7), Some(Foul::NoSwing(1)));
        a.swing();
        assert_eq!(a.tick_end(), None);
    }

    #[test]
    fn attacks_not_swung_for_are_caught_in_a_tick_that_never_ends() {
        let mut a = Attacks::default();
        assert_eq!(a.attack(7), None);
        for _ in 0..50 {
            assert_eq!(a.attack(7), Some(Foul::NoSwing(1)));
        }
        // Swung for, in either order, any number of attacks in a tick are fine.
        let mut a = Attacks::default();
        for _ in 0..50 {
            assert_eq!(a.attack(7), None);
            a.swing();
        }
        for _ in 0..50 {
            a.swing();
            assert_eq!(a.attack(7), None);
        }
        assert_eq!(a.tick_end(), None);
    }

    #[test]
    fn two_entities_in_one_tick_are_caught() {
        let mut a = Attacks::default();
        a.attack(7);
        a.swing();
        assert_eq!(a.attack(8), Some(Foul::TwoTargets(7, 8)));
        a.swing();
        // Still against the tick's first target.
        assert_eq!(a.attack(9), Some(Foul::TwoTargets(7, 9)));
        a.swing();
        assert_eq!(a.tick_end(), None);
    }

    #[test]
    fn hitbox_ray_intersects_tall_box_even_away_from_center() {
        // Ray from [0,0,0] at yaw=-90 (+X), pitch=-45 (+Y) crosses box at [4, 4.2, 0] height=4.
        assert_eq!(
            check_hitbox_ray(
                [0.0, 0.0, 0.0],
                -90.0,
                -45.0,
                [4.0, 4.2, 0.0],
                0.3,
                4.0,
                0.45
            ),
            None
        );
    }

    #[test]
    fn only_a_hop_too_low_for_a_jump_is_a_faked_critical() {
        // On the ground for two ticks before the moves.
        let faked = |moves: &[(f64, bool)]| {
            let mut hop = Hop::default();
            hop.moved(Some(moves[0].0), moves[0].1, 1);
            for (tick, &(y, on_ground)) in moves.iter().enumerate() {
                hop.moved(Some(y), on_ground, tick as u64 + 2);
            }
            hop.faked(0.2)
        };
        let ground = (64.0, true);
        assert_eq!(
            faked(&[ground, (64.0625, false), (64.0, false)]),
            Some(0.0625)
        );
        assert!(
            faked(&[
                ground,
                (64.11, false),
                (64.1100013579, false),
                (64.0000013579, false)
            ])
            .is_some()
        );
        // A jump, on its way down, and the tick it lands in.
        let jump = [
            64.42, 64.75, 65.0, 65.17, 65.25, 65.25, 65.18, 65.02, 64.8, 64.4, 64.02,
        ];
        let mut moves = vec![ground];
        for y in jump {
            moves.push((y, false));
            assert_eq!(faked(&moves), None, "{y}");
        }
        moves.push(ground);
        assert_eq!(faked(&moves), None);
        // Under a ceiling two blocks up, off an edge, and with the ground never seen.
        assert_eq!(faked(&[ground, (64.2, false), (64.12, false)]), None);
        assert_eq!(faked(&[ground, (63.92, false), (63.76, false)]), None);
        assert_eq!(faked(&[(64.0625, false), (64.0, false)]), None);
        // The last bounces on slime: up again the tick after each landing.
        let mut hop = Hop::default();
        let bounce = [(64.3, false), (64.0, true), (64.09, false), (64.02, false)];
        for (tick, (y, on_ground)) in bounce.into_iter().enumerate() {
            hop.moved(Some(y), on_ground, tick as u64);
        }
        assert_eq!(hop.faked(0.2), None);
    }
}
