//! Zombies (zombie, husk, drowned, zombie villager) and skeletons (skeleton,
//! stray, bogged, wither skeleton): goals, bow attacks, water conversion.
use super::{
    Damage, Mob, MobEvent, Species, Who,
    doors::{BreakDoor, can_navigate_ground, wooden_door},
    goals::{
        Avoid, AvoidEntity, Cx, FleeSun, Goal, HurtByTarget, LOOK, LookAtPlayer, MOVE, MeleeAttack,
        NearestTarget, RandomLookAround, RestrictSun, Stroll, goal_clone,
    },
    path::Path,
    spear_use::SpearUse,
    villager_brain::{
        closer_to_center, occupied_pois_in_range, others_tickets, sections_to_village,
        village_sections,
    },
};
use crate::health::DamageLevel;
use crate::projectiles::{Projectile, ProjectileKind};
use horizon_core::{
    geometry::{Aabb, Vec3},
    random::RandomSource,
};
use horizon_world::move_gate::MoveGate;

/// `ZombifiedPiglin.alertOthers` keeps the source's player identity.
#[derive(Clone, Debug)]
pub struct PiglinAlert {
    pub mob: u32,
    pub source: u32,
    pub target: Who,
}

/// `Zombie.hurtServer`, once the hit landed: a zombie with a target (its own,
/// else a living attacker) asks the game to try calling a reinforcement; the
/// difficulty, chance and spawn tests are the game's (`call_reinforcements`).
pub fn after_hurt(m: &mut Mob, source: &Damage) {
    if let Some(target) = m.ai.target.or(source.attacker) {
        m.outbox
            .push(MobEvent::Reinforcements { mob: m.id, target });
    }
}

/// A zombie conversion's level event (`ConversionTracker`, `Zombie.freezingTracker`): 1040,
/// 1041 and 1058 draw the pitch `(a - b) * 0.2 + 1`, 1056 and 1057 `a * 0.1 + 0.9`, all at
/// volume 2. The client draws it from its own random (`LevelEventHandler.levelEvent`), so
/// nothing comes from the mob's.
fn conversion_sound(m: &Mob, sound: &'static str, one_draw: bool) -> MobEvent {
    let p = m.position;
    let at = [p.x.floor() + 0.5, p.y.floor() + 0.5, p.z.floor() + 0.5];
    if one_draw {
        MobEvent::LevelEventSoundUniform {
            sound,
            at,
            volume: 2.0,
            scale: 0.1,
            base: 0.9,
        }
    } else {
        MobEvent::LevelEventSound {
            sound,
            at,
            volume: 2.0,
            spread: 0.2,
        }
    }
}

pub fn register(m: &mut Mob) {
    use Species as S;
    match m.species() {
        S::Zombie | S::Husk | S::ZombieVillager => {
            let g = &mut m.ai.goals;
            g.add(1, BreakDoor::zombie());
            g.add(4, AttackTurtleEgg::default());
            g.add(8, LookAtPlayer::new(8.0));
            g.add(8, RandomLookAround::default());
            // Zombie.addBehaviourGoals: a spear in hand is used first.
            g.add(2, SpearUse::new(1.0, 1.0, 10.0, 2.0));
            g.add(3, MeleeAttack::new(1.0, false).zombie());
            g.add(
                6,
                MoveThroughVillage::new(1.0, true, 4, |m| m.extra.can_break_doors),
            );
            g.add(7, Stroll::avoiding_water(1.0));
            let t = &mut m.ai.targets;
            let mut hurt = HurtByTarget::new().alert();
            hurt.alert_except = vec![S::ZombifiedPiglin];
            t.add(1, hurt);
            t.add(2, NearestTarget::player(true));
            t.add(
                3,
                NearestTarget::species(&[S::Villager, S::WanderingTrader], false),
            );
            t.add(3, NearestTarget::species(&[S::IronGolem], true));
            t.add(
                5,
                // `Turtle.BABY_ON_LAND_SELECTOR`: a swimming hatchling is safe.
                NearestTarget::new(
                    super::goals::Prey::Filter(super::tame::baby_turtle_on_land),
                    true,
                )
                .interval(10),
            );
        }
        S::ZombifiedPiglin => {
            // ZombifiedPiglin.addBehaviourGoals: neutral until provoked.
            let g = &mut m.ai.goals;
            g.add(1, BreakDoor::zombie());
            // `Zombie.registerGoals`, which `ZombifiedPiglin` extends.
            g.add(4, AttackTurtleEgg::default());
            g.add(8, LookAtPlayer::new(8.0));
            g.add(8, RandomLookAround::default());
            g.add(1, SpearUse::new(1.0, 1.0, 10.0, 2.0));
            g.add(2, MeleeAttack::new(1.0, false).zombie());
            g.add(7, Stroll::avoiding_water(1.0));
            let t = &mut m.ai.targets;
            t.add(1, HurtByTarget::new().alert());
            t.add(
                2,
                NearestTarget::player(true)
                    .interval(10)
                    .when(super::tame::angry_at_player),
            );
        }
        S::Drowned => {
            // Zombie.registerGoals, then Drowned.addBehaviourGoals.
            let g = &mut m.ai.goals;
            g.add(1, BreakDoor::zombie());
            g.add(4, AttackTurtleEgg::default());
            g.add(8, LookAtPlayer::new(8.0));
            g.add(8, RandomLookAround::default());
            g.add(1, DrownedGoToWater::default());
            g.add(
                2,
                DrownedTridentAttack(super::witch::RangedAttack::new(
                    1.0,
                    40,
                    40,
                    10.0,
                    drowned_throw,
                )),
            );
            g.add(2, DrownedAttack(MeleeAttack::new(1.0, false).zombie()));
            g.add(
                5,
                DrownedGoToBeach(super::goals::MoveToBlock::new(1.0, 8, 2)),
            );
            g.add(6, DrownedSwimUp { stuck: false });
            g.add(7, Stroll::new(1.0));
            let t = &mut m.ai.targets;
            let mut hurt = HurtByTarget::new().alert().ignoring(&[S::Drowned]);
            hurt.alert_except = vec![S::ZombifiedPiglin];
            t.add(1, hurt);
            t.add(2, NearestTarget::player(true).when(drowned_can_attack));
            t.add(
                3,
                NearestTarget::species(&[S::Villager, S::WanderingTrader], false),
            );
            t.add(3, NearestTarget::species(&[S::IronGolem], true));
            t.add(3, NearestTarget::species(&[S::Axolotl], true));
            t.add(
                5,
                // `Turtle.BABY_ON_LAND_SELECTOR`: a swimming hatchling is safe.
                NearestTarget::new(
                    super::goals::Prey::Filter(super::tame::baby_turtle_on_land),
                    true,
                )
                .interval(10),
            );
            // DrownedMoveControl, AmphibiousPathNavigation, no water malus.
            m.ai.mov.kind = super::control::MoveKind::Custom;
            m.ai.nav.kind = super::nav::NavKind::Amphibious {
                prefers_shallow: false,
            };
            m.ai.nav.can_float = false;
            m.set_malus(super::path::PathType::Water, 0.0);
        }
        S::Frostbite => {
            // Frostbite.addBehaviourGoals: a ranged ice ball first, a slow
            // melee second, no spear, no MoveThroughVillage. The door breaking
            // stays: `Zombie.setCanBreakDoors` adds its goal to every kind.
            let g = &mut m.ai.goals;
            g.add(1, BreakDoor::zombie());
            g.add(4, AttackTurtleEgg::default());
            g.add(8, LookAtPlayer::new(8.0));
            g.add(8, RandomLookAround::default());
            g.add(
                1,
                FrostbiteRangedAttack {
                    // `RangedZombieRangedAttackGoal(..., false, false)`: it keeps
                    // walking in while it throws.
                    base: super::witch::RangedAttack::new(1.0, 20, 40, 16.0, frostbite_throw)
                        .stop_when_in_range(false),
                    ranged: false,
                },
            );
            g.add(2, MeleeAttack::new(1.0, false).zombie().interval(30));
            g.add(3, Stroll::new(1.0));
            let t = &mut m.ai.targets;
            let mut hurt = HurtByTarget::new().alert();
            hurt.alert_except = vec![S::ZombifiedPiglin];
            t.add(1, hurt);
            t.add(2, NearestTarget::player(true));
            t.add(
                3,
                NearestTarget::species(&[S::Villager, S::WanderingTrader], false),
            );
            t.add(3, NearestTarget::species(&[S::IronGolem], true));
            t.add(
                5,
                NearestTarget::new(
                    super::goals::Prey::Filter(super::tame::baby_turtle_on_land),
                    true,
                )
                .interval(10),
            );
            // Frostbite sets the powder-snow malus to zero in its constructor.
            m.set_malus(super::path::PathType::PowderSnow, 0.0);
            m.set_malus(super::path::PathType::OnTopOfPowderSnow, 0.0);
        }
        S::Skeleton | S::Stray | S::Bogged | S::Parched | S::WitherSkeleton => {
            let species = m.species();
            let g = &mut m.ai.goals;
            g.add(2, RestrictSun);
            g.add(3, FleeSun::new(1.0));
            g.add(
                3,
                AvoidEntity::new(Avoid::Species(vec![S::Wolf]), 6.0, 1.0, 1.2),
            );
            g.add(5, Stroll::avoiding_water(1.0));
            g.add(6, LookAtPlayer::new(8.0));
            g.add(6, RandomLookAround::default());
            let t = &mut m.ai.targets;
            // `WitherSkeleton.registerGoals` adds its piglin goal before
            // calling super, so it comes first among the priority 3 goals.
            if species == S::WitherSkeleton {
                t.add(
                    3,
                    NearestTarget::species(&[S::Piglin, S::PiglinBrute], true),
                );
            }
            t.add(1, HurtByTarget::new());
            t.add(2, NearestTarget::player(true));
            t.add(3, NearestTarget::species(&[S::IronGolem], true));
            t.add(
                3,
                // `Turtle.BABY_ON_LAND_SELECTOR`: a swimming hatchling is safe.
                NearestTarget::new(
                    super::goals::Prey::Filter(super::tame::baby_turtle_on_land),
                    true,
                )
                .interval(10),
            );
            // The AbstractSkeleton constructor's reassessWeaponGoal, after
            // registerGoals; the weapon itself comes with finalizeSpawn.
            // getHardAttackInterval / getAttackInterval.
            let (hard, normal) = if matches!(species, S::Bogged | S::Parched) {
                (50, 70)
            } else {
                (20, 40)
            };
            m.ai.goals.add(4, SkeletonWeapon::new(hard, normal));
        }
        _ => {}
    }
}
/// `Level.isBrightOutside`: daylight, and never in a fixed-time dimension
/// (the End is always dark to it).
fn bright_outside(w: &super::MobWorld) -> bool {
    w.daylight && !w.dimension_type.has_fixed_time
}
/// The target's `isInWater` (`wasTouchingWater`) via the same fluid
/// interaction scan its own tick uses: `Entity.getFluidInteractionBox`
/// deflated by 0.001, scanned `floor(..)..ceil(..)-1` with each fluid's
/// top gated on the deflated box bottom (`MobWorld::fluids`). A
/// shore-edge neighbour block's water counts only where the deflated
/// box truly reaches it.
fn target_in_water(w: &super::MobWorld, bounds: Aabb) -> bool {
    w.fluids(bounds, bounds.max_position().y).in_water
}
/// Drowned.okTarget: at night, or when the target is in water.
fn drowned_can_attack(_m: &Mob, w: &super::MobWorld) -> bool {
    let Some(p) = w.selected_player() else {
        return false;
    };
    !bright_outside(w) || target_in_water(w, p.bounds)
}
/// Drowned.okTarget for the current target.
fn drowned_ok_target(m: &Mob, w: &super::MobWorld) -> bool {
    m.target_info(w)
        .is_some_and(|t| !bright_outside(w) || target_in_water(w, t.bounds))
}
// Drowned state: `flag` wantsToSwim (target in water), `flag2` searchingForLand.
/// Drowned.wantsToSwim
pub fn drowned_wants_to_swim(m: &Mob, w: &super::MobWorld) -> bool {
    m.extra.flag2
        || m.target_info(w)
            .is_some_and(|t| target_in_water(w, t.bounds))
}
/// `Drowned.updateSwimming`: swimming under water while it wants to. `flag`
/// holds `isSwimming`, which clients take from the entity's shared flags.
pub fn drowned_update_swimming(m: &mut Mob, w: &super::MobWorld) {
    m.extra.flag =
        !m.no_ai && m.fluids.eye_in_water && m.fluids.in_water && drowned_wants_to_swim(m, w);
}
/// A drowned on a client: `LivingEntity.updateSwimAmount` follows the
/// swimming flag (`Drowned.isVisuallySwimming`).
pub fn drowned_client_tick(m: &mut Mob) {
    m.extra.swim.tick(m.extra.flag, m.fluids.in_water);
}
/// Drowned.DrownedMoveControl
pub fn drowned_move_control(m: &mut Mob, w: &super::MobWorld) {
    let target = m.target_info(w);
    if drowned_wants_to_swim(m, w) && m.fluids.in_water {
        if target.is_some_and(|t| t.position.y > m.position.y) || m.extra.flag2 {
            m.velocity = Vec3::new(m.velocity.x, m.velocity.y + 0.002, m.velocity.z);
        }
        if m.ai.mov.operation != super::control::Operation::MoveTo || m.ai.nav.is_done() {
            m.set_speed(0.0);
            return;
        }
        let [wx, wy, wz] = m.ai.mov.wanted;
        let (xd, mut yd, zd) = (wx - m.position.x, wy - m.position.y, wz - m.position.z);
        let dd = (xd * xd + yd * yd + zd * zd).sqrt();
        yd /= dd;
        let y_rot = horizon_core::geometry::trig::atan2_degrees(zd, xd) - 90.0;
        m.yaw = super::control::rotlerp(m.yaw, y_rot, 90.0);
        m.body_yaw = m.yaw;
        let target_speed = (m.ai.mov.speed_modifier * m.movement_speed()) as f32;
        let speed = m.ai.speed + 0.125 * (target_speed - m.ai.speed);
        m.set_speed(speed);
        let s = f64::from(speed);
        m.velocity = Vec3::new(
            m.velocity.x + s * xd * 0.005,
            m.velocity.y + s * yd * 0.1,
            m.velocity.z + s * zd * 0.005,
        );
    } else {
        if !m.on_ground {
            m.velocity = Vec3::new(m.velocity.x, m.velocity.y - 0.008, m.velocity.z);
        }
        let speed = m.movement_speed();
        m.ground_move_tick(w, speed);
    }
}
/// Drowned.travelInWater: swimming under water slowly when it wants to.
pub fn drowned_travel(
    m: &mut Mob,
    w: &super::MobWorld,
    level: &mut DamageLevel<'_>,
    input: Vec3,
    events: &mut Vec<MobEvent>,
) -> bool {
    // isUnderWater: the eye is in water (26.4 reads the fluid state this
    // tick updated, where 26.3 lagged a tick in `wasEyeInWater`).
    if !(m.fluids.eye_in_water && m.fluids.in_water && drowned_wants_to_swim(m, w)) {
        return false;
    }
    m.move_relative(0.01, input);
    m.do_move(w, level, events, &mut MoveGate::new());
    m.velocity = Vec3::new(m.velocity.x * 0.9, m.velocity.y * 0.9, m.velocity.z * 0.9);
    true
}
/// `RangedAttackMob.rangedAttackUncertainty`: 14 on peaceful, four less per
/// difficulty step, so a hard drowned throws its trident almost straight.
/// `Drowned` overrides it to return its own field when that is not negative,
/// but nothing in the game sets that field, so the default always applies.
fn ranged_attack_uncertainty(difficulty: u8) -> f32 {
    14.0 - 4.0 * f32::from(difficulty)
}
/// The trident throw of `Drowned.performRangedAttack`: a `ThrownTrident` of
/// the held trident (a plain one when it holds none), owned by the drowned,
/// which cannot be picked up and does not return (`AbstractArrow` constructor:
/// only a player's projectile is `Pickup.ALLOWED`).
fn drowned_throw(m: &mut Mob, who: Who, _power: f32, cx: &mut Cx) {
    let Some(t) = cx.w.target_info(who) else {
        return;
    };
    let start = Vec3::new(m.position.x, m.eye_y() - f64::from(0.1_f32), m.position.z);
    let xd = t.position.x - m.position.x;
    let yd = t.position.y + (t.bounds.max_position().y - t.bounds.min_position().y) / 3.0 - start.y;
    let zd = t.position.z - m.position.z;
    let dist = (xd * xd + zd * zd).sqrt();
    // `Drowned.performRangedAttack`: the held trident's own stack (damage
    // and every other component carried), a plain trident when it holds none.
    let trident = super::finalize::item_stack(m, horizon_items::equipment::MAINHAND)
        .filter(|stack| stack.item.as_ref() == "minecraft:trident")
        .unwrap_or_else(|| crate::items::ItemStack::new("minecraft:trident", 1));
    let mut p = Projectile::new(
        ProjectileKind::Trident { critical: false },
        start,
        Some(Who::Mob(m.id)),
    );
    if let Some(a) = p.arrow.as_mut() {
        a.set_item(&trident);
    }
    // ThrownTrident's AbstractArrow constructor: the trident stack's
    // CAN_BREAK component becomes the break predicate.
    p.apply_can_break_from_stack(&trident);
    p.shoot_own(
        [xd, yd + dist * f64::from(0.2_f32), zd],
        1.6,
        ranged_attack_uncertainty(cx.w.difficulty.id),
    );
    cx.events.push(MobEvent::Projectile(p));
    let pitch = 1.0 / (m.random.next_float() * 0.4 + 0.8);
    cx.events
        .extend(m.play_sound("entity.drowned.shoot", 1.0, pitch));
}
/// `Frostbite.getRangedAttackIntervalMin` / `Max`: Peaceful and normal 20..40,
/// easy 60..60, hard 15..30.
fn interval_ticks(difficulty: u8) -> (i32, i32) {
    match difficulty {
        1 => (60, 60),
        3 => (15, 30),
        _ => (20, 40),
    }
}
/// `RangedZombie.shouldDoRangedAttack`: the ranged weapon in hand, a living
/// target inside the weapon's range, and either far enough for the mode's
/// threshold or a path that ends at the target and cannot reach it. `ranged` is
/// `RangedZombie.isRanged`, which only the ranged goal sets.
fn frostbite_should_ranged(m: &mut Mob, ranged: bool, cx: &mut Cx) -> bool {
    if !m
        .extra
        .main_hand_stack()
        .is_some_and(|stack| stack.is("minecraft:ice_ball"))
    {
        return false;
    }
    let Some(who) = m.ai.target else {
        return false;
    };
    let Some(t) = cx.w.target_info(who) else {
        return false;
    };
    if !t.alive {
        return false;
    }
    // Frostbite.getMaxRangedAttackDistance: 16.
    let d2 = m.distance_sqr(t.position);
    if d2 > 16.0 * 16.0 {
        return false;
    }
    let threshold = if ranged { 9.0 } else { 25.0 };
    if d2 >= threshold {
        return true;
    }
    if m.within_melee_range(cx.w, &t) {
        return false;
    }
    // The current path, else one made now: the target's block, unreachable.
    let target = [
        t.position.x.floor() as i32,
        t.position.y.floor() as i32,
        t.position.z.floor() as i32,
    ];
    let path =
        m.ai.nav.path.clone().or_else(|| {
            m.create_path_to_entity(cx.w, [t.position.x, t.position.y, t.position.z], 0)
        });
    path.is_some_and(|p| p.target == target && !p.reached)
}
/// Frostbite.performRangedAttack: an `IceBall` shot from the eyes at a third of
/// the target's height, 1.6 speed, `RangedAttackMob.rangedAttackUncertainty`,
/// then the mob's throw sound.
fn frostbite_throw(m: &mut Mob, who: Who, _power: f32, cx: &mut Cx) {
    let Some(t) = cx.w.target_info(who) else {
        return;
    };
    let start = Vec3::new(m.position.x, m.eye_y() - f64::from(0.1_f32), m.position.z);
    let xd = t.position.x - m.position.x;
    let zd = t.position.z - m.position.z;
    // target.getY(0.3333333333333333).
    let aim_y = t.position.y
        + (t.bounds.max_position().y - t.bounds.min_position().y) * 0.333_333_333_333_333_3;
    // Projectile.getTrajectoryCorrectionFactor: 0.03 gravity * 4.
    let yd = aim_y - start.y + (xd * xd + zd * zd).sqrt() * 0.12;
    let mut ball = crate::items::ItemStack::new("minecraft:ice_ball", 1);
    if m.extra.main_hand_id() == Some("minecraft:ice_ball")
        && let Some(g) = super::gear::gear(m)
    {
        for (e, l) in &g.slots[super::gear::MAIN] {
            ball.enchant(e, *l);
        }
    }
    let mut p = Projectile::new(ProjectileKind::IceBall, start, Some(Who::Mob(m.id)));
    p.set_thrown_item(&ball);
    p.shoot_own(
        [xd, yd, zd],
        1.6,
        ranged_attack_uncertainty(cx.w.difficulty.id),
    );
    cx.events.push(MobEvent::Projectile(p));
    // RangedZombie.performRangedAttack: the pitch is drawn even for a silent mob; Entity.playSound
    // plays at its feet.
    let pitch = 0.4 / (m.random.next_float() * 0.4 + 0.8);
    cx.events
        .extend(m.play_sound("entity.frostbite.throw", 1.0, pitch));
    m.swing_for_attack(false);
}
/// `RangedZombie.RangedZombieRangedAttackGoal`: the base goal, gated on
/// `shouldDoRangedAttack`, with the difficulty's interval suppliers. `ranged`
/// is `RangedZombie.isRanged`: set while this goal runs, unlike `aggressive`,
/// which the melee goal sets too.
#[derive(Clone, Debug)]
struct FrostbiteRangedAttack {
    base: super::witch::RangedAttack,
    ranged: bool,
}
impl Goal for FrostbiteRangedAttack {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.base.flags()
    }
    fn name(&self) -> &'static str {
        "FrostbiteRangedAttackGoal"
    }
    fn stops_when_in_range(&self) -> Option<bool> {
        self.base.stops_when_in_range()
    }
    /// `RangedZombie.RangedZombieRangedAttackGoal.canUse`: the base goal,
    /// gated on `shouldDoRangedAttack`.
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.base.can_use(m, cx) && frostbite_should_ranged(m, self.ranged, cx)
    }
    /// `RangedZombie.RangedZombieRangedAttackGoal.canContinueToUse`.
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.base.can_continue(m, cx) && frostbite_should_ranged(m, self.ranged, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.base.start(m, cx);
        m.ai.aggressive = true;
        self.ranged = true;
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.base.stop(m, cx);
        m.ai.aggressive = false;
        self.ranged = false;
    }
    fn every_tick(&self) -> bool {
        self.base.every_tick()
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let (min, max) = interval_ticks(cx.w.level_difficulty());
        self.base.set_intervals(min, max);
        self.base.tick(m, cx);
    }
}
/// Drowned.DrownedTridentAttackGoal: the ranged goal while holding a trident.
#[derive(Clone, Debug)]
struct DrownedTridentAttack(super::witch::RangedAttack);
impl Goal for DrownedTridentAttack {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn name(&self) -> &'static str {
        "DrownedTridentAttackGoal"
    }
    fn stops_when_in_range(&self) -> Option<bool> {
        self.0.stops_when_in_range()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_use(m, cx) && m.extra.main_hand_id() == Some("minecraft:trident")
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `RangedAttackGoal.canContinueToUse` asks `canUse()` again: the
        // trident test is re-checked, and the goal only falls back to a target
        // it is still walking towards once the trident is gone.
        self.0.can_use(m, cx)
            && (m.extra.main_hand_id() == Some("minecraft:trident") || !m.ai.nav.is_done())
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx);
        m.ai.aggressive = true;
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx);
        m.ai.aggressive = false;
    }
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx)
    }
}
/// Drowned.DrownedAttackGoal: ZombieAttackGoal on a target it may attack.
#[derive(Clone, Debug)]
struct DrownedAttack(MeleeAttack);
impl Goal for DrownedAttack {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn name(&self) -> &'static str {
        "DrownedAttackGoal"
    }
    fn zombie_attack_interval(&self) -> Option<i32> {
        self.0.zombie_attack_interval()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_use(m, cx) && drowned_ok_target(m, cx.w)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx) && drowned_ok_target(m, cx.w)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx)
    }
}
/// Drowned.DrownedGoToBeachGoal: at night, swim near the surface to a
/// standable block with air above.
#[derive(Clone, Debug)]
struct DrownedGoToBeach(super::goals::MoveToBlock);
fn beach_target(w: &super::MobWorld, p: [i32; 3]) -> bool {
    let empty = |y: i32| {
        let state = w.world.block(p[0], y, p[2]);
        w.facts.is_air(state) && w.facts.get(state).fluid == crate::blocks::Fluid::None
    };
    // BlockState.entityCanStandOn: a full top face.
    empty(p[1] + 1)
        && empty(p[1] + 2)
        && w.facts.get(w.world.block(p[0], p[1], p[2])).sturdy_full & (1 << 1) != 0
}
impl Goal for DrownedGoToBeach {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | super::goals::JUMP
    }
    fn name(&self) -> &'static str {
        "DrownedGoToBeachGoal"
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // MoveToBlockGoal.canUse, then the drowned's conditions.
        if self.0.next_start > 0 {
            self.0.next_start -= 1;
            return false;
        }
        self.0.next_start = super::goals::reduced(200 + m.random.next_int_bound(200).unwrap_or(0));
        self.0.find_nearest(m, cx.w, beach_target)
            && !cx.w.daylight
            && m.fluids.in_water
            && m.position.y >= f64::from(cx.w.sea_level - 3)
    }
    fn can_continue(&mut self, _m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(cx.w, beach_target)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.extra.flag2 = false;
        self.0.start(m, cx.w);
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx.w);
    }
}
/// Drowned.DrownedSwimUpGoal: at night, deep in water, head for the surface.
#[derive(Clone, Debug)]
struct DrownedSwimUp {
    stuck: bool,
}
impl Goal for DrownedSwimUp {
    goal_clone!();
    fn flags(&self) -> u8 {
        0
    }
    fn name(&self) -> &'static str {
        "DrownedSwimUpGoal"
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !cx.w.daylight && m.fluids.in_water && m.position.y < f64::from(cx.w.sea_level - 2)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.can_use(m, cx) && !self.stuck
    }
    fn start(&mut self, m: &mut Mob, _cx: &mut Cx) {
        m.extra.flag2 = true;
        self.stuck = false;
    }
    fn stop(&mut self, m: &mut Mob, _cx: &mut Cx) {
        m.extra.flag2 = false;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let sea = f64::from(cx.w.sea_level);
        if m.position.y < sea - 1.0 && (m.ai.nav.is_done() || drowned_close_to_next_pos(m)) {
            let to = [m.position.x, sea - 1.0, m.position.z];
            match m.default_random_pos_towards(cx.w, 4, 8, to, std::f64::consts::FRAC_PI_2) {
                None => self.stuck = true,
                Some(p) => {
                    m.nav_move_to(cx.w, p, 1.0);
                }
            }
        }
    }
}
/// Drowned.closeToNextPos: within two blocks of the path's target.
fn drowned_close_to_next_pos(m: &Mob) -> bool {
    m.ai.nav.path.as_ref().is_some_and(|p| {
        let t = p.target;
        m.distance_sqr(Vec3::new(f64::from(t[0]), f64::from(t[1]), f64::from(t[2]))) < 4.0
    })
}
/// Zombie drowning conversion (Zombie.DrowningTracker) and husk -> zombie.
/// An alert can set a target before a target goal owns it. A disconnected
/// player or a removed mob must not refresh anger forever. Run before target
/// selection so an expired memory cannot restart pursuit after a chunk pause.
pub(super) fn validate_piglin_anger(m: &mut Mob, w: &super::MobWorld) {
    if let Some(Who::Mob(id)) = m.ai.target
        && w.target_info(Who::Mob(id)).is_none_or(|t| !t.alive)
    {
        m.set_ai_target(w, None);
    }
    if m.ai.target.is_none()
        && m.extra.anger == 0
        && (m.extra.angry_at.is_some() || m.extra.angry_at_ref.is_some())
    {
        super::neutral_anger::stop(m);
    }
}

/// `ZombifiedPiglin.customServerAiStep`: faster and loud while angry,
/// forgetting the player when the anger runs out, rallying the others.
fn zombified_piglin_step(m: &mut Mob, cx: &mut Cx) {
    use super::finalize::{self, Attr, Op};
    let speed = Attr::MovementSpeed;
    let attacking = "minecraft:attacking";
    let has_speed = finalize::has_modifier(m, speed, attacking)
        || finalize::has_transient_modifier(m, speed, attacking);
    if m.extra.anger > 0 {
        m.extra.anger -= 1;
        if !m.is_baby() && !has_speed {
            finalize::add_transient_modifier(m, speed, attacking, 0.05, Op::AddValue);
        }
        // playFirstAngerSoundIn
        if m.extra.counter > 0 {
            m.extra.counter -= 1;
            if m.extra.counter == 0 {
                let base = if m.is_baby() { 1.5 } else { 1.0 };
                let pitch = ((m.random.next_float() - m.random.next_float()) * 0.2 + base) * 1.8;
                cx.events
                    .extend(m.play_sound("entity.zombified_piglin.angry", 2.0, pitch));
            }
        }
        if m.extra.anger == 0 && m.ai.target.is_none() {
            m.set_ai_target(cx.w, None);
            super::neutral_anger::stop(m);
            m.extra.flag2 = false;
        }
    } else if has_speed {
        finalize::remove_modifier(m, speed, attacking);
    }
    // NeutralMob.updatePersistentAnger(level, true): an existing target
    // refreshes the persistent anger on every server AI step.
    if let Some(target) = m.ai.target {
        m.extra.flag2 = true;
        m.extra.angry_at = Some(target);
        m.extra.angry_at_ref = None;
        m.extra.anger = 400 + m.random.next_int_bound(381).unwrap_or(0);
    } else {
        m.extra.flag2 = false;
    }
    // maybeAlertOthers every 4 to 6 seconds while seeing the target.
    if let Some(target) = m.ai.target {
        if m.extra.counter2 > 0 {
            m.extra.counter2 -= 1;
        } else {
            if m.sees(cx.w, target) {
                let range = m.attrs.follow_range;
                let (id, pos) = (m.id, m.position);
                let others: Vec<u32> =
                    cx.w.others
                        .iter()
                        .filter(|s| {
                            s.id != id
                                && s.alive
                                && s.species == Species::ZombifiedPiglin
                                && s.target.is_none()
                                && (s.position.x - pos.x).abs() <= range + 1.0
                                && (s.position.y - pos.y).abs() <= 11.0
                                && (s.position.z - pos.z).abs() <= range + 1.0
                        })
                        .map(|s| s.id)
                        .collect();
                for other in others {
                    cx.events.push(MobEvent::PiglinAlertTarget(PiglinAlert {
                        mob: other,
                        source: m.id,
                        target,
                    }));
                }
            }
            m.extra.counter2 = 80 + m.random.next_int_bound(41).unwrap_or(0);
        }
    }
}
/// `Skeleton.freezingTracker` (`ConversionTracker.tick`): 140 ticks in
/// powder snow start a conversion into a stray that takes 300 more; leaving
/// the snow stops it. `counter` is the affliction time (-1 outside the snow)
/// and `counter2` the conversion time plus one while converting, so that
/// reaching 0 is vanilla's `conversionTime < 0`.
fn skeleton_freezing(m: &mut Mob, cx: &mut Cx) {
    if !super::ai::in_powder_snow(m, cx.w) {
        m.extra.counter = -1;
        m.extra.counter2 = 0;
    } else if m.extra.counter2 > 0 {
        m.extra.counter2 -= 1;
        if m.extra.counter2 == 0 {
            // ConversionTracker.doConversion: convertTo(STRAY,
            // ConversionParams.single(this, true, true)).
            convert(m, "minecraft:stray", cx);
            // levelEvent 1048: the conversion sound at the stray, unless it
            // is silent.
            if !m.silent {
                let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0;
                cx.events.push(MobEvent::Sound(
                    "entity.skeleton.converted_to_stray",
                    m.center(),
                    2.0,
                    pitch,
                ));
            }
        }
    } else {
        m.extra.counter += 1;
        if m.extra.counter >= 140 {
            m.extra.counter2 = 301;
        }
    }
}
/// `Zombie`'s two trackers by kind: what a conversion under water or in
/// powder snow turns the kind into, or `None` where vanilla runs no such
/// conversion for it (`convertsInWater`, `convertsWhenFreezing` and the two
/// targets). Checked for every entity type by tools/test_entity_type_facts_parity.py.
pub fn conversion(species: Species, freezing: bool) -> Option<&'static str> {
    match (species, freezing) {
        (Species::Zombie, false) => Some("minecraft:drowned"),
        (Species::Husk | Species::Frostbite, false) => Some("minecraft:zombie"),
        (Species::Zombie, true) => Some("minecraft:frostbite"),
        (Species::Husk | Species::Drowned, true) => Some("minecraft:zombie"),
        _ => None,
    }
}

/// `AbstractZombieRenderer`: a zombie kind shakes while one of `Zombie`'s
/// conversions runs, the one under water (`counter2`) or the one in powder
/// snow (`frostbite_conversion`).
pub fn shivering(m: &Mob) -> bool {
    (conversion(m.species(), false).is_some() && m.extra.counter2 > 0)
        || (conversion(m.species(), true).is_some() && m.extra.frostbite_conversion > 0)
}

/// `Zombie.freezingTracker` (`ConversionTracker.tick`): 140 ticks in powder
/// snow start a conversion that takes 300 more. `Zombie` becomes a Frostbite;
/// the husk and drowned, which override `convertsToWhenFreezing`, become plain
/// zombies. Leaving the snow or wearing leather armour stops it.
fn zombie_freezing(m: &mut Mob, cx: &mut Cx) {
    let Some(target) = conversion(m.species(), true) else {
        return;
    };
    // LivingEntity.isWearingFreezeImmuneWearables: leather armour is only the
    // default `#freeze_immune_wearables`; the tag decides (a data pack may add
    // to it).
    if !super::ai::in_powder_snow(m, cx.w) || super::ai::wears_freeze_immune(m, cx.w) {
        m.extra.frostbite_time = -1;
        m.extra.frostbite_conversion = 0;
    } else if m.extra.frostbite_conversion > 0 {
        m.extra.frostbite_conversion -= 1;
        if m.extra.frostbite_conversion == 0 {
            let species = m.species();
            convert(m, target, cx);
            // `Zombie.getFreezingConversionSound` per variant: level event
            // 1056 for the zombie, 1041 for the husk and 1058 for the drowned.
            if !m.silent {
                let (sound, one_draw) = match species {
                    Species::Husk => ("entity.husk.converted_to_zombie", false),
                    Species::Drowned => ("entity.drowned.converted_to_zombie", false),
                    _ => ("entity.zombie.converted_to_frostbite", true),
                };
                cx.events.push(conversion_sound(m, sound, one_draw));
            }
        }
    } else {
        m.extra.frostbite_time += 1;
        if m.extra.frostbite_time >= 140 {
            m.extra.frostbite_conversion = 301;
        }
    }
}

/// `Mob.convertTo(kind, ConversionParams.single(this, true, true))`: the
/// mob is discarded and a new one of `kind` takes its place with its
/// equipment, name, effects and flags (`MobEvent::Convert`).
fn convert(m: &mut Mob, kind: &'static str, cx: &mut Cx) {
    cx.events.push(MobEvent::Convert {
        from: Box::new(m.clone()),
        kind,
        params: super::conversion::Params::KEEP_ALL,
        after: super::conversion::After::None,
    });
    m.removed = true;
}
pub fn custom_server_ai_step(m: &mut Mob, cx: &mut Cx) {
    if m.species() == Species::Skeleton && m.alive() && !m.no_ai {
        skeleton_freezing(m, cx);
    }
    if m.species() == Species::ZombifiedPiglin {
        return zombified_piglin_step(m, cx);
    }
    if conversion(m.species(), false).is_some() && m.alive() {
        if m.extra.counter2 > 0 && !m.fluids.eye_in_water {
            // ConversionTracker.tick: leaving the water ends a started
            // conversion too.
            m.extra.counter = -1;
            m.extra.counter2 = 0;
        } else if m.extra.counter2 > 0 {
            m.extra.counter2 -= 1;
            if m.extra.counter2 == 0 {
                let kind = conversion(m.species(), false).expect("a kind that converts");
                let (sound, one_draw) = match m.species() {
                    Species::Husk => ("entity.husk.converted_to_zombie", false),
                    // Frostbite.convertsToWhenDrowning: a Zombie, level event 1057.
                    Species::Frostbite => ("entity.frostbite.converted_to_zombie", true),
                    _ => ("entity.zombie.converted_to_drowned", false),
                };
                // ConversionTracker.doConversion: convertTo(type,
                // ConversionParams.single(this, true, true)); levelEvent
                // 1040, 1041 or 1057 unless the new mob is silent.
                convert(m, kind, cx);
                if !m.silent {
                    cx.events.push(conversion_sound(m, sound, one_draw));
                }
            }
        } else if m.fluids.eye_in_water {
            m.extra.counter += 1;
            if m.extra.counter >= 600 {
                m.extra.counter2 = 301;
            }
        } else {
            m.extra.counter = -1;
        }
    }
    // Zombie.freezingTracker: the husk and drowned only freeze, the zombie
    // freezes into a Frostbite. A zombie converted by drowning is gone.
    if !m.removed
        && matches!(
            m.species(),
            Species::Zombie | Species::Husk | Species::Drowned
        )
    {
        zombie_freezing(m, cx);
    }
}
/// `AbstractSkeleton.reassessWeaponGoal`'s goal: the bow goal while holding a
/// bow, otherwise the melee goal (the anonymous `AbstractSkeleton$1`).
#[derive(Clone, Debug)]
pub struct SkeletonWeapon {
    bow: BowAttack,
    melee: MeleeAttack,
    use_bow: bool,
    /// The weapon the goal was last reassessed for.
    assessed: Option<bool>,
    hard_interval: i32,
    normal_interval: i32,
}
impl SkeletonWeapon {
    pub fn new(hard_interval: i32, normal_interval: i32) -> Self {
        Self {
            bow: BowAttack::new(1.0, normal_interval, 15.0),
            melee: MeleeAttack::new(1.2, false),
            use_bow: false,
            assessed: None,
            hard_interval,
            normal_interval,
        }
    }
}
impl Goal for SkeletonWeapon {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn name(&self) -> &'static str {
        if self.use_bow {
            "BowAttack"
        } else {
            "AbstractSkeleton$1"
        }
    }
    fn every_tick(&self) -> bool {
        if self.use_bow {
            self.bow.every_tick()
        } else {
            self.melee.every_tick()
        }
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // The goal registered for the weapon in hand.
        self.use_bow = holding_bow(m);
        // reassessWeaponGoal: a bow gets the hard interval only on Hard; it
        // is picked again when the weapon changes (the first check after
        // spawning or loading stands for finalizeSpawn and
        // readAdditionalSaveData).
        if self.assessed != Some(self.use_bow) {
            self.assessed = Some(self.use_bow);
            self.bow.interval_min = if cx.w.difficulty.hard {
                self.hard_interval
            } else {
                self.normal_interval
            };
        }
        if self.use_bow {
            self.bow.can_use(m, cx)
        } else {
            self.melee.can_use(m, cx)
        }
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // Changing weapons removes the running goal.
        if self.use_bow != holding_bow(m) {
            return false;
        }
        if self.use_bow {
            self.bow.can_continue(m, cx)
        } else {
            self.melee.can_continue(m, cx)
        }
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        if self.use_bow {
            self.bow.start(m, cx)
        } else {
            self.melee.start(m, cx)
        }
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        if self.use_bow {
            self.bow.stop(m, cx)
        } else {
            self.melee.stop(m, cx)
        }
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if self.use_bow {
            self.bow.tick(m, cx)
        } else {
            self.melee.tick(m, cx)
        }
    }
}
/// RangedBowAttackGoal for skeletons.
#[derive(Clone, Debug)]
pub struct BowAttack {
    speed: f64,
    interval_min: i32,
    radius_sqr: f32,
    attack_time: i32,
    see_time: i32,
    strafe_clockwise: bool,
    strafe_back: bool,
    strafe_time: i32,
}
impl BowAttack {
    pub fn new(speed: f64, interval_min: i32, radius: f32) -> Self {
        Self {
            speed,
            interval_min,
            radius_sqr: radius * radius,
            attack_time: -1,
            see_time: 0,
            strafe_clockwise: false,
            strafe_back: false,
            strafe_time: -1,
        }
    }
}
/// `LivingEntity.isHolding(Items.BOW)`: the bow can sit in either hand.
fn holding_bow(m: &Mob) -> bool {
    m.extra.main_hand_id() == Some("minecraft:bow")
        || m.extra.off_hand_id() == Some("minecraft:bow")
}
impl Goal for BowAttack {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.ai.target.is_some() && holding_bow(m)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        (self.can_use(m, cx) || !m.ai.nav.is_done()) && holding_bow(m)
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        m.ai.aggressive = true;
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.ai.aggressive = false;
        self.see_time = 0;
        self.attack_time = -1;
        m.extra.using_item = 0;
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(who) = m.ai.target else { return };
        let Some(t) = cx.w.target_info(who) else {
            return;
        };
        let d = m.distance_sqr(t.position);
        let sees = m.sees(cx.w, who);
        if sees != (self.see_time > 0) {
            self.see_time = 0;
        }
        if sees {
            self.see_time += 1;
        } else {
            self.see_time -= 1;
        }
        if d <= f64::from(self.radius_sqr) && self.see_time >= 20 {
            m.nav_stop();
            self.strafe_time += 1;
        } else {
            m.nav_move_to_entity(
                cx.w,
                [t.position.x, t.position.y, t.position.z],
                1,
                self.speed,
            );
            self.strafe_time = -1;
        }
        if self.strafe_time >= 20 {
            if m.random.next_float() < 0.3 {
                self.strafe_clockwise = !self.strafe_clockwise;
            }
            if m.random.next_float() < 0.3 {
                self.strafe_back = !self.strafe_back;
            }
            self.strafe_time = 0;
        }
        let eye = [t.position.x, t.eye_y, t.position.z];
        if self.strafe_time > -1 {
            if d > f64::from(self.radius_sqr * 0.75) {
                self.strafe_back = false;
            } else if d < f64::from(self.radius_sqr * 0.25) {
                self.strafe_back = true;
            }
            m.ai.mov.strafe(
                if self.strafe_back { -0.5 } else { 0.5 },
                if self.strafe_clockwise { 0.5 } else { -0.5 },
            );
            m.turn_to(eye, 30.0, 30.0);
        } else {
            m.look_at_speed(eye, 30.0, 30.0);
        }
        if m.extra.using_item > 0 {
            if !sees && self.see_time < -60 {
                m.extra.using_item = 0;
            } else if sees {
                let pull = m.extra.using_item;
                if pull >= 20 {
                    m.extra.using_item = 0;
                    perform_ranged_attack(m, who, cx, bow_power(pull));
                    self.attack_time = self.interval_min;
                }
            }
            if m.extra.using_item > 0 {
                super::spear_use::count_use_tick(m);
            }
        } else {
            self.attack_time -= 1;
            if self.attack_time <= 0 && self.see_time >= -60 {
                // mob.startUsingItem(ProjectileUtil.getWeaponHoldingHand):
                // the off hand when the main one doesn't hold the bow.
                m.extra.using_item = 1;
                m.extra.using_off_hand = m.extra.main_hand_id() != Some("minecraft:bow");
            }
        }
    }
}
#[cfg(test)]
#[path = "frostbite_ranged_tests.rs"]
mod frostbite_ranged_tests;

#[cfg(test)]
mod use_overflow_tests;

/// BowItem.getPowerForTime
pub fn bow_power(ticks: i32) -> f32 {
    let t = ticks as f32 / 20.0;
    ((t * t + t * 2.0) / 3.0).min(1.0)
}
/// AbstractSkeleton.performRangedAttack: aim 20% above the target's lower
/// third, speed 1.6, uncertainty 14 - 4 * difficulty.
pub fn perform_ranged_attack(m: &mut Mob, who: Who, cx: &mut Cx, power: f32) {
    let Some(t) = cx.w.target_info(who) else {
        return;
    };
    // AbstractArrow(type, mob, ...) starts at getEyeY() - 0.1F, widened.
    let start = Vec3::new(m.position.x, m.eye_y() - f64::from(0.1_f32), m.position.z);
    let height = t.bounds.max_position().y - t.bounds.min_position().y;
    let xd = t.position.x - m.position.x;
    let yd = t.position.y + height / 3.0 - start.y;
    let zd = t.position.z - m.position.z;
    let dist = (xd * xd + zd * zd).sqrt();
    // AbstractArrow.setBaseDamageFromMob: power * 2 + triangle(difficulty * 0.11, 0.57425).
    let id = i32::from(cx.w.difficulty.id);
    let effect = match m.species() {
        Species::Stray => Some(("minecraft:slowness", 600)),
        Species::Bogged => Some(("minecraft:poison", 100)),
        Species::Parched => Some(("minecraft:weakness", 600)),
        _ => None,
    };
    let mut p = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 0.0,
            critical: false,
            effect,
        },
        start,
        Some(Who::Mob(m.id)),
    );
    // From the arrow's own random, after its UUID.
    let damage =
        f64::from(power) * 2.0 + p.entity_random().triangle(f64::from(id) * 0.11, 0.574_25);
    if let ProjectileKind::Arrow { base_damage, .. } = &mut p.kind {
        *base_damage = damage;
    }
    p.set_bonus(super::gear::arrow_bonus(m));
    ignite_for_wither_skeleton(m, &mut p);
    p.shoot_own(
        [xd, yd + dist * f64::from(0.2_f32), zd],
        1.6,
        (14 - id * 4) as f32,
    );
    cx.events.push(MobEvent::BowShot {
        mob: m.id,
        // ProjectileUtil.getWeaponHoldingHand(this, Items.BOW).
        weapon: if m.extra.using_off_hand {
            m.extra
                .slot_stack(horizon_items::equipment::OFFHAND)
                .cloned()
        } else {
            m.extra.main_hand_stack().cloned()
        }
        .unwrap_or_else(|| crate::items::ItemStack::new("minecraft:bow", 1)),
        arrow: p,
    });
    let pitch = 1.0 / (m.random.next_float() * 0.4 + 0.8);
    cx.events
        .extend(m.play_sound("entity.skeleton.shoot", 1.0, pitch));
}
/// `WitherSkeleton.getArrow`: the arrow the parent made is then
/// `igniteForSeconds(100)` — 2000 fire ticks — so it burns on its way and sets
/// alight what it hits. The species' own tipped effect rides on the same arrow.
pub fn ignite_for_wither_skeleton(m: &Mob, p: &mut Projectile) {
    if m.species() == Species::WitherSkeleton
        && let Some(a) = p.arrow.as_mut()
    {
        a.ignite_for_seconds(100.0);
    }
}
/// Drowned.DrownedGoToWaterGoal.
#[derive(Clone, Debug, Default)]
pub struct DrownedGoToWater {
    wanted: [f64; 3],
}
impl Goal for DrownedGoToWater {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    /// `Drowned.DrownedGoToWaterGoal.canUse`.
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `DrownedGoToWaterGoal.canUse`: only in bright daylight, out of water.
        if !bright_outside(cx.w) || m.fluids.in_water {
            return false;
        }
        let (bx, by, bz) = (
            m.position.x.floor() as i32,
            m.position.y.floor() as i32,
            m.position.z.floor() as i32,
        );
        for _ in 0..10 {
            let p = [
                bx + m.random.next_int_bound(20).unwrap_or(0) - 10,
                by + 2 - m.random.next_int_bound(8).unwrap_or(0),
                bz + m.random.next_int_bound(20).unwrap_or(0) - 10,
            ];
            // getBlockState(pos).is(Blocks.WATER): kelp, seagrass and
            // waterlogged blocks hold water but are not the water block.
            if cx.w.block_name(p[0], p[1], p[2]) == "minecraft:water" {
                self.wanted = [
                    f64::from(p[0]) + 0.5,
                    f64::from(p[1]),
                    f64::from(p[2]) + 0.5,
                ];
                return true;
            }
        }
        false
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.nav_move_to(cx.w, self.wanted, 1.0);
    }
}

/// `MoveThroughVillageGoal`: at night, walk to a village point of interest
/// (a taken one) not visited lately, and on to the next.
#[derive(Clone, Debug)]
pub struct MoveThroughVillage {
    speed: f64,
    only_at_night: bool,
    distance: i32,
    can_deal_with_doors: fn(&Mob) -> bool,
    path: Option<Path>,
    poi: [i32; 3],
    visited: Vec<[i32; 3]>,
}
impl MoveThroughVillage {
    /// `MoveThroughVillageGoal.<init>`.
    pub fn new(
        speed: f64,
        only_at_night: bool,
        distance: i32,
        can_deal_with_doors: fn(&Mob) -> bool,
    ) -> Self {
        Self {
            speed,
            only_at_night,
            distance,
            can_deal_with_doors,
            path: None,
            poi: [0; 3],
            visited: Vec::new(),
        }
    }
}
impl Goal for MoveThroughVillage {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    /// `MoveThroughVillageGoal.canUse`.
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !can_navigate_ground(m) {
            return false;
        }
        // updateVisited: the list keeps its last 16.
        if self.visited.len() > 15 {
            self.visited.remove(0);
        }
        // `MoveThroughVillageGoal.canUse`: `onlyAtNight && level.isBrightOutside()`
        // refuses — never bright outside in a fixed-time dimension (the End).
        if self.only_at_night && cx.w.daylight && !cx.w.dimension_type.has_fixed_time {
            return false;
        }
        let w = cx.w;
        let block = |p: Vec3| [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32];
        let section = |p: [i32; 3]| [p[0] >> 4, p[1] >> 4, p[2] >> 4];
        let pos = block(m.position);
        let villages = village_sections(m, w);
        // ServerLevel.isCloseToVillage(pos, 6).
        if sections_to_village(&villages, section(pos)) > 6 {
            return false;
        }
        let taken = others_tickets(m, w);
        let visited = &self.visited;
        let land = m.land_random_pos_scored(w, 15, 7, |p| {
            if sections_to_village(&villages, section(p)) > 1 {
                return f64::NEG_INFINITY;
            }
            // The first unvisited taken point within 10, by its distance.
            occupied_pois_in_range(w, &taken, p, 10)
                .into_iter()
                .find(|q| !visited.contains(q))
                .map_or(f64::NEG_INFINITY, |q| {
                    let d = |i: usize| f64::from(q[i] - pos[i]);
                    -(d(0) * d(0) + d(1) * d(1) + d(2) * d(2))
                })
        });
        let Some(land) = land else { return false };
        let Some(target) =
            occupied_pois_in_range(w, &taken, block(Vec3::new(land[0], land[1], land[2])), 10)
                .into_iter()
                .find(|q| !self.visited.contains(q))
        else {
            return false;
        };
        self.poi = target;
        let doors = (self.can_deal_with_doors)(m);
        m.ai.nav.can_open_doors = doors;
        let mut path = m.create_path_to(w, self.poi, 0);
        m.ai.nav.can_open_doors = true;
        if path.is_none() {
            // No way there: a step of up to 10 blocks toward it instead.
            let to = [
                f64::from(self.poi[0]) + 0.5,
                f64::from(self.poi[1]),
                f64::from(self.poi[2]) + 0.5,
            ];
            let Some(step) =
                m.default_random_pos_towards(w, 10, 7, to, f64::from(std::f32::consts::FRAC_PI_2))
            else {
                return false;
            };
            m.ai.nav.can_open_doors = doors;
            path = m.create_path_to(w, block(Vec3::new(step[0], step[1], step[2])), 0);
            m.ai.nav.can_open_doors = true;
            if path.is_none() {
                return false;
            }
        }
        // A wooden door on the way: only as far as the door.
        let door = path.as_ref().and_then(|p| {
            p.nodes
                .iter()
                .find(|n| wooden_door(w, [n.x, n.y + 1, n.z]))
                .map(|n| [n.x, n.y, n.z])
        });
        if let Some(at) = door {
            path = m.create_path_to(w, at, 0);
        }
        self.path = path;
        self.path.is_some()
    }
    /// `MoveThroughVillageGoal.canContinueToUse`.
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
            && !closer_to_center(
                self.poi,
                m.position,
                f64::from(m.width()) + f64::from(self.distance),
            )
    }
    /// `MoveThroughVillageGoal.start`.
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.nav_move_to_path(cx.w, self.path.clone(), self.speed);
    }
    /// `MoveThroughVillageGoal.stop`: a point reached (or the walk ended) is
    /// visited.
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        if m.ai.nav.is_done() || closer_to_center(self.poi, m.position, f64::from(self.distance)) {
            self.visited.push(self.poi);
        }
    }
}
/// `Zombie.ZombieAttackTurtleEggGoal` (a `RemoveBlockGoal` on turtle eggs):
/// walk to a turtle egg within 24 blocks and trample it.
#[derive(Clone, Debug)]
pub struct AttackTurtleEgg {
    base: super::goals::MoveToBlock,
    since_reached: i32,
}
impl Default for AttackTurtleEgg {
    fn default() -> Self {
        Self {
            base: super::goals::MoveToBlock::new(1.0, 24, 3),
            since_reached: 0,
        }
    }
}
/// RemoveBlockGoal.isValidTarget: the block with two air blocks above, in a loaded chunk,
/// that the mob `mob` may destroy (`canEntityDestroy`, no `LivingDestroyBlockEvent` here).
fn turtle_egg_target(w: &super::MobWorld, mob: u32, p: [i32; 3]) -> bool {
    w.world.loaded(p[0], p[2])
        && w.block_name(p[0], p[1], p[2]) == "minecraft:turtle_egg"
        && w.facts.is_air(w.world.block(p[0], p[1] + 1, p[2]))
        && w.facts.is_air(w.world.block(p[0], p[1] + 2, p[2]))
        && w.can_entity_destroy(mob, p, true)
}
impl Goal for AttackTurtleEgg {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | super::goals::JUMP
    }
    fn every_tick(&self) -> bool {
        true
    }
    /// RemoveBlockGoal.canUse
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !cx.w.can_grief(m.id) {
            return false;
        }
        if self.base.cooling_down(m) {
            return false;
        }
        // Most of the level holds no turtle egg: its sections' palettes say
        // so without the walk of every cell in reach.
        let egg = |s| &*cx.w.facts.get(s).name == "minecraft:turtle_egg";
        let id = m.id;
        if self.base.may_find(m, cx.w, egg)
            && self
                .base
                .find_nearest(m, cx.w, |w, p| turtle_egg_target(w, id, p))
        {
            self.base.next_start = super::goals::reduced(20);
            return true;
        }
        // MoveToBlockGoal.nextStartTick
        self.base.next_start =
            super::goals::reduced(200 + m.random.next_int_bound(200).unwrap_or(0));
        false
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let id = m.id;
        self.base
            .can_continue(cx.w, |w, p| turtle_egg_target(w, id, p))
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.base.start(m, cx.w);
        self.since_reached = 0;
    }
    fn stop(&mut self, m: &mut Mob, _cx: &mut Cx) {
        m.fall_distance = 1.0;
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.base.tick_within(m, cx.w, 1.14);
        let at = [
            m.position.x.floor() as i32,
            m.position.y.floor() as i32,
            m.position.z.floor() as i32,
        ];
        let egg = |p: [i32; 3]| cx.w.block_name(p[0], p[1], p[2]) == "minecraft:turtle_egg";
        let eat = [
            at,
            [at[0], at[1] - 1, at[2]],
            [at[0] - 1, at[1], at[2]],
            [at[0] + 1, at[1], at[2]],
            [at[0], at[1], at[2] - 1],
            [at[0], at[1], at[2] + 1],
            [at[0], at[1] - 2, at[2]],
        ]
        .into_iter()
        .find(|p| egg(*p));
        let Some(eat) = eat.filter(|_| self.base.reached) else {
            return;
        };
        let center = [
            f64::from(eat[0]) + 0.5,
            f64::from(eat[1]) + 0.7,
            f64::from(eat[2]) + 0.5,
        ];
        if self.since_reached > 0 {
            m.velocity.y = 0.3;
            // The egg crumb particles' spread.
            for _ in 0..3 {
                m.random.next_float();
            }
            cx.events.push(MobEvent::Particles {
                kind: "item_egg",
                at: center,
                count: 3,
            });
        }
        if self.since_reached % 2 == 0 {
            m.velocity.y = -0.3;
            if self.since_reached % 6 == 0 {
                let pitch = 0.9 + m.random.next_float() * 0.2;
                let b = self.base.block;
                cx.events.push(MobEvent::Sound(
                    "entity.zombie.destroy_egg",
                    [
                        f64::from(b[0]) + 0.5,
                        f64::from(b[1]) + 0.5,
                        f64::from(b[2]) + 0.5,
                    ],
                    0.5,
                    pitch,
                ));
            }
        }
        if self.since_reached > 60 {
            cx.events.push(MobEvent::BreakBlock {
                pos: eat,
                drop: false,
                by: Some(m.id),
                breaker: None,
            });
            // The egg's particles and sound follow only a destruction.
            let effects = cx.events.len();
            // `sendParticles(POOF, ..., 1, xa, ya, za, 0.15)`, twenty times.
            for _ in 0..20 {
                let spread = [
                    m.random.next_gaussian() * 0.02,
                    m.random.next_gaussian() * 0.02,
                    m.random.next_gaussian() * 0.02,
                ];
                cx.events.push(MobEvent::LevelParticles {
                    kind: "poof",
                    at: [center[0], f64::from(eat[1]), center[2]],
                    spread,
                    speed: 0.15,
                    count: 1,
                });
            }
            // `playBreakSound`: volume 0.7, pitch 0.9 + the level random's
            // float * 0.2.
            let pitch = 0.9 + cx.level.random().next_float() * 0.2;
            cx.events.push(MobEvent::Sound(
                "entity.turtle.egg_break",
                [
                    f64::from(eat[0]) + 0.5,
                    f64::from(eat[1]) + 0.5,
                    f64::from(eat[2]) + 0.5,
                ],
                0.7,
                pitch,
            ));
            super::after_break(cx.events, cx.w.asks_living_destroy_block, m.id, effects);
        }
        self.since_reached += 1;
    }
}

#[cfg(test)]
mod conversion_tests;

#[cfg(test)]
mod trident_tests;

#[cfg(test)]
mod creative_target_tests;

#[cfg(test)]
mod go_to_water_tests;

#[cfg(test)]
mod move_through_village_tests;

#[cfg(test)]
mod turtle_egg_tests;

#[cfg(test)]
mod wither_arrow_tests;

#[cfg(test)]
mod trident_continue_tests;

#[cfg(test)]
mod turtle_egg_target_tests;

#[cfg(test)]
mod baby_turtle_target_tests;

#[cfg(test)]
mod drowned_target_tests;

#[cfg(test)]
mod frostbite_goal_tests {
    use super::*;
    use std::sync::Arc;

    fn mob_of(species: Species) -> Mob {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = species;
        Mob::new(1, Arc::new(kind), horizon_core::geometry::Vec3::ZERO, 0.0)
    }

    /// `Zombie.setCanBreakDoors` adds `BreakDoorGoal` to any kind that rolls
    /// `canBreakDoors`, the frostbite with the rest.
    #[test]
    fn a_frostbite_registers_the_door_goal_like_a_zombie() {
        for s in [
            Species::Zombie,
            Species::Husk,
            Species::Drowned,
            Species::Frostbite,
        ] {
            assert!(mob_of(s).ai.goals.has("BreakDoor"), "{s:?}");
        }
        assert!(!mob_of(Species::Creeper).ai.goals.has("BreakDoor"));
    }

    /// `Zombie`'s trackers and the shiver they cause: the targets of both
    /// conversions, and a shake on each flag for the kinds that convert.
    #[test]
    fn every_converting_zombie_kind_shivers_in_water_and_in_powder_snow() {
        for (species, water, snow) in [
            (
                Species::Zombie,
                Some("minecraft:drowned"),
                Some("minecraft:frostbite"),
            ),
            (
                Species::Husk,
                Some("minecraft:zombie"),
                Some("minecraft:zombie"),
            ),
            (Species::Drowned, None, Some("minecraft:zombie")),
            (Species::Frostbite, Some("minecraft:zombie"), None),
            (Species::ZombieVillager, None, None),
            (Species::ZombifiedPiglin, None, None),
            (Species::Creeper, None, None),
        ] {
            assert_eq!(conversion(species, false), water, "{species:?} under water");
            assert_eq!(
                conversion(species, true),
                snow,
                "{species:?} in powder snow"
            );
        }
        for (s, under_water, in_snow) in [
            (Species::Zombie, true, true),
            (Species::Husk, true, true),
            (Species::Drowned, false, true),
            (Species::Frostbite, true, false),
        ] {
            let mut m = mob_of(s);
            assert!(!shivering(&m), "{s:?} at rest");
            m.extra.counter2 = 200;
            assert_eq!(shivering(&m), under_water, "{s:?} under water");
            m.extra.counter2 = 0;
            m.extra.frostbite_conversion = 200;
            assert_eq!(shivering(&m), in_snow, "{s:?} in powder snow");
        }
        let mut piglin = mob_of(Species::ZombifiedPiglin);
        piglin.extra.counter2 = 20;
        piglin.extra.frostbite_conversion = 20;
        assert!(!shivering(&piglin));
    }
}
