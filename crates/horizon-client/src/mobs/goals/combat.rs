//! Melee combat and leap goals (`MeleeAttack`, `MeleeTiming`, `LeapAtTarget`).
use super::*;

/// MeleeAttackGoal (and ZombieAttackGoal's raised arms when `zombie`).
#[derive(Clone, Debug)]
pub struct MeleeAttack {
    pub speed: f64,
    pub follow_unseen: bool,
    pub zombie: bool,
    /// `PolarBear.PolarBearMeleeAttackGoal`: rears up before each strike.
    pub polar_bear: bool,
    path_target: [f64; 3],
    recalc: i32,
    pub until_attack: i32,
    last_check: i64,
    raise_arm: i32,
    /// Ticks between attacks (20 unless set).
    pub interval: i32,
    /// Ticks between attacks for a baby, when they differ.
    pub baby_interval: Option<i32>,
    /// The sound played after each strike (a fox's bite).
    pub bite: Option<&'static str>,
    /// A strike counter with a delay and a hit tick instead of a cooldown
    /// (`AnimationAttackGoal`); see [`MeleeTiming`].
    pub timing: Option<MeleeTiming>,
    /// `AnimationAttackGoal.counter`: 0 idle, else the tick of the swing.
    counter: i32,
    /// `AnimationAttackGoal.timeout`: ticks the target has been out of reach.
    timeout: i32,
}
/// A melee strike that lands at a tick of an attack animation, as a mod's
/// `AnimationAttackGoal(mob, speed, followUnseen, attackDelay, attackTick)`:
/// a target within `reach_sqr` starts a counter at 1, the counter runs
/// until it reaches `delay` and then goes back to 0, and the hit is dealt on
/// the tick the counter equals `hit_tick` (while the target is in reach). A
/// `hit_tick` of `delay` or more never hits, as in the original.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeleeTiming {
    /// `attackDelay`: ticks of one swing.
    pub delay: i32,
    /// `attackTick`: the tick of the swing that deals the hit.
    pub hit_tick: i32,
    /// Squared distance between the two positions that counts as in reach
    /// (`getMeleeAttackRangeSqr`).
    pub reach_sqr: f64,
}
/// The goal stops continuing after this many ticks out of reach.
const TIMED_MELEE_GIVE_UP: i32 = 60;
impl MeleeTiming {
    /// One tick of `AnimationAttackGoal`'s counter. `near` is whether the
    /// target is within reach. Returns whether the hit lands this tick.
    pub fn step(&self, counter: &mut i32, timeout: &mut i32, near: bool) -> bool {
        let mut hit = false;
        if near {
            if *counter == 0 {
                *counter += 1;
            }
            hit = *counter == self.hit_tick && self.hit_tick < self.delay;
            *timeout = 0;
        } else {
            *timeout += 1;
        }
        if *counter != 0 {
            *counter += 1;
        }
        if *counter >= self.delay {
            *counter = 0;
        }
        hit
    }
}
impl MeleeAttack {
    pub fn new(speed: f64, follow_unseen: bool) -> Self {
        Self {
            speed,
            follow_unseen,
            zombie: false,
            polar_bear: false,
            path_target: [0.0; 3],
            recalc: 0,
            until_attack: 0,
            last_check: 0,
            raise_arm: 0,
            interval: 20,
            baby_interval: None,
            bite: None,
            timing: None,
            counter: 0,
            timeout: 0,
        }
    }
    /// `AnimationAttackGoal`: the hit comes at `timing.hit_tick` of a swing
    /// that lasts `timing.delay` ticks, not from a cooldown.
    pub fn timed(mut self, timing: MeleeTiming) -> Self {
        self.timing = Some(timing);
        self
    }
    pub fn zombie(mut self) -> Self {
        self.zombie = true;
        self
    }
    pub fn polar_bear(mut self) -> Self {
        self.polar_bear = true;
        self
    }
    pub fn interval(mut self, ticks: i32) -> Self {
        self.interval = ticks;
        self
    }
    /// `MeleeAttack.create(adult)` for adults, `create(baby)` for babies.
    pub fn intervals(mut self, adult: i32, baby: i32) -> Self {
        self.interval = adult;
        self.baby_interval = Some(baby);
        self
    }
    /// `FoxMeleeAttackGoal.checkAndPerformAttack`: the bite after each strike.
    pub fn bite(mut self, sound: &'static str) -> Self {
        self.bite = Some(sound);
        self
    }
}
impl Goal for MeleeAttack {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn zombie_attack_interval(&self) -> Option<i32> {
        self.zombie.then_some(self.interval)
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if cx.w.game_time - self.last_check < 20 {
            return false;
        }
        self.last_check = cx.w.game_time;
        let Some(t) = m.target_info(cx.w) else {
            return false;
        };
        if !t.alive {
            return false;
        }
        let path = m.create_path_to_entity(cx.w, [t.position.x, t.position.y, t.position.z], 0);
        let ok = path.is_some() || m.within_melee_range(cx.w, &t);
        m.ai.pending_path = path;
        ok
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(t) = m.target_info(cx.w) else {
            return false;
        };
        if !t.alive {
            return false;
        }
        if self.timing.is_some() && self.timeout >= TIMED_MELEE_GIVE_UP {
            return false;
        }
        if !self.follow_unseen {
            return !m.ai.nav.is_done();
        }
        // `MeleeAttackGoal.canContinueToUse`'s follow branch re-checks
        // `isWithinHome(target.blockPosition())` and refuses a spectator or
        // creative player.
        m.within_home_at(t.position)
            && !(t.is_player
                && (t.creative
                    || !t.can_be_seen_as_enemy
                    || cx
                        .w
                        .selected_player()
                        .is_some_and(|p| p.spectator || p.hidden)))
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, self.speed);
        m.ai.aggressive = true;
        self.recalc = 0;
        self.until_attack = 0;
        self.raise_arm = 0;
        self.timeout = 0;
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(t) = m.target_info(cx.w)
            && t.is_player
            && (t.creative || !t.can_be_seen_as_enemy)
        {
            m.set_ai_target(cx.w, None);
        }
        m.ai.aggressive = false;
        m.nav_stop();
        if self.polar_bear {
            super::super::polar_bear::set_standing(m, false);
        }
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(who) = m.ai.target else { return };
        let Some(t) = cx.w.target_info(who) else {
            return;
        };
        m.look_at_speed([t.position.x, t.eye_y, t.position.z], 30.0, 30.0);
        self.recalc = (self.recalc - 1).max(0);
        let moved = (t.position.x - self.path_target[0]).powi(2)
            + (t.position.y - self.path_target[1]).powi(2)
            + (t.position.z - self.path_target[2]).powi(2)
            >= 1.0;
        if (self.follow_unseen || m.sees(cx.w, who))
            && self.recalc <= 0
            && (self.path_target == [0.0; 3] || moved || m.random.next_float() < 0.05)
        {
            self.path_target = [t.position.x, t.position.y, t.position.z];
            self.recalc = 4 + m.random.next_int_bound(7).unwrap_or(0);
            let d = m.distance_sqr(t.position);
            if d > 1024.0 {
                self.recalc += 10;
            } else if d > 256.0 {
                self.recalc += 5;
            }
            if !m.nav_move_to_entity(cx.w, self.path_target, 0, self.speed) {
                self.recalc += 15;
            }
            self.recalc = adjusted(true, self.recalc);
        }
        self.until_attack = (self.until_attack - 1).max(0);
        if let Some(timing) = self.timing {
            let near = m.distance_sqr(t.position) < timing.reach_sqr;
            if timing.step(&mut self.counter, &mut self.timeout, near) {
                super::super::ai::do_hurt_target(m, who, cx);
            }
        } else if self.polar_bear {
            let cooldown = adjusted(true, self.interval);
            super::super::polar_bear::check_and_perform_attack(
                &mut self.until_attack,
                cooldown,
                m,
                who,
                &t,
                cx,
            );
        } else if self.until_attack <= 0 && m.within_melee_range(cx.w, &t) && m.sees(cx.w, who) {
            let interval = self.baby_interval.filter(|_| m.is_baby());
            self.until_attack = adjusted(true, interval.unwrap_or(self.interval));
            if let Some(sound) = self.bite {
                // `Fox.FoxMeleeAttackGoal`: hurts and plays `FOX_BITE` without swinging.
                super::super::ai::do_hurt_target(m, who, cx);
                m.sound(sound, cx.events);
            } else {
                m.swing_for_attack(false);
                super::super::ai::do_hurt_target(m, who, cx);
            }
        }
        if self.zombie {
            self.raise_arm += 1;
            // `ZombieAttackGoal.tick`: half of the goal's own attack interval,
            // 15 for a frostbite (`RangedZombieMeleeAttackGoal(..., 30, ...)`).
            let interval = self
                .baby_interval
                .filter(|_| m.is_baby())
                .unwrap_or(self.interval);
            m.ai.aggressive =
                self.raise_arm >= 5 && self.until_attack < adjusted(true, interval) / 2;
        }
    }
}
/// LeapAtTargetGoal.
#[derive(Clone, Debug)]
pub struct LeapAtTarget {
    pub yd: f32,
    target: [f64; 3],
}
impl LeapAtTarget {
    pub fn new(yd: f32) -> Self {
        Self {
            yd,
            target: [0.0; 3],
        }
    }
}
impl Goal for LeapAtTarget {
    goal_clone!();
    fn flags(&self) -> u8 {
        JUMP | MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(t) = m.target_info(cx.w) else {
            return false;
        };
        let d = m.distance_sqr(t.position);
        if !(4.0..=16.0).contains(&d) || !m.on_ground {
            return false;
        }
        self.target = [t.position.x, t.position.y, t.position.z];
        m.random.next_int_bound(reduced(5)).unwrap_or(1) == 0
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.on_ground
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        let mut d = [
            self.target[0] - m.position.x,
            0.0,
            self.target[2] - m.position.z,
        ];
        let len_sq = d[0] * d[0] + d[2] * d[2];
        if len_sq > 1.0e-7 {
            let l = len_sq.sqrt();
            d = [
                d[0] / l * 0.4 + m.velocity.x * 0.2,
                0.0,
                d[2] / l * 0.4 + m.velocity.z * 0.2,
            ];
        }
        m.velocity = Vec3::new(d[0], f64::from(self.yd), d[2]);
    }
}
