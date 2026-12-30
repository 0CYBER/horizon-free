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
/// `Sensor.isEntityTargetable`: `TargetingConditions.forNonCombat()` within
/// the follow range and in sight, which a `NearestVisibleLivingEntities`
/// applies to every entity it lists. The range is scaled by the target's
/// visibility, except for the body's current attack target (`ai.target`,
/// the stand-in for the `ATTACK_TARGET` memory), which is tested with
/// invisibility testing ignored. `Sensor.updateTargetingConditionRanges`
/// is inlined: every sight test reads the current follow range.
fn visible(m: &mut Mob, w: &MobWorld, who: Who) -> bool {
    let range = m.attrs.follow_range;
    let current = m.ai.target == Some(who);
    match who {
        Who::Player => {
            let Some(p) = w.selected_player() else {
                return false;
            };
            if !p.alive || p.spectator || p.hidden {
                return false;
            }
            let visibility = if current {
                1.0
            } else {
                w.player_visibility(p, m.id, p.visibility_percent(&m.kind.id))
            };
            let r = (range * visibility).max(2.0);
            m.distance_sqr(p.position) <= r * r && m.sees(w, who)
        }
        Who::Mob(id) => {
            let Some(s) = w.seen(id) else { return false };
            let reach = if current {
                range.max(2.0).powi(2)
            } else {
                w.reach_sqr(id, m, range)
            };
            s.alive && m.distance_sqr(s.position) <= reach && m.sees(w, who)
        }
    }
}
/// `PiglinAi.isPlayerHoldingLovedItem`: gold or anything else in
/// `#piglin_loved`, in either hand.
fn holds_loved(w: &MobWorld, p: &super::PlayerView) -> bool {
    let Some(tag) = w
        .items
        .and_then(|i| i.item_tags.get("minecraft:piglin_loved"))
    else {
        return false;
    };
    [&p.main_hand, &p.off_hand]
        .into_iter()
        .flatten()
        .any(|item| tag.contains(&**item))
}
/// `HoglinSpecificSensor.doTick`: the adult piglins and hoglins in sight,
/// counted, with the nearest piglin and the hoglins themselves. (The sensor
/// also looks up the nearest repellent; `tick_sensors` does that.)
fn hoglin_sense(m: &mut Mob, w: &MobWorld) {
    let mut piglins = 0;
    let mut nearest = None;
    let mut hoglins = Vec::new();
    for who in living_near(m, w) {
        let Who::Mob(id) = who else { continue };
        let Some(s) = w.seen(id) else { continue };
        if s.baby || !matches!(s.species, Species::Piglin | Species::Hoglin) || !visible(m, w, who)
        {
            continue;
        }
        if s.species == Species::Piglin {
            piglins += 1;
            nearest = nearest.or(Some(id));
        } else {
            hoglins.push(id);
        }
    }
    let b = &mut m.extra.piglin;
    b.piglins = piglins;
    b.hoglins = hoglins.len() as i32;
    b.nearest_piglin = nearest;
    b.adults = hoglins;
}
/// `PiglinSpecificSensor.doTick`: what a piglin sees: adult piglins (brutes
/// too) and hoglins counted, the nearest baby hoglin, the nearest zombified
/// piglin or zoglin, the nearest wither skeleton or wither, a player holding
/// gold, and `NEAREST_TARGETABLE_PLAYER_NOT_WEARING_GOLD`. It also stores
/// `NEARBY_ADULT_PIGLINS` from the `NEAREST_LIVING_ENTITIES` list, which
/// needs no sight test (see [`sense_nearby_adults`]).
fn piglin_sense(m: &mut Mob, w: &MobWorld) {
    let mut adults = Vec::new();
    let mut nearby_adults = Vec::new();
    let mut hoglins = 0;
    let mut baby_hoglin = None;
    let mut zombified = None;
    let mut nemesis = None;
    let mut loved = false;
    let mut gold_less_player = None;
    for who in living_near(m, w) {
        match who {
            Who::Player => {
                // `PiglinSpecificSensor.doTick` loops every visible living
                // entity, players included, nearest first: any of them
                // holding a loved item counts, and the gold-less memory is
                // the first visible player wearing no safe armour that the
                // piglin may attack — not necessarily the tick's player.
                // Each candidate is tested as the tick's player, so
                // `visible` and `can_target_player` read them.
                let mut candidates: Vec<(PlayerKey, [i32; 4], f64)> = w
                    .level_players()
                    .map(|(key, p)| (key, p.uuid, m.distance_sqr(p.position)))
                    .collect();
                candidates.sort_by(|a, b| a.2.total_cmp(&b.2));
                for (key, uuid, _) in candidates {
                    let (holds, gold_less) = w.as_player(m, key, |m, w| {
                        if !visible(m, w, Who::Player) {
                            return (false, false);
                        }
                        let Some(p) = w.selected_player() else {
                            return (false, false);
                        };
                        (
                            !p.spectator && holds_loved(w, p),
                            !p.gold_armor && m.can_target_player(w, m.attrs.follow_range, false),
                        )
                    });
                    loved |= holds;
                    if gold_less_player.is_none() && gold_less {
                        gold_less_player = Some(uuid);
                    }
                    if loved && gold_less_player.is_some() {
                        break;
                    }
                }
            }
            Who::Mob(id) => {
                let Some(s) = w.seen(id) else { continue };
                let (species, baby) = (s.species, s.baby);
                if !baby && matches!(species, Species::Piglin | Species::PiglinBrute) {
                    nearby_adults.push(id);
                }
                match species {
                    Species::Hoglin if baby && baby_hoglin.is_none() && visible(m, w, who) => {
                        baby_hoglin = Some(id);
                    }
                    Species::Hoglin if !baby && visible(m, w, who) => {
                        hoglins += 1;
                    }
                    Species::Piglin | Species::PiglinBrute if !baby && visible(m, w, who) => {
                        adults.push(id);
                    }
                    Species::WitherSkeleton | Species::Wither
                        if nemesis.is_none() && visible(m, w, who) =>
                    {
                        nemesis = Some(who);
                    }
                    Species::ZombifiedPiglin | Species::Zoglin
                        if zombified.is_none() && visible(m, w, who) =>
                    {
                        zombified = Some(who);
                    }
                    _ => {}
                }
            }
        }
    }
    let b = &mut m.extra.piglin;
    b.piglins = adults.len() as i32;
    b.adults = adults;
    b.nearby_adults = nearby_adults;
    b.hoglins = hoglins;
    b.baby_hoglin = baby_hoglin;
    b.zombified = zombified;
    b.nemesis = nemesis;
    b.gold_less_player = gold_less_player;
    b.sees_loved = loved;
}
/// `PiglinAi.findNearbyAdultPiglins` at sense time, for a brute: the
/// `NEAREST_LIVING_ENTITIES` list's adult piglins and brutes, nearest
/// first, no sight test. `piglin_sense` collects the same list in its
/// loop; a brute's `PiglinBruteSpecificSensor` run stores only this.
fn sense_nearby_adults(m: &mut Mob, w: &MobWorld) {
    let mut nearby_adults = Vec::new();
    for who in living_near(m, w) {
        let Who::Mob(id) = who else { continue };
        if w.seen(id)
            .is_some_and(|s| !s.baby && matches!(s.species, Species::Piglin | Species::PiglinBrute))
        {
            nearby_adults.push(id);
        }
    }
    m.extra.piglin.nearby_adults = nearby_adults;
}
/// `Brain.setActiveActivityToFirstValid`: the first valid activity of a
/// piglin's list (admiring, fighting, avoiding, celebrating, riding, idle), of
/// a brute's (fighting, idle) or of a hoglin's (fighting, avoiding, idle). An
/// activity is valid while the memory it requires is there.
pub fn activity(m: &Mob) -> Activity {
    let b = &m.extra.piglin;
    let piglin = m.species() == Species::Piglin;
    // `ADMIRING_ITEM`: a gold item in the off hand being admired (a charging
    // crossbow counts `using_item` up too), or one `StartAdmiringItemIfSeen`
    // saw lying around.
    if piglin && ((m.extra.off_hand_id().is_some() && m.extra.using_item > 0) || b.seen_admire > 0)
    {
        Activity::Admire
    } else if m.ai.target.is_some() {
        Activity::Fight
    } else if b.avoid.is_some() {
        Activity::Avoid
    } else if piglin && m.extra.scratch[1] > 0 && m.extra.home.is_some() {
        Activity::Celebrate
    } else if piglin && b.ride.is_some() {
        Activity::Ride
    } else {
        Activity::Idle
    }
}
/// `Brain.Provider.makeBrain`: `Sensor.randomlyDelayStart` draws from the
/// entity in provider order, both at construction and when loading a Brain.
pub(crate) fn delay_sensors(m: &mut Mob) {
    // Nearest living, players, then items (nearest adult for hoglins).
    for _ in 0..3 {
        let _ = m.random.next_int_bound(20);
    }
    if m.species() != Species::Hoglin {
        m.extra.piglin.hurt_in = m.random.next_int_bound(20).unwrap_or(0);
    }
    m.extra.piglin.sense_in = m.random.next_int_bound(20).unwrap_or(0);
}

/// Whether a piglin is actively admiring gold, walking to a sighted gold item, or holding a gold
/// ingot in its off hand for bartering.
pub(super) fn dab_bartering(m: &Mob) -> bool {
    m.extra.using_item > 0
        || m.extra.piglin.seen_admire > 0
        || m.extra.off_hand_id() == Some("minecraft:gold_ingot")
}

/// Count brain turns, not entity age. Even an initial delay of zero fires
/// just once on the first turn.
fn sensor_due(delay: &mut i32, delta: i32) -> bool {
    *delay -= delta;
    if *delay > 0 {
        return false;
    }
    *delay = 20;
    true
}

fn tick_anger(m: &mut Mob) -> bool {
    if m.extra.anger > 0 {
        m.extra.anger -= 1;
        if m.extra.anger == 0 {
            m.extra.piglin.angry_at = None;
            return true;
        }
    }
    false
}

/// `Brain.forgetOutdatedMemories`: expire memories before sensors and
/// behaviours. An expired anger can invalidate the held player target.
fn forget_memories(m: &mut Mob) -> bool {
    let delta = super::dab::ai_step_ticks(m);
    if m.species() == Species::Piglin {
        m.extra.piglin.hunt_wait = match m.extra.piglin.hunt_wait {
            Some(i64::MAX) => Some(i64::MAX),
            Some(ttl) if ttl >= i64::from(delta) => Some(ttl - i64::from(delta)),
            _ => None,
        };
    } else if m.extra.ints[0] > 0 {
        m.extra.ints[0] = (m.extra.ints[0] - delta).max(0); // Hoglin PACIFIED.
    }
    let expired = match m.extra.piglin.avoid.as_mut() {
        Some(a) => {
            a.ttl.tick();
            !a.ttl.present()
        }
        None => false,
    };
    if expired {
        m.extra.piglin.avoid = None;
    }
    // `RIDE_TARGET` expires the same way.
    let ride_expired = match m.extra.piglin.ride.as_mut() {
        Some(r) => {
            r.ttl.tick();
            !r.ttl.present()
        }
        None => false,
    };
    if ride_expired {
        m.extra.piglin.ride = None;
    }
    if m.species() != Species::Piglin {
        return false;
    }
    let anger_ended = tick_anger(m);
    let b = &mut m.extra.piglin;
    b.admire_disabled = (b.admire_disabled - delta).max(0);
    b.walk_off = (b.walk_off - delta).max(0);
    b.seen_admire = (b.seen_admire - delta).max(0);
    b.ate_recently = (b.ate_recently - delta).max(0);
    let universal_ended = b.universal_anger > 0 && b.universal_anger <= delta;
    b.universal_anger = (b.universal_anger - delta).max(0);
    anger_ended || universal_ended
}

/// `Brain.tickSensors`: `Sensor.tick` runs each due scan in provider order.
fn tick_sensors(m: &mut Mob, w: &MobWorld) {
    let delta = super::dab::ai_step_ticks(m);
    if m.species() == Species::Piglin && sensor_due(&mut m.extra.piglin.hurt_in, delta) {
        // `HurtBySensor.doTick`: damage is forgotten after 40 ticks.
        m.extra.piglin.hurt = m
            .last_damage
            .as_ref()
            .is_some_and(|(_, at)| i64::from(m.age) - at <= 40);
    }
    if sensor_due(&mut m.extra.piglin.sense_in, delta) {
        match m.species() {
            Species::Piglin => {
                m.extra.repellent = find_piglin_repellent(m, w);
                piglin_sense(m, w);
            }
            Species::Hoglin => {
                m.extra.repellent = find_hoglin_repellent(m, w);
                hoglin_sense(m, w);
            }
            _ => sense_nearby_adults(m, w),
        }
    }
}

/// `Piglin.customServerAiStep` and `Hoglin.customServerAiStep`: `Brain.tick`
/// after the selectors, then update the activity and finally check conversion.
pub fn brain_step(m: &mut Mob, cx: &mut Cx) {
    let anger_ended = forget_memories(m);
    tick_sensors(m, cx.w);
    if let Some(a) = m.extra.piglin.avoid.as_mut()
        && let Some(p) = cx.w.target_info(a.who)
    {
        a.at = p.position;
    }
    if m.species() == Species::Piglin {
        m.extra.piglin.brain_tick = m.age;
        copy_to_avoid(m, cx);
        // `StopHoldingItemIfNoLongerAdmiring`: the admired item is in
        // the off hand; a spear in use counts up instead.
        if m.extra.using_item > 0 && m.extra.off_hand_id().is_some() {
            m.extra.using_item -= 1;
            if m.extra.using_item == 0 {
                cx.events.push(MobEvent::FinishAdmiring { mob: m.id });
            }
        }
        check_target(m, cx.w, anger_ended);
        // The idle activity's behaviours: `babySometimesRideBabyHoglin`.
        if m.extra.piglin.activity == Activity::Idle {
            baby_sometimes_ride_baby_hoglin(m, cx);
        }
    } else {
        hoglin_repellent(m, cx.w);
    }
    if m.extra.piglin.activity == Activity::Avoid && wants_to_stop_fleeing(m, cx.w) {
        m.extra.piglin.avoid = None;
    }
    // The ride activity's behaviours.
    if m.species() == Species::Piglin && m.extra.piglin.activity == Activity::Ride {
        mount(m, cx);
        dismount_or_skip_mounting(m, cx.w);
    }
    update_activity(m, cx.w, cx.events);
    tick_conversion(m, cx.w, cx.events);
}
/// `Zoglin.customServerAiStep` after the brain: `Zoglin.updateActivity` plays
/// the angry grunt when the fight activity starts.
pub fn zoglin_step(m: &mut Mob, cx: &mut Cx) {
    let now = if m.ai.target.is_some() {
        Activity::Fight
    } else {
        Activity::Idle
    };
    let before = std::mem::replace(&mut m.extra.piglin.activity, now);
    if now == Activity::Fight && before != Activity::Fight {
        m.voice("entity.zoglin.angry", cx.events);
    }
}
/// `HoglinAi.updateActivity`, `PiglinAi.updateActivity` and
/// `PiglinBruteAi.updateActivity`: take the first valid activity and, when it
/// is not the one it was in, make the sound that goes with the new one; a
/// piglin then gets off a baby it rides once it has no ride target
/// (`isBabyRidingBaby`).
fn update_activity(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    let now = activity(m);
    let before = std::mem::replace(&mut m.extra.piglin.activity, now);
    if before != now {
        match m.species() {
            Species::PiglinBrute => play_brute_sound(m, events),
            Species::Hoglin => m.voice(hoglin_sound(m, w, now), events),
            _ => m.voice(piglin_sound(m, w, now), events),
        }
    }
    // `PiglinAi.updateActivity` (the brute's and the hoglin's do the same):
    // `body.setAggressive(brain.hasMemoryValue(ATTACK_TARGET))`, every tick,
    // whatever activity stands — an admiring piglin holding a target is
    // aggressive though no fight goal runs.
    m.ai.aggressive = m.ai.target.is_some();
    // A baby that rides a baby but has no ride target (any more) gets off.
    if m.species() == Species::Piglin && m.extra.piglin.ride.is_none() && is_baby_riding_baby(m, w)
    {
        dismount(m, w);
    }
}
/// `PiglinAi.isBabyRidingBaby`: a baby piglin on a baby piglin or a baby
/// hoglin.
fn is_baby_riding_baby(m: &Mob, w: &MobWorld) -> bool {
    if !m.is_baby() {
        return false;
    }
    m.extra
        .mount
        .and_then(|id| w.seen(id))
        .is_some_and(|v| v.baby && matches!(v.species, Species::Piglin | Species::Hoglin))
}
/// `Hoglin.isConverting` and `AbstractPiglin.isConverting`: in a dimension
/// that is not piglin safe, a mob that is not immune and has AI.
fn converting(m: &Mob, w: &MobWorld) -> bool {
    w.dimension_type.piglins_zombify && !m.extra.flag2 && !m.no_ai
}
/// `Hoglin.getAmbientSound`: the sound of the activity it is in
/// (`HoglinAi.getSoundForCurrentActivity`).
pub fn hoglin_ambient(m: &Mob, w: &MobWorld) -> &'static str {
    hoglin_sound(m, w, m.extra.piglin.activity)
}
/// `Piglin.getAmbientSound`: the sound of the activity it is in
/// (`PiglinAi.getSoundForCurrentActivity`).
pub fn piglin_ambient(m: &Mob, w: &MobWorld) -> &'static str {
    piglin_sound(m, w, m.extra.piglin.activity)
}
/// `HoglinAi.getSoundForActivity`: a retreat grunt while retreating,
/// converting or near a repellent, an angry one while fighting.
fn hoglin_sound(m: &Mob, w: &MobWorld, activity: Activity) -> &'static str {
    if activity == Activity::Avoid || converting(m, w) {
        "entity.hoglin.retreat"
    } else if activity == Activity::Fight {
        "entity.hoglin.angry"
    } else if m.extra.repellent.is_some() {
        "entity.hoglin.retreat"
    } else {
        "entity.hoglin.ambient"
    }
}
/// `PiglinAi.getSoundForActivity`: angry while fighting, a retreat grunt
/// while converting, retreating from something within 12 blocks or near a
/// repellent, then admiring, celebrating, jealous of a player holding gold,
/// or the plain grunt.
fn piglin_sound(m: &Mob, w: &MobWorld, activity: Activity) -> &'static str {
    let b = &m.extra.piglin;
    if activity == Activity::Fight {
        "entity.piglin.angry"
    } else if converting(m, w)
        || (activity == Activity::Avoid && b.avoid.is_some_and(|a| m.distance_sqr(a.at) < 144.0))
    {
        "entity.piglin.retreat"
    } else if activity == Activity::Admire {
        "entity.piglin.admiring_item"
    } else if activity == Activity::Celebrate {
        "entity.piglin.celebrate"
    } else if b.sees_loved {
        "entity.piglin.jealous"
    } else if m.extra.repellent.is_some() {
        "entity.piglin.retreat"
    } else {
        "entity.piglin.ambient"
    }
}
/// `PiglinBruteAi.playActivitySound`: a brute's `PiglinBrute.playAngrySound`
/// while the fight activity is the active one; its other activity (idle) says
/// nothing.
fn play_brute_sound(m: &mut Mob, events: &mut Vec<MobEvent>) {
    if m.extra.piglin.activity == Activity::Fight {
        m.voice("entity.piglin_brute.angry", events);
    }
}
/// `PiglinBruteAi.maybePlayActivitySound`: the level random is drawn on every
/// tick, fighting or not; a hit only growls in a fight.
fn maybe_play_brute_sound(m: &mut Mob, lr: &mut LevelRandom, events: &mut Vec<MobEvent>) {
    if lr.next_float() < 0.0125 {
        play_brute_sound(m, events);
    }
}
/// `PiglinAi.getAvoidTarget`: the avoid target while the memory is there.
pub fn avoid_target(m: &Mob) -> Option<Who> {
    m.extra.piglin.avoid.map(|a| a.who)
}
/// `Brain.setMemoryWithExpiry`: `AVOID_TARGET` for `ticks` more ticks.
fn remember_avoid(m: &mut Mob, who: Who, at: Vec3, ticks: i32) {
    let mut ttl = Ttl::default();
    ttl.set(ticks);
    m.extra.piglin.avoid = Some(AvoidTarget { who, at, ttl });
}
/// `TimeUtil.rangeOfSeconds(5, 7)` of `PiglinAi.AVOID_ZOMBIFIED_DURATION` and
/// `BABY_AVOID_NEMESIS_DURATION`, sampled from the level random.
fn avoid_duration(lr: &mut LevelRandom) -> i32 {
    lr.next_int_between_inclusive(100, 140).unwrap_or(100)
}
/// `PiglinAi.isNearZombified`: the nearest visible zombified piglin or zoglin
/// when it is closer than 6 blocks, and where it stands.
fn near_zombified(m: &Mob, w: &MobWorld) -> Option<(Who, Vec3)> {
    let who = m.extra.piglin.zombified?;
    let at = w.target_info(who)?.position;
    (m.distance_sqr(at) < 36.0).then_some((who, at))
}
/// `PiglinAi.babyAvoidNemesis` and `PiglinAi.avoidZombified`: the core
/// activity's `CopyMemoryWithExpiry` into `AVOID_TARGET`. A baby avoids a
/// wither skeleton or wither it sees, anyone a zombified piglin or zoglin
/// that is near. Both require the destination memory to be absent: only
/// the first successful copy draws an expiry from the level random.
fn copy_to_avoid(m: &mut Mob, cx: &mut Cx) {
    if m.extra.piglin.avoid.is_some() {
        return;
    }
    if m.is_baby()
        && let Some(who) = m.extra.piglin.nemesis
        && let Some(p) = cx.w.target_info(who)
    {
        let ticks = avoid_duration(cx.level.random());
        remember_avoid(m, who, p.position, ticks);
    } else if let Some((who, at)) = near_zombified(m, cx.w) {
        let ticks = avoid_duration(cx.level.random());
        remember_avoid(m, who, at, ticks);
    }
}
/// `SetEntityLookTargetSometimes.Ticker.tickDownAndCheck`: with nothing left
/// to wait for, draw the next wait from `interval` and say no; otherwise
/// count down and say yes when it reaches nothing.
fn tick_down_and_check(wait: &mut i32, lr: &mut LevelRandom, interval: (i32, i32)) -> bool {
    if *wait == 0 {
        *wait = lr
            .next_int_between_inclusive(interval.0, interval.1)
            .unwrap_or(interval.0)
            - 1;
        false
    } else {
        *wait -= 1;
        *wait == 0
    }
}
/// `PiglinAi.babySometimesRideBabyHoglin`: the idle activity's
/// `CopyMemoryWithExpiry` of the nearest baby hoglin it sees into
/// `RIDE_TARGET` for 10 to 30 seconds. It asks only while the target is
/// empty, and a baby's ticker lets it through once every 10 to 40 seconds
/// of asking (`RIDE_START_INTERVAL`, `RIDE_DURATION`, both drawn from the
/// level random).
fn baby_sometimes_ride_baby_hoglin(m: &mut Mob, cx: &mut Cx) {
    let b = &m.extra.piglin;
    let Some(hoglin) = b.baby_hoglin else { return };
    if b.ride.is_some() || !m.is_baby() {
        return;
    }
    if !tick_down_and_check(&mut m.extra.piglin.ride_wait, cx.level.random(), (200, 800)) {
        return;
    }
    let ticks = cx
        .level
        .random()
        .next_int_between_inclusive(200, 600)
        .unwrap_or(200);
    let mut ttl = Ttl::default();
    ttl.set(ticks);
    m.extra.piglin.ride = Some(RideTarget {
        vehicle: hoglin,
        ttl,
        aimed: None,
    });
}
/// `PiglinAi.SPEED_MULTIPLIER_WHEN_MOUNTING`.
const MOUNTING_SPEED: f64 = 0.8;
/// The block under `at` (`BlockPos.containing`).
fn block_of(at: Vec3) -> [i32; 3] {
    [
        at.x.floor() as i32,
        at.y.floor() as i32,
        at.z.floor() as i32,
    ]
}
/// `Mount.create`: with no walk under way and a `RIDE_TARGET`, a piglin that
/// is not a passenger already boards the ride target once it is closer than a
/// block (`startRiding`), and otherwise looks at it and walks to it at 0.8
/// (`WalkTarget` on an `EntityTracker`). `MoveToTargetSink` carries the walk:
/// it ends once the target's block is a block away (`reachedTarget`) and aims
/// again when that block has moved more than 2 blocks.
fn mount(m: &mut Mob, cx: &mut Cx) {
    if m.extra.mount.is_some() {
        return;
    }
    let Some(ride) = m.extra.piglin.ride else {
        return;
    };
    let Some((at, eye_y)) = cx.w.seen(ride.vehicle).map(|s| (s.position, s.eye_y)) else {
        return;
    };
    let target = block_of(at);
    let here = block_of(m.position);
    let reached = (0..3).map(|i| (target[i] - here[i]).abs()).sum::<i32>() <= 1;
    if !m.ai.nav.is_done() {
        let moved = ride.aimed.is_none_or(|a| {
            (0..3)
                .map(|i| i64::from(target[i] - a[i]).pow(2))
                .sum::<i64>()
                > 4
        });
        if reached {
            m.nav_stop();
        } else if moved {
            aim_at_ride_target(m, cx, at);
        }
        return;
    }
    if m.distance_sqr(at) < 1.0 {
        cx.events.push(MobEvent::StartRiding {
            rider: m.id,
            vehicle: ride.vehicle,
        });
        return;
    }
    m.look_at([at.x, eye_y, at.z]);
    if !reached {
        aim_at_ride_target(m, cx, at);
    }
}
/// `MoveToTargetSink.tryComputePath` to the block the ride target stands in:
/// a path there at `SPEED_MULTIPLIER_WHEN_MOUNTING`, remembering where it was
/// aimed.
fn aim_at_ride_target(m: &mut Mob, cx: &mut Cx, at: Vec3) {
    if m.nav_move_to_entity(cx.w, [at.x, at.y, at.z], 0, MOUNTING_SPEED)
        && let Some(r) = m.extra.piglin.ride.as_mut()
    {
        r.aimed = Some(block_of(at));
    }
}
/// `PiglinAi.wantsToStopRiding`: a piglin wants off a mob that is not a baby
/// or not alive any more, when it was hurt recently, or when it is a piglin
/// that is not riding anything itself. (`wasHurtRecently` of the mob it rides
/// is `HURT_BY` in that mob's brain, which a hoglin's does not have.)
fn wants_to_stop_riding(m: &Mob, vehicle: &Seen) -> bool {
    !vehicle.baby
        || !vehicle.alive
        || m.extra.piglin.hurt
        || vehicle.hurt_recently
        || (vehicle.species == Species::Piglin && !vehicle.passenger)
}
/// `DismountOrSkipMounting.create(8, wantsToStopRiding)`: the vehicle it sits
/// on, or else the ride target, stays only while it is alive, closer than 8
/// blocks and the piglin does not want off it; if not, the piglin gets off
/// and forgets the ride target. A vehicle gone from the level counts as dead.
fn dismount_or_skip_mounting(m: &mut Mob, w: &MobWorld) {
    let Some(vehicle) = m.extra.mount.or(m.extra.piglin.ride.map(|r| r.vehicle)) else {
        return;
    };
    let keep = match w.seen(vehicle) {
        Some(s) => s.alive && m.distance_sqr(s.position) < 64.0 && !wants_to_stop_riding(m, s),
        None => false,
    };
    if keep {
        return;
    }
    dismount(m, w);
    m.extra.piglin.ride = None;
}
/// `LivingEntity.stopRiding`: get off the vehicle, onto the spot its own
/// `getDismountLocationForPassenger` finds (a strider's lava-avoiding
/// search, a horse's sides, an animal's ring of blocks).
fn dismount(m: &mut Mob, w: &MobWorld) {
    let Some(vehicle) = m.extra.mount else { return };
    let at = w.seen(vehicle).map(|s| {
        super::riders::dismount_location(w, s, m.width(), m.height(), m.yaw, m.main_arm_left())
    });
    super::riders::stop_riding(m, at);
}
/// `HoglinAi.piglinsOutnumberHoglins`: an adult hoglin counts itself and
/// sees more adult piglins than hoglins.
pub fn piglins_outnumber_hoglins(m: &Mob) -> bool {
    !m.is_baby() && m.extra.piglin.piglins > m.extra.piglin.hoglins + 1
}
/// `PiglinAi.hoglinsOutnumberPiglins`: a piglin counts itself and sees more
/// adult hoglins than adult piglins.
pub fn hoglins_outnumber_piglins(m: &Mob) -> bool {
    m.extra.piglin.hoglins > m.extra.piglin.piglins + 1
}
/// `HoglinAi.wantsToStopFleeing` and `PiglinAi.wantsToStopFleeing`: the
/// retreat activity's `EraseMemoryIf`. A hoglin stops once it is an adult
/// and piglins no longer outnumber hoglins; a piglin once the hoglins it
/// avoids no longer outnumber piglins, or the zombified mob it avoids is not
/// the nearest one it sees any more. Any other avoid target waits out its
/// expiry.
fn wants_to_stop_fleeing(m: &Mob, w: &MobWorld) -> bool {
    let b = &m.extra.piglin;
    let Some(a) = b.avoid else { return true };
    if m.species() == Species::Hoglin {
        return !m.is_baby() && !piglins_outnumber_hoglins(m);
    }
    match species_of(w, a.who) {
        Some(Species::Hoglin) => !hoglins_outnumber_piglins(m),
        Some(Species::ZombifiedPiglin | Species::Zoglin) => b.zombified != Some(a.who),
        _ => false,
    }
}
/// `PiglinAi.RETREAT_DURATION` and `HoglinAi.RETREAT_DURATION`:
/// `TimeUtil.rangeOfSeconds(5, 20)`, sampled from the level random.
fn retreat_duration(lr: &mut LevelRandom) -> i32 {
    lr.next_int_between_inclusive(100, 400).unwrap_or(100)
}
/// `PiglinAi.dontKillAnyMoreHoglinsForAWhile`: `TIME_BETWEEN_HUNTS`
/// (30 to 120 seconds) sampled from the level, not the entity.
pub fn dont_hunt_for_a_while(m: &mut Mob, lr: &mut LevelRandom) {
    let ticks = lr.next_int_between_inclusive(600, 2400).unwrap_or(600);
    m.extra.piglin.hunt_wait = Some(i64::from(ticks));
}
/// `HoglinAi.setAvoidTarget`: forget the attack target and the walk, and
/// avoid `who`, standing at `at`, for a while.
pub fn set_avoid_target(m: &mut Mob, w: &MobWorld, lr: &mut LevelRandom, who: Who, at: Vec3) {
    if let super::TargetChange::Set(target) = w.change_target(m, true, None) {
        m.ai.target = target;
    }
    m.nav_stop();
    let ticks = retreat_duration(lr);
    remember_avoid(m, who, at, ticks);
}
/// `PiglinAi.setAvoidTargetAndDontHuntForAWhile`: forget the anger, the
/// attack target and the walk, avoid `who` for a while and start the
/// `HUNTED_RECENTLY` wait (`dontKillAnyMoreHoglinsForAWhile`).
pub fn set_avoid_target_and_dont_hunt(
    m: &mut Mob,
    w: &MobWorld,
    lr: &mut LevelRandom,
    who: Who,
    at: Vec3,
) {
    m.extra.anger = 0;
    m.extra.piglin.angry_at = None;
    set_avoid_target(m, w, lr, who, at);
    dont_hunt_for_a_while(m, lr);
}
/// `HoglinAi.retreatFromNearestTarget` and `PiglinAi.retreatFromNearestTarget`:
/// retreat from the nearest of the new target, the avoid target and the
/// attack target (`BehaviorUtils.getNearestTarget`: the first one only when
/// it is strictly closer).
pub fn retreat_from_nearest(m: &mut Mob, w: &MobWorld, lr: &mut LevelRandom, who: Who, at: Vec3) {
    let mut nearest = (who, at);
    let avoid = m.extra.piglin.avoid.map(|a| (a.who, a.at));
    let attack =
        m.ai.target
            .and_then(|t| w.target_info(t).map(|i| (t, i.position)));
    for other in [avoid, attack].into_iter().flatten() {
        if m.distance_sqr(other.1) < m.distance_sqr(nearest.1) {
            nearest = other;
        }
    }
    if m.species() == Species::Hoglin {
        set_avoid_target(m, w, lr, nearest.0, nearest.1);
    } else {
        set_avoid_target_and_dont_hunt(m, w, lr, nearest.0, nearest.1);
    }
}
/// `HoglinAi.broadcastRetreat` and `PiglinAi.broadcastRetreat`: every adult
/// hoglin (for a piglin, every adult piglin but the brutes) this one sees
/// retreats from `who` too, once its tick starts.
pub fn broadcast_retreat(m: &Mob, w: &MobWorld, who: Who, at: Vec3, events: &mut Vec<MobEvent>) {
    for &id in &m.extra.piglin.adults {
        if m.species() == Species::Piglin
            && !w.seen(id).is_some_and(|s| s.species == Species::Piglin)
        {
            continue;
        }
        events.push(MobEvent::Retreat {
            mob: id,
            from: who,
            at: [at.x, at.y, at.z],
        });
    }
}
/// What `broadcastRetreat` asks of a mob: it handles the retreat when its
/// next tick starts.
pub fn receive_retreat(m: &mut Mob, from: Who, at: [f64; 3]) {
    m.extra
        .piglin
        .retreats
        .push((from, Vec3::new(at[0], at[1], at[2])));
}
/// `BehaviorUtils.isOtherTargetMuchFurtherAwayThanCurrentAttackTarget` with
/// 4 blocks: `other` is more than 4 blocks further away than the attack
/// target.
fn much_further_than_target(m: &Mob, w: &MobWorld, other: Vec3) -> bool {
    let Some(current) =
        m.ai.target
            .and_then(|t| w.target_info(t).map(|i| i.position))
    else {
        return false;
    };
    m.distance_sqr(other) > m.distance_sqr(current) + 16.0
}
/// `Sensor.isEntityAttackable`, or `isEntityAttackableIgnoringLineOfSight`
/// without `check_sight`: `TargetingConditions.forCombat()` within the
/// follow range, scaled by the target's visibility except for the body's
/// current attack target, which ignores invisibility testing.
fn attackable(m: &mut Mob, w: &MobWorld, who: Who, check_sight: bool) -> bool {
    let range = m.attrs.follow_range;
    let current = m.ai.target == Some(who);
    match who {
        Who::Player if current => m.can_target_player_ignoring_visibility(w, range, check_sight),
        Who::Player => m.can_target_player(w, range, check_sight),
        Who::Mob(id) => {
            let Some(s) = w.seen(id) else { return false };
            let reach = if current {
                range.max(2.0).powi(2)
            } else {
                w.reach_sqr(id, m, range)
            };
            s.alive
                && !s.playing_dead
                && m.distance_sqr(s.position) <= reach
                && (!check_sight || m.sees(w, who))
        }
    }
}
/// `Sensor.isEntityAttackableIgnoringLineOfSight(recipient, target)` for a
/// broadcast recipient known only by its snapshot: `PiglinAi.setAngerTarget`'s
/// own recheck — forCombat within the recipient's follow range, no sight
/// test, scaled by the target's visibility as seen by the recipient. The
/// recipient's current attack target (`Seen::target`, piglins' stand-in for
/// the `ATTACK_TARGET` memory) ignores invisibility testing. The player
/// rules are `can_target_player`'s (alive, not spectator or creative, never
/// an ally) at the recipient's range.
fn recipient_attackable(recipient: &Seen, w: &MobWorld, by: Who) -> bool {
    let range = recipient.follow_range;
    let current = recipient.target == Some(by);
    match by {
        Who::Player => {
            let Some(p) = w.selected_player() else {
                return false;
            };
            let reach = if current {
                range.max(2.0).powi(2)
            } else {
                let visibility =
                    w.player_visibility(p, recipient.id, p.visibility_percent(&recipient.kind.id));
                (range * visibility).max(2.0).powi(2)
            };
            p.alive
                && !p.spectator
                && !p.creative
                && !p.hidden
                && !p.allies.contains(&recipient.id)
                && recipient.position.distance_squared(p.position) <= reach
        }
        Who::Mob(id) => {
            let Some(t) = w.seen(id) else { return false };
            let reach = if current {
                range.max(2.0).powi(2)
            } else {
                w.seen_reach_sqr(id, recipient.id, &recipient.kind.id, range)
            };
            t.alive && !t.playing_dead && recipient.position.distance_squared(t.position) <= reach
        }
    }
}
/// `HoglinAi.maybeRetaliate`: the tests for an adult. It does not take on a
/// piglin while it retreats, nor a hoglin, nor an attacker more than 4
/// blocks further away than its target, nor one it cannot attack.
fn hoglin_retaliates(m: &mut Mob, w: &MobWorld, by: Who, at: Vec3) -> bool {
    let species = species_of(w, by);
    if m.extra.piglin.activity == Activity::Avoid && species == Some(Species::Piglin) {
        return false;
    }
    species != Some(Species::Hoglin)
        && !much_further_than_target(m, w, at)
        && attackable(m, w, by, true)
}
/// Erases a hoglin's `BREED_TARGET` memory (`HoglinAi.wasHurtBy` and
/// `HoglinAi.setAttackTarget` both do): the breed goal the walk rides on
/// then stops at its next check. The love timer is not this memory: vanilla
/// leaves the hoglin in love (hearts keep running, and the walk can start
/// again once it is idle), so clearing `in_love` here would overreach.
pub fn forget_breed_target(m: &mut Mob) {
    m.extra.piglin.breed_target = None;
}
/// `HoglinAi.wasHurtBy`, which `Hoglin.hurtServer` calls: erases `PACIFIED`
/// and `BREED_TARGET` (the love timer itself is untouched, so the hoglin
/// stays in love and the walk can start again): a hit ends the pacified
/// state and stops the breed walk to its partner; a baby retreats from the
/// attacker, an adult retaliates when `maybeRetaliate` allows. The hurt-by
/// goal does the retaliating, so a hit that does not get it is used up. A
/// retaliation is broadcast to the visible adult hoglins
/// (`broadcastAttackTarget`, `NEAREST_VISIBLE_ADULT_HOGLINS`).
fn hoglin_hurt(
    m: &mut Mob,
    w: &MobWorld,
    lr: &mut LevelRandom,
    events: &mut Vec<MobEvent>,
    by: Who,
) {
    m.extra.ints[0] = 0;
    forget_breed_target(m);
    let Some(at) = w.target_info(by).map(|t| t.position) else {
        return;
    };
    if m.is_baby() {
        retreat_from_nearest(m, w, lr, by, at);
        m.ai.last_hurt_by = None;
    } else if !hoglin_retaliates(m, w, by, at) {
        m.ai.last_hurt_by = None;
    } else {
        for &mob in &m.extra.piglin.adults {
            events.push(w.route_player_event(MobEvent::HoglinAttackTarget {
                mob,
                target: by,
                player: None,
            }));
        }
    }
}
/// `HoglinAi.setAttackTargetIfCloserThanCurrent` for a hoglin that received a
/// broadcast: nothing while pacified; otherwise `BehaviorUtils.getNearestTarget`
/// and `setAttackTarget` on it — the new target unless the current one is
/// strictly nearer (`getTargetNearestMe`), and that call erases
/// `BREED_TARGET` either way. `position` gives the current (true) or incoming
/// (false) target's place; a current target it cannot place counts as absent.
/// Player positions must resolve the corresponding concrete identity. Returns
/// the nearest target for the event dispatcher to approve before committing
/// it, without changing the receiving mob; a returned current target means
/// only the breed-target erasure of that call still applies.
pub fn receive_attack_target(
    m: &Mob,
    target: Who,
    position: impl Fn(Who, bool) -> Option<Vec3>,
) -> Option<Who> {
    if m.extra.ints[0] > 0 {
        return None;
    }
    let Some(current) = m.ai.target else {
        return Some(target);
    };
    let Some(now) = position(current, true) else {
        return Some(target);
    };
    let new = position(target, false)?;
    Some(if m.distance_sqr(now) < m.distance_sqr(new) {
        current
    } else {
        target
    })
}
/// `PiglinAi.wasHurtBy`'s `stopHoldingOffHandItem` without bartering: the
/// admiring ends, and the game, handling the `FinishAdmiring` raised here,
/// takes the off-hand item (currency is lost, anything else put away).
pub fn stop_admiring(m: &mut Mob) {
    if m.extra.off_hand_id().is_none() {
        return;
    }
    m.extra.using_item = 0;
    m.extra.piglin.hit_stop = true;
    m.outbox.push(MobEvent::FinishAdmiring { mob: m.id });
}
/// Whether two entities are of one type: both the player, or both mobs of
/// one species.
fn same_type(w: &MobWorld, a: Who, b: Who) -> bool {
    match (a, b) {
        (Who::Player, Who::Player) => true,
        (Who::Mob(_), Who::Mob(_)) => {
            species_of(w, a).is_some() && species_of(w, a) == species_of(w, b)
        }
        _ => false,
    }
}
/// `PiglinAi.broadcastAngerTarget`: as a hit on a baby, or on an adult that
/// retaliates, calls it, every adult piglin and brute of its stored
/// `NEARBY_ADULT_PIGLINS` is offered the attacker, hoglin gates aside.
/// Membership is the sensor list as last sensed, not a live scan; who is
/// called is read from that list, nearest first. Each recipient is then
/// tested as vanilla tests it, in vanilla's order: a hoglin attacker is
/// skipped for a recipient that cannot hunt it (`Piglin.canHunt` is the
/// saved `CannotHunt` flag inverted, a brute's is always false) or for a
/// hoglin that cannot be hunted (`Hoglin.canBeHunted`); the attacker is
/// taken only when it is not further than the recipient's current anger
/// target (`setAngerTargetIfCloserThanCurrent` over `ANGRY_AT`, ties to
/// the attacker); and `PiglinAi.setAngerTarget` rechecks that the target
/// is attackable ignoring line of sight from the recipient. The game
/// applies the accepted target as that `setAngerTarget`: `ANGRY_AT` for
/// 600 ticks, the hunt wait for a hoglin, and `UNIVERSAL_ANGER` for a
/// player under the rule. The closer-than-current test is rechecked at
/// delivery against the recipient's live anger (a second broadcast in
/// the same tick still sees the snapshot anger), with a player current
/// resolved through the recipient's bound player.
fn broadcast_anger(m: &Mob, w: &MobWorld, by: Who, events: &mut Vec<MobEvent>) {
    let hoglin = species_of(w, by) == Some(Species::Hoglin);
    let huntable = matches!(by, Who::Mob(id) if w.seen(id).is_some_and(|s| s.huntable));
    let Some(by_pos) = w
        .target_info(by)
        .and_then(|t| t.alive.then_some(t.position))
    else {
        return;
    };
    for &mob in &m.extra.piglin.nearby_adults {
        let Some(s) = w.seen(mob) else { continue };
        if !s.alive || !(s.species == Species::Piglin || s.species == Species::PiglinBrute) {
            continue;
        }
        let can_hunt = s.species == Species::Piglin && !s.cannot_hunt;
        if hoglin && (!can_hunt || !huntable) {
            continue;
        }
        // `setAngerTargetIfCloserThanCurrent`: the current `ANGRY_AT`
        // entity, resolved as `getLivingEntityFromUUIDMemory` resolves it
        // (only an unresolved one — gone from the level, `removed` here —
        // counts as no current target; a dead body still in the level
        // resolves and stands), stands unless the attacker is at least as
        // near (`BehaviorUtils.getTargetNearestMe`: the first only when
        // strictly nearer). A player current is not resolved here:
        // `Who::Player` in this snapshot is the player the broadcaster
        // sees, not necessarily the recipient's anger at, so the offer is
        // sent on and delivery rechecks it against the recipient's own
        // bound player.
        if let Some(current) = s.angry_at {
            match current {
                Who::Mob(id) => {
                    if by == Who::Mob(id) {
                        continue;
                    }
                    if let Some(cur) = w.seen(id).filter(|t| !t.removed)
                        && s.position.distance_squared(cur.position)
                            < s.position.distance_squared(by_pos)
                    {
                        continue;
                    }
                }
                Who::Player => {}
            }
        }
        if !recipient_attackable(s, w, by) {
            continue;
        }
        events.push(w.route_player_event(MobEvent::PiglinAngerTarget {
            mob,
            target: by,
            player: None,
        }));
    }
}
/// `PiglinAi.maybeRetaliate` with a player's hit under the `universal_anger`
/// rule: `setAngerTargetToNearestTargetablePlayerIfFound` for the hit piglin
/// (its nearest visible attackable player, else the attacker), then
/// `broadcastUniversalAnger`: every adult piglin and brute around it
/// (`NEARBY_ADULT_PIGLINS`), with a target or not, takes its own nearest
/// visible attackable player. Which player is nearest to each needs every
/// player, so the game answers the event; `player` is the attacker's
/// connection, which the mob's tick fills in.
fn broadcast_universal_anger(m: &Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    let piglins = m
        .extra
        .piglin
        .nearby_adults
        .iter()
        .copied()
        .filter(|&id| w.seen(id).is_some_and(|s| s.alive))
        .collect();
    events.push(
        w.route_initial_player_event(MobEvent::PiglinUniversalAnger {
            mob: m.id,
            piglins,
            player: None,
        }),
    );
}
/// `PiglinAi.maybeRetaliate`: the tests. Not while retreating, only against
/// an attacker it can attack and that is not more than 4 blocks further away
/// than its target.
fn piglin_retaliates(m: &mut Mob, w: &MobWorld, by: Who, at: Vec3) -> bool {
    m.extra.piglin.activity != Activity::Avoid
        && attackable(m, w, by, false)
        && !much_further_than_target(m, w, at)
}
/// `PiglinAi.wasHurtBy`, which `Piglin.hurtServer` calls: another piglin's
/// hit changes nothing. Any other ends the admiring, the celebration and the
/// dance, and an avoid target of another kind. A baby flees the attacker for 5 seconds
/// and calls the adults around it; an adult retreats from a hoglin when
/// hoglins outnumber piglins and otherwise retaliates when `maybeRetaliate`
/// allows. The hurt-by goal does the retaliating, so a hit that does not get
/// it is used up.
fn piglin_hurt(
    m: &mut Mob,
    w: &MobWorld,
    lr: &mut LevelRandom,
    events: &mut Vec<MobEvent>,
    by: Who,
) {
    let species = species_of(w, by);
    // `PiglinBruteAi.wasHurtBy` too: an `AbstractPiglin`'s hit is no one's to answer.
    if species == Some(Species::Piglin)
        || (m.species() == Species::PiglinBrute && species == Some(Species::PiglinBrute))
    {
        return;
    }
    stop_admiring(m);
    // `brain.eraseMemory(ADMIRING_ITEM)`, and a player's blow disables
    // admiring for 400 ticks.
    m.extra.piglin.seen_admire = 0;
    if by == Who::Player {
        m.extra.piglin.admire_disabled = 400;
    }
    m.extra.scratch[0] = 0;
    m.extra.scratch[1] = 0;
    // `PiglinAi.wasHurtBy` erases CELEBRATE_LOCATION, which `extra.home` is
    // for a piglin; `PiglinBruteAi.wasHurtBy` erases nothing, and the brute's
    // home there is the memory it walks back to.
    if m.species() == Species::Piglin {
        m.extra.home = None;
    }
    if let Some(avoided) = avoid_target(m)
        && !same_type(w, avoided, by)
    {
        m.extra.piglin.avoid = None;
    }
    let Some(at) = w.target_info(by).map(|t| t.position) else {
        return;
    };
    if m.is_baby() {
        remember_avoid(m, by, at, 100);
        if attackable(m, w, by, false) {
            broadcast_anger(m, w, by, events);
        }
        m.ai.last_hurt_by = None;
    // `PiglinBruteAi.wasHurtBy` is `maybeRetaliate` alone: a brute never
    // retreats from hoglins, so the outnumbered retreat is a piglin's.
    } else if species == Some(Species::Hoglin)
        && m.species() == Species::Piglin
        && hoglins_outnumber_piglins(m)
    {
        set_avoid_target_and_dont_hunt(m, w, lr, by, at);
        broadcast_retreat(m, w, by, at, events);
        m.ai.last_hurt_by = None;
    } else if piglin_retaliates(m, w, by, at) {
        if by == Who::Player && w.universal_anger {
            broadcast_universal_anger(m, w, events);
        } else {
            // `maybeRetaliate`: its own anger at the attacker, then the
            // adults around it called to the same (`broadcastAngerTarget`
            // sets theirs when the game applies it).
            set_anger_target(m, by, (species == Some(Species::Hoglin)).then_some(lr));
            // `maybeRetaliate`: `broadcastAngerTarget` calls the adult piglins around it
            // to the attacker, a brute's as a piglin's: the piglins and the brutes.
            broadcast_anger(m, w, by, events);
        }
    } else {
        m.ai.last_hurt_by = None;
    }
}
/// What a piglin, a brute or a hoglin handles before its goals run: the
/// retreats other mobs broadcast to it, the hit `wasHurtBy` reacts to and,
/// for a piglin, its celebration. `PiglinBruteAi.wasHurtBy` is
/// `PiglinAi.maybeRetaliate` too, so a brute's hit broadcasts its anger
/// from the tick that stores `NEARBY_ADULT_PIGLINS`.
pub fn before_goals(m: &mut Mob, w: &MobWorld, lr: &mut LevelRandom, events: &mut Vec<MobEvent>) {
    for (from, at) in std::mem::take(&mut m.extra.piglin.retreats) {
        retreat_from_nearest(m, w, lr, from, at);
    }
    if let Some(by) = m.ai.last_hurt_by
        && m.ai.last_hurt_by_time != m.extra.piglin.hurt_seen
    {
        m.extra.piglin.hurt_seen = m.ai.last_hurt_by_time;
        if m.species() == Species::Hoglin {
            hoglin_hurt(m, w, lr, events, by);
        } else {
            piglin_hurt(m, w, lr, events, by);
        }
    }
    if m.species() == Species::Piglin {
        celebrate(m, w);
    }
}
/// What kind of mob `who` is: none for the player.
fn species_of(w: &MobWorld, who: Who) -> Option<Species> {
    match who {
        Who::Player => None,
        Who::Mob(id) => w.seen(id).map(|s| s.species),
    }
}
/// What `SetWalkTargetAwayFrom.entity` walks away from.
#[derive(Clone, Copy, Debug)]
enum AwayFrom {
    /// The retreat activity's `AVOID_TARGET`.
    AvoidTarget,
    /// The idle activity's `NEAREST_VISIBLE_ADULT_PIGLIN` (a hoglin's).
    AdultPiglin,
}
/// `SetWalkTargetAwayFrom.entity(memory, speed, desiredDistance, interruptCurrentWalk)`:
/// closer than the desired distance to what it avoids, pick a spot away
/// from it and walk there, unless a walk is on and may not be interrupted.
/// A walk at the same speed whose spot lies away from it is left alone.
#[derive(Clone, Debug)]
struct WalkAway {
    from: AwayFrom,
    speed: f64,
    desired: f64,
    interrupt: bool,
}
impl WalkAway {
    fn retreat(speed: f64, desired: f64, interrupt: bool) -> Self {
        Self {
            from: AwayFrom::AvoidTarget,
            speed,
            desired,
            interrupt,
        }
    }
    fn adult_piglin(speed: f64, desired: f64, interrupt: bool) -> Self {
        Self {
            from: AwayFrom::AdultPiglin,
            speed,
            desired,
            interrupt,
        }
    }
    /// Where the avoided entity stands, while the activity this behaviour
    /// belongs to is the active one.
    fn source(&self, m: &Mob, w: &MobWorld) -> Option<Vec3> {
        let b = &m.extra.piglin;
        match self.from {
            AwayFrom::AvoidTarget if b.activity == Activity::Avoid => b.avoid.map(|a| a.at),
            AwayFrom::AdultPiglin if b.activity == Activity::Idle && !m.is_baby() => b
                .nearest_piglin
                .and_then(|id| w.seen(id))
                .map(|s| s.position),
            _ => None,
        }
    }
    /// One run of the behaviour: whether it sets a new walk target, which
    /// it leaves as the path in `pending_path`.
    fn step(&self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(from) = self.source(m, cx.w) else {
            return false;
        };
        let walking = !m.ai.nav.is_done();
        if walking && !self.interrupt {
            return false;
        }
        if m.distance_sqr(from) >= self.desired * self.desired {
            return false;
        }
        if walking
            && m.ai.nav.speed_modifier == self.speed
            && let Some(end) = m.ai.nav.path.as_ref().and_then(|p| p.end())
        {
            let (cx0, cy0, cz0) = (
                f64::from(end.x) + 0.5 - m.position.x,
                f64::from(end.y) - m.position.y,
                f64::from(end.z) + 0.5 - m.position.z,
            );
            let (ax, ay, az) = (
                from.x - m.position.x,
                from.y - m.position.y,
                from.z - m.position.z,
            );
            if cx0 * ax + cy0 * ay + cz0 * az < 0.0 {
                return false;
            }
        }
        let away = [from.x, from.y, from.z];
        for _ in 0..10 {
            if let Some(p) = m.land_random_pos_away(cx.w, 16, 7, away) {
                let at = [
                    p[0].floor() as i32,
                    p[1].floor() as i32,
                    p[2].floor() as i32,
                ];
                m.ai.pending_path = m.create_path_to(cx.w, at, 0);
                return m.ai.pending_path.is_some();
            }
        }
        false
    }
}
impl Goal for WalkAway {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.step(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.source(m, cx.w).is_some() && !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, self.speed);
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if self.step(m, cx) {
            let path = m.ai.pending_path.take();
            m.nav_move_to_path(cx.w, path, self.speed);
        }
    }
}
/// A goal of the idle and fight activities: it waits while the brain is in
/// the retreat activity.
#[derive(Clone, Debug)]
struct NotRetreating<G>(G);
impl<G: Goal + Clone + 'static> Goal for NotRetreating<G> {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.extra.piglin.activity != Activity::Avoid && self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.extra.piglin.activity != Activity::Avoid && self.0.can_continue(m, cx)
    }
    fn interruptable(&self) -> bool {
        self.0.interruptable()
    }
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx)
    }
}

/// A goal of the fight activity: `HoglinAi.updateActivity` runs after the
/// brain, so a hoglin given a target fights from the next tick on (here
/// `brain_step` runs after the goals). The goal may start a tick early, as
/// the goal selector picks new goals every other tick only and the brain
/// every tick, but it acts only once the activity is fight.
#[derive(Clone, Debug)]
struct InFight<G>(G);
impl<G: Goal + Clone + 'static> Goal for InFight<G> {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx)
    }
    fn interruptable(&self) -> bool {
        self.0.interruptable()
    }
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if m.extra.piglin.activity == Activity::Fight {
            self.0.tick(m, cx)
        }
    }
}

/// A goal of the idle and avoid activities' movement: the ride activity has
/// none of it (`PiglinAi.initRideHoglinActivity`), so it waits while the
/// brain is in the ride activity.
#[derive(Clone, Debug)]
struct NotRiding<G>(G);
impl<G: Goal + Clone + 'static> Goal for NotRiding<G> {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.extra.piglin.activity != Activity::Ride && self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.extra.piglin.activity != Activity::Ride && self.0.can_continue(m, cx)
    }
    fn interruptable(&self) -> bool {
        self.0.interruptable()
    }
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx)
    }
}

/// Whether a player target still stands: `findNearestValidAttackTarget`
/// picks one — `check_target` asks it before dropping the target when the anger
/// or universal anger runs out.
fn hostile_to_player(m: &Mob, w: &MobWorld) -> bool {
    // `StartAttacking` is in the idle and celebrate activities, not in the retreat.
    if m.is_baby() || m.extra.piglin.activity == Activity::Avoid {
        return false;
    }
    match m.species() {
        // `findNearestValidAttackTarget`: the `ANGRY_AT` player, then while
        // `UNIVERSAL_ANGER` lasts the nearest visible attackable player, then
        // one not wearing gold.
        Species::Piglin => {
            (m.extra.anger > 0 && m.extra.piglin.angry_at == Some(Who::Player))
                || m.extra.piglin.universal_anger > 0
                || w.selected_player().is_some_and(|p| !p.gold_armor)
        }
        _ => true,
    }
}
/// `Sensing.hasLineOfSight` for the player, in the shape a `when` gate (a
/// shared `&Mob`) can ask: the seen cache `sees` fills, else the same ray.
fn sees_player(m: &Mob, w: &MobWorld) -> bool {
    if let Some(v) = m.ai.seen_cache.iter().find(|(k, _)| *k == Who::Player) {
        return v.1;
    }
    if super::ravager::blind(m) {
        return false;
    }
    let Some(t) = w.target_info(Who::Player) else {
        return false;
    };
    let eye = Vec3::new(m.position.x, m.eye_y(), m.position.z);
    w.line_of_sight_for(
        Some(m.position.y),
        eye,
        Vec3::new(t.position.x, t.eye_y, t.position.z),
    )
}
/// `Sensor.isEntityAttackableIgnoringLineOfSight` for the player, in the
/// shape a `when` gate (a shared `&Mob`) can ask: alive, not a spectator or
/// creative, not spared, no ally, within the follow range scaled by the
/// player's visibility (`TargetingConditions`: max(range * visibility, 2)),
/// except for the current attack target, which ignores invisibility testing.
fn player_attackable_ignoring_los(m: &Mob, w: &MobWorld) -> bool {
    let Some(p) = w.selected_player() else {
        return false;
    };
    if !p.alive
        || p.spectator
        || p.creative
        || p.hidden
        || m.spares_players(w)
        || p.allies.contains(&m.id)
    {
        return false;
    }
    let visibility = if m.ai.target == Some(Who::Player) {
        1.0
    } else {
        w.player_visibility(p, m.id, p.visibility_percent(&m.kind.id))
    };
    let range = (m.attrs.follow_range * visibility).max(2.0);
    m.distance_sqr(p.position) <= range * range
}
/// `PlayerSensor`'s `NEAREST_VISIBLE_ATTACKABLE_PLAYER` for the one player:
/// attackable ignoring line of sight, and in sight.
fn player_visible_attackable(m: &Mob, w: &MobWorld) -> bool {
    player_attackable_ignoring_los(m, w) && sees_player(m, w)
}
/// The `ANGRY_AT` player, while the anger lasts and it stays attackable
/// ignoring line of sight: the first branch of both find-target functions.
fn angry_player_valid(m: &Mob, w: &MobWorld) -> bool {
    m.extra.anger > 0
        && m.extra.piglin.angry_at == Some(Who::Player)
        && player_attackable_ignoring_los(m, w)
}
/// An `ANGRY_AT` mob, while the anger lasts and it stays attackable ignoring
/// line of sight. While one stands, `findNearestValidAttackTarget` returns
/// it ahead of every player and nemesis branch.
fn angry_mob_valid(m: &Mob, w: &MobWorld) -> bool {
    if m.extra.anger <= 0 {
        return false;
    }
    let Some(Who::Mob(id)) = m.extra.piglin.angry_at else {
        return false;
    };
    let Some(s) = w.seen(id) else {
        return false;
    };
    let range = m.attrs.follow_range;
    // The scaled range of `TargetingConditions`, as `reach_sqr` computes it
    // for a mob target — unless the angry mob is also the current attack
    // target, which `isEntityAttackableIgnoringLineOfSight` tests with
    // invisibility testing ignored.
    let reach = if m.ai.target == Some(Who::Mob(id)) {
        range.max(2.0).powi(2)
    } else {
        w.reach_sqr(id, m, range)
    };
    s.alive
        && !s.playing_dead
        && !m.spares_target(w, Who::Mob(id))
        && m.distance_sqr(s.position) <= reach
}
/// `StartAttacking`'s own gates for a piglin, shared by its player and
/// nemesis goals: an adult, not retreating, not next to a zombified piglin
/// (`findNearestValidAttackTarget` is empty while one is within 6 blocks),
/// and no `ANGRY_AT` mob ahead of them.
fn piglin_attack_gate(m: &Mob, w: &MobWorld) -> bool {
    !m.is_baby()
        && m.extra.piglin.activity != Activity::Avoid
        && near_zombified(m, w).is_none()
        && !angry_mob_valid(m, w)
}
/// `PiglinAi.findNearestValidAttackTarget`'s branches before the nemesis,
/// in order: the `ANGRY_AT` mob or player (attackable ignoring line of
/// sight), then under `UNIVERSAL_ANGER` the nearest visible attackable
/// player. None while next to a zombified piglin, a baby or retreating:
/// the whole function is empty then.
fn piglin_angry_branch(m: &Mob, w: &MobWorld) -> Option<Who> {
    if m.is_baby() || m.extra.piglin.activity == Activity::Avoid || near_zombified(m, w).is_some() {
        return None;
    }
    if angry_mob_valid(m, w) {
        return m.extra.piglin.angry_at;
    }
    if angry_player_valid(m, w) {
        return Some(Who::Player);
    }
    if m.extra.piglin.universal_anger > 0 && player_visible_attackable(m, w) {
        return Some(Who::Player);
    }
    None
}
/// `PiglinBruteAi.findNearestValidAttackTarget`'s first branch: the
/// `ANGRY_AT` mob or player, attackable ignoring line of sight.
fn brute_angry_branch(m: &Mob, w: &MobWorld) -> Option<Who> {
    if angry_mob_valid(m, w) {
        return m.extra.piglin.angry_at;
    }
    if angry_player_valid(m, w) {
        return Some(Who::Player);
    }
    None
}
/// The anger branches of both find-target functions, taken ignoring line of
/// sight within the visibility-scaled range, as `StartAttacking` takes the
/// returned entity; a `NearestTarget` player goal would ask for sight and
/// leave an unseen angry target to block every lower branch untaken. The
/// universal-anger player is the branch's visible exception: kept only in
/// sight, like the goal it replaces.
#[derive(Clone, Debug)]
struct AngryTarget {
    branch: fn(&Mob, &MobWorld) -> Option<Who>,
    found: Option<Who>,
    st: TargetState,
}
impl AngryTarget {
    fn new(branch: fn(&Mob, &MobWorld) -> Option<Who>) -> Self {
        let mut st = TargetState::default();
        st.unseen_memory = 60;
        Self {
            branch,
            found: None,
            st,
        }
    }
}
impl Goal for AngryTarget {
    goal_clone!();
    fn flags(&self) -> u8 {
        TARGET
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `NearestTarget`'s interval: the branch is re-asked at the cadence
        // the other target goals use.
        if m.random.next_int_bound(reduced(10)).unwrap_or(1) != 0 {
            return false;
        }
        self.found = (self.branch)(m, cx.w);
        self.found.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let angry = match m.ai.target {
            Some(Who::Player) => angry_player_valid(m, cx.w),
            Some(Who::Mob(_)) => angry_mob_valid(m, cx.w),
            None => false,
        };
        target_continue(&mut self.st, !angry, m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, self.found);
        let mut st = TargetState::default();
        st.unseen_memory = 60;
        self.st = st;
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, None);
    }
}
/// The nemesis branch: after the anger branches, before the gold-less player.
/// The suppressions ask whether a higher branch *stands*, not whether its
/// goal's interval roll fires this tick, so a missed roll cannot invert
/// the order.
fn piglin_nemesis_gate(m: &Mob, w: &MobWorld) -> bool {
    piglin_attack_gate(m, w)
        && !angry_player_valid(m, w)
        && !(m.extra.piglin.universal_anger > 0 && player_visible_attackable(m, w))
}
/// The last branch: the sensed player not wearing gold, suppressed while a
/// sensed nemesis stands (the nemesis branch is first in vanilla).
fn piglin_gold_less_player(m: &Mob, w: &MobWorld) -> bool {
    piglin_attack_gate(m, w)
        && m.extra
            .piglin
            .gold_less_player
            .is_some_and(|uuid| w.selected_player().is_some_and(|p| p.uuid == uuid))
        && !angry_player_valid(m, w)
        && !(m.extra.piglin.universal_anger > 0 && player_visible_attackable(m, w))
        && m.extra.piglin.nemesis.is_none()
}
/// The nemesis branch as a target goal: acquires through
/// [`piglin_nemesis_branch`], so the target it takes is the one
/// `piglin_is_nearest_valid_attack_target` keeps — a plain
/// `NearestTarget` live scan orders from the eyes and could take (and
/// keep re-taking) a nemesis the sensed memory, ordered from the feet,
/// ranks behind another. Sight is required to keep the target, as the
/// `NearestTarget` goal it replaces required it.
#[derive(Clone, Debug)]
struct NemesisTarget {
    found: Option<Who>,
    st: TargetState,
}
impl NemesisTarget {
    fn new() -> Self {
        let mut st = TargetState::default();
        st.unseen_memory = 60;
        Self { found: None, st }
    }
}
impl Goal for NemesisTarget {
    goal_clone!();
    fn flags(&self) -> u8 {
        TARGET
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.random.next_int_bound(reduced(10)).unwrap_or(1) != 0 {
            return false;
        }
        if !piglin_nemesis_gate(m, cx.w) {
            return false;
        }
        self.found = piglin_nemesis_branch(m, cx.w);
        self.found.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        target_continue(&mut self.st, true, m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, self.found);
        let mut st = TargetState::default();
        st.unseen_memory = 60;
        self.st = st;
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.w, None);
    }
}
/// The live scan shared by piglins and brutes, which [`piglin_nemesis_branch`] falls
/// back to when no sensed nemesis stands: the nearest wither skeleton or
/// wither in reach and in sight, targetable and not allied, ordered from
/// the eyes. `piglin_sense`'s `NEAREST_VISIBLE_NEMESIS` memory is the
/// sensed form of the same list; the scan covers a nemesis that appears
/// between sensor ticks.
fn nearest_visible_nemesis(m: &mut Mob, w: &MobWorld) -> Option<Who> {
    let range = m.attrs.follow_range;
    let pos = Vec3::new(m.position.x, m.eye_y(), m.position.z);
    let id = m.id;
    let teams = &w.teams;
    let own = teams.of(Who::Mob(id));
    w.nearby_species(
        pos,
        range,
        &[Species::WitherSkeleton, Species::Wither],
        move |s| {
            s.id != id
                && matches!(s.species, Species::WitherSkeleton | Species::Wither)
                && s.targetable
                && !s.playing_dead
                && (own.is_none()
                    || !crate::scoreboard::teams_allied(own, teams.of(Who::Mob(s.id))))
        },
    )
    .find(|s| {
        m.distance_sqr(s.position) <= w.reach_sqr(s.id, m, range) && m.sees(w, Who::Mob(s.id))
    })
    .map(|s| Who::Mob(s.id))
}
/// `findNearestValidAttackTarget`'s nemesis branch, shared by the finder
/// and the nemesis target goal so acquisition and the held-target check
/// cannot disagree: the sensed `NEAREST_VISIBLE_NEMESIS` while it still
/// stands, else the live scan. The sensor orders by distance from the
/// feet while the goal's live scan orders from the eyes, so on uneven
/// ground they can name different nemeses; preferring the sensed one in
/// both keeps the acquired target the one the check keeps.
fn piglin_nemesis_branch(m: &mut Mob, w: &MobWorld) -> Option<Who> {
    if let Some(nemesis @ Who::Mob(id)) = m.extra.piglin.nemesis
        && w.seen(id)
            .is_some_and(|s| s.alive && s.targetable && !s.playing_dead)
    {
        return Some(nemesis);
    }
    nearest_visible_nemesis(m, w)
}
/// `PiglinAi.findNearestValidAttackTarget`, whole and in its order: empty
/// while a zombified piglin is near, else the `ANGRY_AT` entity attackable
/// ignoring line of sight, else under `UNIVERSAL_ANGER` the nearest visible
/// attackable player, else the sensed `NEAREST_VISIBLE_NEMESIS`, else the
/// sensed player not wearing gold while it stays attackable.
fn piglin_find_nearest_valid_attack_target(m: &mut Mob, w: &MobWorld) -> Option<Who> {
    if near_zombified(m, w).is_some() {
        return None;
    }
    if angry_mob_valid(m, w) {
        return m.extra.piglin.angry_at;
    }
    if angry_player_valid(m, w) {
        return Some(Who::Player);
    }
    if m.extra.piglin.universal_anger > 0 && player_visible_attackable(m, w) {
        return Some(Who::Player);
    }
    // `NEAREST_VISIBLE_NEMESIS`: sensed first, else the live scan — the
    // same branch the nemesis goal acquires with.
    if let Some(nemesis) = piglin_nemesis_branch(m, w) {
        return Some(nemesis);
    }
    // `NEAREST_TARGETABLE_PLAYER_NOT_WEARING_GOLD`, rechecked as
    // `Sensor.isEntityAttackable` (sight included) rechecks it in vanilla.
    if m.extra
        .piglin
        .gold_less_player
        .is_some_and(|uuid| w.selected_player().is_some_and(|p| p.uuid == uuid))
        && attackable(m, w, Who::Player, true)
    {
        return Some(Who::Player);
    }
    None
}
/// `PiglinAi.isNearestValidAttackTarget`: the held target is the one
/// `findNearestValidAttackTarget` now picks.
fn piglin_is_nearest_valid_attack_target(m: &mut Mob, w: &MobWorld) -> bool {
    m.ai.target.is_some() && piglin_find_nearest_valid_attack_target(m, w) == m.ai.target
}
/// `PiglinBruteAi.findNearestValidAttackTarget` for the player: the nearest
/// visible attackable player, unless an `ANGRY_AT` mob stands ahead of it.
fn brute_player_gate(m: &Mob, w: &MobWorld) -> bool {
    !angry_mob_valid(m, w)
}
/// The brute's nemesis branch: after its anger and player branches, so it
/// is suppressed while a visible attackable player stands, whatever the
/// player goal's interval roll.
fn brute_nemesis_gate(m: &Mob, w: &MobWorld) -> bool {
    !angry_mob_valid(m, w) && !angry_player_valid(m, w) && !player_visible_attackable(m, w)
}
/// `PiglinBruteAi.findNearestValidAttackTarget`, whole and in its order:
/// the `ANGRY_AT` entity attackable ignoring line of sight, else the
/// nearest visible attackable player, else the nearest visible nemesis.
fn brute_find_nearest_valid_attack_target(m: &mut Mob, w: &MobWorld) -> Option<Who> {
    brute_angry_branch(m, w)
        .or_else(|| player_visible_attackable(m, w).then_some(Who::Player))
        .or_else(|| nearest_visible_nemesis(m, w))
}
/// `PiglinBruteAi.isNearestValidAttackTarget`: the held target is the one
/// `findNearestValidAttackTarget` now picks.
fn brute_is_nearest_valid_attack_target(m: &mut Mob, w: &MobWorld) -> bool {
    m.ai.target.is_some() && brute_find_nearest_valid_attack_target(m, w) == m.ai.target
}
/// `BackUpIfTooClose.create(5, 0.75)` of `PiglinAi.initFightActivity`, behind
/// `hasCrossbow`: with no walk target and the attack target in sight within 5
/// blocks, look at it and strafe backwards every tick. It takes no flags so the
/// crossbow goal keeps aiming meanwhile.
#[derive(Clone, Debug)]
struct BackUpIfTooClose;
impl BackUpIfTooClose {
    fn too_close(m: &mut Mob, cx: &mut Cx) -> Option<[f64; 3]> {
        if m.extra.main_hand_id() != Some("minecraft:crossbow") || !m.ai.nav.is_done() {
            return None;
        }
        let who = m.ai.target?;
        let t = cx.w.target_info(who)?;
        if !t.position.closer_than(m.position, 5.0) || !m.sees(cx.w, who) {
            return None;
        }
        Some([t.position.x, t.eye_y, t.position.z])
    }
}
impl Goal for BackUpIfTooClose {
    goal_clone!();
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        Self::too_close(m, cx).is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.can_use(m, cx)
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(eye) = Self::too_close(m, cx) else {
            return;
        };
        m.look_at(eye);
        m.ai.mov.strafe(-0.75, 0.0);
        m.yaw = super::control::rotate_if_necessary(m.yaw, m.head_yaw, 0.0);
    }
}

/// The melee fight activity's walk sink. Unlike `MeleeAttackGoal`, it tries
/// the next walk after the last one ends even if the target has not moved.
#[derive(Clone, Debug, Default)]
struct FightMelee {
    walk: bool,
    path_target: [i32; 3],
    path_end: Option<i64>,
    retry: i32,
    next_attack: i64,
}

/// `StopAttackingIfTargetInvalid.isTiredOfTryingToReachTarget`: the
/// can't-reach time is over 200 ticks old.
fn tired_of_reaching(m: &Mob, cx: &Cx) -> bool {
    m.extra
        .piglin
        .cant_reach_since
        .is_some_and(|since| cx.w.game_time - since > 200)
}

impl FightMelee {
    /// `MoveToTargetSink.tryComputePath`: even a partial path is usable; only
    /// a missing one calls for a random step towards the target. The primary
    /// path's reach decides `CANT_REACH_WALK_TARGET_SINCE`: a reaching path
    /// erases it, any other outcome stamps it (once) with this tick.
    fn path_to_target(m: &mut Mob, cx: &mut Cx, block: [i32; 3]) -> Option<super::path::Path> {
        let primary = m.create_path_to(cx.w, block, 0);
        let can_reach = primary.as_ref().is_some_and(|p| p.reached);
        let path = primary.or_else(|| {
            let toward = [
                f64::from(block[0]) + 0.5,
                f64::from(block[1]),
                f64::from(block[2]) + 0.5,
            ];
            let step = m.default_random_pos_towards(cx.w, 10, 7, toward, f64::from(PI / 2.0))?;
            m.create_path_to(cx.w, block_of(Vec3::new(step[0], step[1], step[2])), 0)
        });
        if can_reach {
            m.extra.piglin.cant_reach_since = None;
        } else if m.extra.piglin.cant_reach_since.is_none() {
            m.extra.piglin.cant_reach_since = Some(cx.w.game_time);
        }
        path
    }

    /// `MoveToTargetSink.checkExtraStartConditions`: core tries the walk
    /// queued by fight last tick, before fight updates that memory again.
    fn try_start_walk(&mut self, m: &mut Mob, cx: &mut Cx, block: [i32; 3], reached: bool) {
        // `MoveToTargetSink.checkExtraStartConditions`: a reached target
        // erases the can't-reach time even with no path under way, so a
        // target that comes to the piglin is not dropped by an old stamp.
        if reached {
            m.extra.piglin.cant_reach_since = None;
        }
        if self.path_end.is_some() || !self.walk {
            return;
        }
        if self.retry > 0 {
            self.retry -= 1;
        } else if !reached && let Some(path) = Self::path_to_target(m, cx, block) {
            let duration = 150 + cx.level.random().next_int_bound(101).unwrap_or(0);
            self.path_end = Some(cx.w.game_time + i64::from(duration));
            self.path_target = block;
            m.nav_move_to_path(cx.w, Some(path), 1.0);
        }
    }

    /// `MoveToTargetSink.tick`: an active path is kept until it ends, the
    /// walk is erased, or the live target has moved more than two blocks.
    fn tick_walk(&mut self, m: &mut Mob, cx: &mut Cx, block: [i32; 3], reached: bool) {
        let Some(end) = self.path_end else { return };
        if cx.w.game_time > end || m.ai.nav.is_done() || !self.walk || reached {
            // A reached walk erases the can't-reach time (`checkExtraStartConditions`).
            if reached {
                m.extra.piglin.cant_reach_since = None;
            }
            if self.walk && !reached && m.ai.nav.stuck {
                self.retry = cx.level.random().next_int_bound(40).unwrap_or(0);
            }
            self.path_end = None;
            self.walk = false;
            m.nav_stop();
        } else if block
            .into_iter()
            .zip(self.path_target)
            .map(|(a, b)| (f64::from(a) - f64::from(b)).powi(2))
            .sum::<f64>()
            > 4.0
            && let Some(path) = Self::path_to_target(m, cx, block)
        {
            self.path_target = block;
            m.nav_move_to_path(cx.w, Some(path), 1.0);
        }
    }
}

impl Goal for FightMelee {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn name(&self) -> &'static str {
        "MeleeAttack"
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.target_info(cx.w).is_some_and(|t| {
            t.alive && t.can_be_seen_as_enemy && !t.creative && m.within_home_at(t.position)
        })
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `StopAttackingIfTargetInvalid`: tired of trying to reach the target.
        !tired_of_reaching(m, cx) && self.can_use(m, cx)
    }
    fn start(&mut self, m: &mut Mob, _cx: &mut Cx) {
        // `StartAttacking` setting the target erased the can't-reach time.
        m.extra.piglin.cant_reach_since = None;
        m.ai.aggressive = true;
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        // `StopAttackingIfTargetInvalid`: a creative player is no target, and
        // neither is one the piglin has given up reaching.
        if tired_of_reaching(m, cx)
            || m.target_info(cx.w)
                .is_some_and(|t| t.is_player && t.creative)
        {
            m.set_ai_target(cx.w, None);
        }
        self.path_end = None;
        self.walk = false;
        m.ai.aggressive = false;
        m.nav_stop();
    }
    fn every_tick(&self) -> bool {
        true
    }
    /// `SetWalkTargetFromAttackTargetIfTargetOutOfReach.create`: stop walking
    /// only when the attack target is both visible and within attack range.
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(who) = m.ai.target else { return };
        let Some(t) = cx.w.target_info(who) else {
            return;
        };
        let block = block_of(t.position);
        let reached = block == block_of(m.position);
        self.try_start_walk(m, cx, block, reached);

        m.look_at_speed([t.position.x, t.eye_y, t.position.z], 30.0, 30.0);
        // `SetWalkTargetFromAttackTargetIfTargetOutOfReach`: the walk stops
        // only at attack range. This goal's production users are a melee
        // piglin (`NoMeleeWithSpear` keeps it off while a crossbow is held;
        // the crossbow piglin's walk-stop is `crossbow_goal`'s) and a brute
        // (`Mob.canUseNonMeleeWeapon` is always false), so for both the
        // attack range is melee range.
        let can_hit = m.sees(cx.w, who) && m.within_melee_range(cx.w, &t);
        self.walk = !can_hit;
        // `MeleeAttack.create(20)`: the memory expires on the 21st tick.
        let now = i64::from(m.age);
        if can_hit && now >= self.next_attack {
            self.next_attack = now + 21;
            m.swing();
            super::ai::do_hurt_target(m, who, cx);
        }
        self.tick_walk(m, cx, block, reached);
    }
}

pub fn register_piglin(m: &mut Mob) {
    // `AbstractPiglin.<init>`: a piglin's navigation opens doors.
    m.ai.nav.can_open_doors = true;
    let g = &mut m.ai.goals;
    // `PiglinAi` has no `FloatGoal`: a piglin sinks in water.
    // `PiglinAi.initCoreActivity`: `InteractWithDoor.create()`.
    g.add(0, super::doors::InteractWithDoor::default());
    g.add(1, Admire);
    g.add(1, AdmireSeen);
    // `PiglinAi.initRetreatActivity`: `SetWalkTargetAwayFrom.entity(AVOID_TARGET, 1.0, 12, true)`.
    g.add(2, WalkAway::retreat(1.0, 12.0, true));
    // Registered before the spawn weapon is equipped, so the goal checks the
    // held item itself (it only starts while a crossbow is in the main hand).
    g.add(3, super::illager::crossbow_goal(1.0, 8.0));
    g.add(3, BackUpIfTooClose);
    // `PiglinAi.initFightActivity`: the spear behaviours come before the melee
    // one, which is `create(20)`.
    g.add(3, super::spear_use::PiglinSpear::new());
    g.add(3, super::spear_use::NoMeleeWithSpear(FightMelee::default()));
    g.add(4, NotRiding(PiglinAvoidRepellent));
    g.add(4, GoToWantedItem);
    g.add(4, Celebrate);
    // `PiglinAi.createIdleMovementBehaviors`: `InteractWith.of(PIGLIN, 8,
    // INTERACTION_TARGET, 0.6, 2)` ahead of the plain stroll.
    g.add(5, NotRiding(BruteVisit::new(Species::Piglin)));
    // The idle movement behaviours are one weighted `RunOne` in vanilla
    // (stroll 2 / look-target walk 2 / do nothing 1, plus the InteractWith
    // visit): modelled by `IdleMovement`, not a fixed goal order.
    g.add(
        5,
        NotRiding(IdleMovement::new(
            Stroll::avoiding_water(0.6),
            WalkToLookTarget::new(0.6, true),
            i64::from(m.id),
        )),
    );
    g.add(5, LookAtLoved);
    g.add(6, LookAtPlayer::new(8.0));
    g.add(7, RandomLookAround::default());
    // No `alert()`: `piglin_hurt` calls the others (`PiglinAi.broadcastAngerTarget`),
    // and only the adults. A baby never fights a player.
    let mut hurt = HurtByTarget::new();
    hurt.ignore = vec![Species::Piglin, Species::PiglinBrute];
    m.ai.targets.add(1, hurt);
    // `PiglinAi.findNearestValidAttackTarget`, in its order: the `ANGRY_AT`
    // mob or player and the universal-anger player, then a nemesis, then a
    // player not wearing gold.
    m.ai.targets.add(2, AngryTarget::new(piglin_angry_branch));
    m.ai.targets.add(3, NemesisTarget::new());
    m.ai.targets
        .add(4, NearestTarget::player(true).when(piglin_gold_less_player));
    m.ai.targets.add(5, HuntHoglin::default());
    delay_sensors(m);
}
/// `StartHuntingHoglin`: an adult piglin that is not angry, has not hunted
/// recently and sees no adult piglin that has, goes for the nearest adult
/// hoglin it sees; then it and the adult piglins near it wait before the next
/// hunt, and the others join in (`broadcastAngerTarget`).
#[derive(Clone, Debug)]
struct HuntHoglin {
    found: Option<u32>,
    st: TargetState,
}
impl Default for HuntHoglin {
    fn default() -> Self {
        let mut st = TargetState::default();
        st.unseen_memory = 60;
        Self { found: None, st }
    }
}
impl Goal for HuntHoglin {
    goal_clone!();
    fn flags(&self) -> u8 {
        TARGET
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.is_baby()
            || m.extra.piglin.hunted_recently()
            || m.extra.anger > 0
            || m.ai.target.is_some()
            || m.extra.piglin.activity == Activity::Avoid
            || m.extra.piglin.cannot_hunt
        {
            return false;
        }
        let range = m.attrs.follow_range;
        let pos = Vec3::new(m.position.x, m.eye_y(), m.position.z);
        let id = m.id;
        // A gold farm holds no hoglin at all: the crowd of piglins is asked only when there is
        // one to hunt, and only hoglins are `huntable`.
        let hoglin = &[Species::Hoglin];
        if cx
            .w
            .nearest_species(pos, range, hoglin, |s| s.huntable)
            .is_none()
        {
            return false;
        }
        if cx.w.any_nearby(pos, range, |s| {
            s.id != id && s.species == Species::Piglin && !s.baby && s.hunted_recently
        }) {
            return false;
        }
        // PiglinSpecificSensor: only a hoglin that `canBeHunted`.
        self.found =
            cx.w.nearest_species(pos, range, hoglin, |s| {
                s.huntable
                    && m.distance_sqr(s.position) <= range * range
                    && m.sees(cx.w, Who::Mob(s.id))
            })
            .map(|s| s.id);
        self.found.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        target_continue(&mut self.st, true, m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(hoglin) = self.found else { return };
        let super::TargetChange::Set(Some(target)) =
            cx.w.change_target(m, true, Some(Who::Mob(hoglin)))
        else {
            return;
        };
        m.ai.target = Some(target);
        // `StartHuntingHoglin`: `setAngerTarget` on the hoglin (which also
        // bars the next hunt while the anger stands, like `ANGRY_AT`).
        let target_species = match target {
            Who::Mob(id) => cx.w.seen(id).map(|s| s.species),
            Who::Player => None,
        };
        set_anger_target(
            m,
            target,
            (target_species == Some(Species::Hoglin)).then(|| cx.level.random()),
        );
        // StartHuntingHoglin explicitly renews the hunter's wait after
        // setAngerTarget, then broadcasts anger before renewing visible adults.
        dont_hunt_for_a_while(m, cx.level.random());
        let Who::Mob(hoglin) = target else { return };
        for &mob in &m.extra.piglin.nearby_adults {
            if cx.w.seen(mob).is_some_and(|s| {
                s.alive
                    && s.species == Species::Piglin
                    && !s.cannot_hunt
                    && recipient_attackable(s, cx.w, target)
            }) {
                cx.events.push(MobEvent::HuntHoglin {
                    mob,
                    target: hoglin,
                });
            }
        }
        for &mob in &m.extra.piglin.adults {
            cx.events.push(MobEvent::PiglinHuntWait { mob });
        }
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let super::TargetChange::Set(target) = cx.w.change_target(m, true, None) {
            m.ai.target = target;
        }
    }
}
pub fn register_brute(m: &mut Mob) {
    delay_sensors(m);
    let g = &mut m.ai.goals;
    // `PiglinBruteAi` has no `FloatGoal`: a brute sinks in water.
    // `PiglinBruteAi.initFightActivity`: `MeleeAttack.create(20)` plain.
    // Its holding-a-usable-non-melee-weapon test asks
    // `Mob.canUseNonMeleeWeapon`, false on `Mob` and never overridden by
    // `PiglinBrute` (only `Piglin` overrides it), so no weapon test applies
    // to a brute, crossbow in hand or not.
    g.add(2, FightMelee::default());
    // `PiglinBruteAi.createIdleMovementBehaviors`: `InteractWith` visits to a
    // piglin and to a brute ahead of `StrollToPoi(HOME, 0.6, 2, 100)`, so a brute
    // that drifts off walks back to the spot `initMemories` remembered for it.
    g.add(5, BruteVisit::new(Species::Piglin));
    g.add(5, BruteVisit::new(Species::PiglinBrute));
    g.add(5, BruteStrollHome { next_ok: 0 });
    g.add(5, Stroll::avoiding_water(0.6));
    g.add(6, LookAtPlayer::new(8.0));
    // No `alert()`: `PiglinBruteAi.wasHurtBy` (`maybeRetaliate`, in
    // `before_goals`) calls the piglins and brutes of `NEARBY_ADULT_PIGLINS`
    // itself; a species-only alert here would duplicate that for brutes
    // and miss the piglins. The goal still takes the attacker as target.
    let mut hurt = HurtByTarget::new();
    hurt.ignore = vec![Species::Piglin, Species::PiglinBrute];
    m.ai.targets.add(1, hurt);
    // `PiglinBruteAi.findNearestValidAttackTarget`, in its order: the
    // `ANGRY_AT` mob or player, then the nearest visible attackable player,
    // then a nemesis (a wither skeleton or the wither).
    m.ai.targets.add(2, AngryTarget::new(brute_angry_branch));
    m.ai.targets
        .add(3, NearestTarget::player(true).when(brute_player_gate));
    m.ai.targets.add(
        4,
        NearestTarget::species(&[Species::WitherSkeleton, Species::Wither], true)
            .when(brute_nemesis_gate),
    );
}
/// `PiglinBruteAi.HOME_CLOSE_ENOUGH_DISTANCE`: how near home the walk target
/// counts as arrived.
const HOME_CLOSE_ENOUGH: i32 = 2;
/// `PiglinBruteAi.HOME_TOO_FAR_DISTANCE`: past this the memory is no help.
const HOME_TOO_FAR: f64 = 100.0;
/// One candidate of the idle movement `RunOne`.
#[derive(Clone, Debug)]
enum IdleKid {
    Stroll(Stroll),
    Walk(WalkToLookTarget),
    /// `DoNothing(30, 60)`: a pause the shuffle can pick like any behaviour.
    Pause,
}

/// The piglin/hoglin idle movement behaviours as one goal: `RunOne` shuffles
/// its candidates by weight (stroll 2, look-target walk 2, do nothing 1)
/// every time the mob is idle and the first that may start runs â€” so the
/// look-walk does not crowd out strolling and pauses the way a fixed goal
/// order ahead of the stroll would.
#[derive(Clone, Debug)]
struct IdleMovement {
    kids: Vec<(IdleKid, i32, f64)>,
    running: Option<usize>,
    pause_until: i64,
    random: horizon_core::random::LegacyRandom,
}
impl IdleMovement {
    fn new(stroll: Stroll, walk: WalkToLookTarget, seed: i64) -> Self {
        Self {
            kids: vec![
                (IdleKid::Stroll(stroll), 2, 0.0),
                (IdleKid::Walk(walk), 2, 0.0),
                (IdleKid::Pause, 1, 0.0),
            ],
            running: None,
            pause_until: 0,
            random: horizon_core::random::LegacyRandom::new(seed),
        }
    }
}
impl Goal for IdleMovement {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `ShufflingList.shuffle`: a fresh weight per entry, stable-sorted.
        for k in &mut self.kids {
            let r = self.random.next_float();
            k.2 = -horizon_core::jmath::pow(f64::from(r), f64::from(1.0_f32 / k.1 as f32));
        }
        self.kids.sort_by(|a, b| a.2.total_cmp(&b.2));
        for (i, kid) in self.kids.iter_mut().enumerate() {
            let ok = match &mut kid.0 {
                IdleKid::Stroll(s) => s.can_use(m, cx),
                IdleKid::Walk(w) => w.can_use(m, cx),
                IdleKid::Pause => true,
            };
            if ok {
                self.running = Some(i);
                return true;
            }
        }
        false
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        match self.running.and_then(|i| self.kids.get_mut(i)) {
            Some((IdleKid::Stroll(s), _, _)) => s.can_continue(m, cx),
            Some((IdleKid::Walk(w), _, _)) => w.can_continue(m, cx),
            Some((IdleKid::Pause, _, _)) => i64::from(m.age) < self.pause_until,
            None => false,
        }
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        match self.running.and_then(|i| self.kids.get_mut(i)) {
            Some((IdleKid::Stroll(s), _, _)) => s.start(m, cx),
            Some((IdleKid::Walk(w), _, _)) => w.start(m, cx),
            Some((IdleKid::Pause, _, _)) => {
                self.pause_until = i64::from(m.age)
                    + 30
                    + i64::from(cx.level.random().next_int_bound(31).unwrap_or(0));
            }
            None => {}
        }
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        match self.running.and_then(|i| self.kids.get_mut(i)) {
            Some((IdleKid::Stroll(s), _, _)) => s.tick(m, cx),
            Some((IdleKid::Walk(w), _, _)) => w.tick(m, cx),
            _ => {}
        }
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        match self.running.and_then(|i| self.kids.get_mut(i)) {
            Some((IdleKid::Stroll(s), _, _)) => s.stop(m, cx),
            Some((IdleKid::Walk(w), _, _)) => w.stop(m, cx),
            _ => {}
        }
        self.running = None;
    }
}

/// `SetWalkTargetFromLookTarget.create(speed, 3)` of the piglin and hoglin
/// idle movement behaviours: walk toward the nearest visible entity within
/// 8 blocks (the look target `SetEntityLookTarget` / `...Sometimes` picks),
/// unless already within 3 of it. The piglin form is gated on not seeing a
/// player holding a loved item; the hoglin form is not.
#[derive(Clone, Debug)]
struct WalkToLookTarget {
    speed: f64,
    loved_gate: bool,
    target: Option<Who>,
    /// The block the current walk targets (the look target's, refreshed in
    /// `tick` when it moves more than 2 blocks, as `MoveToTargetSink` does).
    target_block: Option<[i32; 3]>,
    /// `CANT_REACH_WALK_TARGET_SINCE` back-off: the game time before which a
    /// failed path search is not retried (by a random 0..39 ticks).
    next_ok: i64,
}
impl WalkToLookTarget {
    fn new(speed: f64, loved_gate: bool) -> Self {
        Self {
            speed,
            loved_gate,
            target: None,
            target_block: None,
            next_ok: 0,
        }
    }
    fn block_of(at: Vec3) -> [i32; 3] {
        [
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        ]
    }
    fn manhattan(a: [i32; 3], b: [i32; 3]) -> i32 {
        (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs()
    }
    fn at(who: Who, cx: &Cx) -> Option<Vec3> {
        match who {
            Who::Player => cx.w.selected_player().map(|p| p.position),
            Who::Mob(id) => cx.w.seen(id).map(|s| s.position),
        }
    }
}
impl Goal for WalkToLookTarget {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let (idle, sees_loved) = {
            let b = &m.extra.piglin;
            (b.activity == Activity::Idle, b.sees_loved)
        };
        if !idle || (self.loved_gate && sees_loved) {
            self.target = None;
            return false;
        }
        if cx.w.game_time < self.next_ok {
            return false;
        }
        // `living_near` is nearest-first, as the look behaviour's search is:
        // the nearest visible entity within 8 blocks is the look target, and
        // the close-enough gate below applies to it alone.
        let mut nearest = None;
        for who in living_near(m, cx.w) {
            let at = match who {
                Who::Player => cx.w.selected_player().map(|p| p.position),
                Who::Mob(id) => cx.w.seen(id).map(|s| s.position),
            };
            let Some(at) = at else { continue };
            if m.distance_sqr(at) > 8.0 * 8.0 {
                continue;
            }
            if visible(m, cx.w, who) {
                nearest = Some((who, at));
                break;
            }
        }
        let Some((who, at)) = nearest else {
            self.target = None;
            return false;
        };
        if m.distance_sqr(at) <= 3.0 * 3.0 {
            self.target = None;
            return false;
        }
        let block = Self::block_of(at);
        // Within the path's arrival tolerance (block-Manhattan) the path
        // would be just the current node: refuse it up front.
        if Self::manhattan(Self::block_of(m.position), block) <= 3 {
            self.target = None;
            return false;
        }
        m.ai.pending_path = m.create_path_to(cx.w, block, 3);
        match &m.ai.pending_path {
            Some(path) if path.nodes.len() > 1 => {
                self.target = Some(who);
                self.target_block = Some(block);
                true
            }
            // No path, or only the starting node: back off a random 0..39
            // ticks instead of re-searching every selector tick.
            _ => {
                self.next_ok =
                    cx.w.game_time + i64::from(cx.level.random().next_int_bound(40).unwrap_or(0));
                m.ai.pending_path = None;
                false
            }
        }
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `MoveToTargetSink.reachedTarget`: Manhattan blocks to the walk
        // target, with no cap on how far the target may meanwhile be.
        !m.ai.nav.is_done()
            && self
                .target_block
                .is_some_and(|pos| !super::brain::WalkTarget::new(pos, self.speed, 3).reached(m))
            && self.target.is_some_and(|who| Self::at(who, cx).is_some())
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, self.speed);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        // `MoveToTargetSink` re-paths when the target moved more than 2
        // blocks from the walk target it is following.
        let Some(who) = self.target else { return };
        let Some(at) = Self::at(who, cx) else {
            return;
        };
        let block = Self::block_of(at);
        if self
            .target_block
            .is_some_and(|from| Self::manhattan(from, block) > 2)
            && let Some(path) = m.create_path_to(cx.w, block, 3)
        {
            m.nav_move_to_path(cx.w, Some(path), self.speed);
            self.target_block = Some(block);
        }
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        self.target = None;
        self.target_block = None;
        m.nav_stop();
    }
}

/// `InteractWith.of(type, 8, INTERACTION_TARGET, 0.6, 2)` of
/// `PiglinBruteAi.createIdleMovementBehaviors`: the brute walks over to the
/// nearest visible mob of the given kind within 8 blocks, at speed 0.6, and
/// counts itself arrived within 2 blocks of it. (Vanilla also remembers the
/// target in `INTERACTION_TARGET` for the look behaviour; stopping at
/// arrival is the movement this goal drives.)
#[derive(Clone, Debug)]
struct BruteVisit {
    species: Species,
    target: Option<u32>,
}
impl BruteVisit {
    fn new(species: Species) -> Self {
        Self {
            species,
            target: None,
        }
    }
}
impl Goal for BruteVisit {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `living_near` is nearest-first, as the behaviour's search is: the
        // nearest visible mob of the kind within 8 blocks is the target, and
        // the arrival gates below apply to it alone.
        let mut nearest = None;
        for who in living_near(m, cx.w) {
            let Who::Mob(id) = who else { continue };
            let Some(seen) = cx.w.seen(id) else { continue };
            if seen.species != self.species || m.distance_sqr(seen.position) > 8.0 * 8.0 {
                continue;
            }
            if visible(m, cx.w, who) {
                nearest = Some((id, seen.position));
                break;
            }
        }
        let Some((id, at)) = nearest else {
            self.target = None;
            return false;
        };
        let block = [
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        ];
        // Already within 2 blocks, or within the path's arrival tolerance
        // (block-Manhattan, as the pathfinder measures it): starting would
        // accept a one-node path that goes nowhere and restart every tick.
        let from = [
            m.position.x.floor() as i32,
            m.position.y.floor() as i32,
            m.position.z.floor() as i32,
        ];
        let manhattan =
            (block[0] - from[0]).abs() + (block[1] - from[1]).abs() + (block[2] - from[2]).abs();
        if m.distance_sqr(at) <= 2.0 * 2.0 || manhattan <= HOME_CLOSE_ENOUGH {
            self.target = None;
            return false;
        }
        m.ai.pending_path = m.create_path_to(cx.w, block, HOME_CLOSE_ENOUGH);
        if m.ai.pending_path.is_none() {
            return false;
        }
        self.target = Some(id);
        true
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !m.ai.nav.is_done()
            && self.target.is_some_and(|id| {
                cx.w.seen(id)
                    .is_some_and(|s| m.distance_sqr(s.position) > 2.0 * 2.0)
            })
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, 0.6);
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
    }
}

/// `StrollToPoi(HOME, 0.6F, 2, 100)` of `PiglinBruteAi.createIdleMovementBehaviors`:
/// a brute more than a hundred blocks from the spot it was spawned at gives up
/// on it, and one that has wandered off walks back to within two blocks of it.
///
/// The vanilla behaviour sets the walk target home every 80 ticks; this goal
/// instead keeps it only while the brute is outside the reach of the plain
/// stroll that shares its priority (`RandomStroll`, ten blocks), which is the
/// wandering `StrollAroundPoi(HOME, 0.6F, 5)` of the same activity does around
/// the memory. A goal selector here starts the first goal that may run, where
/// vanilla draws a weighted one each time, so a home target that outranked the
/// stroll inside its own reach would leave the brute standing at home. As in
/// vanilla, a try is followed by 80 ticks without one (`nextOkStartTime`), so a
/// home it cannot path to costs one search every four seconds, not every tick.
#[derive(Clone, Debug)]
struct BruteStrollHome {
    /// `StrollToPoi.nextOkStartTime`: the game time before which it does not try.
    next_ok: i64,
}
impl Goal for BruteStrollHome {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(home) = m.extra.home else {
            return false;
        };
        // Vec3.atBottomCenterOf, the point `closerToCenterThan` measures from.
        let center = Vec3::new(
            f64::from(home[0]) + 0.5,
            f64::from(home[1]),
            f64::from(home[2]) + 0.5,
        );
        let distance = m.distance_sqr(center);
        if distance >= HOME_TOO_FAR * HOME_TOO_FAR
            || distance <= 10.0 * 10.0
            || cx.w.game_time < self.next_ok
        {
            return false;
        }
        self.next_ok = cx.w.game_time + 80;
        m.ai.pending_path = m.create_path_to(cx.w, home, HOME_CLOSE_ENOUGH);
        m.ai.pending_path.is_some()
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, 0.6);
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
    }
}
/// `AdultSensor` and `HoglinAi.initIdleActivity`'s
/// `BabyFollowAdult.create(ADULT_FOLLOW_RANGE, 0.6F)`: a baby with no walk
/// target follows the nearest adult hoglin in sight that is 5 to 17 blocks
/// away, at 0.6, until it is within 4.
#[derive(Clone, Debug, Default)]
struct BabyFollowAdult {
    adult: Option<u32>,
    /// The block the current walk targets (the adult's, refreshed in `tick`
    /// when it moves more than 2 blocks, as `MoveToTargetSink` does).
    target_block: Option<[i32; 3]>,
}
/// `HoglinAi.ADULT_FOLLOW_RANGE = UniformInt.of(5, 16)` and
/// `SPEED_MULTIPLIER_WHEN_FOLLOWING_ADULT`.
const ADULT_FOLLOW_MIN: f64 = 5.0;
const ADULT_FOLLOW_MAX: f64 = 16.0;
const ADULT_FOLLOW_SPEED: f64 = 0.6;
/// `closerThan(adult, maxInclusive + 1) && !closerThan(adult, minInclusive)`.
fn in_adult_follow_range(d_sqr: f64) -> bool {
    (ADULT_FOLLOW_MIN * ADULT_FOLLOW_MIN..(ADULT_FOLLOW_MAX + 1.0) * (ADULT_FOLLOW_MAX + 1.0))
        .contains(&d_sqr)
}
impl BabyFollowAdult {
    /// `NEAREST_VISIBLE_ADULT` (`AdultSensor`): the first of the visible adult
    /// hoglins `hoglin_sense` stored (`NEAREST_VISIBLE_ADULT_HOGLINS`), which
    /// are nearest first.
    fn nearest_adult(m: &Mob) -> Option<u32> {
        m.extra.piglin.adults.first().copied()
    }
    fn target(&self, m: &Mob, cx: &Cx) -> Option<([f64; 3], f64)> {
        let s = cx.w.seen(self.adult?)?;
        Some((
            [s.position.x, s.position.y, s.position.z],
            m.distance_sqr(s.position),
        ))
    }
}
impl Goal for BabyFollowAdult {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.is_baby() || m.extra.piglin.activity != Activity::Idle || !m.ai.nav.is_done() {
            return false;
        }
        self.adult = Self::nearest_adult(m);
        self.target(m, cx)
            .is_some_and(|(_, d)| in_adult_follow_range(d))
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.is_baby()
            && m.extra.piglin.activity == Activity::Idle
            && !m.ai.nav.is_done()
            && self
                .target(m, cx)
                .is_some_and(|(_, d)| d > (ADULT_FOLLOW_MIN - 1.0) * (ADULT_FOLLOW_MIN - 1.0))
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some((at, _)) = self.target(m, cx) {
            m.nav_move_to_entity(cx.w, at, ADULT_FOLLOW_MIN as i32 - 1, ADULT_FOLLOW_SPEED);
            self.target_block = Some(WalkToLookTarget::block_of(Vec3::new(at[0], at[1], at[2])));
        }
    }
    fn stop(&mut self, m: &mut Mob, _cx: &mut Cx) {
        m.nav_stop();
        self.adult = None;
        self.target_block = None;
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(s) = self.adult.and_then(|a| cx.w.seen(a)) else {
            return;
        };
        let at = [s.position.x, s.position.y, s.position.z];
        m.look_at([at[0], s.eye_y, at[2]]);
        let block = WalkToLookTarget::block_of(s.position);
        // `MoveToTargetSink` re-paths when the walk target moved more than
        // 2 blocks (squared block distance > 4) from the one last followed.
        if self.target_block.is_some_and(|from| {
            from.into_iter()
                .zip(block)
                .map(|(a, b)| (f64::from(a) - f64::from(b)).powi(2))
                .sum::<f64>()
                > 4.0
        }) && m.nav_move_to_entity(cx.w, at, ADULT_FOLLOW_MIN as i32 - 1, ADULT_FOLLOW_SPEED)
        {
            self.target_block = Some(block);
        }
    }
}

pub fn register_hoglin(m: &mut Mob) {
    delay_sensors(m);
    let g = &mut m.ai.goals;
    // `HoglinAi.initCoreActivity` has only the look and move sinks: no `FloatGoal`.
    // `HoglinAi.initRetreatActivity`: `SetWalkTargetAwayFrom.entity(AVOID_TARGET, 1.3, 15, false)`.
    g.add(1, WalkAway::retreat(1.3, 15.0, false));
    // HoglinAi: MeleeAttack.create(40) for adults, 15 for babies, in the
    // fight activity. Its `ATTACK_COOLING_DOWN` lives 40 brain ticks and
    // `MemorySlot.tick` erases it on the 41st, so hits come 41 (16) apart.
    g.add(2, InFight(melee_attack_by_age(40, 15)));
    g.add(3, NotRetreating(super::goals::Breed::new(1.0)));
    g.add(3, HoglinAvoidRepellent);
    // `HoglinAi.initIdleActivity`: an adult keeps away from the nearest adult
    // piglin it sees, `SetWalkTargetAwayFrom.entity(NEAREST_VISIBLE_ADULT_PIGLIN, 0.4, 8, false)`.
    g.add(3, WalkAway::adult_piglin(0.4, 8.0, false));
    // `HoglinAi.initIdleActivity`: `BabyFollowAdult.create(ADULT_FOLLOW_RANGE, 0.6F)`.
    g.add(4, BabyFollowAdult::default());
    // `HoglinAi.createIdleMovementBehaviors` is one weighted `RunOne`
    // (stroll 2 / look-target walk 2 / do nothing 1): `IdleMovement`.
    g.add(
        5,
        IdleMovement::new(
            Stroll::avoiding_water(0.4),
            WalkToLookTarget::new(0.4, false),
            i64::from(m.id),
        ),
    );
    g.add(6, LookAtPlayer::new(8.0));
    // The retaliation's broadcast is `hoglin_hurt`'s (`HoglinAi.broadcastAttackTarget`), not an alert.
    m.ai.targets.add(1, HurtByTarget::new());
    // `HoglinAi.findNearestValidAttackTarget`: nothing while pacified or
    // breeding, and `StartAttacking` is not in the retreat activity.
    m.ai.targets.add(
        2,
        NearestTarget::player(true).when(|m, _| hoglin_seeks_player(m)),
    );
}
pub fn register_zoglin(m: &mut Mob) {
    let g = &mut m.ai.goals;
    // `Zoglin` registers no `FloatGoal` either: it sinks in water.
    // `Zoglin.initFightActivity`: `create(40)` for adults, 15 for babies.
    g.add(2, melee_attack_by_age(40, 15));
    g.add(5, Stroll::avoiding_water(0.4));
    g.add(6, LookAtPlayer::new(8.0));
    m.ai.targets.add(1, HurtByTarget::new());
    m.ai.targets.add(2, NearestTarget::player(true));
    // Zoglin.isTargetable: anything but creepers and other zoglins.
    m.ai.targets.add(
        3,
        NearestTarget::new(
            Prey::Filter(|s| !matches!(s.species, Species::Creeper | Species::Zoglin)),
            true,
        )
        .interval(10),
    );
}
/// `SetWalkTargetAwayFrom.pos(NEAREST_REPELLENT, 1.0, 8, true)` of the hoglin's
/// idle activity: closer than 8 blocks to a repellent, walk away from it.
#[derive(Clone, Debug)]
struct HoglinAvoidRepellent;
impl Goal for HoglinAvoidRepellent {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(r) = m.extra.repellent else {
            return false;
        };
        // The idle activity's behaviour: not in the retreat.
        if m.extra.piglin.activity == Activity::Avoid {
            return false;
        }
        // Vec3.atBottomCenterOf.
        let avoid = [
            f64::from(r[0]) + 0.5,
            f64::from(r[1]),
            f64::from(r[2]) + 0.5,
        ];
        if m.distance_sqr(Vec3::new(avoid[0], avoid[1], avoid[2])) >= 64.0 {
            return false;
        }
        for _ in 0..10 {
            if let Some(p) = m.land_random_pos_away(cx.w, 16, 7, avoid) {
                let at = [
                    p[0].floor() as i32,
                    p[1].floor() as i32,
                    p[2].floor() as i32,
                ];
                m.ai.pending_path = m.create_path_to(cx.w, at, 0);
                return m.ai.pending_path.is_some();
            }
        }
        false
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, 1.0);
    }
}
/// `PiglinAi.avoidRepellent`: `SetWalkTargetAwayFrom.pos(NEAREST_REPELLENT, 1.0, 8, false)`
/// of the idle activity. Closer than 8 blocks to a repellent and not walking
/// anywhere, walk away from it.
#[derive(Clone, Debug)]
struct PiglinAvoidRepellent;
impl Goal for PiglinAvoidRepellent {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(r) = m.extra.repellent else {
            return false;
        };
        // The idle and celebrate activities: not fighting, admiring or
        // retreating, and no walk target yet.
        if m.ai.target.is_some()
            || m.extra.using_item > 0
            || m.extra.piglin.activity == Activity::Avoid
            || !m.ai.nav.is_done()
        {
            return false;
        }
        // Vec3.atBottomCenterOf.
        let avoid = [
            f64::from(r[0]) + 0.5,
            f64::from(r[1]),
            f64::from(r[2]) + 0.5,
        ];
        if m.distance_sqr(Vec3::new(avoid[0], avoid[1], avoid[2])) >= 64.0 {
            return false;
        }
        for _ in 0..10 {
            if let Some(p) = m.land_random_pos_away(cx.w, 16, 7, avoid) {
                let at = [
                    p[0].floor() as i32,
                    p[1].floor() as i32,
                    p[2].floor() as i32,
                ];
                m.ai.pending_path = m.create_path_to(cx.w, at, 0);
                return m.ai.pending_path.is_some();
            }
        }
        false
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let path = m.ai.pending_path.take();
        m.nav_move_to_path(cx.w, path, 1.0);
    }
}
/// `PiglinAi.isPlayerHoldingLovedItem`: the idle and celebrate activities'
/// `SetEntityLookTarget.create(.., 14.0)` and the ride activity's, with 8.0,
/// turn to look at the player in sight within that many blocks who holds gold.
#[derive(Clone, Debug)]
struct LookAtLoved;
impl LookAtLoved {
    /// The eye of the player to watch, if there is one.
    fn watched(m: &mut Mob, cx: &mut Cx) -> Option<[f64; 3]> {
        let range_sqr = match m.extra.piglin.activity {
            Activity::Idle | Activity::Celebrate => 196.0,
            Activity::Ride => 64.0,
            _ => return None,
        };
        let p = cx.w.selected_player()?;
        if !holds_loved(cx.w, p) || m.distance_sqr(p.position) > range_sqr {
            return None;
        }
        let eye = p.eye;
        let range = m.attrs.follow_range;
        m.can_see_player(cx.w, range).then_some(eye)
    }
}
impl Goal for LookAtLoved {
    goal_clone!();
    fn flags(&self) -> u8 {
        LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        Self::watched(m, cx).is_some()
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(eye) = Self::watched(m, cx) {
            m.look_at(eye);
        }
    }
}
/// Admiring a gold item held in the off hand: stand and look at it.
#[derive(Clone, Debug)]
struct Admire;
/// `initAdmireItemActivity` for an item only seen: the idle and fight behaviours
/// stand by while `GoToWantedItem` (the game sets the point) walks to it.
#[derive(Clone, Debug)]
struct AdmireSeen;
impl Goal for AdmireSeen {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.extra.piglin.seen_admire > 0 && m.extra.off_hand_id().is_none()
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(p) = m.extra.point
            && m.ai.nav.is_done()
        {
            m.nav_move_to(cx.w, p, 1.0);
        }
    }
}
impl Goal for Admire {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.extra.using_item > 0 && m.extra.off_hand_id().is_some()
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
    }
}
/// The celebrate activity: `GoToTargetLocation` on the spot a killed target
/// fell (within 2 blocks, or 4 and slower while dancing).
#[derive(Clone, Debug)]
struct Celebrate;
impl Celebrate {
    fn walk(m: &mut Mob, cx: &mut Cx) {
        let Some(at) = m.extra.home else { return };
        let (close, speed) = if m.extra.scratch[0] > 0 {
            (4.0, 0.6)
        } else {
            (2.0, 1.0)
        };
        let center = Vec3::new(
            f64::from(at[0]) + 0.5,
            f64::from(at[1]),
            f64::from(at[2]) + 0.5,
        );
        if m.distance_sqr(center) >= close * close {
            m.nav_move_to(cx.w, [center.x, center.y, center.z], speed);
        }
    }
}
impl Goal for Celebrate {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.extra.scratch[1] > 0 && m.extra.home.is_some() && m.extra.using_item == 0
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        Self::walk(m, cx);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if m.ai.nav.is_done() {
            Self::walk(m, cx);
        }
    }
}
/// `GoToWantedItem`: walk to the gold the game spotted.
#[derive(Clone, Debug)]
struct GoToWantedItem;
impl Goal for GoToWantedItem {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(p) = m.extra.point else {
            return false;
        };
        m.extra.using_item == 0 && m.nav_move_to(cx.w, p, 1.0)
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.extra.point.is_some() && !m.ai.nav.is_done()
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.extra.point = None;
    }
}
/// Whether a section [`MobWorld::nearest_block`] reads around `at` for a repellent lists a
/// block of `tag`: mostly none does, and the sections' lists are far shorter than their blocks.
fn may_hold_repellent(w: &MobWorld, at: [i32; 3], tag: &std::collections::HashSet<String>) -> bool {
    let reach = [8, 4, 8];
    w.world.may_hold(
        std::array::from_fn(|k| at[k].saturating_sub(reach[k])),
        std::array::from_fn(|k| at[k].saturating_add(reach[k])),
        |state| tag.contains(&*w.facts.get(state).name),
    )
}
/// `HoglinSpecificSensor.findNearestRepellent`: the nearest `#hoglin_repellents`
/// block within 8 blocks sideways and 4 up or down.
fn find_hoglin_repellent(m: &Mob, w: &MobWorld) -> Option<[i32; 3]> {
    let tag = w.block_tags.get("minecraft:hoglin_repellents")?;
    let at = [
        m.position.x.floor() as i32,
        m.position.y.floor() as i32,
        m.position.z.floor() as i32,
    ];
    if !may_hold_repellent(w, at, tag) {
        return None;
    }
    w.nearest_block(at, 8, 4, |_, name| tag.contains(name))
}
/// `HoglinAi.isPacified`: the `PACIFIED` memory (`ints[0]`) is present.
/// `BecomePassiveIfMemoryPresent` sets it for 200 ticks while a
/// `#hoglin_repellents` block is in `NEAREST_REPELLENT`.
pub fn is_pacified(m: &Mob) -> bool {
    m.extra.ints[0] > 0
}
/// `HoglinAi.findNearestValidAttackTarget`'s guard and its `StartAttacking`
/// placement: a hoglin of any age, not pacified and not breeding (`isBreeding`
/// is a present `BREED_TARGET`), outside the retreat activity, may take the
/// nearest visible attackable player. A hoglin walking to its partner
/// therefore does not acquire a nearby player.
fn hoglin_seeks_player(m: &Mob) -> bool {
    !is_pacified(m)
        && m.extra.piglin.breed_target.is_none()
        && m.extra.piglin.activity != Activity::Avoid
}
/// `Hoglin.canFallInLove` is `!HoglinAi.isPacified(this) && super.canFallInLove()`:
/// a warped fungus nearby pacifies the adult, and it refuses the fungus in the
/// player's hand. `ai::takes_food`'s baby branch asks `canAgeUp`, not
/// `canFallInLove`, so a pacified baby still grows.
pub fn refuses_love(m: &Mob) -> bool {
    m.species() == Species::Hoglin && is_pacified(m)
}
/// `BecomePassiveIfMemoryPresent(NEAREST_REPELLENT, 200)`.
fn hoglin_repellent(m: &mut Mob, w: &MobWorld) {
    // `BecomePassiveIfMemoryPresent` is in the idle and fight activities.
    if !is_pacified(m) && m.extra.repellent.is_some() && m.extra.piglin.activity != Activity::Avoid
    {
        m.extra.ints[0] = 200;
        if let super::TargetChange::Set(target) = w.change_target(m, true, None) {
            m.ai.target = target;
        }
    }
}
/// `StartCelebratingIfTargetDead` for a piglin (`scratch[0]` dancing,
/// `scratch[1]` ticks of celebration left, `home` the `CELEBRATE_LOCATION`):
/// a killed target starts a celebration at its spot, and a hoglin's death
/// makes the piglin dance one time in ten. `piglin_hurt` ends both. Runs
/// before the target goals drop the dead target.
pub fn celebrate(m: &mut Mob, w: &MobWorld) {
    if m.extra.scratch[1] > 0 {
        m.extra.scratch[1] -= 1;
        if m.extra.scratch[1] == 0 {
            m.extra.scratch[0] = 0;
            m.extra.home = None;
        }
    }
    if m.extra.scratch[1] > 0 {
        return;
    }
    let Some(target) = m.ai.target else { return };
    let Some(t) = w.target_info(target).filter(|t| !t.alive) else {
        return;
    };
    let hoglin =
        matches!(target, Who::Mob(id) if w.seen(id).is_some_and(|s| s.species == Species::Hoglin));
    // PiglinAi.wantsToDance: a fresh random seeded with the game time, not
    // the piglin's own.
    if hoglin && LegacyRandom::new(w.game_time).next_float() < 0.1 {
        m.extra.scratch[0] = 1;
    }
    m.extra.scratch[1] = CELEBRATION;
    m.extra.home = Some([
        t.position.x.floor() as i32,
        t.position.y.floor() as i32,
        t.position.z.floor() as i32,
    ]);
}
/// `Hoglin.isConverting` and `AbstractPiglin.isConverting` on a client: in a
/// dimension that is not piglin safe (`nether` is false), a mob that is not
/// immune (`flag2`) and has AI shakes. `counter2 > 0` draws the shake, as it
/// does on the server while the zombification counts up.
pub fn client_converting(m: &mut Mob, nether: bool) {
    m.extra.counter2 = i32::from(!nether && !m.extra.flag2 && !m.no_ai);
}
/// `PiglinBrute.customServerAiStep`: the brute uses its own goal set, not
/// `brain_step`. Update its activity and roll its growl once, in that order.
pub(super) fn brute_step(
    m: &mut Mob,
    w: &MobWorld,
    level_random: &mut LevelRandom,
    events: &mut Vec<MobEvent>,
) {
    let anger_ended = tick_anger(m);
    tick_sensors(m, w);
    check_target(m, w, anger_ended);
    update_activity(m, w, events);
    maybe_play_brute_sound(m, level_random, events);
    tick_conversion(m, w, events);
}

fn check_target(m: &mut Mob, w: &MobWorld, anger_ended: bool) {
    // `StopAttackingIfTargetInvalid`: a hoglin handed over by a hunt
    // broadcast has no target goal of its own to drop it when it dies.
    if let Some(who @ Who::Mob(_)) = m.ai.target
        && w.target_info(who)
            .is_none_or(|t| !t.alive || !t.can_be_seen_as_enemy)
        && let super::TargetChange::Set(target) = w.change_target(m, true, None)
    {
        m.ai.target = target;
    }
    if anger_ended
        && m.ai.target == Some(Who::Player)
        && !hostile_to_player(m, w)
        && let super::TargetChange::Set(target) = w.change_target(m, true, None)
    {
        m.ai.target = target;
    }
    // `PiglinBruteAi.initFightActivity`: `StopAttackingIfTargetInvalid`
    // with `!isNearestValidAttackTarget`: a held target
    // `findNearestValidAttackTarget` no longer picks — a nearer nemesis, a
    // visible player over a nemesis, an `ANGRY_AT` mob over the player — is
    // given up for the target goals to re-pick in its order.
    if m.species() == Species::PiglinBrute
        && m.ai.target.is_some()
        && !brute_is_nearest_valid_attack_target(m, w)
        && let super::TargetChange::Set(target) = w.change_target(m, true, None)
    {
        m.ai.target = target;
    }
    // `PiglinAi.initFightActivity`: `EraseMemoryIf(isNearZombified, ATTACK_TARGET)`.
    if m.species() == Species::Piglin
        && activity(m) == Activity::Fight
        && near_zombified(m, w).is_some()
        && m.ai.target.is_some()
        && let super::TargetChange::Set(target) = w.change_target(m, true, None)
    {
        m.ai.target = target;
    }
    // `PiglinAi.initFightActivity`: `StopAttackingIfTargetInvalid` with
    // `!isNearestValidAttackTarget`: an adult piglin gives up a held target
    // `findNearestValidAttackTarget` no longer picks — a nemesis over the
    // gold-less player, a nearer nemesis, an `ANGRY_AT` mob or player over
    // both — for the target goals to re-pick in its order.
    if m.species() == Species::Piglin
        && !m.is_baby()
        && activity(m) == Activity::Fight
        && m.ai.target.is_some()
        && !piglin_is_nearest_valid_attack_target(m, w)
        && let super::TargetChange::Set(target) = w.change_target(m, true, None)
    {
        m.ai.target = target;
    }
}

/// `AbstractPiglin.customServerAiStep` and `Hoglin.customServerAiStep`:
/// count time outside a piglin-safe dimension only after updating activity.
fn tick_conversion(m: &mut Mob, w: &MobWorld, events: &mut Vec<MobEvent>) {
    if !converting(m, w) || !m.alive() {
        m.extra.counter2 = 0;
        return;
    }
    m.extra.counter2 = m.extra.counter2.wrapping_add(1);
    if m.extra.counter2 <= CONVERSION {
        return;
    }
    // `Hoglin.finishConversion` is `ConversionParams.single(this, true,
    // false)`, `AbstractPiglin.finishConversion` `(this, true, true)`.
    let (kind, sound, params) = match m.species() {
        Species::Hoglin => (
            "minecraft:zoglin",
            "entity.hoglin.converted_to_zombified",
            super::conversion::Params {
                keep_equipment: true,
                preserve_can_pick_up_loot: false,
            },
        ),
        Species::PiglinBrute => (
            "minecraft:zombified_piglin",
            "entity.piglin_brute.converted_to_zombified",
            super::conversion::Params::KEEP_ALL,
        ),
        _ => (
            "minecraft:zombified_piglin",
            "entity.piglin.converted_to_zombified",
            super::conversion::Params::KEEP_ALL,
        ),
    };
    // Only AbstractPiglin checks LevelAccessor.getDifficulty before the sound.
    if m.species() == Species::Hoglin || w.difficulty.base != 0 {
        m.voice(sound, events);
    }
    finish_conversion_drops(m, events);
    events.push(MobEvent::Convert {
        from: Box::new(m.clone()),
        kind,
        params,
        after: super::conversion::After::Nausea,
    });
    m.removed = true;
}
/// What `Piglin.finishConversion` does before converting: `PiglinAi.cancelAdmiring`
/// (the item being admired leaves the off hand and lands where the piglin stands)
/// and dropping every stack of its inventory, so the zombified piglin carries neither.
pub fn finish_conversion_drops(m: &mut Mob, events: &mut Vec<MobEvent>) {
    if m.species() != Species::Piglin {
        return;
    }
    let at = [m.position.x, m.position.y, m.position.z];
    let admiring = (m.extra.off_hand_id().is_some() && m.extra.using_item > 0)
        || m.extra.piglin.seen_admire > 0;
    if admiring && let Some(item) = m.extra.take_slot_id(horizon_items::equipment::OFFHAND) {
        events.push(MobEvent::DropItem {
            mob: m.id,
            item,
            count: 1,
            at,
        });
        m.extra.using_item = 0;
    }
    for stack in m.extra.inventory.drain(..).filter(|stack| stack.count > 0) {
        events.push(MobEvent::DropStack {
            mob: m.id,
            stack,
            at,
        });
    }
}
/// `PiglinSpecificSensor.findNearestRepellent`: the nearest `#piglin_repellents`
/// block within 8 blocks sideways and 4 up or down; a soul campfire only
/// counts while lit.
fn find_piglin_repellent(m: &Mob, w: &MobWorld) -> Option<[i32; 3]> {
    let tag = w.block_tags.get("minecraft:piglin_repellents")?;
    let at = [
        m.position.x.floor() as i32,
        m.position.y.floor() as i32,
        m.position.z.floor() as i32,
    ];
    if !may_hold_repellent(w, at, tag) {
        return None;
    }
    w.nearest_block(at, 8, 4, |p, name| {
        tag.contains(name)
            && (name != "minecraft:soul_campfire"
                || w.prop(p[0], p[1], p[2], "lit") == Some("true"))
    })
}
/// `HoglinBase.throwTarget`: a shove away and up of the attack knockback less
/// the target's knockback resistance (none at all when that is used up).
/// Both are attribute values (`getAttributeValue`), the attacker's own
/// included, not the type's bases.
fn throw_target(m: &mut Mob, who: Who, cx: &mut Cx) {
    let resistance = match who {
        Who::Mob(id) => cx.w.seen(id).map_or(0.0, |s| s.knockback_resistance),
        Who::Player => {
            cx.w.selected_player()
                .map_or(0.0, |p| p.knockback_resistance)
        }
    };
    let power = m.attrs.attack_knockback - resistance;
    let Some(t) = cx.w.target_info(who) else {
        return;
    };
    if power <= 0.0 {
        return;
    }
    let away = Vec3::new(
        t.position.x - m.position.x,
        0.0,
        t.position.z - m.position.z,
    );
    // `yRot` takes the random whole number of degrees as radians, as vanilla does.
    let angle = (m.random.next_int_bound(21).unwrap_or(10) - 10) as f32;
    let scale = power * f64::from(m.random.next_float() * 0.5 + 0.2);
    let push = away.normalize().scale(scale).rotate_y(angle);
    let up = power * f64::from(m.random.next_float()) * 0.5;
    let event = MobEvent::Push {
        target: who,
        velocity: [push.x, up, push.z],
    };
    cx.events.push(if who == Who::Player {
        cx.w.route_player_event(event)
    } else {
        event
    });
}
/// `HoglinAi.onHitTarget`: an adult that hits a piglin while piglins
/// outnumber the hoglins around it retreats from that piglin and tells the
/// hoglins it sees to; otherwise it broadcasts the target to them
/// (`broadcastAttackTarget`, `NEAREST_VISIBLE_ADULT_HOGLINS`).
fn on_hit_target(m: &mut Mob, who: Who, cx: &mut Cx) {
    if m.is_baby() {
        return;
    }
    let Some(at) = cx.w.target_info(who).map(|t| t.position) else {
        return;
    };
    if species_of(cx.w, who) == Some(Species::Piglin) && piglins_outnumber_hoglins(m) {
        set_avoid_target(m, cx.w, cx.level.random(), who, at);
        broadcast_retreat(m, cx.w, who, at, cx.events);
    } else {
        for &mob in &m.extra.piglin.adults {
            cx.events
                .push(cx.w.route_player_event(MobEvent::HoglinAttackTarget {
                    mob,
                    target: who,
                    player: None,
                }));
        }
    }
}
/// `HoglinBase.hurtAndThrowTarget`.
pub fn hoglin_hurt_target(m: &mut Mob, who: Who, cx: &mut Cx) {
    m.extra.anim_ticks = 10;
    // Entity event 4: clients start the headbutt.
    cx.events.push(MobEvent::EntityEvent {
        mob: m.id,
        event: 4,
        at: [m.position.x, m.position.y, m.position.z],
    });
    if m.species() == Species::Hoglin {
        on_hit_target(m, who, cx);
    }
    let attack = m.attrs.attack_damage;
    let amount = if !m.is_baby() && attack as i32 > 0 {
        attack / 2.0 + m.random.next_int_bound(attack as i32).unwrap_or(0) as f32
    } else {
        attack
    };
    let from = [m.position.x, m.position.y, m.position.z];
    match who {
        Who::Player => cx
            .events
            .push(cx.w.route_player_event(MobEvent::AttackPlayer(amount, from, m.id, None))),
        Who::Mob(id) => cx.events.push(MobEvent::AttackMob {
            target: id,
            amount,
            source: super::Damage::mob(m.id, from),
            motion: None,
        }),
    }
    // `HoglinBase.hurtAndThrowTarget` runs the post-attack effects once the
    // hit lands, before the throw: the held weapon's Fire Aspect ignites a
    // player victim. A mob victim's ignite goes with its hit instead
    // (`mob_attacks_mob`'s post-attack), so it is not repeated here.
    if who == Who::Player
        && let burn = super::gear::fire_aspect(m)
        && burn > 0
    {
        cx.events
            .push(cx.w.route_player_event(MobEvent::IgniteIfHit(who, burn)));
    }
    if !m.is_baby() {
        throw_target(m, who, cx);
    }
    let sound = if m.species() == Species::Zoglin {
        "entity.zoglin.attack"
    } else {
        "entity.hoglin.attack"
    };
    // `Hoglin.doHurtTarget`: `makeSound(HOGLIN_ATTACK)`, which a silent
    // hoglin (or zoglin) does not play.
    if !m.silent {
        cx.events.push(MobEvent::Sound(sound, m.center(), 1.0, 1.0));
    }
}
/// `AbstractPiglinModel.setupAnim`: the ears flap around their default angle
/// (30 degrees for adults, 5 for babies).
pub fn ears(p: &mut Poses, s: &State) {
    use horizon_core::geometry::trig::DEG_TO_RAD;
    let default = if s.baby { 5.0 } else { 30.0 } * DEG_TO_RAD;
    let freq = s.age * 0.1 + s.pos * 0.5;
    let amp = 0.08 + s.speed * 0.4;
    p.zrot("left_ear", -default - (freq * 1.2).mcos() * amp);
    p.zrot("right_ear", default + freq.mcos() * amp);
}
mod arm_pose;
pub use arm_pose::piglin_arm_pose;

/// `PiglinAi.isLovedItem` for the off-hand stack. The client sees equipment
/// changes, not the server's admire activity or an item-use flag for it.
pub fn extract_admiration(m: &mut Mob, items: &crate::items::Items) {
    if m.species() == Species::Piglin {
        m.extra.piglin_loved_offhand = m
            .extra
            .slot_stack(horizon_items::equipment::OFFHAND)
            .is_some_and(|stack| {
                !stack.is_empty() && items.item_in_tag("minecraft:piglin_loved", &stack.item)
            });
    }
}
/// Piglins' and brutes' ears flap (`AbstractPiglinModel`), arms follow the
/// arm pose (`PiglinModel`).
pub fn piglin_anim(m: &Mob, s: &State, p: &mut Poses) {
    // HumanoidMobRenderer.getArmPose: the main arm holding a spear (at rest
    // too), which charges while a spear is in use (an admired item is not).
    let spear = m
        .extra
        .main_hand_id()
        .and_then(crate::spear::Kinetic::of)
        .map(|kinetic| {
            let using = m.extra.using_item > 0 && m.extra.off_hand_id().is_none();
            (
                kinetic,
                if using {
                    m.extra.using_item as f32 + s.partial
                } else {
                    0.0
                },
            )
        });
    let pose = piglin_arm_pose(m);
    piglin_pose_humanoid(
        p,
        s,
        pose,
        // PiglinRenderState.maxCrossbowChageDuration and
        // LivingEntity.getTicksUsingItem(partialTicks).
        (
            m.extra.ints[5].max(1) as f32,
            m.extra.using_item as f32 + s.partial,
        ),
        (m.main_arm_left(), m.extra.passenger),
        spear,
        Some(m),
    );
}
/// `PiglinArmPose`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PiglinPose {
    Default,
    Dancing,
    MeleeWeapon,
    CrossbowHold,
    CrossbowCharge,
    AdmiringItem,
}
/// `PiglinModel.setupAnim`; `left` when the piglin's main arm is the left one
/// and `passenger` when it rides something (`HumanoidModel`'s riding pose).
pub fn piglin_pose(
    p: &mut Poses,
    s: &State,
    pose: PiglinPose,
    max_charge: f32,
    ticks: f32,
    left: bool,
    passenger: bool,
) {
    piglin_pose_holding(p, s, pose, (max_charge, ticks), left, passenger, None);
}
/// `piglin_pose` for a piglin whose main arm holds a spear (`spear`: the
/// spear and the ticks the arm has used it, 0 at rest).
pub fn piglin_pose_holding(
    p: &mut Poses,
    s: &State,
    pose: PiglinPose,
    (max_charge, ticks): (f32, f32),
    left: bool,
    passenger: bool,
    spear: Option<(crate::spear::Kinetic, f32)>,
) {
    piglin_pose_humanoid(
        p,
        s,
        pose,
        (max_charge, ticks),
        (left, passenger),
        spear,
        None,
    );
}

fn piglin_pose_humanoid(
    p: &mut Poses,
    s: &State,
    pose: PiglinPose,
    (max_charge, ticks): (f32, f32),
    (left, passenger): (bool, bool),
    spear: Option<(crate::spear::Kinetic, f32)>,
    selected: Option<&Mob>,
) {
    use super::anim::{ArmPose, Hum, crossbow_charge, crossbow_hold, humanoid};
    let mut h = Hum::new(ArmPose::Empty, ArmPose::Empty);
    if let Some((kinetic, ticks_using)) = spear {
        let side = usize::from(left);
        if left {
            h.left = ArmPose::Spear;
        } else {
            h.right = ArmPose::Spear;
        }
        h.spear[side] = Some((&kinetic).into());
        h.spear_ticks[side] = ticks_using;
    }
    if let Some(m) = selected {
        let [main, off] = super::anim::humanoid_arm_poses(m, m.extra.held_arm_pose, s.swing);
        (h.right, h.left) = if left { (off, main) } else { (main, off) };
        let main_ticks = h.spear_ticks[usize::from(left)];
        super::anim::humanoid_spears(m, &mut h, s.partial);
        // An admired off-hand item leaves the main-hand spear at rest.
        h.spear_ticks[usize::from(left)] = main_ticks;
    }
    h.weapon_swing = pose == PiglinPose::MeleeWeapon;
    h.left_main = left;
    h.passenger = passenger;
    h.charge = (max_charge, ticks);
    humanoid(p, s, &h);
    ears(p, s);
    let (hy, hx) = (s.y_rot.to_radians(), s.x_rot.to_radians());
    let rad = |v: f64| v as f32;
    let deg = horizon_core::geometry::trig::DEG_TO_RAD;
    match pose {
        PiglinPose::Dancing => {
            let dance = s.age / 60.0;
            p.zrot(
                "right_ear",
                rad(std::f64::consts::PI / 6.0) + deg * (dance * 30.0).msin() * 10.0,
            );
            p.zrot(
                "left_ear",
                rad(-std::f64::consts::PI / 6.0) - deg * (dance * 30.0).mcos() * 10.0,
            );
            p.get("head")[0] += (dance * 10.0).msin();
            p.get("head")[1] += (dance * 40.0).msin() + 0.4;
            let z = deg * (70.0 + (dance * 40.0).mcos() * 10.0);
            p.zrot("right_arm", z);
            p.zrot("left_arm", -z);
            p.get("right_arm")[1] += (dance * 40.0).msin() * 0.5 - 0.5;
            p.get("left_arm")[1] += (dance * 40.0).msin() * 0.5 + 0.5;
            p.get("body")[1] += (dance * 40.0).msin() * 0.35;
        }
        // holdWeaponHigh
        PiglinPose::MeleeWeapon if s.swing == 0.0 => {
            p.xrot(if left { "left_arm" } else { "right_arm" }, -1.8)
        }
        PiglinPose::CrossbowHold => crossbow_hold(p, hx, hy, !left),
        PiglinPose::CrossbowCharge => crossbow_charge(p, max_charge, ticks, !left),
        PiglinPose::AdmiringItem => {
            p.xrot("head", 0.5);
            p.yrot("head", 0.0);
            if left {
                p.yrot("right_arm", -0.5);
                p.xrot("right_arm", -0.9);
            } else {
                p.yrot("left_arm", 0.5);
                p.xrot("left_arm", -0.9);
            }
        }
        _ => {}
    }
}
/// `Hoglin.handleEntityEvent` and `Zoglin`'s event 4 on a client: the
/// headbutt, which `aiStep` then counts down.
pub fn client_event(m: &mut Mob, event: u8) {
    if event == 4 {
        m.extra.anim_ticks = 10;
    }
}
/// The headbutt's countdown (`Hoglin.aiStep`, `Zoglin.aiStep`) on a client.
pub fn client_tick(m: &mut Mob) {
    if m.extra.anim_ticks > 0 {
        m.extra.anim_ticks -= 1;
    }
}
/// `HoglinModel.setupAnim`.
pub fn hoglin_anim(m: &Mob, s: &State, p: &mut Poses) {
    let (pos, sp) = (s.pos, s.speed);
    p.zrot("right_ear", -PI * 2.0 / 9.0 - sp * pos.msin());
    p.zrot("left_ear", PI * 2.0 / 9.0 + sp * pos.msin());
    p.yrot("head", s.y_rot.to_radians());
    let remaining = m.extra.anim_ticks as f32;
    let f = 1.0 - (10.0 - 2.0 * remaining).abs() / 10.0;
    p.xrot("head", 0.872_664_63 + (-PI / 9.0 - 0.872_664_63) * f);
    if s.baby {
        p.get("head")[1] += f * 2.5;
    }
    p.xrot("right_front_leg", pos.mcos() * 1.2 * sp);
    p.xrot("left_front_leg", (pos + PI).mcos() * 1.2 * sp);
    p.xrot("right_hind_leg", (pos + PI).mcos() * 1.2 * sp);
    p.xrot("left_hind_leg", pos.mcos() * 1.2 * sp);
}

/// `Brain.Packed`: update the live piglin memories in the saved brain.
/// TTLs are remaining brain turns, not absolute timestamps.
pub fn write_brain(m: &Mob, map: &mut horizon_core::nbt::Compound) {
    use horizon_core::nbt::{Compound, Tag};
    let actor = m.extra.piglin.guarded_angry_at;
    let universal = m.extra.piglin.universal_anger;
    let hunt = m.extra.piglin.hunt_wait;
    if actor.is_none() && universal <= 0 && hunt.is_none() {
        if let Some(Tag::Compound(brain)) = map.get_mut(&"Brain".into())
            && let Some(Tag::Compound(memories)) = brain.get_mut(&"memories".into())
        {
            memories.remove(&"minecraft:hunted_recently".into());
        }
        return;
    }
    let brain = map
        .entry("Brain".into())
        .or_insert_with(|| Tag::Compound(Compound::new()));
    if !matches!(brain, Tag::Compound(_)) {
        *brain = Tag::Compound(Compound::new());
    }
    let Tag::Compound(brain) = brain else { return };
    let memories = brain
        .entry("memories".into())
        .or_insert_with(|| Tag::Compound(Compound::new()));
    if !matches!(memories, Tag::Compound(_)) {
        *memories = Tag::Compound(Compound::new());
    }
    let Tag::Compound(memories) = memories else {
        return;
    };
    if let Some(ttl) = hunt {
        let memory = if ttl == i64::MAX {
            Tag::compound([("value", Tag::Byte(1))])
        } else {
            Tag::compound([("value", Tag::Byte(1)), ("ttl", Tag::Long(ttl))])
        };
        memories.insert("minecraft:hunted_recently".into(), memory);
    } else {
        memories.remove(&"minecraft:hunted_recently".into());
    }
    // `UNIVERSAL_ANGER`: `true` with the ticks left as its TTL.
    if universal > 0 {
        memories.insert(
            "minecraft:universal_anger".into(),
            Tag::compound([
                ("value", Tag::Byte(1)),
                ("ttl", Tag::Long(i64::from(universal))),
            ]),
        );
    } else {
        memories.remove(&"minecraft:universal_anger".into());
    }
    let Some(actor) = actor else { return };
    if let Some(uuid) = actor.filter(|_| m.extra.anger > 0) {
        // ExpirableValue.codec: the UUID value and optional remaining Long TTL.
        memories.insert(
            "minecraft:angry_at".into(),
            Tag::compound([
                ("value", Tag::IntArray(uuid.to_vec())),
                ("ttl", Tag::Long(i64::from(m.extra.anger))),
            ]),
        );
    } else {
        memories.remove(&"minecraft:angry_at".into());
    }
}

/// `Piglin.readAdditionalSaveData` through `Brain.Packed`. Loading a
/// piglin restores the hunt wait; only finalizeSpawn rolls a fresh one.
pub fn read_brain(m: &mut Mob, tag: &horizon_core::nbt::Tag) {
    use horizon_core::nbt::Tag;
    m.extra.piglin.cannot_hunt = matches!(tag.get("CannotHunt"), Some(Tag::Byte(b)) if *b != 0)
        || matches!(tag.get("CannotHunt"), Some(Tag::Int(i)) if *i != 0);
    let memories = tag.get("Brain").and_then(|b| b.get("memories"));
    let bool_ttl = |name| {
        let memory = memories.and_then(|b| b.get(name))?;
        if !matches!(memory.get("value"), Some(Tag::Byte(b)) if *b != 0) {
            return None;
        }
        Some(match memory.get("ttl") {
            Some(Tag::Long(v)) => (*v).max(0),
            Some(t) => i64::from(crate::nbt_path::int_value(t)?.max(0)),
            None => i64::MAX,
        })
    };
    m.extra.piglin.hunt_wait = bool_ttl("minecraft:hunted_recently");
    m.extra.piglin.universal_anger = bool_ttl("minecraft:universal_anger")
        .unwrap_or(0)
        .min(i64::from(i32::MAX)) as i32;
    let memory = memories.and_then(|b| b.get("minecraft:angry_at"));
    let Some(memory) = memory else { return };
    let Some(uuid) = crate::save::uuid_from_tag(memory.get("value")) else {
        return;
    };
    // The TTL is a long: one past the counter's range holds as long as it can.
    let ttl = match memory.get("ttl") {
        Some(Tag::Long(v)) => (*v).clamp(0, i64::from(i32::MAX)) as i32,
        Some(t) => crate::nbt_path::int_value(t).unwrap_or(i32::MAX),
        None => i32::MAX,
    };
    m.extra.anger = ttl.max(0);
    m.extra.piglin.guarded_angry_at = Some(Some(uuid));
    if m.extra.anger > 0 {
        m.extra.piglin.angry_at = Some(Who::Player);
    }
}

#[cfg(test)]
mod brute_sound_tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;
    use crate::mobs::world::with_test_world;
    use std::sync::Arc;

    fn mob(species: Species) -> Mob {
        let mut kind = kind();
        Arc::make_mut(&mut kind).species = species;
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }
    fn sounds(events: &[MobEvent]) -> Vec<&'static str> {
        events
            .iter()
            .filter_map(|e| match e {
                MobEvent::Sound(sound, ..) => Some(*sound),
                _ => None,
            })
            .collect()
    }

    /// `PiglinBruteAi.updateActivity`: a brute with an attack target enters
    /// the fight activity and growls `entity.piglin_brute.angry`, losing the
    /// target is silent, and a piglin keeps `entity.piglin.angry`.
    #[test]
    fn a_brute_with_a_target_selects_the_fight_activity() {
        let mut brute = mob(Species::PiglinBrute);
        brute.ai.target = Some(Who::Player);
        assert_eq!(activity(&brute), Activity::Fight);
    }

    /// The growl itself, with the activity switch.
    #[test]
    #[ignore = "daily"]
    fn a_brute_names_the_brute_growl() {
        let mut brute = mob(Species::PiglinBrute);
        brute.ai.target = Some(Who::Player);
        // The switch itself takes a level; it runs where the vanilla data is.
        assert!(
            with_test_world(&[], |w, _| {
                let mut events = Vec::new();
                update_activity(&mut brute, w, &mut events);
                assert_eq!(sounds(&events), ["entity.piglin_brute.angry"]);
                brute.ai.target = None;
                let mut events = Vec::new();
                update_activity(&mut brute, w, &mut events);
                assert!(sounds(&events).is_empty());
                let mut piglin = mob(Species::Piglin);
                piglin.ai.target = Some(Who::Player);
                let mut events = Vec::new();
                update_activity(&mut piglin, w, &mut events);
                assert_eq!(sounds(&events), ["entity.piglin.angry"]);
            }),
            "vanilla data is missing"
        );
    }

    /// `PiglinAi.updateActivity`'s
    /// `setAggressive(brain.hasMemoryValue(ATTACK_TARGET))`, written every
    /// tick whatever the activity: an admiring piglin (the Admire activity
    /// stands ahead of Fight) with a target is aggressive and loses it with
    /// the target, and a brute and a hoglin sync the same way
    /// (`PiglinBruteAi.updateActivity`, `HoglinAi.updateActivity`).
    #[test]
    #[ignore = "daily"]
    fn update_activity_syncs_aggressive_from_the_attack_target() {
        assert!(
            with_test_world(&[], |w, _| {
                let mut piglin = mob(Species::Piglin);
                piglin.extra.piglin.seen_admire = 10;
                piglin.ai.target = Some(Who::Player);
                update_activity(&mut piglin, w, &mut Vec::new());
                assert_eq!(activity(&piglin), Activity::Admire);
                assert!(piglin.ai.aggressive, "admiring with a target");
                piglin.ai.target = None;
                update_activity(&mut piglin, w, &mut Vec::new());
                assert!(!piglin.ai.aggressive, "admiring without a target");
                let mut hoglin = mob(Species::Hoglin);
                hoglin.ai.target = Some(Who::Player);
                update_activity(&mut hoglin, w, &mut Vec::new());
                assert!(hoglin.ai.aggressive, "a hoglin with a target");
                let mut brute = mob(Species::PiglinBrute);
                brute.ai.target = Some(Who::Player);
                update_activity(&mut brute, w, &mut Vec::new());
                assert!(brute.ai.aggressive, "a brute with a target");
                brute.ai.target = None;
                update_activity(&mut brute, w, &mut Vec::new());
                assert!(!brute.ai.aggressive, "a brute without a target");
            }),
            "vanilla data is missing"
        );
    }

    /// `PiglinBruteAi.maybePlayActivitySound`: the level random is drawn on
    /// every tick, fighting or not, and a hit only sounds in a fight.
    #[test]
    fn the_growl_roll_draws_every_tick_and_only_sounds_in_a_fight() {
        let mut brute = mob(Species::PiglinBrute);
        let mut lr = crate::mobs::world::level_random(7);
        let mut control = LegacyRandom::new(7);
        let mut events = Vec::new();
        let mut growls = 0;
        for tick in 0..2000 {
            let fight = tick % 2 == 0;
            brute.extra.piglin.activity = if fight {
                Activity::Fight
            } else {
                Activity::Idle
            };
            // The same draw on a stream of its own says when the roll hit.
            let hit = control.next_float() < 0.0125;
            maybe_play_brute_sound(&mut brute, &mut lr, &mut events);
            if hit && fight {
                growls += 1;
            }
            assert_eq!(sounds(&events).len(), growls, "tick {tick}");
        }
        assert!(growls > 0, "the roll never hit");
    }
}

#[cfg(test)]
mod hurt_broadcast_tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;
    use crate::mobs::world::{test_player, with_test_world};
    use std::sync::Arc;

    fn mob(id: u32, species: Species, at: Vec3) -> Mob {
        let mut kind = kind();
        Arc::make_mut(&mut kind).species = species;
        Mob::new(id, kind, at, 0.0)
    }

    #[test]
    fn hoglin_broadcast_selection_proposes_without_mutating() {
        let mut receiver = mob(1, Species::Hoglin, Vec3::ZERO);
        let near = Who::Mob(2);
        let far = Who::Mob(3);
        let position = |who, _current| match who {
            Who::Mob(2) => Some(Vec3::new(2.0, 0.0, 0.0)),
            Who::Mob(3) | Who::Player => Some(Vec3::new(4.0, 0.0, 0.0)),
            _ => None,
        };
        assert_eq!(receive_attack_target(&receiver, far, position), Some(far));
        assert_eq!(receiver.ai.target, None);
        receiver.extra.ints[0] = 1;
        assert_eq!(receive_attack_target(&receiver, near, position), None);
        receiver.extra.ints[0] = 0;
        receiver.ai.target = Some(near);
        // The nearest target is the current one: `setAttackTarget` on it
        // still erases `BREED_TARGET` at the game layer.
        assert_eq!(receive_attack_target(&receiver, far, position), Some(near));
        receiver.ai.target = Some(far);
        assert_eq!(receive_attack_target(&receiver, near, position), Some(near));
        assert_eq!(receiver.ai.target, Some(far));
        assert_eq!(
            receive_attack_target(&receiver, near, |_, _| position(near, false)),
            Some(near)
        );
        assert_eq!(
            receive_attack_target(&receiver, Who::Mob(4), position),
            None
        );
        receiver.ai.target = Some(Who::Mob(4));
        assert_eq!(receive_attack_target(&receiver, near, position), Some(near));
        receiver.ai.target = Some(Who::Player);
        assert_eq!(receive_attack_target(&receiver, near, position), Some(near));
        receiver.ai.target = Some(far);
        assert_eq!(
            receive_attack_target(&receiver, Who::Player, position),
            Some(Who::Player)
        );
    }

    /// `HoglinAi.findNearestValidAttackTarget` is empty while pacified or
    /// breeding: a hoglin with a `BREED_TARGET` does not take a player.
    #[test]
    fn a_breeding_hoglin_seeks_no_player() {
        let mut m = mob(1, Species::Hoglin, Vec3::ZERO);
        assert!(hoglin_seeks_player(&m), "an adult at idle");
        m.extra.age = -24000;
        assert!(m.is_baby() && hoglin_seeks_player(&m), "a baby at idle");
        m.extra.age = 0;
        m.extra.piglin.breed_target = Some(2);
        assert!(!hoglin_seeks_player(&m), "breeding");
        m.extra.piglin.breed_target = None;
        m.extra.ints[0] = 1;
        assert!(!hoglin_seeks_player(&m), "pacified");
    }

    /// `PiglinBruteAi.wasHurtBy` is `PiglinAi.maybeRetaliate`, which calls the adult piglins
    /// around it, the regular ones too (#7790).
    #[test]
    #[ignore = "daily"]
    fn a_brute_hit_by_the_player_calls_the_piglins_around_it() {
        let mut events = Vec::new();
        let ran = with_test_world(&[], |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
            let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
            brute.ai.last_hurt_by = Some(Who::Player);
            brute.ai.last_hurt_by_time = 5;
            let piglin = mob(2, Species::Piglin, Vec3::new(3.0, 64.0, 0.0));
            let others = [piglin.seen(None, &crate::items::Items::empty())];
            w.others = &others;
            // The sensor tick that stored `NEARBY_ADULT_PIGLINS`, before the hit.
            piglin_sense(&mut brute, &w);
            let mut lr = crate::mobs::world::level_random(1);
            before_goals(&mut brute, &w, &mut lr, &mut events);
        });
        if !ran {
            return;
        }
        assert!(
            events.iter().any(|e| matches!(
                e,
                MobEvent::PiglinAngerTarget {
                    mob: 2,
                    target: Who::Player,
                    player: None,
                }
            )),
            "the piglin takes the player as its target: {events:?}"
        );
    }

    /// `PiglinAi.maybeRetaliate` under the `universal_anger` rule (#20657): a player's hit
    /// on an adult piglin is `broadcastUniversalAnger` to every adult piglin and brute
    /// around it (`NEARBY_ADULT_PIGLINS`), one already hunting a hoglin too, gold armour
    /// or not, instead of calling the idle ones to the attacker.
    #[test]
    #[ignore = "daily"]
    fn a_players_hit_under_universal_anger_angers_every_adult_piglin_around() {
        let mut events = Vec::new();
        let ran = with_test_world(&[], |w, _| {
            let mut w = w.clone();
            w.universal_anger = true;
            let mut player = test_player(Vec3::new(2.0, 64.0, 0.0));
            player.gold_armor = true;
            w.player = Some(player);
            let mut hit = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            hit.ai.last_hurt_by = Some(Who::Player);
            hit.ai.last_hurt_by_time = 5;
            let idle = mob(2, Species::Piglin, Vec3::new(3.0, 64.0, 0.0));
            let mut hunting = mob(3, Species::Piglin, Vec3::new(0.0, 64.0, 3.0));
            hunting.ai.target = Some(Who::Mob(9));
            let brute = mob(4, Species::PiglinBrute, Vec3::new(-3.0, 64.0, 0.0));
            let items = crate::items::Items::empty();
            let others = [
                idle.seen(None, &items),
                hunting.seen(None, &items),
                brute.seen(None, &items),
            ];
            w.others = &others;
            // The sensor tick that stored `NEARBY_ADULT_PIGLINS`, before the hit.
            piglin_sense(&mut hit, &w);
            let mut lr = crate::mobs::world::level_random(1);
            before_goals(&mut hit, &w, &mut lr, &mut events);
        });
        if !ran {
            return;
        }
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, MobEvent::PiglinAngerTarget { .. })),
            "no piglin is called to the attacker: {events:?}"
        );
        let angered: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                MobEvent::PiglinUniversalAnger {
                    mob: 1, piglins, ..
                } => {
                    let mut piglins = piglins.clone();
                    piglins.sort_unstable();
                    Some(piglins)
                }
                _ => None,
            })
            .collect();
        assert_eq!(angered, [vec![2, 3, 4]], "{events:?}");
    }

    /// `PiglinAi.broadcastAngerTarget` over `findNearbyAdultPiglins`: the
    /// called piglins are the `NEAREST_LIVING_ENTITIES` list as last sensed,
    /// not who is near the victim now — a piglin sensed at 3 blocks and
    /// since moved to the far side, still within its own follow range of
    /// the attacker (the player at x=2; follow range 16), is still called,
    /// and one arrived since the sense is not. But `PiglinAi.setAngerTarget`
    /// rechecks each recipient (`isEntityAttackableIgnoringLineOfSight`
    /// from the recipient), so the same piglin moved beyond its follow
    /// range of the attacker is not angered.
    #[test]
    #[ignore = "daily"]
    fn an_anger_broadcast_calls_the_sensed_list_not_who_is_near_now() {
        let mut in_range_events = Vec::new();
        let mut beyond_events = Vec::new();
        let ran = with_test_world(&[], |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
            let mut victim = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            victim.ai.last_hurt_by = Some(Who::Player);
            victim.ai.last_hurt_by_time = 5;
            let items = crate::items::Items::empty();
            // Sense tick: piglin 2 in follow range, piglin 3 not there yet.
            let sensed = mob(2, Species::Piglin, Vec3::new(3.0, 64.0, 0.0));
            let sensed_others = [sensed.seen(None, &items)];
            w.others = &sensed_others;
            piglin_sense(&mut victim, &w);
            assert_eq!(victim.extra.piglin.nearby_adults, [2]);
            let mut lr = crate::mobs::world::level_random(1);
            // Since the sense: piglin 2 moved across the victim to x=-10
            // (12 from the player, inside its follow range), piglin 3
            // arrived next door. A hit now calls the sensed piglin only.
            let moved = mob(2, Species::Piglin, Vec3::new(-10.0, 64.0, 0.0));
            let arrived = mob(3, Species::Piglin, Vec3::new(1.0, 64.0, 0.0));
            let now_others = [moved.seen(None, &items), arrived.seen(None, &items)];
            w.others = &now_others;
            before_goals(&mut victim, &w, &mut lr, &mut in_range_events);
            // A second hit with piglin 2 since moved to x=40 (38 from the
            // player, beyond its follow range): the recheck rejects it.
            victim.extra.piglin.hurt_seen = 0;
            let far = mob(2, Species::Piglin, Vec3::new(40.0, 64.0, 0.0));
            let far_others = [far.seen(None, &items)];
            w.others = &far_others;
            before_goals(&mut victim, &w, &mut lr, &mut beyond_events);
        });
        if !ran {
            return;
        }
        assert!(
            in_range_events.iter().any(|e| matches!(
                e,
                MobEvent::PiglinAngerTarget {
                    mob: 2,
                    target: Who::Player,
                    player: None,
                }
            )),
            "the sensed piglin is called from across the victim: {in_range_events:?}"
        );
        assert!(
            !in_range_events
                .iter()
                .any(|e| matches!(e, MobEvent::PiglinAngerTarget { mob: 3, .. })),
            "the piglin that arrived after the sense is not called: {in_range_events:?}"
        );
        assert!(
            !beyond_events
                .iter()
                .any(|e| matches!(e, MobEvent::PiglinAngerTarget { mob: 2, .. })),
            "a sensed piglin beyond its follow range of the attacker is not angered: {beyond_events:?}"
        );
    }

    /// `PiglinAi.broadcastAngerTarget`'s `setAngerTargetIfCloserThanCurrent`:
    /// a recipient already angry at a farther mob is re-angered at the nearer
    /// attacker even though it holds a target, one angry at a nearer mob or
    /// at the attacker itself is left, a tie goes to the attacker
    /// (`getTargetNearestMe` keeps the first only when strictly nearer), and
    /// one whose anger has run out is called again. A dead current still in
    /// the level resolves (`getLivingEntityFromUUIDMemory` only asks
    /// `instanceof LivingEntity`), so a nearer dead current stands and a
    /// farther one does not.
    #[test]
    #[ignore = "daily"]
    fn an_anger_broadcast_retargets_only_a_closer_attacker() {
        let mut events = Vec::new();
        let ran = with_test_world(&[], |w, _| {
            let mut w = w.clone();
            let mut victim = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            victim.ai.last_hurt_by = Some(Who::Mob(9));
            victim.ai.last_hurt_by_time = 5;
            let items = crate::items::Items::empty();
            let recipient = |id: u32,
                             species: Species,
                             at: Vec3,
                             angry_at: Option<Who>,
                             anger: i32|
             -> crate::mobs::Seen {
                let mut m = mob(id, species, at);
                m.ai.target = angry_at;
                m.extra.piglin.angry_at = angry_at;
                m.extra.anger = anger;
                m.seen(None, &items)
            };
            let far = Some(Who::Mob(10));
            let others = [
                recipient(2, Species::Piglin, Vec3::new(4.0, 64.0, 0.0), None, 0),
                recipient(3, Species::Piglin, Vec3::new(4.0, 64.0, 0.0), far, 600),
                recipient(
                    4,
                    Species::Piglin,
                    Vec3::new(6.0, 64.0, 0.0),
                    Some(Who::Mob(11)),
                    600,
                ),
                recipient(
                    5,
                    Species::Piglin,
                    Vec3::new(4.0, 64.0, 0.0),
                    Some(Who::Mob(9)),
                    600,
                ),
                recipient(6, Species::Piglin, Vec3::new(4.0, 64.0, 0.0), far, 0),
                recipient(7, Species::PiglinBrute, Vec3::new(4.0, 64.0, 0.0), far, 600),
                recipient(
                    8,
                    Species::Piglin,
                    Vec3::new(4.0, 64.0, 0.0),
                    Some(Who::Mob(12)),
                    600,
                ),
                // Angry at a dead mob still in the level (mob 14, at 4.5):
                // strictly nearer than the attacker, so it stands.
                recipient(
                    13,
                    Species::Piglin,
                    Vec3::new(4.0, 64.0, 0.0),
                    Some(Who::Mob(14)),
                    600,
                ),
                // Angry at a dead mob farther than the attacker (mob 16):
                // the attacker is taken.
                recipient(
                    15,
                    Species::Piglin,
                    Vec3::new(4.0, 64.0, 0.0),
                    Some(Who::Mob(16)),
                    600,
                ),
                mob(9, Species::Zombie, Vec3::new(3.0, 64.0, 0.0)).seen(None, &items),
                mob(10, Species::Zombie, Vec3::new(30.0, 64.0, 0.0)).seen(None, &items),
                mob(11, Species::Zombie, Vec3::new(5.0, 64.0, 0.0)).seen(None, &items),
                mob(12, Species::Zombie, Vec3::new(5.0, 64.0, 0.0)).seen(None, &items),
                {
                    let mut dead = mob(14, Species::Zombie, Vec3::new(4.5, 64.0, 0.0));
                    dead.health = 0.0;
                    dead.seen(None, &items)
                },
                {
                    let mut dead = mob(16, Species::Zombie, Vec3::new(30.0, 64.0, 0.0));
                    dead.health = 0.0;
                    dead.seen(None, &items)
                },
            ];
            w.others = &others;
            // The sensor tick that stored `NEARBY_ADULT_PIGLINS`, before the hit.
            piglin_sense(&mut victim, &w);
            let mut lr = crate::mobs::world::level_random(1);
            before_goals(&mut victim, &w, &mut lr, &mut events);
        });
        if !ran {
            return;
        }
        let mut called: Vec<u32> = events
            .iter()
            .filter_map(|e| match e {
                MobEvent::PiglinAngerTarget {
                    mob,
                    target: Who::Mob(9),
                    ..
                } => Some(*mob),
                _ => None,
            })
            .collect();
        called.sort_unstable();
        assert_eq!(
            called,
            [2, 3, 6, 7, 8, 15],
            "only the target-less, the farther-angry (dead or alive), the \
             expired-anger and the tied recipients are re-angered at the \
             attacker; a nearer dead current stands: {events:?}"
        );
    }

    /// `PiglinAi.broadcastAngerTarget`'s hoglin rule, per recipient: with a
    /// hoglin attacker, a piglin that cannot hunt (its saved `CannotHunt`),
    /// a brute (`canHunt` is always false for one) and every recipient of an
    /// unhuntable hoglin are skipped; a piglin that can hunt is called.
    #[test]
    #[ignore = "daily"]
    fn an_anger_broadcast_skips_recipients_that_cannot_hunt_the_hoglin() {
        let mut huntable_events = Vec::new();
        let mut unhuntable_events = Vec::new();
        let ran = with_test_world(&[], |w, _| {
            let mut w = w.clone();
            let mut victim = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            victim.ai.last_hurt_by = Some(Who::Mob(9));
            victim.ai.last_hurt_by_time = 5;
            let items = crate::items::Items::empty();
            let mut cannot_hunt = mob(3, Species::Piglin, Vec3::new(4.0, 64.0, 0.0));
            cannot_hunt.extra.piglin.cannot_hunt = true;
            let others = [
                mob(2, Species::Piglin, Vec3::new(4.0, 64.0, 0.0)).seen(None, &items),
                cannot_hunt.seen(None, &items),
                mob(4, Species::PiglinBrute, Vec3::new(4.0, 64.0, 0.0)).seen(None, &items),
                mob(9, Species::Hoglin, Vec3::new(3.0, 64.0, 0.0)).seen(None, &items),
            ];
            w.others = &others;
            piglin_sense(&mut victim, &w);
            let mut lr = crate::mobs::world::level_random(1);
            before_goals(&mut victim, &w, &mut lr, &mut huntable_events);

            // The same hit by a hoglin that cannot be hunted calls no one.
            let others = [
                mob(2, Species::Piglin, Vec3::new(4.0, 64.0, 0.0)).seen(None, &items),
                {
                    let mut h = mob(9, Species::Hoglin, Vec3::new(3.0, 64.0, 0.0));
                    h.extra.cannot_be_hunted = true;
                    h.seen(None, &items)
                },
            ];
            w.others = &others;
            victim.extra.piglin.hurt_seen = 0;
            victim.ai.last_hurt_by_time = 6;
            before_goals(&mut victim, &w, &mut lr, &mut unhuntable_events);
        });
        if !ran {
            return;
        }
        let called = |events: &[MobEvent]| {
            events
                .iter()
                .filter_map(|e| match e {
                    MobEvent::PiglinAngerTarget { mob, .. } => Some(*mob),
                    _ => None,
                })
                .collect::<Vec<u32>>()
        };
        assert_eq!(
            called(&huntable_events),
            [2],
            "only the piglin that can hunt is called to a hoglin attacker: \
             {huntable_events:?}"
        );
        assert!(
            called(&unhuntable_events).is_empty(),
            "an unhuntable hoglin calls no recipient: {unhuntable_events:?}"
        );
    }

    /// `findNearestValidAttackTarget`: while `UNIVERSAL_ANGER` lasts, a piglin whose
    /// `ANGRY_AT` player is gone goes for the next player it sees, gold armour or not.
    #[test]
    #[ignore = "daily"]
    fn universal_anger_makes_a_piglin_hostile_to_a_gold_wearer() {
        let mut hostile = Vec::new();
        let ran = with_test_world(&[], |w, _| {
            let mut w = w.clone();
            let mut player = test_player(Vec3::new(2.0, 64.0, 0.0));
            player.gold_armor = true;
            w.player = Some(player);
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            hostile.push(hostile_to_player(&piglin, &w));
            piglin.extra.piglin.universal_anger = 600;
            hostile.push(hostile_to_player(&piglin, &w));
        });
        if !ran {
            return;
        }
        assert_eq!(hostile, [false, true]);
    }

    /// `PiglinAi.setAngerTarget`: a piglin angered by a hoglin starts the
    /// `HUNTED_RECENTLY` wait (600-2400 ticks), so it does not hunt again at
    /// once; a piglin that cannot hunt starts none.
    #[test]
    #[ignore = "daily"]
    fn a_piglin_hit_by_a_hoglin_waits_before_hunting_again() {
        let mut waits = Vec::new();
        let ran = with_test_world(&[], |w, _| {
            let mut w = w.clone();
            let hoglin = mob(9, Species::Hoglin, Vec3::new(2.0, 64.0, 0.0));
            let others = [hoglin.seen(None, &crate::items::Items::empty())];
            w.others = &others;
            for cannot_hunt in [false, true] {
                let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
                piglin.extra.piglin.hunt_wait = Some(42);
                piglin.extra.piglin.cannot_hunt = cannot_hunt;
                piglin.ai.last_hurt_by = Some(Who::Mob(9));
                piglin.ai.last_hurt_by_time = 5;
                let mut events = Vec::new();
                let mut lr = crate::mobs::world::level_random(1);
                before_goals(&mut piglin, &w, &mut lr, &mut events);
                waits.push(piglin.extra.piglin.hunt_wait.unwrap());
            }
        });
        if !ran {
            return;
        }
        assert!(
            (600..=2400).contains(&waits[0]),
            "the victim waits before hunting again: {}",
            waits[0]
        );
        assert_eq!(waits[1], 42, "a piglin that cannot hunt starts no wait");
    }
}

#[cfg(test)]
mod target_priority_tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;
    use crate::mobs::world::with_built_test_world;
    use crate::mobs::world::{test_player, with_test_world};
    use std::sync::Arc;

    fn mob(id: u32, species: Species, at: Vec3) -> Mob {
        let mut kind = kind();
        Arc::make_mut(&mut kind).species = species;
        Mob::new(id, kind, at, 0.0)
    }
    /// Tick the target goals as the AI tick does, past their random interval,
    /// until one takes a target.
    fn acquire(m: &mut Mob, w: &MobWorld) -> Option<Who> {
        let mut targets = std::mem::take(&mut m.ai.targets);
        let mut level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w,
            level: &mut level.level(),
            events: &mut events,
        };
        for _ in 0..200 {
            targets.tick(m, &mut cx);
            if m.ai.target.is_some() {
                break;
            }
        }
        let taken = m.ai.target;
        m.ai.targets = targets;
        taken
    }
    /// Tick the post-goals step once, as the mob tick does: a piglin's
    /// brain, a brute's own step.
    fn step_once(m: &mut Mob, w: &MobWorld) {
        if m.species() == Species::PiglinBrute {
            let mut events = Vec::new();
            brute_step(m, w, &mut crate::mobs::world::level_random(0), &mut events);
        } else {
            tick_brain(m, w, &mut Vec::new());
        }
    }
    /// Tick the target goals (`GoalSelector.tick`) until `want` is held: a
    /// lower branch may be taken first and replaced by a higher one, as in play.
    fn acquire_until(m: &mut Mob, w: &MobWorld, want: Who) -> Option<Who> {
        let mut targets = std::mem::take(&mut m.ai.targets);
        let mut level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w,
            level: &mut level.level(),
            events: &mut events,
        };
        for _ in 0..400 {
            targets.tick(m, &mut cx);
            if m.ai.target == Some(want) {
                break;
            }
        }
        let taken = m.ai.target;
        m.ai.targets = targets;
        taken
    }

    /// `PiglinAi.findNearestValidAttackTarget`: a visible nemesis (a wither
    /// skeleton here) outranks a player not wearing gold, and an `ANGRY_AT`
    /// player outranks the nemesis.
    #[test]
    #[ignore = "daily"]
    fn a_piglin_picks_its_anger_then_a_nemesis_then_a_goldless_player() {
        let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(3.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let others = [skeleton.seen(None, &items)];
        for angry in [false, true] {
            let ran = with_test_world(&others, |w, _| {
                let mut w = w.clone();
                w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
                w.others = &others;
                let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
                register_piglin(&mut piglin);
                if angry {
                    set_guarded_anger_target(&mut piglin, None);
                    piglin.ai.target = None;
                }
                piglin_sense(&mut piglin, &w);
                let want = if angry {
                    Some(Who::Player)
                } else {
                    Some(Who::Mob(2))
                };
                assert_eq!(acquire(&mut piglin, &w), want, "angry={angry}");
            });
            assert!(ran, "vanilla data is missing");
        }
    }

    /// `PiglinBruteAi.findNearestValidAttackTarget`: the nemesis a brute
    /// attacks is a wither skeleton or the wither boss.
    #[test]
    #[ignore = "daily"]
    fn a_brute_attacks_a_visible_wither_boss() {
        let wither = mob(2, Species::Wither, Vec3::new(3.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let others = [wither.seen(None, &items)];
        let ran = with_test_world(&others, |w, _| {
            let mut w = w.clone();
            w.others = &others;
            let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
            register_brute(&mut brute);
            assert_eq!(acquire(&mut brute, &w), Some(Who::Mob(2)));
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `Sensor.isEntityTargetable` / `isEntityAttackable` scale the follow
    /// range by the target's visibility (`TargetingConditions.test`:
    /// `max(range * getVisibilityPercent, 2)`): a bare invisible mob at 10
    /// blocks is beyond a piglin's 2-block floor, a fully armoured invisible
    /// one (16 * 0.7 * 1.0) is not, and a worn piglin head halves the range
    /// to a piglin. The current attack target ignores invisibility testing
    /// in every arm, including a broadcast recipient's.
    #[test]
    #[ignore = "daily"]
    fn brain_sensors_scale_the_range_by_a_mobs_visibility() {
        use horizon_items::equipment::{CHEST, FEET, HEAD, LEGS};
        // The piglin head's `mob_visibility` is its item's default component.
        let mut items = crate::items::Items::empty();
        let ran = with_test_world(&[], |w, _| items = w.items.expect("the item table").clone());
        assert!(ran, "vanilla data is missing");
        let seen_of = |species: Species, x: f64, invisible: bool, worn: &[&str]| {
            let mut target = mob(2, species, Vec3::new(x, 64.0, 0.0));
            target.invisible = invisible;
            for (slot, item) in [FEET, LEGS, CHEST, HEAD].into_iter().zip(worn.iter()) {
                target.extra.set_slot_id(slot, Some((*item).into()));
            }
            target.seen(None, &items)
        };
        let armour = [
            "minecraft:iron_boots",
            "minecraft:iron_leggings",
            "minecraft:iron_chestplate",
            "minecraft:iron_helmet",
        ];
        for (name, seen, expected) in [
            (
                "a visible wither skeleton at 10 blocks",
                seen_of(Species::WitherSkeleton, 10.0, false, &[]),
                true,
            ),
            (
                "a bare invisible wither skeleton at 10 blocks (16 * 0.07, floored to 2)",
                seen_of(Species::WitherSkeleton, 10.0, true, &[]),
                false,
            ),
            (
                "the same invisible skeleton at 1.5 blocks, inside the floor",
                seen_of(Species::WitherSkeleton, 1.5, true, &[]),
                true,
            ),
            (
                "a fully armoured invisible skeleton at 10 blocks (16 * 0.7)",
                seen_of(Species::WitherSkeleton, 10.0, true, &armour),
                true,
            ),
            (
                "a zombie in a piglin head at 10 blocks (16 * 0.5)",
                seen_of(
                    Species::Zombie,
                    10.0,
                    false,
                    &["", "", "", "minecraft:piglin_head"],
                ),
                false,
            ),
            (
                "the same zombie at 7 blocks",
                seen_of(
                    Species::Zombie,
                    7.0,
                    false,
                    &["", "", "", "minecraft:piglin_head"],
                ),
                true,
            ),
        ] {
            let others = [seen];
            let ran = with_test_world(&others, |w, _| {
                let mut w = w.clone();
                w.others = &others;
                let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
                Arc::make_mut(&mut piglin.kind).id = "minecraft:piglin".into();
                piglin.attrs.follow_range = 16.0;
                assert_eq!(visible(&mut piglin, &w, Who::Mob(2)), expected, "{name}");
                assert_eq!(
                    attackable(&mut piglin, &w, Who::Mob(2), true),
                    expected,
                    "{name}"
                );
                assert_eq!(
                    attackable(&mut piglin, &w, Who::Mob(2), false),
                    expected,
                    "{name} (ignoring line of sight)"
                );
                let mut recipient = mob(3, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
                recipient.kind = piglin.kind.clone();
                let recipient = recipient.seen(None, &items);
                assert_eq!(
                    recipient_attackable(&recipient, &w, Who::Mob(2)),
                    expected,
                    "{name} (broadcast recipient)"
                );
            });
            assert!(ran, "vanilla data is missing");
        }
        // The current attack target ignores invisibility testing: the same
        // bare invisible skeleton at 10 blocks.
        let others = [seen_of(Species::WitherSkeleton, 10.0, true, &[])];
        let ran = with_test_world(&others, |w, _| {
            let mut w = w.clone();
            w.others = &others;
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            piglin.attrs.follow_range = 16.0;
            set_anger_target(&mut piglin, Who::Mob(2), None);
            assert!(!visible(&mut piglin, &w, Who::Mob(2)), "not yet the target");
            assert!(!angry_mob_valid(&piglin, &w), "scaled range is 2 blocks");
            piglin.ai.target = Some(Who::Mob(2));
            assert!(visible(&mut piglin, &w, Who::Mob(2)), "the attack target");
            assert!(attackable(&mut piglin, &w, Who::Mob(2), true));
            assert!(attackable(&mut piglin, &w, Who::Mob(2), false));
            assert!(angry_mob_valid(&piglin, &w));
            let mut recipient_mob = mob(3, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            recipient_mob.ai.target = Some(Who::Mob(2));
            let recipient = recipient_mob.seen(None, &items);
            assert!(recipient_attackable(&recipient, &w, Who::Mob(2)));
            // The player arm scales the same way, with the same exemption.
            let mut player = test_player(Vec3::new(10.0, 64.0, 0.0));
            player.invisible = true;
            w.player = Some(player);
            piglin.ai.target = None;
            assert!(
                !visible(&mut piglin, &w, Who::Player),
                "an invisible player at 10 blocks"
            );
            piglin.ai.target = Some(Who::Player);
            assert!(visible(&mut piglin, &w, Who::Player), "the attack target");
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinSpecificSensor.doTick`: the sensed player is
    /// `NEAREST_TARGETABLE_PLAYER_NOT_WEARING_GOLD` only while it wears no
    /// safe armour.
    #[test]
    #[ignore = "daily"]
    fn the_sensor_remembers_a_goldless_player_only() {
        for gold in [false, true] {
            let ran = with_test_world(&[], |w, _| {
                let mut w = w.clone();
                let mut player = test_player(Vec3::new(2.0, 64.0, 0.0));
                player.gold_armor = gold;
                let uuid = player.uuid;
                w.player = Some(player);
                let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
                piglin_sense(&mut piglin, &w);
                assert_eq!(
                    piglin.extra.piglin.gold_less_player,
                    (!gold).then_some(uuid),
                    "gold={gold}"
                );
            });
            assert!(ran, "vanilla data is missing");
        }
    }

    /// `PiglinBruteAi.findNearestValidAttackTarget`: an `ANGRY_AT` mob
    /// outranks the visible player, however near.
    #[test]
    #[ignore = "daily"]
    fn a_brutes_anger_at_a_mob_comes_before_the_player() {
        let zombie = mob(9, Species::ZombifiedPiglin, Vec3::new(4.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let others = [zombie.seen(None, &items)];
        let ran = with_test_world(&others, |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
            w.others = &others;
            let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
            register_brute(&mut brute);
            set_anger_target(&mut brute, Who::Mob(9), None);
            // Vanilla's first branch returns the angry mob itself.
            assert_eq!(acquire(&mut brute, &w), Some(Who::Mob(9)));
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `MoveToTargetSink.tryComputePath` stamps `CANT_REACH_WALK_TARGET_SINCE`
    /// when the fight walk cannot reach its target, `setAngerTarget` erases
    /// it, and `StopAttackingIfTargetInvalid` drops the target once it is
    /// over 200 ticks old.
    #[test]
    #[ignore = "daily"]
    fn an_unreachable_target_is_given_up_after_200_ticks() {
        use horizon_world::registry::BlockRegistry;
        fn build(world: &mut crate::world::World, registry: &BlockRegistry) {
            let stone = registry.default_state("minecraft:stone").unwrap();
            for cx in -4..4 {
                for cz in -4..4 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            for x in -16..16 {
                for z in -16..16 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
            // A stone shell around the player's blocks at (8, 64..65, 0).
            for x in 7..10 {
                for y in 64..67 {
                    for z in -1..2 {
                        if (x, y) != (8, 64) && (x, y, z) != (8, 65, 0) {
                            world.set(x, y, z, stone).unwrap();
                        }
                    }
                }
            }
        }
        let ran = with_built_test_world(&[], build, |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(8.0, 64.0, 0.0)));
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            piglin.ai.target = Some(Who::Player);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut goal = FightMelee::default();
            {
                let mut cx = Cx {
                    w: &w,
                    level: &mut level.level(),
                    events: &mut events,
                };
                // The first tick only queues the walk (`walk` is set at its
                // end); the next ones try it.
                for _ in 0..3 {
                    goal.tick(&mut piglin, &mut cx);
                }
            }
            let since = piglin
                .extra
                .piglin
                .cant_reach_since
                .expect("the walk failed");
            w.game_time = since + 201;
            let mut cx = Cx {
                w: &w,
                level: &mut level.level(),
                events: &mut events,
            };
            assert!(
                !goal.can_continue(&mut piglin, &mut cx),
                "tired of reaching"
            );
            goal.stop(&mut piglin, &mut cx);
            assert_eq!(piglin.ai.target, None, "the target is given up");
            // A fresh anger erases the can't-reach time.
            piglin.extra.piglin.cant_reach_since = Some(1);
            set_anger_target(&mut piglin, Who::Player, None);
            assert_eq!(piglin.extra.piglin.cant_reach_since, None);
        });
        assert!(ran, "vanilla data is missing");
    }

    /// Tick the fight goals once and say whether the melee goal started.
    fn melee_running(m: &mut Mob, w: &MobWorld) -> bool {
        let mut goals = std::mem::take(&mut m.ai.goals);
        let mut level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w,
            level: &mut level.level(),
            events: &mut events,
        };
        goals.tick(m, &mut cx);
        let running = goals.is_running("MeleeAttack");
        m.ai.goals = goals;
        running
    }

    /// A floor with a stone wall at x=2, between a piglin at the origin and
    /// a player at x=5: within follow range, but out of sight.
    fn wall_build(
        world: &mut crate::world::World,
        registry: &horizon_world::registry::BlockRegistry,
    ) {
        let stone = registry.default_state("minecraft:stone").unwrap();
        for cx in -4..4 {
            for cz in -4..4 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        for x in -16..16 {
            for z in -16..16 {
                world.set(x, 63, z, stone).unwrap();
            }
        }
        for y in 64..67 {
            for z in -1..2 {
                world.set(2, y, z, stone).unwrap();
            }
        }
    }

    /// `Sensor.isEntityAttackableIgnoringLineOfSight`: the range is scaled
    /// by the player's visibility (`TargetingConditions`), so an invisible
    /// player 10 blocks away (scaled range 2) is no angry branch and does
    /// not block the nemesis.
    #[test]
    #[ignore = "daily"]
    fn an_invisible_player_beyond_the_scaled_range_does_not_block_the_nemesis() {
        let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(3.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let others = [skeleton.seen(None, &items)];
        let ran = with_test_world(&others, |w, _| {
            let mut w = w.clone();
            let mut player = test_player(Vec3::new(10.0, 64.0, 0.0));
            player.invisible = true;
            w.player = Some(player);
            w.others = &others;
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            register_piglin(&mut piglin);
            set_guarded_anger_target(&mut piglin, None);
            piglin.ai.target = None;
            assert!(!angry_player_valid(&piglin, &w), "scaled range is 2 blocks");
            assert_eq!(acquire(&mut piglin, &w), Some(Who::Mob(2)));
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinAi.findNearestValidAttackTarget`: the universal-anger branch
    /// needs the nearest *visible* attackable player; one behind a wall
    /// falls through to the nemesis.
    #[test]
    #[ignore = "daily"]
    fn an_unseen_universal_anger_player_does_not_block_the_nemesis() {
        let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(-3.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let others = [skeleton.seen(None, &items)];
        let ran = with_built_test_world(&others, wall_build, |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(5.0, 64.0, 0.0)));
            w.others = &others;
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            register_piglin(&mut piglin);
            piglin.extra.piglin.universal_anger = 600;
            assert!(
                piglin_nemesis_gate(&piglin, &w),
                "the unseen player is no universal branch"
            );
            assert_eq!(acquire(&mut piglin, &w), Some(Who::Mob(2)));
        });
        assert!(ran, "vanilla data is missing");
    }

    /// The `ANGRY_AT` branch ignores line of sight: an angry player behind
    /// a wall, within the scaled range, is still the target.
    #[test]
    #[ignore = "daily"]
    fn an_occluded_angry_player_is_still_attacked() {
        let ran = with_built_test_world(&[], wall_build, |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(5.0, 64.0, 0.0)));
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            register_piglin(&mut piglin);
            set_guarded_anger_target(&mut piglin, None);
            piglin.ai.target = None;
            assert_eq!(acquire(&mut piglin, &w), Some(Who::Player));
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinBruteAi.findNearestValidAttackTarget`: the visible player
    /// branch precedes the nemesis, whatever the goals' interval rolls.
    #[test]
    #[ignore = "daily"]
    fn a_brutes_nemesis_waits_for_the_visible_player() {
        let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(3.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let others = [skeleton.seen(None, &items)];
        let ran = with_test_world(&others, |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
            w.others = &others;
            let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
            register_brute(&mut brute);
            assert!(
                !brute_nemesis_gate(&brute, &w),
                "the player branch is first"
            );
            assert_eq!(acquire(&mut brute, &w), Some(Who::Player));
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinBruteAi.isNearestValidAttackTarget`: a brute fighting the
    /// visible player gives it up for an `ANGRY_AT` mob behind a wall —
    /// the anger branch ignores line of sight and outranks the player,
    /// and while it stands the nearer visible player is not re-picked.
    #[test]
    #[ignore = "daily"]
    fn a_brute_switches_to_its_anger_behind_a_wall_over_the_visible_player() {
        let zombie = mob(9, Species::ZombifiedPiglin, Vec3::new(5.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let others = [zombie.seen(None, &items)];
        let ran = with_built_test_world(&others, wall_build, |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(-3.0, 64.0, 0.0)));
            w.others = &others;
            let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
            register_brute(&mut brute);
            assert_eq!(acquire(&mut brute, &w), Some(Who::Player));
            set_anger_target(&mut brute, Who::Mob(9), None);
            assert!(!brute.sees(&w, Who::Mob(9)), "the wall hides the angry mob");
            step_once(&mut brute, &w);
            assert_eq!(
                brute.ai.target, None,
                "the player is no longer the nearest valid target"
            );
            assert_eq!(
                acquire_until(&mut brute, &w, Who::Mob(9)),
                Some(Who::Mob(9))
            );
            step_once(&mut brute, &w);
            assert_eq!(
                brute.ai.target,
                Some(Who::Mob(9)),
                "the anger branch still picks the mob over the player"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinBruteAi.isNearestValidAttackTarget`: a brute fighting a
    /// nemesis gives it up for a visible attackable player — the player
    /// branch stands between anger and nemesis.
    #[test]
    #[ignore = "daily"]
    fn a_brute_switches_from_a_nemesis_to_a_visible_player() {
        let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(3.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let others = [skeleton.seen(None, &items)];
        let ran = with_test_world(&others, |w, _| {
            let mut w = w.clone();
            w.others = &others;
            let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
            register_brute(&mut brute);
            assert_eq!(acquire(&mut brute, &w), Some(Who::Mob(2)));
            w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
            step_once(&mut brute, &w);
            assert_eq!(
                brute.ai.target, None,
                "the nemesis is no longer the nearest valid target"
            );
            assert_eq!(
                acquire_until(&mut brute, &w, Who::Player),
                Some(Who::Player)
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinBruteAi.isNearestValidAttackTarget`: a brute fighting a
    /// wither skeleton gives it up for a nearer nemesis — here the wither
    /// boss, which the nemesis branch names beside the skeleton.
    #[test]
    #[ignore = "daily"]
    fn a_brute_switches_to_a_nearer_wither_boss() {
        let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(6.0, 64.0, 0.0));
        let wither = mob(3, Species::Wither, Vec3::new(3.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let first = [skeleton.seen(None, &items)];
        let both = [skeleton.seen(None, &items), wither.seen(None, &items)];
        let ran = with_test_world(&first, |w, _| {
            let mut w = w.clone();
            w.others = &first;
            let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
            register_brute(&mut brute);
            assert_eq!(acquire(&mut brute, &w), Some(Who::Mob(2)));
            w.others = &both;
            step_once(&mut brute, &w);
            assert_eq!(
                brute.ai.target, None,
                "the skeleton is no longer the nearest valid target"
            );
            assert_eq!(
                acquire_until(&mut brute, &w, Who::Mob(3)),
                Some(Who::Mob(3))
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinBruteAi.findNearestValidAttackTarget`'s nemesis branch names
    /// only wither skeletons and the wither: a nearer non-nemesis mob does
    /// not displace a held nemesis, with or without the species index (the
    /// index-less fallback scan must apply the same species filter).
    #[test]
    #[ignore = "daily"]
    fn a_brute_keeps_its_nemesis_over_a_nearer_non_nemesis() {
        let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(6.0, 64.0, 0.0));
        let zombie = mob(3, Species::Zombie, Vec3::new(2.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let first = [skeleton.seen(None, &items)];
        let both = [skeleton.seen(None, &items), zombie.seen(None, &items)];
        let ran = with_test_world(&first, |w, _| {
            let mut w = w.clone();
            w.others = &first;
            let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
            register_brute(&mut brute);
            assert_eq!(acquire(&mut brute, &w), Some(Who::Mob(2)));
            w.others = &both;
            let slots = crate::mobs::species_slots::SpeciesSlots::new(&both);
            for indexed in [false, true] {
                w.species_slots = indexed.then_some(&slots);
                step_once(&mut brute, &w);
                assert_eq!(
                    brute.ai.target,
                    Some(Who::Mob(2)),
                    "a nearer zombie is not a nemesis (species index: {indexed})"
                );
            }
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinAi.findNearestValidAttackTarget`: the nemesis branch precedes
    /// the gold-less player, whatever the goals' interval rolls.
    #[test]
    #[ignore = "daily"]
    fn a_piglins_goldless_player_waits_for_the_nemesis() {
        let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(3.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let others = [skeleton.seen(None, &items)];
        let ran = with_test_world(&others, |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
            w.others = &others;
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            register_piglin(&mut piglin);
            piglin_sense(&mut piglin, &w);
            assert!(piglin.extra.piglin.nemesis.is_some(), "the nemesis is seen");
            assert!(
                !piglin_gold_less_player(&piglin, &w),
                "the nemesis branch is first"
            );
            assert_eq!(acquire(&mut piglin, &w), Some(Who::Mob(2)));
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinAi.isNearestValidAttackTarget`: a piglin fighting a nemesis
    /// gives it up for an `ANGRY_AT` mob behind a wall — the anger branch
    /// ignores line of sight and outranks the nemesis, and while it stands
    /// the nemesis is not re-picked.
    #[test]
    #[ignore = "daily"]
    fn a_piglin_switches_to_its_anger_behind_a_wall_over_a_nemesis() {
        let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(-3.0, 64.0, 0.0));
        let zombie = mob(9, Species::ZombifiedPiglin, Vec3::new(5.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let others = [skeleton.seen(None, &items), zombie.seen(None, &items)];
        let ran = with_built_test_world(&others, wall_build, |w, _| {
            let mut w = w.clone();
            w.others = &others;
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            register_piglin(&mut piglin);
            assert_eq!(acquire(&mut piglin, &w), Some(Who::Mob(2)));
            set_anger_target(&mut piglin, Who::Mob(9), None);
            assert!(
                !piglin.sees(&w, Who::Mob(9)),
                "the wall hides the angry mob"
            );
            step_once(&mut piglin, &w);
            assert_eq!(
                piglin.ai.target, None,
                "the nemesis is no longer the nearest valid target"
            );
            assert_eq!(
                acquire_until(&mut piglin, &w, Who::Mob(9)),
                Some(Who::Mob(9))
            );
            step_once(&mut piglin, &w);
            assert_eq!(
                piglin.ai.target,
                Some(Who::Mob(9)),
                "the anger branch still picks the mob over the nemesis"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinAi.isNearestValidAttackTarget`: a piglin fighting a player
    /// not wearing gold keeps it while it is still the sensed gold-less
    /// player, and gives it up for a nemesis the sensor then sees — the
    /// nemesis branch stands between the anger branches and the gold-less
    /// player.
    #[test]
    #[ignore = "daily"]
    fn a_piglin_switches_from_a_goldless_player_to_a_nemesis() {
        let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(3.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let first: [Seen; 0] = [];
        let both = [skeleton.seen(None, &items)];
        let ran = with_test_world(&first, |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            register_piglin(&mut piglin);
            piglin_sense(&mut piglin, &w);
            assert_eq!(acquire(&mut piglin, &w), Some(Who::Player));
            step_once(&mut piglin, &w);
            assert_eq!(
                piglin.ai.target,
                Some(Who::Player),
                "the sensed gold-less player is still the nearest valid target"
            );
            w.others = &both;
            piglin_sense(&mut piglin, &w);
            assert!(
                piglin.extra.piglin.nemesis.is_some(),
                "the sensor now sees the nemesis"
            );
            step_once(&mut piglin, &w);
            assert_eq!(
                piglin.ai.target, None,
                "the gold-less player is no longer the nearest valid target"
            );
            assert_eq!(
                acquire_until(&mut piglin, &w, Who::Mob(2)),
                Some(Who::Mob(2))
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinAi.isNearestValidAttackTarget`: a piglin fighting a wither
    /// skeleton gives it up for a nearer nemesis — here the wither boss,
    /// which the nemesis branch names beside the skeleton.
    #[test]
    #[ignore = "daily"]
    fn a_piglin_switches_to_a_nearer_wither_boss() {
        let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(6.0, 64.0, 0.0));
        let wither = mob(3, Species::Wither, Vec3::new(3.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let first = [skeleton.seen(None, &items)];
        let both = [skeleton.seen(None, &items), wither.seen(None, &items)];
        let ran = with_test_world(&first, |w, _| {
            let mut w = w.clone();
            w.others = &first;
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            register_piglin(&mut piglin);
            assert_eq!(acquire(&mut piglin, &w), Some(Who::Mob(2)));
            step_once(&mut piglin, &w);
            assert_eq!(
                piglin.ai.target,
                Some(Who::Mob(2)),
                "the only nemesis is still the nearest valid target"
            );
            w.others = &both;
            piglin_sense(&mut piglin, &w);
            step_once(&mut piglin, &w);
            assert_eq!(
                piglin.ai.target, None,
                "the skeleton is no longer the nearest valid target"
            );
            assert_eq!(
                acquire_until(&mut piglin, &w, Who::Mob(3)),
                Some(Who::Mob(3))
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinAi.isNearestValidAttackTarget`: acquisition and the
    /// held-target check name the same nemesis on uneven ground. The
    /// sensor orders from the feet, so it senses the skeleton at
    /// (3, 64, 0) over the wither at (3.1, 65, 0); a live scan from the
    /// eyes (eye height 1.3 in this helper) would order them the other
    /// way and re-take a target the check keeps clearing.
    #[test]
    #[ignore = "daily"]
    fn a_piglin_acquires_the_sensed_nemesis_not_the_eye_nearest() {
        let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(3.0, 64.0, 0.0));
        let wither = mob(3, Species::Wither, Vec3::new(3.1, 65.0, 0.0));
        let items = crate::items::Items::empty();
        let both = [skeleton.seen(None, &items), wither.seen(None, &items)];
        let ran = with_test_world(&both, |w, _| {
            let mut w = w.clone();
            w.others = &both;
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            register_piglin(&mut piglin);
            piglin_sense(&mut piglin, &w);
            assert_eq!(
                piglin.extra.piglin.nemesis,
                Some(Who::Mob(2)),
                "the sensor orders nemeses from the feet"
            );
            assert_eq!(
                acquire(&mut piglin, &w),
                Some(Who::Mob(2)),
                "acquisition takes the sensed nemesis, not the eye-nearest"
            );
            for _ in 0..3 {
                piglin_sense(&mut piglin, &w);
                step_once(&mut piglin, &w);
                assert_eq!(
                    piglin.ai.target,
                    Some(Who::Mob(2)),
                    "the held sensed nemesis is not cleared and re-taken"
                );
            }
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinSpecificSensor` remembers the player entity itself: a gold
    /// wearer rebound as the selected player before the next sensor tick
    /// does not inherit the gold-less memory.
    #[test]
    #[ignore = "daily"]
    fn a_goldless_memory_does_not_transfer_to_a_rebound_player() {
        let ran = with_test_world(&[], |w, _| {
            let mut w = w.clone();
            let mut sensed = test_player(Vec3::new(2.0, 64.0, 0.0));
            sensed.uuid = [1, 0, 0, 0];
            w.player = Some(sensed);
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            register_piglin(&mut piglin);
            piglin_sense(&mut piglin, &w);
            assert!(
                piglin_gold_less_player(&piglin, &w),
                "the sensed gold-less player passes the gate"
            );
            let mut rebound = test_player(Vec3::new(1.0, 64.0, 0.0));
            rebound.uuid = [2, 0, 0, 0];
            rebound.gold_armor = true;
            w.player = Some(rebound);
            assert!(
                !piglin_gold_less_player(&piglin, &w),
                "a different, gold-wearing player is not the sensed one"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinSpecificSensor` over every player: the tick's player wearing
    /// gold does not hide a farther player wearing none — the gold-less
    /// memory is that player, and the gate passes for them (tested as the
    /// tick's player), not for the gold wearer.
    #[test]
    #[ignore = "daily"]
    fn the_sensor_remembers_the_goldless_player_past_a_gold_wearer() {
        use crate::mobs::player_selection::{PlayerSelection, TickPlayer};
        let ran = with_test_world(&[], |w, _| {
            let mut w = w.clone();
            let mut wearer = test_player(Vec3::new(2.0, 64.0, 0.0));
            wearer.uuid = [0, 0, 0, 1];
            wearer.gold_armor = true;
            let mut goldless = test_player(Vec3::new(5.0, 64.0, 0.0));
            goldless.uuid = [0, 0, 0, 2];
            let selection = PlayerSelection::new(
                vec![
                    TickPlayer {
                        entity_id: 100,
                        connection: None,
                        view: wearer.clone(),
                    },
                    TickPlayer {
                        entity_id: 200,
                        connection: Some(7),
                        view: goldless,
                    },
                ],
                Some(100),
            )
            .unwrap();
            w.player = Some(wearer);
            w.player_identity = Some(([0, 0, 0, 1], 100));
            w.player_selection = Some(&selection);
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            register_piglin(&mut piglin);
            piglin_sense(&mut piglin, &w);
            assert_eq!(
                piglin.extra.piglin.gold_less_player,
                Some([0, 0, 0, 2]),
                "the farther gold-less player is remembered"
            );
            assert!(
                !piglin_gold_less_player(&piglin, &w),
                "the gold wearer is not the sensed player"
            );
            assert!(
                w.as_player(&mut piglin, PlayerKey(Some(200)), |m, w| {
                    piglin_gold_less_player(m, w)
                }),
                "tested as the gold-less player, the gate passes"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `MoveToTargetSink.checkExtraStartConditions`: reaching the target
    /// erases the can't-reach time even when no path is active, so an
    /// adjacent target is not dropped 201 ticks after an old stamp.
    #[test]
    #[ignore = "daily"]
    fn reaching_the_target_erases_the_cant_reach_time_without_a_path() {
        let ran = with_built_test_world(&[], wall_build, |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(0.9, 64.0, 0.5)));
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.5, 64.0, 0.5));
            piglin.ai.target = Some(Who::Player);
            piglin.extra.piglin.cant_reach_since = Some(w.game_time);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut goal = FightMelee::default();
            let mut cx = Cx {
                w: &w,
                level: &mut level.level(),
                events: &mut events,
            };
            goal.tick(&mut piglin, &mut cx);
            assert_eq!(piglin.extra.piglin.cant_reach_since, None);
        });
        assert!(ran, "vanilla data is missing");
    }

    /// A brute's `BehaviorUtils.isWithinAttackRange(body, target, 1)` test
    /// is always melee (`Mob.canUseNonMeleeWeapon` is false; `Piglin` alone
    /// overrides it, and a crossbow piglin's walk-stop is its crossbow
    /// goal's, tested in `illager.rs`): holding a crossbow at six blocks —
    /// inside projectile range less the margin, beyond melee range — a
    /// brute keeps walking and does not melee.
    #[test]
    #[ignore = "daily"]
    fn a_brute_holding_a_crossbow_keeps_walking_beyond_melee_range() {
        let ran = with_test_world(&[], |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(6.5, 64.0, 0.5)));
            let walk_at = |m: &mut Mob, w: &MobWorld| {
                let mut level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut goal = FightMelee::default();
                goal.tick(
                    m,
                    &mut Cx {
                        w,
                        level: &mut level.level(),
                        events: &mut events,
                    },
                );
                assert!(
                    !events
                        .iter()
                        .any(|e| matches!(e, MobEvent::DamagePlayer { .. })),
                    "no melee strike beyond melee range: {events:?}"
                );
                goal.walk
            };
            let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.5, 64.0, 0.5));
            brute.ai.target = Some(Who::Player);
            brute.extra.set_main_hand(Some("minecraft:crossbow".into()));
            assert!(
                walk_at(&mut brute, &w),
                "a brute's attack range stays melee, crossbow or not"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `MeleeAttack.isHoldingUsableNonMeleeWeapon`: `Mob.canUseNonMeleeWeapon`
    /// is false and only `Piglin` overrides it, so a crossbow in a brute's
    /// hand never blocks its melee, while a piglin's does.
    #[test]
    #[ignore = "daily"]
    fn a_brute_with_a_crossbow_still_melees_but_a_piglin_does_not() {
        let ran = with_test_world(&[], |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(1.5, 64.0, 0.5)));
            let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.5, 64.0, 0.5));
            register_brute(&mut brute);
            brute.extra.set_main_hand(Some("minecraft:crossbow".into()));
            brute.ai.target = Some(Who::Player);
            assert!(
                melee_running(&mut brute, &w),
                "the brute melee is never weapon-blocked"
            );

            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.5, 64.0, 0.5));
            register_piglin(&mut piglin);
            piglin
                .extra
                .set_main_hand(Some("minecraft:crossbow".into()));
            piglin.ai.target = Some(Who::Player);
            assert!(
                !melee_running(&mut piglin, &w),
                "the piglin keeps its weapon test"
            );

            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.5, 64.0, 0.5));
            register_piglin(&mut piglin);
            piglin
                .extra
                .set_main_hand(Some("minecraft:golden_sword".into()));
            piglin.ai.target = Some(Who::Player);
            assert!(melee_running(&mut piglin, &w), "a sword is a melee weapon");
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `PiglinAi.setAngerTarget`: anger at a hoglin starts the hunt wait
    /// (600–2400 ticks) on a piglin that may hunt; other anger does not,
    /// and a brute never hunts.
    #[test]
    fn anger_at_a_hoglin_starts_the_hunt_wait() {
        let mut lr = crate::mobs::world::level_random(7);
        let mut control = LegacyRandom::new(7);
        let mut piglin = mob(1, Species::Piglin, Vec3::ZERO);
        set_anger_target(&mut piglin, Who::Mob(2), Some(&mut lr));
        let expected = 600 + control.next_int_bound(1801).unwrap();
        assert_eq!(piglin.extra.piglin.hunt_wait, Some(i64::from(expected)));

        let mut piglin = mob(1, Species::Piglin, Vec3::ZERO);
        set_anger_target(&mut piglin, Who::Player, None);
        assert_eq!(piglin.extra.piglin.hunt_wait, None);

        let mut piglin = mob(1, Species::Piglin, Vec3::ZERO);
        piglin.extra.piglin.cannot_hunt = true;
        set_anger_target(&mut piglin, Who::Mob(2), Some(&mut lr));
        assert_eq!(piglin.extra.piglin.hunt_wait, None, "cannot hunt");

        let mut brute = mob(1, Species::PiglinBrute, Vec3::ZERO);
        set_anger_target(&mut brute, Who::Mob(2), Some(&mut lr));
        assert_eq!(brute.extra.piglin.hunt_wait, None, "a brute never hunts");
        assert_eq!(lr.next_int(), control.next_int());
    }
}

#[cfg(test)]
mod crossbow_tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;
    use crate::mobs::world::level_random;
    use std::sync::Arc;

    fn piglin() -> Mob {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:piglin".into();
        k.species = Species::Piglin;
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }

    /// `AnimationUtils.animateCrossbowCharge`: the pulling arm turns from 0.4
    /// to 0.85 over the crossbow's own charge duration, a partial tick at a
    /// time.
    #[test]
    fn a_loading_piglin_pulls_smoothly_over_its_crossbows_charge_time() {
        use crate::mobs::anim::state;
        let pull = |duration: i32, used: i32, partial: f32| {
            let mut m = piglin();
            m.extra.set_main_hand(Some("minecraft:crossbow".into()));
            m.extra.flag = true;
            m.extra.ints[5] = duration;
            m.extra.using_item = used;
            let mut p = Poses::from_entries(
                [
                    "head",
                    "body",
                    "right_arm",
                    "left_arm",
                    "right_leg",
                    "left_leg",
                    "right_ear",
                    "left_ear",
                ]
                .map(|part| (part, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0])),
            );
            piglin_anim(&m, &state(&m, partial), &mut p);
            p.get("left_arm")[4]
        };
        let turned = |alpha: f32| 0.4 + alpha * (0.85 - 0.4);
        for (duration, used, partial, alpha) in [
            (25, 5, 0.0, 5.0 / 25.0),
            (25, 5, 0.5, 5.5 / 25.0),
            // Quick Charge III: 10 ticks.
            (10, 5, 0.0, 5.0 / 10.0),
            (10, 12, 0.5, 1.0),
        ] {
            let got = pull(duration, used, partial);
            assert!(
                (got - turned(alpha)).abs() < 1.0e-5,
                "{used}+{partial} of {duration} ticks: {got}"
            );
        }
    }

    #[test]
    fn admired_item_drops_when_killed_without_a_player() {
        use crate::mobs::drops::{Death, Drop, die};
        use crate::random_sequences::RandomSequences;
        use horizon_world::loot::{LootData, PackOverlay};

        let root =
            std::env::temp_dir().join(format!("horizon-piglin-drop-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let loot = LootData::load(&root, &PackOverlay::default(), &defaults).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        let death = Death {
            loot: &loot,
            damage: None,
            player: None,
            player_killed: false,
            luck: 0.0,
            vehicle: None,
            mob_drops: true,
            world_seed: 0,
            raid_at: false,
            custom_data: None,
            scores: Default::default(),
        };
        let mut apple = piglin();
        hold_in_offhand(
            &mut apple,
            crate::items::ItemStack::new("minecraft:golden_apple", 1),
        );
        assert!(apple.persistent);
        let mut m = piglin();
        hold_in_offhand(
            &mut m,
            crate::items::ItemStack::new("minecraft:gold_ingot", 1),
        );
        assert!(!m.persistent);
        let (drops, _) = die(
            &mut m,
            &death,
            &mut RandomSequences::default(),
            &mut level_random(7),
        );
        assert!(
            drops.iter().any(
                |drop| matches!(drop, Drop::Item(item) if item.item == "minecraft:gold_ingot")
            )
        );
    }

    /// The spawn weapon is equipped after the goals are registered, so the
    /// crossbow goal must exist on a piglin that holds nothing yet, and the
    /// melee goal must be off once a crossbow is held.
    #[test]
    fn a_piglin_with_a_crossbow_shoots_instead_of_meleeing() {
        let mut m = piglin();
        assert!(format!("{:?}", m.ai.goals).contains("CrossbowAttack"));
        assert!(!super::super::spear_use::holds_non_melee_weapon(&m));
        m.extra.set_main_hand(Some("minecraft:crossbow".into()));
        assert!(super::super::spear_use::holds_non_melee_weapon(&m));
        m.extra.set_main_hand(Some("minecraft:golden_sword".into()));
        assert!(!super::super::spear_use::holds_non_melee_weapon(&m));
    }

    #[test]
    fn a_loved_item_in_sight_is_admired_until_too_far_or_too_long() {
        let mut b = Memories::default();
        // Seen: the memory is set at once, and not again while it is there.
        b.admire_seen(false, Some(25.0), true);
        assert_eq!(b.seen_admire, ADMIRE);
        b.seen_admire = 50;
        b.admire_seen(false, Some(25.0), true);
        assert_eq!(b.seen_admire, 50);
        // An item that is not loved starts nothing.
        let mut c = Memories::default();
        c.admire_seen(false, Some(25.0), false);
        assert_eq!(c.seen_admire, 0);
        // 9 blocks away or gone (`closerThan(9)`) ends it.
        b.admire_seen(false, Some(81.0), true);
        assert_eq!(b.seen_admire, 0);
        b.seen_admire = 50;
        b.admire_seen(false, None, true);
        assert_eq!(b.seen_admire, 0);
        // Admiring disabled by a player's blow: never starts.
        let mut d = Memories {
            admire_disabled: 3,
            ..Memories::default()
        };
        d.admire_seen(false, Some(1.0), true);
        assert_eq!(d.seen_admire, 0);
        // Tired of trying: 201 ticks near the item stop it and disable the walk
        // for 200 ticks, in which it does not start again.
        let mut e = Memories::default();
        e.admire_seen(false, Some(4.0), true);
        for _ in 0..203 {
            e.seen_admire = 50;
            e.admire_seen(false, Some(4.0), true);
        }
        assert_eq!((e.seen_admire, e.walk_off, e.reach_time), (0, 200, None));
        e.admire_seen(false, Some(4.0), true);
        assert_eq!(e.seen_admire, 0);
        // An item in the off hand leaves the memory alone.
        let mut f = Memories {
            seen_admire: 40,
            ..Memories::default()
        };
        f.admire_seen(true, None, false);
        assert_eq!(f.seen_admire, 40);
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
mod brain_turn_tests {
    use super::*;
    use crate::mobs::{ai, world::with_test_world};
    use horizon_core::random::EntityRandom;
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn skipped_turns_hold_sensing_admiration_and_conversion() {
        let ran = with_test_world(&[], |w, types| {
            for (name, sensors) in [("minecraft:piglin", 5), ("minecraft:hoglin", 4)] {
                let mut m = Mob::with_random(
                    1,
                    Arc::new(types.types[name].clone()),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                    EntityRandom::own(LegacyRandom::new(0)),
                );
                let mut control = LegacyRandom::new(0);
                let _ = control.next_float(); // LivingEntity's yaw precedes makeBrain.
                let mut first_scan = 0;
                for _ in 0..sensors {
                    first_scan = control.next_int_bound(20).unwrap().max(1);
                }
                assert_eq!(
                    m.random.next_int(),
                    control.next_int(),
                    "{name} sensor draws"
                );
                let piglin = m.species() == Species::Piglin;
                m.persistent = true;
                m.age = 18; // The former age + id schedule scans on the paused tick.
                m.extra.repellent = Some([40, 64, 0]);
                m.extra.counter2 = CONVERSION - first_scan;
                if piglin {
                    m.extra.piglin.hunt_wait = Some(100);
                    hold_in_offhand(&mut m, crate::items::ItemStack::new(BARTERING_ITEM, 1));
                    m.extra.using_item = first_scan;
                    m.extra.piglin.admire_disabled = 40;
                    m.extra.piglin.walk_off = 30;
                    m.extra.piglin.ate_recently = 20;
                    m.extra.piglin.activity = Activity::Admire;
                } else {
                    m.extra.ints[0] = 100;
                    m.extra.anim_ticks = 3;
                }
                let mut level = crate::health::TestLevel::new(7);
                let mut events = Vec::new();
                // Pause once before the first turn and again just before
                // the due scan. Neither pause may consume a sensor turn.
                for turn in 0..=first_scan {
                    if turn == 0 || turn == first_scan - 1 {
                        m.ai.ai_paused = true;
                        ai::tick(&mut m, w, &mut level.level(), &mut events);
                        m.ai.ai_paused = false;
                        if !piglin && turn == 0 {
                            assert_eq!(m.extra.anim_ticks, 2, "animation is not brain work");
                        }
                    }
                    assert_eq!(m.extra.counter2, CONVERSION - first_scan + turn);
                    if piglin {
                        assert_eq!(m.extra.piglin.hunt_wait, Some(i64::from(100 - turn)));
                        assert_eq!(m.extra.using_item, first_scan - turn);
                        assert_eq!(m.extra.piglin.admire_disabled, 40 - turn);
                        assert_eq!(m.extra.piglin.walk_off, 30 - turn);
                        assert_eq!(m.extra.piglin.ate_recently, 20 - turn);
                    } else {
                        assert_eq!(m.extra.ints[0], 100 - turn);
                    }
                    assert_eq!(m.extra.repellent.is_none(), turn == first_scan, "{name}");
                    assert_eq!(
                        events
                            .iter()
                            .filter(|e| matches!(e, MobEvent::FinishAdmiring { .. }))
                            .count(),
                        usize::from(piglin && turn == first_scan)
                    );
                    assert!(!m.removed);
                    if turn == first_scan {
                        assert_eq!(m.extra.piglin.activity, Activity::Idle);
                    }
                    ai::tick(&mut m, w, &mut level.level(), &mut events);
                }
                assert!(m.removed);
                let kind = if piglin {
                    "minecraft:zombified_piglin"
                } else {
                    "minecraft:zoglin"
                };
                assert!(
                    events
                        .iter()
                        .any(|e| matches!(e, MobEvent::Convert { kind: to, .. } if *to == kind))
                );
            }
        });
        assert!(ran, "vanilla data is missing");
    }

    #[test]
    #[ignore = "daily"]
    fn loaded_hunt_wait_counts_brain_turns_and_does_not_resurrect() {
        use crate::entity_nbt::{mob_from_nbt, mob_to_nbt};
        use horizon_core::nbt::Tag;
        let ran = with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:piglin"].clone());
            let types = [(kind.id.clone(), kind)].into();
            let saved = Tag::compound([
                ("id", Tag::String("minecraft:piglin".into())),
                (
                    "Pos",
                    Tag::List(vec![
                        Tag::Double(0.5f64.to_bits()),
                        Tag::Double(64.0f64.to_bits()),
                        Tag::Double(0.5f64.to_bits()),
                    ]),
                ),
                (
                    "Brain",
                    Tag::compound([(
                        "memories",
                        Tag::compound([
                            (
                                "minecraft:hunted_recently",
                                Tag::compound([("value", Tag::Byte(1)), ("ttl", Tag::Long(2))]),
                            ),
                            ("audit:keep", Tag::compound([("value", Tag::Int(7))])),
                        ]),
                    )]),
                ),
            ]);
            let mut m = mob_from_nbt(&saved, &types, 2, None).unwrap();
            let mut level = crate::health::TestLevel::new(0);
            for remaining in [Some(2), Some(1), Some(0), None] {
                let current = mob_to_nbt(&m, [42, 43, 44, 45], Some(&saved), None, |_| None);
                let memories = current.get("Brain").unwrap().get("memories").unwrap();
                assert_eq!(
                    memories.get("minecraft:hunted_recently"),
                    remaining
                        .map(|ttl| Tag::compound([
                            ("value", Tag::Byte(1)),
                            ("ttl", Tag::Long(ttl))
                        ]))
                        .as_ref()
                );
                let reloaded = mob_from_nbt(&current, &types, 3, None).unwrap();
                assert_eq!(
                    reloaded.seen(None, w.items.unwrap()).hunted_recently,
                    remaining.is_some_and(|v| v > 0)
                );
                assert_eq!(
                    memories.get("audit:keep"),
                    Some(&Tag::compound([("value", Tag::Int(7))]))
                );
                ai::tick(&mut m, w, &mut level.level(), &mut Vec::new());
            }
            // Long TTLs must not become permanent through an int cast, and
            // an absent TTL must not turn into a finite wait after a tick.
            for (ttl, after) in [(1_i64 << 40, (1_i64 << 40) - 1), (i64::MAX, i64::MAX)] {
                m.extra.piglin.hunt_wait = Some(ttl);
                let current = mob_to_nbt(&m, [42, 43, 44, 45], None, None, |_| None);
                let wait = current
                    .get("Brain")
                    .unwrap()
                    .get("memories")
                    .unwrap()
                    .get("minecraft:hunted_recently")
                    .unwrap();
                assert_eq!(wait.get("ttl").is_none(), ttl == i64::MAX);
                let mut reloaded = mob_from_nbt(&current, &types, 3, None).unwrap();
                ai::tick(&mut reloaded, w, &mut level.level(), &mut Vec::new());
                assert_eq!(reloaded.extra.piglin.hunt_wait, Some(after));
            }
        });
        assert!(ran, "vanilla data is missing");
    }

    #[test]
    #[ignore = "daily"]
    fn a_fresh_scan_starts_one_retreat_before_activity_selection() {
        let ran = with_test_world(&[], |w, types| {
            let at = Vec3::new(0.5, 64.0, 0.5);
            let mob =
                |name: &str, id, pos| Mob::new(id, Arc::new(types.types[name].clone()), pos, 0.0);
            let mut m = mob("minecraft:piglin", 1, at);
            m.extra.age = -100;
            m.extra.piglin.sense_in = 1;
            let skeleton = mob("minecraft:wither_skeleton", 2, Vec3::new(4.5, 64.0, 0.5));
            let zombie = mob("minecraft:zombified_piglin", 3, Vec3::new(2.5, 64.0, 0.5));
            let items = w.items.unwrap();
            let others = [skeleton.seen(None, items), zombie.seen(None, items)];
            let mut w = w.clone();
            w.others = &others;
            let mut level = crate::health::TestLevel::new(7);
            let mut control = level.random().clone();
            let _ = control.next_int_bound(41).unwrap();
            let mut events = Vec::new();
            for _ in 0..2 {
                let mut cx = Cx {
                    w: &w,
                    level: &mut level.level(),
                    events: &mut events,
                };
                brain_step(&mut m, &mut cx);
                assert_eq!(m.extra.piglin.activity, Activity::Avoid);
                assert_eq!(avoid_target(&m), Some(Who::Mob(2)));
            }
            assert_eq!(level.random().next_int(), control.next_int());
        });
        assert!(ran, "vanilla data is missing");
    }

    #[test]
    #[ignore = "daily"]
    fn a_brute_rolls_its_growl_once_before_converting() {
        let ran = with_test_world(&[], |w, types| {
            let mut m = Mob::new(
                1,
                Arc::new(types.types["minecraft:piglin_brute"].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            let mut w = w.clone();
            w.player = Some(crate::mobs::world::test_player(Vec3::new(5.0, 64.0, 0.0)));
            m.ai.target = Some(Who::Player);
            // Already fighting, so entering the activity cannot produce the growl.
            m.extra.piglin.activity = Activity::Fight;
            m.extra.counter2 = CONVERSION;
            let mut level = crate::health::TestLevel::new(7);
            *level.random() = crate::mobs::world::level_random(5120);
            let mut control = level.random().clone();
            assert!(control.next_float() < 0.0125);
            let mut events = Vec::new();
            ai::tick(&mut m, &w, &mut level.level(), &mut events);
            assert_eq!(level.random().next_int(), control.next_int());
            let growl = events
                .iter()
                .position(|e| matches!(e, MobEvent::Sound("entity.piglin_brute.angry", ..)))
                .expect("growl from the fight roll");
            let conversion = events
                .iter()
                .position(|e| {
                    matches!(
                        e,
                        MobEvent::Convert {
                            kind: "minecraft:zombified_piglin",
                            ..
                        }
                    )
                })
                .expect("conversion");
            assert!(growl < conversion);
        });
        assert!(ran, "vanilla data is missing");
    }
}

#[cfg(test)]
mod conversion_tests {
    use super::*;
    use crate::mobs::world::with_test_world;

    #[test]
    #[ignore = "daily"]
    fn converting_piglin_drops_its_inventory_before_conversion() {
        let ran = with_test_world(&[], |w, types| {
            let at = [0.5, 64.0, 0.5];
            let mut m = Mob::new(
                1,
                std::sync::Arc::new(types.types["minecraft:piglin"].clone()),
                Vec3::new(at[0], at[1], at[2]),
                0.0,
            );
            let stacks = vec![
                crate::items::ItemStack {
                    stack_id: horizon_core::provenance::StackId::NONE,
                    item: "minecraft:gold_nugget".into(),
                    count: 7,
                    damage: 0,
                    extra: None,
                },
                crate::items::ItemStack {
                    stack_id: horizon_core::provenance::StackId::NONE,
                    item: "minecraft:gold_ingot".into(),
                    count: 3,
                    damage: 0,
                    extra: None,
                },
            ];
            m.extra.inventory = stacks.clone();
            m.extra.set_slot_id(
                horizon_items::equipment::OFFHAND,
                Some("minecraft:gold_ingot".into()),
            );
            m.extra.using_item = 60;
            m.extra.counter2 = CONVERSION + 1;
            let mut events = Vec::new();
            tick_brain(&mut m, w, &mut events);
            let relevant: Vec<_> = events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        MobEvent::DropItem { .. }
                            | MobEvent::DropStack { .. }
                            | MobEvent::Convert { .. }
                    )
                })
                .collect();
            assert!(
                matches!(relevant.as_slice(), [MobEvent::DropItem { .. }, MobEvent::DropStack { stack: a, at: p, .. }, MobEvent::DropStack { stack: b, .. }, MobEvent::Convert { from, .. }] if *a == stacks[0] && *b == stacks[1] && *p == at && from.extra.inventory.is_empty())
            );
            // `AbstractPiglin.finishConversion` leaves the new mob nauseous:
            // the step rides on the event, not on the new mob's type.
            let after = relevant
                .iter()
                .find_map(|e| match e {
                    MobEvent::Convert { after, .. } => Some(*after),
                    _ => None,
                })
                .expect("the piglin converts");
            assert_eq!(after, super::super::conversion::After::Nausea);
            assert!(m.extra.inventory.is_empty());
        });
        // Without the vanilla data there is nothing to check.
        assert!(ran, "vanilla data is missing");
    }

    /// `Piglin.finishConversion` cancels the admire before it converts: the
    /// item in the off hand is dropped at the piglin's feet and the zombified
    /// piglin does not carry it, where Horizon used to hand it over.
    #[test]
    #[ignore = "daily"]
    fn a_converted_piglin_drops_the_item_it_was_admiring() {
        let ran = with_test_world(&[], |w, types| {
            let mut m = Mob::new(
                1,
                std::sync::Arc::new(types.types["minecraft:piglin"].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            m.extra.set_slot_id(
                horizon_items::equipment::OFFHAND,
                Some("minecraft:gold_ingot".into()),
            );
            m.extra.using_item = 60;
            m.extra.counter2 = CONVERSION + 1;
            let mut events = Vec::new();
            tick_brain(&mut m, w, &mut events);
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    MobEvent::DropItem { item, count, .. }
                        if &**item == "minecraft:gold_ingot" && *count == 1
                )),
                "the admired item is dropped"
            );
            let from = events
                .iter()
                .find_map(|e| match e {
                    MobEvent::Convert { from, .. } => Some(from),
                    _ => None,
                })
                .expect("the piglin converts");
            assert_eq!(
                from.extra.off_hand_id(),
                None,
                "the new mob carries nothing"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `Mob.makeSound` for the converted sound: a baby piglin's is pitched at
    /// 1.5 ± 0.2 and plays at its feet, and a silent hoglin converts without
    /// one, where Horizon played a fixed 1.0 at the box centre for both.
    #[test]
    #[ignore = "daily"]
    fn the_converted_sound_is_the_mobs_voice() {
        let ran = with_test_world(&[], |w, types| {
            let convert = |id: &str, baby: bool, silent: bool| {
                let mut m = Mob::new(
                    1,
                    std::sync::Arc::new(types.types[id].clone()),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                if baby {
                    m.extra.age = -24000;
                }
                m.silent = silent;
                m.extra.counter2 = CONVERSION + 1;
                let mut events = Vec::new();
                tick_brain(&mut m, w, &mut events);
                assert!(
                    events.iter().any(|e| matches!(e, MobEvent::Convert { .. })),
                    "{id} converts"
                );
                events
                    .into_iter()
                    .filter_map(|e| match e {
                        MobEvent::Sound(sound, at, _, pitch)
                            if sound.ends_with("converted_to_zombified") =>
                        {
                            Some((at, pitch))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let baby = convert("minecraft:piglin", true, false);
            assert!(
                matches!(baby.as_slice(), [(at, pitch)] if *at == [0.5, 64.0, 0.5] && (1.3..=1.7).contains(pitch)),
                "{baby:?}"
            );
            assert!(convert("minecraft:hoglin", false, true).is_empty());
        });
        assert!(ran, "vanilla data is missing");
    }
}

#[cfg(test)]
mod cannot_hunt_save_tests {
    use super::*;
    use horizon_core::nbt::Tag;

    fn piglin() -> Mob {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = std::sync::Arc::make_mut(&mut kind);
        k.id = "minecraft:piglin".into();
        k.species = Species::Piglin;
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }

    fn saved(cannot_hunt: Option<i8>) -> Tag {
        let mut fields = vec![
            ("id", Tag::String("minecraft:piglin".into())),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(0.0f64.to_bits()),
                    Tag::Double(64.0f64.to_bits()),
                    Tag::Double(0.0f64.to_bits()),
                ]),
            ),
        ];
        if let Some(value) = cannot_hunt {
            fields.push(("CannotHunt", Tag::Byte(value)));
        }
        Tag::compound(fields)
    }

    /// `Piglin.readAdditionalSaveData` reads `CannotHunt` with
    /// `getBooleanOr`, and `addAdditionalSaveData` always writes it. Horizon
    /// wrote a hardcoded 0 and never read it back, so a piglin that had
    /// `cannotHunt` set could hunt hoglins again after a reload.
    #[test]
    fn a_saved_cannot_hunt_is_read_and_written_back() {
        let template = piglin();
        let types = [("minecraft:piglin".into(), template.kind)].into();
        for (raw, expected) in [(Some(1), true), (Some(0), false), (None, false)] {
            let m = crate::entity_nbt::mob_from_nbt(&saved(raw), &types, 1, None).unwrap();
            assert_eq!(m.extra.piglin.cannot_hunt, expected);
            assert_eq!(can_hunt(&m), !expected);
            let out = crate::entity_nbt::mob_to_nbt(&m, [1, 2, 3, 4], None, None, |_| None);
            assert_eq!(out.get("CannotHunt"), Some(&Tag::Byte(i8::from(expected))));
        }
    }
}

#[cfg(test)]
mod brute_home_tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;
    use crate::mobs::world::with_built_test_world;
    use horizon_world::registry::BlockRegistry;
    use std::sync::Arc;

    fn brute(at: Vec3, home: Option<[i32; 3]>) -> Mob {
        let mut kind = kind();
        Arc::make_mut(&mut kind).species = Species::PiglinBrute;
        let mut m = Mob::new(1, kind, at, 0.0);
        m.extra.home = home;
        m.on_ground = true;
        m
    }
    /// A stone floor under the brute, and the chunks the pathfinder reads.
    fn build(world: &mut crate::world::World, registry: &BlockRegistry) {
        let stone = registry.default_state("minecraft:stone").unwrap();
        for cx in -4..4 {
            for cz in -4..4 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        for x in -64..64 {
            for z in -64..64 {
                world.set(x, -1, z, stone).unwrap();
            }
        }
    }
    /// The brute's goals ticked as the AI ticks them (`ai_step` takes the
    /// selector out, ticks it and puts it back). Answers whether the walk home
    /// started and where its path ends.
    fn tick_goals(m: &mut Mob, cx: &mut Cx) -> (bool, Option<[i32; 3]>) {
        let mut goals = std::mem::take(&mut m.ai.goals);
        goals.tick(m, cx);
        let running = goals.is_running("BruteStrollHome");
        m.ai.goals = goals;
        (running, m.ai.nav.path.as_ref().map(|p| p.target))
    }
    /// `StrollToPoi(HOME, 0.6F, 2, 100)` of the brute's idle movement
    /// behaviours, through the goal `register_brute` gives it: a brute more
    /// than ten blocks from the spot it spawned at walks back to it, and one
    /// that is near home, past a hundred blocks, or without the memory does
    /// not.
    #[test]
    #[ignore = "daily"]
    fn a_brute_that_wanders_off_walks_back_home() {
        assert!(
            with_built_test_world(&[], build, |w, _| {
                let mut test_level = crate::health::TestLevel::new(3);
                let mut events = Vec::new();
                for (label, home, walks) in [
                    ("far enough to walk back", Some([24, 0, 0]), true),
                    ("near home", Some([5, 0, 0]), false),
                    ("past the memory's reach", Some([120, 0, 0]), false),
                    ("no home", None, false),
                ] {
                    let mut m = brute(Vec3::new(0.5, 0.0, 0.5), home);
                    register_brute(&mut m);
                    let mut cx = Cx {
                        w,
                        level: &mut test_level.level(),
                        events: &mut events,
                    };
                    let (running, target) = tick_goals(&mut m, &mut cx);
                    if walks {
                        assert!(running, "{label}: the brute sets off home");
                        assert_eq!(target, home, "{label}: and the walk ends at home");
                    } else {
                        assert!(!running, "{label}: no walk home");
                        assert_eq!(target, None, "{label}: and no path");
                    }
                }
            }),
            "vanilla data is missing"
        );
    }
    /// `StrollToPoi.nextOkStartTime`: after a try the brute waits 80 ticks before the
    /// next one, so a home out of reach is not searched for on every tick.
    #[test]
    #[ignore = "daily"]
    fn a_brute_tries_the_way_home_once_every_80_ticks() {
        assert!(
            with_built_test_world(&[], build, |w, _| {
                let mut test_level = crate::health::TestLevel::new(3);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut m = brute(Vec3::new(0.5, 0.0, 0.5), Some([24, 0, 0]));
                let mut goal = BruteStrollHome { next_ok: 0 };
                assert!(goal.can_use(&mut m, &mut cx), "the first try finds a path");
                m.ai.pending_path = None;
                assert!(
                    !goal.can_use(&mut m, &mut cx),
                    "no second search in the same 80 ticks"
                );
                assert_eq!(goal.next_ok, w.game_time + 80);
            }),
            "vanilla data is missing"
        );
    }
    /// `SetWalkTargetFromLookTarget.create(speed, 3)`: a hoglin walks toward
    /// what it looks at within 8, a piglin does the same unless it sees a
    /// loved item, and neither walks to what is already within 3 or past 8.
    #[test]
    #[ignore = "daily"]
    fn a_piglin_and_hoglin_walk_toward_what_they_look_at() {
        let items = crate::items::Items::empty();
        let other = |id: u32, species: Species, x: f64| {
            let mut kind = kind();
            Arc::make_mut(&mut kind).species = species;
            Mob::new(id, kind, Vec3::new(x, 0.0, 0.5), 0.0).seen(None, &items)
        };
        let walker = |species: Species, sees_loved: bool| {
            let mut kind = kind();
            Arc::make_mut(&mut kind).species = species;
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 0.0, 0.5), 0.0);
            m.on_ground = true;
            m.extra.piglin.activity = Activity::Idle;
            m.extra.piglin.sees_loved = sees_loved;
            m
        };
        let near = [other(2, Species::Piglin, 5.5)];
        assert!(
            with_built_test_world(&near, build, |w, _| {
                let mut test_level = crate::health::TestLevel::new(3);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut hoglin_goal = WalkToLookTarget::new(0.4, false);
                let mut hoglin = walker(Species::Hoglin, false);
                assert!(hoglin_goal.can_use(&mut hoglin, &mut cx), "hoglin at 5");
                hoglin_goal.start(&mut hoglin, &mut cx);
                assert_eq!(hoglin.ai.nav.speed_modifier, 0.4);
                hoglin.position = Vec3::new(4.5, 0.0, 0.5);
                assert!(
                    !hoglin_goal.can_continue(&mut hoglin, &mut cx),
                    "the target came within 3 blocks: the approach stops"
                );
                // Manhattan, not Euclidean: 2.95 blocks away diagonally is
                // still 4 blocks off, so the approach has not arrived.
                hoglin.position = Vec3::new(2.9, 0.0, 1.9);
                assert!(
                    hoglin_goal.can_continue(&mut hoglin, &mut cx),
                    "diagonal 4 blocks off: not reached yet"
                );
                hoglin.position = Vec3::new(0.5, 0.0, 0.5);
                assert!(
                    hoglin_goal.can_continue(&mut hoglin, &mut cx),
                    "still approaching from 5 blocks away"
                );
                let mut piglin_goal = WalkToLookTarget::new(0.6, true);
                let mut piglin = walker(Species::Piglin, false);
                assert!(piglin_goal.can_use(&mut piglin, &mut cx), "piglin at 5");
                let mut admiring = walker(Species::Piglin, true);
                let mut loved_goal = WalkToLookTarget::new(0.6, true);
                assert!(
                    !loved_goal.can_use(&mut admiring, &mut cx),
                    "seeing a loved item gates the walk off"
                );
            }),
            "vanilla data is missing"
        );
        let close = [other(2, Species::Piglin, 2.0)];
        assert!(
            with_built_test_world(&close, build, |w, _| {
                let mut test_level = crate::health::TestLevel::new(3);
                let mut events = Vec::new();
                let mut m = walker(Species::Hoglin, false);
                let mut cx = Cx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut goal = WalkToLookTarget::new(0.4, false);
                assert!(
                    !goal.can_use(&mut m, &mut cx),
                    "already within the close-enough distance"
                );
            }),
            "vanilla data is missing"
        );
        let far = [other(2, Species::Piglin, 20.5)];
        assert!(
            with_built_test_world(&far, build, |w, _| {
                let mut test_level = crate::health::TestLevel::new(3);
                let mut events = Vec::new();
                let mut m = walker(Species::Hoglin, false);
                let mut cx = Cx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut goal = WalkToLookTarget::new(0.4, false);
                assert!(!goal.can_use(&mut m, &mut cx), "past the look range");
            }),
            "vanilla data is missing"
        );
        // The nearest visible entity is already within 3: it blocks the
        // approach instead of the hoglin picking a farther one.
        let blocked = [
            other(2, Species::Piglin, 2.0),
            other(3, Species::Piglin, 5.5),
        ];
        assert!(
            with_built_test_world(&blocked, build, |w, _| {
                let mut test_level = crate::health::TestLevel::new(3);
                let mut events = Vec::new();
                let mut m = walker(Species::Hoglin, false);
                let mut cx = Cx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut goal = WalkToLookTarget::new(0.4, false);
                assert!(
                    !goal.can_use(&mut m, &mut cx),
                    "the nearest entity is already within 3 blocks"
                );
            }),
            "vanilla data is missing"
        );
        // A visible but unreachable target (walled off): no path is forced,
        // and the search backs off instead of re-running every tick.
        fn walled(
            world: &mut crate::world::World,
            registry: &horizon_world::registry::BlockRegistry,
        ) {
            build(world, registry);
            let stone = registry.default_state("minecraft:stone").unwrap();
            for z in -3..=3 {
                for y in 0..=3 {
                    world.set(2, y, z, stone).unwrap();
                }
            }
        }
        let walled_off = [other(2, Species::Piglin, 5.5)];
        assert!(
            with_built_test_world(&walled_off, walled, |w, _| {
                let mut test_level = crate::health::TestLevel::new(3);
                let mut events = Vec::new();
                let mut m = walker(Species::Hoglin, false);
                let mut cx = Cx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut goal = WalkToLookTarget::new(0.4, false);
                assert!(
                    !goal.can_use(&mut m, &mut cx),
                    "the target cannot be reached"
                );
                assert!(
                    !goal.can_use(&mut m, &mut cx),
                    "and the failed search backs off"
                );
            }),
            "vanilla data is missing"
        );
    }

    /// `InteractWith.of(PIGLIN, 8, ..., 0.6, 2)` and its `PIGLIN_BRUTE` twin:
    /// a brute walks to the nearest visible piglin or brute within 8 blocks
    /// at 0.6, and goes to neither one already within 2 nor one past 8.
    #[test]
    #[ignore = "daily"]
    fn a_brute_visits_a_nearby_piglin_or_brute() {
        let items = crate::items::Items::empty();
        let other = |id: u32, species: Species, x: f64| {
            let mut kind = kind();
            Arc::make_mut(&mut kind).species = species;
            Mob::new(id, kind, Vec3::new(x, 0.0, 0.5), 0.0).seen(None, &items)
        };
        let near_piglin = [other(2, Species::Piglin, 5.5)];
        assert!(
            with_built_test_world(&near_piglin, build, |w, _| {
                let mut test_level = crate::health::TestLevel::new(3);
                let mut events = Vec::new();
                let mut m = brute(Vec3::new(0.5, 0.0, 0.5), None);
                let mut cx = Cx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut goal = BruteVisit::new(Species::Piglin);
                assert!(goal.can_use(&mut m, &mut cx), "a piglin 5 blocks away");
                goal.start(&mut m, &mut cx);
                assert_eq!(m.ai.nav.speed_modifier, 0.6, "InteractWith walks at 0.6");
                let mut brute_goal = BruteVisit::new(Species::PiglinBrute);
                assert!(!brute_goal.can_use(&mut m, &mut cx), "no brute is near");
            }),
            "vanilla data is missing"
        );
        let far_piglin_near_brute = [
            other(2, Species::Piglin, 20.5),
            other(3, Species::PiglinBrute, 5.5),
        ];
        assert!(
            with_built_test_world(&far_piglin_near_brute, build, |w, _| {
                let mut test_level = crate::health::TestLevel::new(3);
                let mut events = Vec::new();
                let mut m = brute(Vec3::new(0.5, 0.0, 0.5), None);
                let mut cx = Cx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut piglin_goal = BruteVisit::new(Species::Piglin);
                assert!(
                    !piglin_goal.can_use(&mut m, &mut cx),
                    "the piglin is past 8 blocks"
                );
                let mut brute_goal = BruteVisit::new(Species::PiglinBrute);
                assert!(brute_goal.can_use(&mut m, &mut cx), "a brute 5 blocks away");
            }),
            "vanilla data is missing"
        );
        let close_piglin = [other(2, Species::Piglin, 2.0)];
        assert!(
            with_built_test_world(&close_piglin, build, |w, _| {
                let mut test_level = crate::health::TestLevel::new(3);
                let mut events = Vec::new();
                let mut m = brute(Vec3::new(0.5, 0.0, 0.5), None);
                let mut cx = Cx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut goal = BruteVisit::new(Species::Piglin);
                assert!(
                    !goal.can_use(&mut m, &mut cx),
                    "already within the close-enough distance"
                );
            }),
            "vanilla data is missing"
        );
        // The piglin twin (`PiglinAi`): a piglin walks to a piglin the same way.
        assert!(
            with_built_test_world(&near_piglin, build, |w, _| {
                let mut test_level = crate::health::TestLevel::new(3);
                let mut events = Vec::new();
                let mut kind = kind();
                Arc::make_mut(&mut kind).species = Species::Piglin;
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 0.0, 0.5), 0.0);
                m.on_ground = true;
                let mut cx = Cx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut goal = BruteVisit::new(Species::Piglin);
                assert!(
                    goal.can_use(&mut m, &mut cx),
                    "a piglin 5 blocks away is visited"
                );
            }),
            "vanilla data is missing"
        );
        // Within the path's arrival tolerance (block-Manhattan 2) though past
        // 2 blocks entity-to-entity: no visit starts (it could not advance).
        let stub = [other(2, Species::Piglin, 5.99)];
        assert!(
            with_built_test_world(&stub, build, |w, _| {
                let mut test_level = crate::health::TestLevel::new(3);
                let mut events = Vec::new();
                let mut m = brute(Vec3::new(3.5, 0.0, 0.5), None);
                let mut cx = Cx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut goal = BruteVisit::new(Species::Piglin);
                assert!(
                    !goal.can_use(&mut m, &mut cx),
                    "2.49 blocks away but inside the arrival tolerance"
                );
            }),
            "vanilla data is missing"
        );
        // The nearest visible piglin is already close: it blocks the visit
        // instead of the brute picking a farther piglin.
        let blocked = [
            other(2, Species::Piglin, 2.0),
            other(3, Species::Piglin, 5.5),
        ];
        assert!(
            with_built_test_world(&blocked, build, |w, _| {
                let mut test_level = crate::health::TestLevel::new(3);
                let mut events = Vec::new();
                let mut m = brute(Vec3::new(0.5, 0.0, 0.5), None);
                let mut cx = Cx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut goal = BruteVisit::new(Species::Piglin);
                assert!(
                    !goal.can_use(&mut m, &mut cx),
                    "the nearest piglin is already within 2 blocks"
                );
            }),
            "vanilla data is missing"
        );
    }

    /// `PiglinBruteAi.wasHurtBy` erases nothing: a hit does not cost the brute
    /// the home it walks back to. `PiglinAi.wasHurtBy` erases
    /// CELEBRATE_LOCATION, which is the same field for a piglin.
    #[test]
    #[ignore = "daily"]
    fn a_hit_leaves_the_brutes_home_alone() {
        assert!(
            with_built_test_world(&[], build, |w, _| {
                let mut lr = crate::mobs::world::level_random(5);
                let mut events = Vec::new();
                let mut m = brute(Vec3::new(0.5, 0.0, 0.5), Some([24, 0, 0]));
                piglin_hurt(&mut m, w, &mut lr, &mut events, Who::Mob(999));
                assert_eq!(m.extra.home, Some([24, 0, 0]), "the brute keeps it");
                let mut kind = kind();
                Arc::make_mut(&mut kind).species = Species::Piglin;
                let mut piglin = Mob::new(2, kind, Vec3::new(0.5, 0.0, 0.5), 0.0);
                piglin.extra.home = Some([24, 0, 0]);
                piglin_hurt(&mut piglin, w, &mut lr, &mut events, Who::Mob(999));
                assert_eq!(piglin.extra.home, None, "the piglin drops its celebration");
            }),
            "vanilla data is missing"
        );
    }
    /// `ATE_RECENTLY` is separate from hunt cooldown and shields in offhand are retained.
    #[test]
    fn piglin_eat_separate_from_hunt_timer_and_retains_shield() {
        let mut kind = kind();
        Arc::make_mut(&mut kind).species = Species::Piglin;
        let mut piglin = Mob::new(3, kind, Vec3::new(0.5, 0.0, 0.5), 0.0);
        piglin.extra.piglin.hunt_wait = Some(1200);
        eat(&mut piglin);
        assert_eq!(piglin.extra.piglin.hunt_wait, Some(1200));
        assert!(has_eaten_recently(&piglin));
        piglin.extra.set_slot_id(
            horizon_items::equipment::OFFHAND,
            Some("minecraft:shield".into()),
        );
        stop_admiring(&mut piglin);
        assert_eq!(piglin.extra.off_hand_id(), Some("minecraft:shield"));
    }
}

#[cfg(test)]
mod hoglin_pacified_feeding_tests {
    use super::*;
    use crate::mobs::ai::{feed_animal, takes_food};
    use crate::mobs::sensor_scan_tests::kind;
    use crate::mobs::world::with_built_test_world;
    use horizon_world::registry::BlockRegistry;
    use std::sync::Arc;

    /// A stone floor under the origin and, at `(3, 0, 0)`, a warped fungus
    /// (one of `#hoglin_repellents`) while `repellent` is set.
    fn build(repellent: bool) -> impl FnOnce(&mut crate::world::World, &BlockRegistry) {
        move |world, registry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            for cx in -4..4 {
                for cz in -4..4 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            for x in -64..64 {
                for z in -64..64 {
                    world.set(x, -1, z, stone).unwrap();
                }
            }
            if repellent {
                let fungus = registry.default_state("minecraft:warped_fungus").unwrap();
                world.set(3, 0, 0, fungus).unwrap();
            }
        }
    }
    /// A hoglin of `age` on the floor at the origin.
    fn hoglin(age: i32) -> Mob {
        let mut kind = kind();
        Arc::make_mut(&mut kind).species = Species::Hoglin;
        let mut m = Mob::new(20, kind, Vec3::new(0.5, 0.0, 0.5), 0.0);
        m.extra.age = age;
        m
    }
    /// `HoglinAi.isPacified`: the `PACIFIED` memory, which the hoglin keeps in
    /// `extra.ints[0]`.
    fn pacified(m: &Mob) -> bool {
        m.extra.ints[0] > 0
    }
    /// Twenty brain turns always hold one repellent scan.
    fn tick(m: &mut Mob, w: &MobWorld, n: usize) {
        for _ in 0..n {
            m.age += 1;
            tick_brain(m, w, &mut Vec::new());
        }
    }
    /// Without any world (CI has no vanilla data): the `PACIFIED` memory alone
    /// makes an adult refuse its food, and a baby still grows.
    #[test]
    fn the_pacified_memory_alone_refuses_an_adult_and_lets_a_baby_grow() {
        let mut level = LegacyRandom::new(0);
        let mut adult = hoglin(0);
        assert!(takes_food(&adult), "an unpacified adult breeds");
        adult.extra.ints[0] = 200;
        assert!(!takes_food(&adult), "a pacified adult refuses its food");
        assert!(feed_animal(&mut adult, &mut level, None).is_none());
        assert_eq!(adult.extra.in_love, 0);

        let mut baby = hoglin(-24000);
        baby.extra.ints[0] = 200;
        assert!(feed_animal(&mut baby, &mut level, None).is_some());
        assert_eq!(baby.extra.age, -24000 + 120 * 20, "a tenth of the growth");
    }
    /// `Hoglin.canFallInLove` is
    /// `!HoglinAi.isPacified(this) && super.canFallInLove()`, so
    /// `Animal.mobInteract` refuses the crimson fungus of an
    /// adult pacified by a nearby repellent: no food used, no love, no baby.
    /// The baby's branch asks `canAgeUp`, not `canFallInLove`, so a pacified
    /// baby still grows up, and no other species reads the hoglin's memory.
    #[test]
    #[ignore = "daily"]
    fn a_pacified_hoglin_refuses_breeding_food_and_a_baby_still_grows() {
        let mut level = LegacyRandom::new(0);
        let ran = with_built_test_world(&[], build(true), |w, _| {
            let mut adult = hoglin(0);
            assert!(!pacified(&adult), "no repellent memory yet");
            assert!(takes_food(&adult), "an adult away from fungus breeds");
            tick(&mut adult, w, 20);
            assert_eq!(adult.extra.repellent, Some([3, 0, 0]), "the sensor sees it");
            assert!(pacified(&adult), "and the hoglin turns passive");
            assert!(!takes_food(&adult), "a pacified adult refuses its food");
            assert!(
                feed_animal(&mut adult, &mut level, None).is_none(),
                "so the fungus is not eaten"
            );
            assert_eq!(adult.extra.in_love, 0, "and it does not fall in love");

            let mut baby = hoglin(-24000);
            tick(&mut baby, w, 20);
            assert!(pacified(&baby), "the baby is pacified too");
            assert!(takes_food(&baby), "but it still takes food to grow");
            assert!(feed_animal(&mut baby, &mut level, None).is_some());
            assert_eq!(baby.extra.age, -24000 + 120 * 20, "a tenth of the growth");
            assert_eq!(baby.extra.in_love, 0, "a baby never falls in love");

            let mut cow = kind();
            Arc::make_mut(&mut cow).id = "minecraft:cow".into();
            let mut cow = Mob::new(21, cow, Vec3::new(0.5, 0.0, 0.5), 0.0);
            cow.extra.ints[0] = 200;
            assert!(takes_food(&cow), "another species ignores the memory");
        });
        assert!(ran, "vanilla data is missing");
    }
    /// `BecomePassiveIfMemoryPresent.create(NEAREST_REPELLENT, 200)` sets
    /// `PACIFIED` for 200 ticks while the sensor holds the repellent, and the
    /// sensor drops it as soon as no repellent is in reach: walking away from
    /// the fungus keeps the adult refusing food for the rest of the 200 ticks,
    /// then it breeds again (`HoglinAi.wasHurtBy` is the other way out).
    #[test]
    #[ignore = "daily"]
    fn pacification_outlives_the_repellent_by_200_ticks() {
        let mut level = LegacyRandom::new(0);
        let ran = with_built_test_world(&[], build(true), |w, _| {
            let mut m = hoglin(0);
            tick(&mut m, w, 20);
            assert!(pacified(&m));
            // Out of `HoglinSpecificSensor`'s reach (8 sideways, 4 up or down).
            m.position = Vec3::new(40.5, 0.0, 0.5);
            tick(&mut m, w, 20);
            assert_eq!(m.extra.repellent, None, "the sensor lost the fungus");
            assert!(pacified(&m), "but PACIFIED still has 180 ticks left");
            assert!(!takes_food(&m));
            assert!(feed_animal(&mut m, &mut level, None).is_none());
            assert_eq!(m.extra.in_love, 0);

            tick(&mut m, w, 180);
            assert!(!pacified(&m), "PACIFIED expires after 200 ticks");
            assert!(takes_food(&m), "the adult breeds again");
            assert!(feed_animal(&mut m, &mut level, None).is_some());
            assert_eq!(m.extra.in_love, 600);
        });
        assert!(ran, "vanilla data is missing");
    }
    /// `HoglinAi.wasHurtBy` erases `PACIFIED` and `BREED_TARGET` only: the
    /// love timer (and its hearts) survive, the breed walk stops because
    /// its target memory is gone, and the walk can start again while the
    /// hoglin is still in love, as `AnimalMakeLove` can.
    #[test]
    #[ignore = "daily"]
    fn a_hit_hoglin_forgets_its_breed_target_but_stays_in_love() {
        use crate::mobs::goals::{Breed, Goal};
        // A calm in-love partner hoglin east of the hoglin.
        let mut partner = hoglin(0);
        partner.id = 2;
        partner.position = Vec3::new(2.5, 0.0, 0.5);
        partner.extra.in_love = 600;
        let calm = [partner.seen(None, &crate::items::Items::empty())];
        let mut lr = crate::mobs::world::level_random(5);
        let ran = with_built_test_world(&calm, build(false), |w, _| {
            let mut m = hoglin(0);
            m.extra.ints[0] = 200;
            m.extra.in_love = 600;
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut level.level(),
                events: &mut events,
            };
            let mut breed = Breed::new(1.0);
            assert!(breed.can_use(&mut m, &mut cx), "a partner in love");
            breed.start(&mut m, &mut cx);
            assert_eq!(
                m.extra.piglin.breed_target,
                Some(2),
                "the walk remembers its partner"
            );
            assert!(
                breed.can_continue(&mut m, &mut cx),
                "walking to the partner"
            );

            let mut hurt_events = Vec::new();
            hoglin_hurt(&mut m, w, &mut lr, &mut hurt_events, Who::Mob(999));
            assert_eq!(m.extra.ints[0], 0, "PACIFIED erased");
            assert_eq!(
                m.extra.in_love, 600,
                "the love timer and hearts survive the hit"
            );
            assert_eq!(m.extra.piglin.breed_target, None, "BREED_TARGET erased");
            assert!(
                !breed.can_continue(&mut m, &mut cx),
                "the active breed walk stops with its target memory gone"
            );
            assert!(
                breed.can_use(&mut m, &mut cx),
                "still in love with the memory erased, the walk can start again"
            );
        });
        assert!(ran, "vanilla data is missing");
    }
}

#[cfg(test)]
mod fight_pursuit_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_built_test_world};
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn melee_piglins_resume_pursuit_when_they_land_against_a_wall() {
        assert!(
            with_built_test_world(
                &[],
                |world, registry| {
                    let stone = registry.default_state("minecraft:stone").unwrap();
                    for x in -1..=0 {
                        for z in -1..=0 {
                            world
                                .chunks
                                .insert((x, z), Arc::new(crate::chunk::Chunk::empty(x, z)));
                        }
                    }
                    for x in -4..=6 {
                        for z in -4..=4 {
                            world.set(x, 63, z, stone).unwrap();
                        }
                    }
                    for y in 64..=66 {
                        world.set(4, y, 0, stone).unwrap();
                    }
                    world.set(1, 64, 0, stone).unwrap();
                    world.set(0, 64, 0, stone).unwrap();
                    world.set(0, 65, 0, stone).unwrap();
                },
                |w, types| {
                    let mut w = w.clone();
                    w.player = Some(test_player(Vec3::new(0.5, 66.0, 0.5)));
                    for id in ["minecraft:piglin", "minecraft:piglin_brute"] {
                        let mut m = Mob::new(
                            1,
                            Arc::new(types.types[id].clone()),
                            Vec3::new(3.699_999_9, 64.0, 0.5),
                            0.0,
                        );
                        m.extra.set_main_hand(Some("minecraft:golden_sword".into()));
                        m.ai.target = Some(Who::Player);
                        let mut level = crate::health::TestLevel::new(0);
                        let mut events = Vec::new();
                        let mut goals = std::mem::take(&mut m.ai.goals);
                        for on_ground in [false, false, true] {
                            m.on_ground = on_ground;
                            w.game_time += 1;
                            let mut cx = Cx {
                                w: &w,
                                level: &mut level.level(),
                                events: &mut events,
                            };
                            goals.tick(&mut m, &mut cx);
                            if !on_ground {
                                assert!(m.ai.nav.is_done(), "{id}: no ground path while airborne");
                            }
                        }
                        let path = m.ai.nav.path.as_ref().expect("pursuit resumes on landing");
                        assert!(
                            path.reached,
                            "{id}: the two steps reach the elevated player"
                        );
                        assert_eq!(path.target, [0, 66, 0]);
                    }
                },
            ),
            "vanilla data is missing"
        );
    }
}

#[cfg(test)]
mod hoglin_hurt_target_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_built_test_world};
    use std::sync::Arc;

    /// An adult hoglin at the origin and the test player east of it, with
    /// the player's knockback resistance set; `f` reads the events of one
    /// `hoglin_hurt_target` blow on the player.
    fn blow_on_player(
        resistance: f64,
        gear: Option<super::super::gear::Gear>,
        f: impl FnOnce(&mut Mob, &[MobEvent]),
    ) {
        let ran = with_built_test_world(
            &[],
            |_, _| {},
            |w, types| {
                let mut w = w.clone();
                let mut player = test_player(Vec3::new(2.5, 0.0, 0.5));
                player.knockback_resistance = resistance;
                w.player = Some(player);
                let mut kind = types.types["minecraft:hoglin"].clone();
                // The type's base attack knockback is not the attribute's: the
                // throw reads the attribute (`attrs`), set here apart from it.
                kind.attack_knockback = 0.0;
                let mut m = Mob::new(1, Arc::new(kind), Vec3::new(0.5, 0.0, 0.5), 0.0);
                m.extra.age = 0;
                m.attrs.attack_knockback = 1.0;
                m.attrs.attack_damage = 4.0;
                m.extra.piglin.adults = vec![77];
                m.extra.gear = gear.map(Box::new);
                let mut level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &w,
                    level: &mut level.level(),
                    events: &mut events,
                };
                hoglin_hurt_target(&mut m, Who::Player, &mut cx);
                f(&mut m, &events);
            },
        );
        assert!(ran, "vanilla data is missing");
    }
    fn pushed(events: &[MobEvent]) -> Option<[f64; 3]> {
        events.iter().find_map(|e| match e {
            MobEvent::Push { velocity, .. } => Some(*velocity),
            MobEvent::ForPlayer { event, .. } => match &**event {
                MobEvent::Push { velocity, .. } => Some(*velocity),
                _ => None,
            },
            _ => None,
        })
    }
    /// `HoglinBase.throwTarget`: the attack knockback attribute less the
    /// target's knockback resistance, and no throw at all when the
    /// resistance uses the whole of it up.
    #[test]
    #[ignore = "daily"]
    fn a_throw_is_scaled_by_the_players_knockback_resistance() {
        blow_on_player(1.0, None, |_, events| {
            assert!(
                pushed(events).is_none(),
                "resistance 1 uses attack knockback 1 up: no throw {events:?}"
            );
        });
        // Power 1 - 0.6 = 0.4: the horizontal shove is the power scaled by
        // 0.2..0.7, the rise by at most half the power.
        blow_on_player(0.6, None, |_, events| {
            let v = pushed(events).expect("a throw remains");
            let horizontal = (v[0] * v[0] + v[2] * v[2]).sqrt();
            assert!(
                (0.08..=0.28).contains(&horizontal),
                "horizontal shove {horizontal} outside 0.4 * (0.2..=0.7)"
            );
            assert!(
                (0.0..=0.2).contains(&v[1]),
                "rise {} outside 0.4 * 0.5",
                v[1]
            );
        });
    }
    /// `HoglinBase.hurtAndThrowTarget`'s post-attack effects run when the
    /// hit lands, before the throw: a Fire Aspect weapon ignites the
    /// player victim for 4 seconds a level.
    #[test]
    #[ignore = "daily"]
    fn a_hit_player_burns_with_the_hoglins_fire_aspect() {
        let mut gear = super::super::gear::Gear::default();
        gear.slots[super::super::gear::MAIN].push((Arc::from("minecraft:fire_aspect"), 2));
        blow_on_player(0.0, Some(gear), |_, events| {
            let ignite = |e: &MobEvent| match e {
                MobEvent::IgniteIfHit(Who::Player, seconds) => Some(*seconds),
                MobEvent::ForPlayer { event, .. } => match &**event {
                    MobEvent::IgniteIfHit(Who::Player, seconds) => Some(*seconds),
                    _ => None,
                },
                _ => None,
            };
            assert_eq!(
                events.iter().find_map(ignite),
                Some(8),
                "Fire Aspect II ignites for 8 seconds: {events:?}"
            );
            let attack_at = events
                .iter()
                .position(|e| matches!(e, MobEvent::AttackPlayer(..)))
                .expect("the attack itself");
            let ignite_at = events.iter().position(|e| ignite(e).is_some()).unwrap();
            assert!(
                attack_at < ignite_at,
                "the ignite follows the attack that sets hit_landed"
            );
        });
    }
    /// `HoglinAi.onHitTarget`'s other branch: a hit that is no piglin
    /// retreat (`piglinsOutnumberHoglins`) broadcasts the attack target to
    /// the visible adult hoglins.
    #[test]
    #[ignore = "daily"]
    fn a_hit_broadcasts_the_target_to_the_adult_hoglins() {
        blow_on_player(0.0, None, |_, events| {
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    MobEvent::HoglinAttackTarget {
                        mob: 77,
                        target: Who::Player,
                        ..
                    }
                )),
                "the neighbour hoglin is told of the player victim: {events:?}"
            );
        });
    }
}

#[cfg(test)]
mod hoglin_follow_tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;
    use crate::mobs::world::with_built_test_world;
    use horizon_world::registry::BlockRegistry;
    use std::sync::Arc;

    fn hoglin(id: u32, at: Vec3, age: i32) -> Mob {
        let mut kind = kind();
        Arc::make_mut(&mut kind).species = Species::Hoglin;
        let mut m = Mob::new(id, kind, at, 0.0);
        m.extra.age = age;
        m.on_ground = true;
        m
    }

    fn seen(m: &Mob) -> crate::mobs::Seen {
        m.seen(None, &crate::items::Items::empty())
    }

    /// A stone floor at y = 63 and, when asked, a wall at x = 4.
    fn build(wall: bool) -> impl FnOnce(&mut crate::world::World, &BlockRegistry) {
        move |world, registry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            for cx in -2..2 {
                for cz in -2..2 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            for x in -24..24 {
                for z in -24..24 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
            if wall {
                for y in 64..=66 {
                    for z in -1..=1 {
                        world.set(4, y, z, stone).unwrap();
                    }
                }
            }
        }
    }

    /// Ticks the baby's goals once and says whether it is following.
    fn follows(m: &mut Mob, w: &MobWorld) -> bool {
        let mut goals = std::mem::take(&mut m.ai.goals);
        let mut test_level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w,
            level: &mut test_level.level(),
            events: &mut events,
        };
        goals.tick(m, &mut cx);
        let running = goals.is_running("BabyFollowAdult");
        m.ai.goals = goals;
        running
    }

    /// `HoglinAi.ADULT_FOLLOW_RANGE = UniformInt.of(5, 16)`:
    /// `closerThan(adult, 17) && !closerThan(adult, 5)`.
    #[test]
    fn the_adult_follow_range_is_five_to_seventeen() {
        assert!(!in_adult_follow_range(4.999 * 4.999));
        assert!(in_adult_follow_range(5.0 * 5.0));
        assert!(in_adult_follow_range(16.999 * 16.999));
        assert!(!in_adult_follow_range(17.0 * 17.0));
        assert_eq!(ADULT_FOLLOW_SPEED, 0.6);
    }

    /// `BabyFollowAdult.create(5..16, 0.6F)` in the idle activity: the baby
    /// walks at 0.6, refreshes the path when the adult moves more than 2
    /// blocks (`MoveToTargetSink`) and stops once within 4 blocks of the adult.
    #[test]
    #[ignore = "daily"]
    fn a_baby_hoglin_follows_at_speed_0_6_and_stops_within_four_blocks() {
        let mut baby = hoglin(1, Vec3::new(0.5, 64.0, 0.5), -24000);
        let adult = hoglin(2, Vec3::new(8.5, 64.0, 0.5), 0);
        let others = [seen(&adult)];
        let ran = with_built_test_world(&others, build(false), |w, _| {
            hoglin_sense(&mut baby, w);
            assert_eq!(baby.extra.piglin.adults, [2], "the adult is in sight");
            assert!(follows(&mut baby, w), "8 blocks away: follows");
            assert_eq!(baby.ai.nav.speed_modifier, 0.6);
            assert!(baby.ai.nav.is_in_progress(), "walks towards the adult");

            // The adult moves 5 blocks sideways while the walk is active: the
            // path is recomputed to its new block at the same speed.
            let moved = hoglin(2, Vec3::new(8.5, 64.0, 5.5), 0);
            let moved_others = [seen(&moved)];
            let mut w2 = w.clone();
            w2.others = &moved_others;
            assert!(follows(&mut baby, &w2), "still follows the moved adult");
            assert_eq!(baby.ai.nav.speed_modifier, 0.6);
            assert_eq!(
                baby.ai.nav.path.as_ref().map(|path| path.target),
                Some([8, 64, 5]),
                "the walk is recomputed to the adult's new block"
            );

            baby.position = Vec3::new(4.4, 64.0, 5.5);
            assert!(follows(&mut baby, &w2), "4.1 blocks away: still follows");
            baby.position = Vec3::new(4.5, 64.0, 5.5);
            assert!(!follows(&mut baby, &w2), "within 4 blocks: stops");
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `AdultSensor`'s `NEAREST_VISIBLE_ADULT`: only the nearest visible adult
    /// is considered, so a close adult keeps a farther one from starting a
    /// follow, and the lower bound of 5 blocks is inclusive.
    #[test]
    #[ignore = "daily"]
    fn a_baby_hoglin_follows_only_the_nearest_adult_at_five_blocks_or_more() {
        let close = hoglin(2, Vec3::new(4.5, 64.0, 0.5), 0);
        let far = hoglin(3, Vec3::new(8.5, 64.0, 0.5), 0);
        let at_five = hoglin(4, Vec3::new(5.5, 64.0, 0.5), 0);

        let only_close = [seen(&close)];
        let only_far = [seen(&far)];
        let both = [seen(&close), seen(&far)];
        let at_lower_bound = [seen(&at_five)];

        assert!(
            with_built_test_world(&only_close, build(false), |w, _| {
                let mut baby = hoglin(1, Vec3::new(0.5, 64.0, 0.5), -24000);
                hoglin_sense(&mut baby, w);
                assert_eq!(baby.extra.piglin.adults, [2]);
                assert!(!follows(&mut baby, w), "4 blocks away: too close");
            }),
            "vanilla data is missing"
        );
        assert!(
            with_built_test_world(&only_far, build(false), |w, _| {
                let mut baby = hoglin(1, Vec3::new(0.5, 64.0, 0.5), -24000);
                hoglin_sense(&mut baby, w);
                assert_eq!(baby.extra.piglin.adults, [3]);
                assert!(follows(&mut baby, w), "8 blocks away: follows");
            }),
            "vanilla data is missing"
        );
        assert!(
            with_built_test_world(&both, build(false), |w, _| {
                let mut baby = hoglin(1, Vec3::new(0.5, 64.0, 0.5), -24000);
                hoglin_sense(&mut baby, w);
                assert_eq!(
                    baby.extra.piglin.adults,
                    [2, 3],
                    "nearest visible adult first"
                );
                assert!(
                    !follows(&mut baby, w),
                    "the nearer adult at 4 blocks is the one followed"
                );
            }),
            "vanilla data is missing"
        );
        assert!(
            with_built_test_world(&at_lower_bound, build(false), |w, _| {
                let mut baby = hoglin(1, Vec3::new(0.5, 64.0, 0.5), -24000);
                hoglin_sense(&mut baby, w);
                assert_eq!(baby.extra.piglin.adults, [4]);
                assert!(follows(&mut baby, w), "5 blocks away: follows");
            }),
            "vanilla data is missing"
        );
    }

    /// `BabyFollowAdult` is an idle-activity behaviour for babies of the same
    /// kind, and `AdultSensor` requires sight: a wall hides the adult, and a
    /// baby in the fight or retreat activity does not follow.
    #[test]
    #[ignore = "daily"]
    fn a_wall_or_another_activity_keeps_a_baby_hoglin_from_following() {
        let adult = hoglin(2, Vec3::new(8.5, 64.0, 0.5), 0);
        let others = [seen(&adult)];

        assert!(
            with_built_test_world(&others, build(true), |w, _| {
                let mut baby = hoglin(1, Vec3::new(0.5, 64.0, 0.5), -24000);
                hoglin_sense(&mut baby, w);
                assert!(
                    baby.extra.piglin.adults.is_empty(),
                    "the wall hides the adult from the sensor"
                );
                assert!(!follows(&mut baby, w));
            }),
            "vanilla data is missing"
        );
        assert!(
            with_built_test_world(&others, build(false), |w, _| {
                let mut baby = hoglin(1, Vec3::new(0.5, 64.0, 0.5), -24000);
                hoglin_sense(&mut baby, w);
                baby.extra.piglin.activity = Activity::Fight;
                assert!(!follows(&mut baby, w), "not in the fight activity");

                let mut baby = hoglin(3, Vec3::new(0.5, 64.0, 0.5), -24000);
                hoglin_sense(&mut baby, w);
                baby.extra.piglin.activity = Activity::Avoid;
                assert!(!follows(&mut baby, w), "not in the retreat activity");

                let mut grown = hoglin(4, Vec3::new(0.5, 64.0, 0.5), 0);
                hoglin_sense(&mut grown, w);
                assert_eq!(grown.extra.piglin.adults, [2]);
                assert!(!follows(&mut grown, w), "only babies follow");
            }),
            "vanilla data is missing"
        );
    }
}
