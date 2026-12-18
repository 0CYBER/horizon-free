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
}

/// Two-tier server-side combat reach check:
/// - **Fast-path (O(1)):** squared center distance check; clearly in-range hits return `None`
///   without AABB clamping.
/// - **Slow-path:** exact point-to-AABB distance from `attacker_eye` to the target hitbox
///   (inflated by vanilla's `0.1` pick radius + `base_margin` + ping-scaled margin).
///
/// Returns `None` silently if any coordinate or hitbox dimension is missing/non-finite.
pub fn check_reach(input: ReachInput, config: &crate::ReachConfig) -> Option<ReachFoul> {
    if !input.attacker_eye.iter().all(|v| v.is_finite())
        || !input.target_pos.iter().all(|v| v.is_finite())
        || !input.target_half_width.is_finite()
        || !input.target_height.is_finite()
        || input.target_half_width <= 0.0
        || input.target_height <= 0.0
    {
        return None;
    }

    let base_reach = if input.creative {
        config.creative_reach
    } else {
        config.survival_reach
    };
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
