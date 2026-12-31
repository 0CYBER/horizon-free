//! Piglins, piglin brutes, hoglins and zoglins: gold-wearing players are
//! left alone, gold is admired and bartered, piglins and hoglins zombify
//! outside the Nether, hoglins headbutt their targets into the air.
use super::{
    Mob, MobEvent, MobWorld, PlayerKey, Seen, Species, Who,
    anim::{Poses, State},
    brain::{Ttl, living_near, melee_attack_by_age},
    goals::{
        Cx, Goal, HurtByTarget, LOOK, LookAtPlayer, MOVE, NearestTarget, Prey, RandomLookAround,
        Stroll, TARGET, TargetState, goal_clone, reduced, target_continue,
    },
};
use horizon_core::geometry::{Vec3, trig::Mth};
use horizon_core::random::{LegacyRandom, LevelRandom, RandomSource};
use std::f32::consts::PI;

mod anim;
mod arm_pose;
mod behavior;
mod combat;
mod conversion;
mod goals;
mod sensors;

pub use anim::{
    PiglinPose, client_event, client_tick, ears, extract_admiration, hoglin_anim, piglin_anim,
    piglin_pose, piglin_pose_holding, read_brain, write_brain,
};
pub use arm_pose::piglin_arm_pose;
use behavior::{
    attackable, baby_sometimes_ride_baby_hoglin, block_of, copy_to_avoid, dismount,
    dismount_or_skip_mounting, mount, near_zombified, recipient_attackable, wants_to_stop_fleeing,
};
pub use behavior::{
    avoid_target, before_goals, broadcast_retreat, dont_hunt_for_a_while, forget_breed_target,
    hoglins_outnumber_piglins, piglins_outnumber_hoglins, receive_attack_target, receive_retreat,
    retreat_from_nearest, set_avoid_target, set_avoid_target_and_dont_hunt, stop_admiring,
};
#[cfg(test)]
use behavior::{hoglin_hurt, piglin_hurt};
use combat::{
    AngryTarget, BackUpIfTooClose, FightMelee, InFight, NemesisTarget, NotRetreating, NotRiding,
    WalkAway, brute_angry_branch, brute_is_nearest_valid_attack_target, brute_nemesis_gate,
    brute_player_gate, hostile_to_player, piglin_angry_branch, piglin_gold_less_player,
    piglin_is_nearest_valid_attack_target, species_of,
};
#[cfg(test)]
use combat::{angry_mob_valid, angry_player_valid, piglin_nemesis_gate};
pub(super) use conversion::brute_step;
pub use conversion::{
    celebrate, client_converting, finish_conversion_drops, hoglin_hurt_target, is_pacified,
    refuses_love,
};
use conversion::{
    check_target, find_hoglin_repellent, find_piglin_repellent, hoglin_repellent,
    hoglin_seeks_player, tick_conversion,
};
#[cfg(test)]
use goals::{
    ADULT_FOLLOW_SPEED, BruteStrollHome, BruteVisit, WalkToLookTarget, in_adult_follow_range,
};
pub use goals::{register_brute, register_hoglin, register_piglin, register_zoglin};
pub(super) use sensors::dab_bartering;
pub(crate) use sensors::delay_sensors;
pub use sensors::{activity, brain_step, hoglin_ambient, piglin_ambient, zoglin_step};
use sensors::{
    converting, holds_loved, maybe_play_brute_sound, tick_anger, tick_sensors, update_activity,
    visible,
};
#[cfg(test)]
use sensors::{hoglin_sense, piglin_sense};

/// `PiglinAi.ADMIRE_DURATION`.
pub const ADMIRE: i32 = 119;
/// `PiglinAi.eat`: the `ATE_RECENTLY` memory lasts 200 ticks (kept in
/// `extra.piglin.ate_recently`).
pub const ATE_RECENTLY: i32 = 200;
/// `AbstractPiglin.CONVERSION_TIME` (and the hoglin's).
const CONVERSION: i32 = 300;
/// `PiglinAi.CELEBRATION_TIME`: how long the `CELEBRATE_LOCATION` and
/// `DANCING` memories last.
const CELEBRATION: i32 = 300;

/// `ZombifiedPiglin.populateDefaultEquipmentSlots`: a golden sword, or one
/// time in 20 a golden spear, off `random` (`Pig.thunderHit` passes the pig's
/// own, `this.getRandom()`).
pub fn default_equipment(random: &mut impl RandomSource) -> &'static str {
    if random.next_int_bound(20).unwrap_or(1) == 0 {
        "minecraft:golden_spear"
    } else {
        "minecraft:golden_sword"
    }
}

/// `PiglinAi.BARTERING_ITEM`: vanilla's barter currency, compared by item.
pub const BARTERING_ITEM: &str = "minecraft:gold_ingot";

/// `Piglin.holdInOffHand`: equip the stack being admired, components and
/// all, dropped when the piglin is killed; anything but the barter item keeps
/// the piglin from despawning.
pub fn hold_in_offhand(m: &mut Mob, stack: crate::items::ItemStack) {
    if &*stack.item != BARTERING_ITEM {
        m.persistent = true;
    }
    super::finalize::set_item_stack(m, super::finalize::OFFHAND, stack);
    super::finalize::set_drop_chance(m, super::finalize::OFFHAND, 2.0);
}

/// `Activity`: what a piglin's or hoglin's brain is busy with. `Admire`,
/// `Celebrate` and `Ride` are a piglin's only; the others are both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Activity {
    #[default]
    Idle,
    Fight,
    Avoid,
    Admire,
    Celebrate,
    Ride,
}
/// `MemoryModuleType.AVOID_TARGET`: who to keep away from, where it was last
/// seen (a target that is gone leaves its spot behind) and when the memory
/// expires.
#[derive(Clone, Copy, Debug)]
pub struct AvoidTarget {
    pub who: Who,
    pub at: Vec3,
    pub ttl: Ttl,
}
/// `MemoryModuleType.RIDE_TARGET`: the mob a baby piglin means to ride, when
/// the memory expires and the block the walk to it was last aimed at.
#[derive(Clone, Copy, Debug)]
pub struct RideTarget {
    pub vehicle: u32,
    pub ttl: Ttl,
    pub aimed: Option<[i32; 3]>,
}
/// What a piglin's or hoglin's brain remembers of its surroundings and of
/// what it retreats from. Most have no codec; anger and hunt memories are saved.
#[derive(Clone, Debug, Default)]
pub struct Memories {
    /// Age at the last brain turn. The game's deferred wanted-item pass
    /// must not start or advance admiration on a skipped turn.
    pub brain_tick: u32,
    /// `Sensor.timeToTick` for the species sensor and `HurtBySensor`.
    sense_in: i32,
    hurt_in: i32,
    /// The guarded-block event owns the saved ANGRY_AT entry once set.
    /// Outer None leaves unmodeled loaded memory alone; Some(None) has no
    /// authoritative actor identity and clears stale raw data instead of inventing one.
    /// Its remaining TTL is the existing `Extra::anger` counter.
    pub guarded_angry_at: Option<Option<[i32; 4]>>,
    /// `UNIVERSAL_ANGER`: the ticks left. `PiglinAi.setAngerTarget` sets it
    /// for 600 when a piglin is angered at a player under the `universal_anger`
    /// rule; while it lasts `findNearestValidAttackTarget` takes the nearest
    /// visible attackable player once the `ANGRY_AT` one is gone, gold or not.
    /// A brute's brain has no such memory.
    pub universal_anger: i32,
    /// `HUNTED_RECENTLY`: the remaining long TTL, or `i64::MAX` for
    /// a non-expiring memory. `MemorySlot.tick` erases zero on its next turn.
    pub hunt_wait: Option<i64>,
    /// `Piglin.setCannotHunt`: the piglin will not start hunting hoglins.
    pub cannot_hunt: bool,
    /// `AVOID_TARGET`.
    pub avoid: Option<AvoidTarget>,
    /// `BREED_TARGET`: the hoglin partner its breed walk heads to. Erased
    /// by a hit (`HoglinAi.wasHurtBy`) and when an attack target is taken
    /// (`HoglinAi.setAttackTarget`), separately from the love timer
    /// itself, which keeps running.
    pub breed_target: Option<u32>,
    /// `RIDE_TARGET`.
    pub ride: Option<RideTarget>,
    /// A piglin's `HURT_BY` is set: the `HurtBySensor` saw damage taken
    /// within the last 40 ticks.
    pub hurt: bool,
    /// A piglin's `NEAREST_VISIBLE_BABY_HOGLIN`.
    pub baby_hoglin: Option<u32>,
    /// `SetEntityLookTargetSometimes.Ticker.ticksUntilNextStart` of
    /// `babySometimesRideBabyHoglin`.
    pub ride_wait: i32,
    /// `Brain.getActiveNonCoreActivity` as `updateActivity` last left it.
    pub activity: Activity,
    /// The `last_hurt_by_time` of the hit `wasHurtBy` last reacted to.
    pub hurt_seen: i32,
    /// `VISIBLE_ADULT_PIGLIN_COUNT`: a piglin's counts its brutes too, a
    /// hoglin's only the piglins.
    pub piglins: i32,
    /// `VISIBLE_ADULT_HOGLIN_COUNT`.
    pub hoglins: i32,
    /// A hoglin's `NEAREST_VISIBLE_ADULT_PIGLIN`.
    pub nearest_piglin: Option<u32>,
    /// A hoglin's `NEAREST_VISIBLE_ADULT_HOGLINS` and a piglin's
    /// `NEAREST_VISIBLE_ADULT_PIGLINS` (brutes too), nearest first.
    pub adults: Vec<u32>,
    /// A piglin's or brute's `NEARBY_ADULT_PIGLINS`:
    /// `PiglinAi.findNearbyAdultPiglins` over the `NEAREST_LIVING_ENTITIES`
    /// sensor list — the adult piglins and brutes in follow range, nearest
    /// first, with no line-of-sight test, as last sensed. The anger and
    /// hunt broadcasts read this list, not a live scan.
    pub nearby_adults: Vec<u32>,
    /// A piglin's `NEAREST_VISIBLE_ZOMBIFIED`.
    pub zombified: Option<Who>,
    /// A piglin's `NEAREST_VISIBLE_NEMESIS`: a wither skeleton or a wither.
    pub nemesis: Option<Who>,
    /// `MemoryModuleType.ANGRY_AT`: who the piglin or brute is angry at, for
    /// `extra.anger` ticks. `PiglinAi.maybeRetaliate` sets it for the hit
    /// attacker, `setAngerTarget` from a broadcast or a hunt, and the guarded
    /// block and universal anger for a player.
    pub angry_at: Option<Who>,
    /// A piglin's `NEAREST_TARGETABLE_PLAYER_NOT_WEARING_GOLD`: the UUID of
    /// the visible player it may attack wearing no `#piglin_safe_armor`. The
    /// identity rides with the memory, as vanilla's entity memory does, so a
    /// player rebound between sensor ticks does not inherit it.
    pub gold_less_player: Option<[i32; 4]>,
    /// `MemoryModuleType.CANT_REACH_WALK_TARGET_SINCE`: the game time the
    /// fight walk first failed to reach its target. `StopAttackingIfTargetInvalid`
    /// drops the attack target once this is over 200 ticks old.
    pub cant_reach_since: Option<i64>,
    /// A piglin's `NEAREST_PLAYER_HOLDING_WANTED_ITEM` is set.
    pub sees_loved: bool,
    /// Retreats other mobs' `broadcastRetreat` asked of this one, which its
    /// next tick starts with: who to retreat from and where it stands.
    pub retreats: Vec<(Who, Vec3)>,
    /// The spear behaviours' memories (`SPEAR_STATUS`...).
    pub spear: super::spear_use::Memories,
    /// `ADMIRING_ITEM` set by `StartAdmiringItemIfSeen` (nothing in the off
    /// hand yet): the ticks left before it expires.
    pub seen_admire: i32,
    /// `TIME_TRYING_TO_REACH_ADMIRE_ITEM`, when present.
    pub reach_time: Option<i32>,
    /// `DISABLE_WALK_TO_ADMIRE_ITEM`: the ticks left.
    pub walk_off: i32,
    /// `ADMIRING_DISABLED`: the ticks left.
    pub admire_disabled: i32,
    /// `ATE_RECENTLY`: the ticks left.
    pub ate_recently: i32,
    /// A hit stopped the admiring (`wasHurtBy`): the `FinishAdmiring` it raised
    /// doesn't barter.
    pub hit_stop: bool,
}
/// `PiglinAi.setAngerTarget` and `PiglinBruteAi.setAngerTarget`: remember
/// `who` as `ANGRY_AT` for 600 ticks, erasing the can't-reach walk time. The
/// caller has already checked the target is attackable (the attackable test
/// is `PiglinAi.setAngerTarget`'s own) and sets the attack target itself.
/// For a new hoglin anger target the caller supplies the level random
/// for `dontKillAnyMoreHoglinsForAWhile`. A brute never hunts.
pub fn set_anger_target(m: &mut Mob, who: Who, hoglin_random: Option<&mut LevelRandom>) {
    m.extra.anger = 600;
    m.extra.piglin.angry_at = Some(who);
    m.extra.piglin.cant_reach_since = None;
    if let Some(lr) = hoglin_random
        && m.species() == Species::Piglin
        && can_hunt(m)
    {
        dont_hunt_for_a_while(m, lr);
    }
    if who != Who::Player {
        // The saved guarded-block entry named the old anger, if any; a mob
        // anger supersedes it (its own UUID is not saved, per the codec note
        // on `Memories`).
        m.extra.piglin.guarded_angry_at = Some(None);
    }
}

/// Existing guarded-block anger, with the causal player's authoritative UUID.
/// This adds identity only; targeting and countdown keep their existing policy.
pub fn set_guarded_anger_target(m: &mut Mob, player: Option<[i32; 4]>) {
    m.extra.anger = 600;
    m.ai.target = Some(Who::Player);
    m.extra.piglin.guarded_angry_at = Some(player);
    m.extra.piglin.angry_at = Some(Who::Player);
    m.extra.piglin.cant_reach_since = None;
}

/// `PiglinAi.setAngerTarget` with a player under the `universal_anger` rule:
/// `ANGRY_AT` (with the player's UUID, when known) for 600 ticks and, on a
/// piglin, `UNIVERSAL_ANGER` for as long. The caller sets the target itself.
pub fn set_universal_anger_target(m: &mut Mob, player: Option<[i32; 4]>) {
    m.extra.anger = 600;
    m.extra.piglin.guarded_angry_at = Some(player);
    m.extra.piglin.angry_at = Some(Who::Player);
    m.extra.piglin.cant_reach_since = None;
    if m.species() == Species::Piglin {
        m.extra.piglin.universal_anger = 600;
    }
}

/// `AbstractPiglin.canHunt`: false when the saved `CannotHunt` flag is set.
pub fn can_hunt(m: &Mob) -> bool {
    !m.extra.piglin.cannot_hunt
}
/// `PiglinAi.isIdle`: whether the active activity is `Activity::Idle`.
pub fn is_idle(m: &Mob) -> bool {
    activity(m) == Activity::Idle
}

/// `PiglinAi.eat`: sets `ATE_RECENTLY` memory for 200 ticks.
pub fn eat(m: &mut Mob) {
    m.extra.piglin.ate_recently = ATE_RECENTLY;
}

/// `PiglinAi.hasEatenRecently`: checks if `ATE_RECENTLY` memory is present.
pub fn has_eaten_recently(m: &Mob) -> bool {
    m.extra.piglin.ate_recently > 0
}

impl Memories {
    pub(super) fn hunted_recently(&self) -> bool {
        self.hunt_wait.is_some_and(|ttl| ttl > 0)
    }

    /// `StartAdmiringItemIfSeen.create(119)` (core activity) and the admire
    /// activity's `StopAdmiringIfItemTooFarAway(9)` and
    /// `StopAdmiringIfTiredOfTryingToReachItem(200, 200)`, from the distance
    /// squared to `NEAREST_VISIBLE_WANTED_ITEM` and whether that item is loved.
    /// `holding`: the off hand is not empty, which both stop behaviours check.
    pub fn admire_seen(&mut self, holding: bool, nearest: Option<f64>, loved: bool) {
        let absent = self.seen_admire == 0;
        if !absent && !holding {
            match nearest {
                Some(d) if d < 81.0 => match self.reach_time {
                    None => self.reach_time = Some(0),
                    Some(t) if t > 200 => {
                        self.seen_admire = 0;
                        self.reach_time = None;
                        self.walk_off = 200;
                    }
                    Some(t) => self.reach_time = Some(t + 1),
                },
                _ => self.seen_admire = 0,
            }
        }
        if absent && loved && self.admire_disabled == 0 && self.walk_off == 0 {
            self.seen_admire = ADMIRE;
        }
    }
}

#[cfg(test)]
fn tick_brain(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    let mut level = crate::health::TestLevel::new(0);
    let mut cx = Cx {
        w,
        level: &mut level.level(),
        events,
    };
    brain_step(m, &mut cx);
}

#[cfg(test)]
mod brain_turn_tests;
#[cfg(test)]
mod brute_home_tests;
#[cfg(test)]
mod brute_sound_tests;
#[cfg(test)]
mod cannot_hunt_save_tests;
#[cfg(test)]
mod conversion_tests;
#[cfg(test)]
mod crossbow_tests;
#[cfg(test)]
mod fight_pursuit_tests;
#[cfg(test)]
mod hoglin_follow_tests;
#[cfg(test)]
mod hoglin_hurt_target_tests;
#[cfg(test)]
mod hoglin_pacified_feeding_tests;
#[cfg(test)]
mod hurt_broadcast_tests;
#[cfg(test)]
mod target_priority_tests;
