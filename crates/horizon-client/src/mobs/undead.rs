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
            // melee second, no spear, no door breaking, no MoveThroughVillage.
            let g = &mut m.ai.goals;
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
/// `Zombie.freezingTracker` (`ConversionTracker.tick`): 140 ticks in powder
/// snow start a conversion that takes 300 more. `Zombie` becomes a Frostbite;
/// the husk and drowned, which override `convertsToWhenFreezing`, become plain
/// zombies. Leaving the snow or wearing leather armour stops it.
fn zombie_freezing(m: &mut Mob, cx: &mut Cx) {
    let target = match m.species() {
        Species::Zombie => "minecraft:frostbite",
        Species::Husk | Species::Drowned => "minecraft:zombie",
        _ => return,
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
    if matches!(
        m.species(),
        Species::Zombie | Species::Husk | Species::Frostbite
    ) && m.alive()
    {
        if m.extra.counter2 > 0 && !m.fluids.eye_in_water {
            // ConversionTracker.tick: leaving the water ends a started
            // conversion too.
            m.extra.counter = -1;
            m.extra.counter2 = 0;
        } else if m.extra.counter2 > 0 {
            m.extra.counter2 -= 1;
            if m.extra.counter2 == 0 {
                let (kind, sound, one_draw) = match m.species() {
                    Species::Husk => ("minecraft:zombie", "entity.husk.converted_to_zombie", false),
                    // Frostbite.convertsToWhenDrowning: a Zombie, level event 1057.
                    Species::Frostbite => (
                        "minecraft:zombie",
                        "entity.frostbite.converted_to_zombie",
                        true,
                    ),
                    _ => (
                        "minecraft:drowned",
                        "entity.zombie.converted_to_drowned",
                        false,
                    ),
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
mod use_overflow_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_test_world};
    use horizon_core::geometry::Vec3;
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn bow_use_counter_saturates_when_target_hidden() {
        assert!(
            with_test_world(&[], |w, types| {
                let kind = Arc::new(types.types["minecraft:skeleton"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 80.0, 0.5), 0.0);
                m.extra.using_item = i32::MAX;
                let mut world = w.clone();
                world.player = Some(test_player(Vec3::new(2.5, 80.0, 0.5)));
                m.ai.target = Some(Who::Player);
                m.ai.seen_cache.push((Who::Player, false));
                let mut goal = BowAttack::new(1.0, 20, 15.0);
                let mut fixture = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                goal.tick(
                    &mut m,
                    &mut Cx {
                        w: &world,
                        level: &mut fixture.level(),
                        events: &mut events,
                    },
                );
                assert_eq!(m.extra.using_item, i32::MAX);
            }),
            "prepared mob resources required"
        );
    }
}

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
mod conversion_tests {
    use super::*;
    use crate::{items::ItemStack, mobs::world::with_test_world};
    use std::sync::Arc;

    /// The mob the game makes of a conversion event (`Game::convert_to` or,
    /// for a plain spawn, `spawn_mob` plus `apply_setup` without the spawn
    /// finalization's random gear).
    fn resolve(event: &MobEvent, types: &crate::mobs::MobTypes) -> Option<Mob> {
        let new = |kind: &str, at: Vec3, yaw: f32| {
            Mob::new(2, Arc::new(types.types[kind].clone()), at, yaw)
        };
        match event {
            MobEvent::Convert {
                from, kind, params, ..
            } => {
                let mut m = new(kind, from.position, from.yaw);
                crate::mobs::conversion::single(from, &mut m, *params);
                Some(m)
            }
            MobEvent::SpawnKind { kind, at, setup } => {
                let mut m = new(kind, Vec3::new(at[0], at[1], at[2]), setup.yaw);
                m.persistent = setup.persistent;
                if setup.baby {
                    m.extra.age = -24000;
                }
                Some(m)
            }
            _ => None,
        }
    }

    /// `Zombie.drowningTracker` / `Husk`: the last tick of the conversion
    /// under water turns the mob into `into`; what comes out (None only
    /// without the extracted vanilla data).
    fn drown(kind: &str, dress: impl FnOnce(&mut Mob)) -> Option<Mob> {
        let mut out = None;
        with_test_world(&[], |w, types| {
            let mut m = Mob::new(
                1,
                Arc::new(types.types[kind].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                30.0,
            );
            dress(&mut m);
            m.fluids.eye_in_water = true;
            m.extra.counter2 = 1;
            let mut test_level = crate::health::TestLevel::new(0);
            let level = &mut test_level.level();
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level,
                events: &mut events,
            };
            custom_server_ai_step(&mut m, &mut cx);
            assert!(m.removed, "the {kind} is discarded");
            let new = events.iter().find_map(|e| resolve(e, types));
            out = Some(new.expect("the conversion makes a new mob"));
        });
        out
    }

    #[test]
    #[ignore = "daily"]
    fn a_drowning_zombie_keeps_its_gear_and_name_tag() {
        let Some(d) = drown("minecraft:zombie", |m| {
            m.custom_name = Some("Bob".into());
            m.name_visible = true;
            m.persistent = true;
            m.extra.set_slot_stack(
                horizon_items::equipment::HEAD,
                Some(ItemStack::new("minecraft:iron_helmet", 1)),
            );
            m.extra
                .set_main_hand_stack(Some(ItemStack::new("minecraft:iron_sword", 1)));
            m.extra.drop_chances = Some(Box::new([2.0; 8]));
            m.extra.pick_up_loot = true;
            m.add_effect("minecraft:speed", 600, 1);
        }) else {
            return;
        };
        assert_eq!(d.species(), Species::Drowned);
        assert_eq!(d.custom_name.as_deref(), Some("Bob"));
        assert!(d.name_visible && d.persistent);
        assert_eq!(d.extra.head_id(), Some("minecraft:iron_helmet"));
        assert_eq!(
            d.extra.slot_id(horizon_items::equipment::HEAD),
            Some("minecraft:iron_helmet")
        );
        assert_eq!(
            d.extra.main_hand_stack().map(|s| &*s.item),
            Some("minecraft:iron_sword")
        );
        assert_eq!(d.extra.drop_chances.as_deref(), Some(&[2.0; 8]));
        assert!(d.extra.pick_up_loot);
        assert!(d.has_effect("minecraft:speed"));
        assert_eq!(d.position, Vec3::new(0.5, 64.0, 0.5));
    }

    #[test]
    #[ignore = "daily"]
    fn a_husk_turns_into_a_zombie_with_its_flags() {
        let Some(z) = drown("minecraft:husk", |m| {
            m.custom_name = Some("Dusty".into());
            m.no_ai = false;
            m.silent = true;
            m.extra.age = i32::MIN / 2;
            m.extra.set_slot_stack(
                horizon_items::equipment::FEET,
                Some(ItemStack::new("minecraft:golden_boots", 1)),
            );
            m.extra.left_handed = true;
        }) else {
            return;
        };
        assert_eq!(z.species(), Species::Zombie);
        assert_eq!(z.custom_name.as_deref(), Some("Dusty"));
        assert!(z.silent && z.is_baby() && z.extra.left_handed);
        assert_eq!(
            z.extra.slot_id(horizon_items::equipment::FEET),
            Some("minecraft:golden_boots")
        );
    }
}

#[cfg(test)]
mod trident_tests {
    use super::ranged_attack_uncertainty;

    /// `RangedAttackMob.rangedAttackUncertainty` is 14 minus four per
    /// difficulty step, so a drowned's trident spread shrinks from 14 on
    /// peaceful to 2 on hard. Horizon used to hard-code the normal value.
    #[test]
    fn the_trident_spread_follows_the_difficulty() {
        assert_eq!(ranged_attack_uncertainty(0), 14.0, "peaceful");
        assert_eq!(ranged_attack_uncertainty(1), 10.0, "easy");
        assert_eq!(ranged_attack_uncertainty(2), 6.0, "normal");
        assert_eq!(ranged_attack_uncertainty(3), 2.0, "hard");
    }
}

#[cfg(test)]
mod creative_target_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_test_world};
    use std::sync::Arc;

    /// #6790: an angry zombified piglin lets go of a player in creative mode
    /// (`TargetGoal.canContinueToUse` / `TargetingConditions` skip invulnerable
    /// players).
    #[test]
    #[ignore = "daily"]
    fn an_angry_zombified_piglin_drops_a_creative_player() {
        assert!(
            with_test_world(&[], |w, types| {
                let mut w = w.clone();
                let mut player = test_player(Vec3::new(3.5, 64.0, 0.5));
                player.creative = true;
                w.player = Some(player);
                let kind = Arc::new(types.types["minecraft:zombified_piglin"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                m.ai.target = Some(Who::Player);
                m.extra.anger = 300;
                let mut test_level = crate::health::TestLevel::new(0);
                let level = &mut test_level.level();
                for _ in 0..40 {
                    let mut events = Vec::new();
                    m.tick(&w, level, &mut events);
                }
                assert_eq!(m.ai.target, None, "anger {}", m.extra.anger);
            }),
            "vanilla data is missing"
        );
    }
}

#[cfg(test)]
mod go_to_water_tests {
    use super::*;
    use crate::mobs::world::with_built_test_world;
    use std::sync::Arc;

    /// `DrownedGoToWaterGoal.getWaterPos` takes only `Blocks.WATER` blocks:
    /// an area of kelp (which holds water too) gives it nowhere to go.
    #[test]
    #[ignore = "daily"]
    fn a_drowned_goes_to_water_blocks_not_kelp() {
        for (block, expect) in [("minecraft:kelp", false), ("minecraft:water", true)] {
            let build =
                |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
                    for cx in -2..2 {
                        for cz in -2..2 {
                            world
                                .chunks
                                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                        }
                    }
                    let state = registry.default_state(block).unwrap();
                    for x in -12..12 {
                        for z in -12..12 {
                            for y in 58..=66 {
                                world.set(x, y, z, state).unwrap();
                            }
                        }
                    }
                    let stone = registry.default_state("minecraft:stone").unwrap();
                    world.set(0, 63, 0, stone).unwrap();
                };
            let ran = with_built_test_world(&[], build, |w, types| {
                let mut kind = types.types["minecraft:drowned"].clone();
                kind.species = Species::Drowned;
                let mut m = Mob::new(1, Arc::new(kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
                assert!(w.fluid(3, 64, 3) == crate::blocks::Fluid::Water, "{block}");
                let mut goal = DrownedGoToWater::default();
                let mut events = Vec::new();
                let mut test_level = crate::health::TestLevel::new(0);
                let level = &mut test_level.level();
                let mut cx = Cx {
                    w,
                    level,
                    events: &mut events,
                };
                assert_eq!(goal.can_use(&mut m, &mut cx), expect, "{block}");
            });
            assert!(ran, "vanilla data is missing");
        }
    }
}

#[cfg(test)]
mod move_through_village_tests {
    use super::*;
    use crate::mobs::Seen;
    use crate::mobs::sensor_scan_tests::kind;
    use crate::mobs::world::with_built_test_world;
    use horizon_core::random::RandomSource;
    use std::sync::Arc;

    /// A village bell at (5, 1, 5), and its villager meeting there.
    fn village(world: &mut crate::world::World, registry: &horizon_world::registry::BlockRegistry) {
        for cx in -1..=1 {
            for cz in -1..=1 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        let bell = registry.default_state("minecraft:bell").unwrap();
        world.set(5, 1, 5, bell).unwrap();
    }

    fn villager_of_the_bell() -> Seen {
        let mut kind = (*kind()).clone();
        kind.species = Species::Villager;
        let mut seen = Mob::new(2, Arc::new(kind), Vec3::new(5.5, 1.0, 5.5), 0.0)
            .seen(None, &crate::items::Items::empty());
        seen.meeting = Some([5, 1, 5]);
        seen
    }

    /// `MoveThroughVillageGoal.canUse` refuses at night-only while
    /// `Level.isBrightOutside`: by overworld day it refuses at once and
    /// draws nothing, but in a fixed-time dimension it is never bright
    /// outside, so the goal goes on to its village search — drawing its
    /// random positions — even under a bright sky.
    #[test]
    #[ignore = "daily"]
    fn a_night_only_village_walk_is_not_refused_by_an_end_day() {
        let mut outcomes = Vec::new();
        if !with_built_test_world(&[villager_of_the_bell()], village, |w, types| {
            for end in [false, true] {
                let mut world = w.clone();
                if end {
                    world.dimension_type =
                        horizon_world::dimension_type::DimensionFacts::vanilla("minecraft:the_end")
                            .unwrap();
                }
                let kind = Arc::new(types.types["minecraft:zombie"].clone());
                let mut zombie = Mob::new(1, kind, Vec3::new(0.5, 1.0, 0.5), 0.0);
                let mut expected = zombie.random.clone();
                let mut goal = MoveThroughVillage::new(1.0, true, 4, |m| m.extra.can_break_doors);
                let mut level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &world,
                    level: &mut level.level(),
                    events: &mut events,
                };
                let used = goal.can_use(&mut zombie, &mut cx);
                outcomes.push((used, zombie.random.next_long() != expected.next_long()));
            }
        }) {
            return;
        }
        assert_eq!(
            outcomes[0],
            (false, false),
            "overworld day refuses before any draw"
        );
        assert!(
            outcomes[1].1,
            "the End goes on to the village search and draws: {outcomes:?}"
        );
    }
}

#[cfg(test)]
mod turtle_egg_tests {
    use super::*;
    use crate::mobs::world::with_built_test_world;
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn an_alerted_target_expires_without_a_player() {
        let floor = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in 0..16 {
                for z in 0..16 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
        };
        let ran = with_built_test_world(&[], floor, |w, types| {
            let mut w = w.clone();
            w.daylight = false;
            let kind = Arc::new(types.types["minecraft:zombified_piglin"].clone());
            let mut mob = Mob::new(2, kind, Vec3::new(8.5, 64.0, 5.5), 0.0);
            mob.on_ground = true;
            let mut test_level = crate::health::TestLevel::new(0);
            let level = &mut test_level.level();
            let mut events = Vec::new();
            // A group alert, with no target goal owning the target yet.
            w.player = Some(crate::mobs::world::test_player(Vec3::new(13.5, 64.0, 2.5)));
            mob.set_target(Some(Who::Player));
            w.game_time += 1;
            mob.tick(&w, level, &mut events);
            assert!(mob.extra.anger > 0);
            // Disconnect before the nearest-player goal ever acquires the attacker.
            w.player = None;
            w.game_time += 1;
            mob.tick(&w, level, &mut events);
            assert_eq!(mob.ai.target, None);
            assert!(mob.extra.anger > 0);
            // The area stops ticking until after the anger deadline.
            w.game_time += 800;
            mob.tick(&w, level, &mut events);
            assert_eq!(mob.extra.angry_at, None);
            assert_eq!(mob.extra.anger, 0);
        });
        assert!(ran, "vanilla data is missing");
    }

    /// The pitch of the `entity.turtle.egg_break` sound the goal plays on the
    /// tick it breaks the egg, and the level random's next draw afterwards,
    /// with the level random seeded `level_seed`. `None` without the extracted
    /// data.
    fn break_tick(level_seed: i64) -> Option<(f32, f32)> {
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
            let egg = registry.default_state("minecraft:turtle_egg").unwrap();
            world.set(0, 63, 0, egg).unwrap();
        };
        let mut out = None;
        let ran = with_built_test_world(&[], build, |w, types| {
            let kind = Arc::new(types.types["minecraft:zombie"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            let mut goal = AttackTurtleEgg::default();
            goal.base.block = [0, 63, 0];
            goal.base.reached = true;
            // Past `RemoveBlockGoal`'s sixty ticks: the egg goes this tick.
            goal.since_reached = 61;
            let mut lr = crate::health::TestLevel::new(level_seed);
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut lr.level(),
                events: &mut events,
            };
            goal.tick(&mut m, &mut cx);
            out = events
                .iter()
                .find_map(|e| match e {
                    MobEvent::Sound("entity.turtle.egg_break", _, volume, pitch) => {
                        assert_eq!(*volume, 0.7);
                        Some(*pitch)
                    }
                    _ => None,
                })
                .map(|pitch| (pitch, lr.random().next_float()));
        });
        ran.then_some(out).flatten()
    }

    /// `Zombie.ZombieAttackTurtleEggGoal.playBreakSound`:
    /// `0.9F + level.getRandom().nextFloat() * 0.2F`. One draw of the level's
    /// random, not the mob's, so the pitch varies with the level seed over
    /// 0.9-1.1 rather than a fixed 1.0.
    #[test]
    #[ignore = "daily"]
    fn the_egg_break_pitch_draws_from_the_level_random() {
        // java.util.Random(seed)'s first nextFloat, from an independent
        // implementation: 0.7306990027427673 for 7, 0.0978928804397583 for
        // 4096, so the pitches are 0.9 + f * 0.2 in f32.
        let Some((pitch, next)) = break_tick(7) else {
            return;
        };
        assert_eq!(pitch, 1.046_139_7);
        // Exactly one draw: the seed's second float is what comes next.
        assert_eq!(next, 0.638_537_65);
        assert_eq!(break_tick(4096), Some((0.919_578_55, 0.875_477_85)));
    }
}

#[cfg(test)]
mod wither_arrow_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_test_world};
    use std::sync::Arc;

    fn mob(species: Species) -> Mob {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = species;
        Mob::new(1, Arc::new(kind), Vec3::ZERO, 0.0)
    }
    fn arrow() -> Projectile {
        Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            Vec3::ZERO,
            None,
        )
    }

    /// `WitherSkeleton.getArrow`: `super.getArrow(...)` then
    /// `igniteForSeconds(100)` on the arrow it returns — 2000 fire ticks —
    /// where a plain skeleton's arrow is not burning at all.
    #[test]
    fn only_a_wither_skeletons_arrow_comes_out_burning() {
        for (species, fire_ticks) in [(Species::WitherSkeleton, 2000), (Species::Skeleton, 0)] {
            let m = mob(species);
            let mut p = arrow();
            ignite_for_wither_skeleton(&m, &mut p);
            let a = p.arrow.as_ref().expect("an arrow");
            assert_eq!(a.fire_ticks, fire_ticks, "{species:?}");
            assert_eq!(a.on_fire(), fire_ticks > 0, "{species:?}");
        }
        // `igniteForTicks` keeps the longer burn: a Flame arrow already alight
        // for 4000 ticks is not shortened to the wither skeleton's 2000.
        let m = mob(Species::WitherSkeleton);
        let mut p = arrow();
        if let Some(a) = p.arrow.as_mut() {
            a.ignite_for_seconds(200.0);
        }
        ignite_for_wither_skeleton(&m, &mut p);
        assert_eq!(p.arrow.as_ref().unwrap().fire_ticks, 4000);
    }

    /// The same rule through the shooting path: `perform_ranged_attack` hands
    /// the arrow to `ignite_for_wither_skeleton` before it flies.
    #[test]
    #[ignore = "daily"]
    fn a_wither_skeletons_shot_leaves_with_the_ignite() {
        let ran = with_test_world(&[], |w, types| {
            let mut w = w.clone();
            // A player four blocks away: the aim needs a visible target.
            w.player = Some(test_player(Vec3::new(0.5, 64.0, 4.5)));
            for (name, fire_ticks) in [
                ("minecraft:wither_skeleton", 2000),
                ("minecraft:skeleton", 0),
            ] {
                let kind = Arc::new(types.types[name].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                let mut events = Vec::new();
                let mut test_level = crate::health::TestLevel::new(0);
                let level = &mut test_level.level();
                let mut cx = Cx {
                    w: &w,
                    level,
                    events: &mut events,
                };
                perform_ranged_attack(&mut m, Who::Player, &mut cx, 1.0);
                let arrow = events
                    .iter()
                    .find_map(|e| match e {
                        MobEvent::Projectile(p) | MobEvent::BowShot { arrow: p, .. } => {
                            p.arrow.as_ref()
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("{name} shot nothing"));
                assert_eq!(arrow.fire_ticks, fire_ticks, "{name}");
            }
        });
        assert!(ran, "vanilla data is missing");
    }

    /// #9808: a zombified piglin angry at another mob (a skeleton's arrow
    /// hit it) is not angry at the player (`NeutralMob.isAngryAt`).
    #[test]
    #[ignore = "daily"]
    fn a_piglin_angry_at_a_mob_does_not_target_the_player() {
        assert!(
            with_test_world(&[], |w, types| {
                let mut w = w.clone();
                w.player = Some(test_player(Vec3::new(3.5, 64.0, 0.5)));
                let kind = Arc::new(types.types["minecraft:zombified_piglin"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                m.extra.anger = 300;
                m.extra.angry_at = Some(Who::Mob(99));
                let mut test_level = crate::health::TestLevel::new(0);
                let level = &mut test_level.level();
                for _ in 0..40 {
                    let mut events = Vec::new();
                    m.tick(&w, level, &mut events);
                    assert_ne!(m.ai.target, Some(Who::Player));
                }
                // Fresh piglin, angry at the player: it does take the player.
                let kind = Arc::new(types.types["minecraft:zombified_piglin"].clone());
                let mut m = Mob::new(2, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                m.extra.anger = 300;
                m.extra.angry_at = Some(Who::Player);
                let mut hit = false;
                for _ in 0..60 {
                    let mut events = Vec::new();
                    m.tick(&w, level, &mut events);
                    hit |= m.ai.target == Some(Who::Player);
                }
                assert!(hit, "angry at the player targets the player");
            }),
            "vanilla data is missing"
        );
    }
}

#[cfg(test)]
mod trident_continue_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_test_world};
    use std::sync::Arc;

    /// `DrownedTridentAttackGoal` overrides `canUse` with the trident test and
    /// inherits `RangedAttackGoal.canContinueToUse`, which calls `canUse()`
    /// again. Losing the trident mid-attack must therefore stop the goal;
    /// Horizon's continue asked only the base ranged goal.
    #[test]
    #[ignore = "daily"]
    fn a_drowned_that_loses_its_trident_stops_the_trident_attack() {
        let mut outcomes = None;
        let ran = with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:drowned"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.extra.set_main_hand(Some("minecraft:trident".into()));
            m.ai.target = Some(Who::Player);
            let mut world = w.clone();
            world.player = Some(test_player(Vec3::new(3.5, 64.0, 0.5)));
            m.ai.goals.add(
                2,
                DrownedTridentAttack(crate::mobs::witch::RangedAttack::new(
                    1.0,
                    40,
                    40,
                    10.0,
                    drowned_throw,
                )),
            );
            let mut fixture = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut fixture.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut m.ai.goals);
            goals.tick(&mut m, &mut cx);
            let started = goals.is_running("DrownedTridentAttackGoal");
            // No path left to follow: only the trident used to keep it going.
            m.nav_stop();
            m.extra.set_main_hand(None);
            goals.tick(&mut m, &mut cx);
            outcomes = Some((started, goals.is_running("DrownedTridentAttackGoal")));
            m.ai.goals = goals;
        });
        if !ran {
            return;
        }
        assert_eq!(
            outcomes,
            Some((true, false)),
            "a trident attack starts for a drowned holding one and stops when it is gone"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn drowned_and_husk_conversion_starts_at_301_ticks_and_converts_on_tick_301() {
        let ran = with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:zombie"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.fluids.eye_in_water = true;
            m.extra.counter = 599;

            let mut lr = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut lr.level(),
                events: &mut events,
            };

            // Tick 600 of being in water starts conversion with counter2 = 301.
            custom_server_ai_step(&mut m, &mut cx);
            assert_eq!(m.extra.counter, 600);
            assert_eq!(m.extra.counter2, 301);

            // Conversion ticks down across 300 ticks without firing.
            for i in (2..=301).rev() {
                assert_eq!(m.extra.counter2, i);
                cx.events.clear();
                custom_server_ai_step(&mut m, &mut cx);
                assert!(cx.events.is_empty(), "tick {i} should not convert yet");
            }
            assert_eq!(m.extra.counter2, 1);

            // On the 301st tick of conversion, counter2 reaches 0 and converts.
            cx.events.clear();
            custom_server_ai_step(&mut m, &mut cx);
            assert_eq!(m.extra.counter2, 0);
            assert!(
                cx.events
                    .iter()
                    .any(|e| matches!(e, MobEvent::Convert { .. })),
                "conversion should trigger on tick 301"
            );
        });
        assert!(ran, "vanilla data is missing");
    }
}

#[cfg(test)]
mod turtle_egg_target_tests {
    use super::*;
    use std::sync::Arc;

    /// Refuses mob 1 the block at (2, 64, 0).
    struct Keep;
    impl crate::mobs::MobHooks for Keep {
        fn enderman_anger_suppressed(&self, _: u32, _: &crate::mobs::PlayerView) -> bool {
            false
        }
        fn can_grief(&self, _: u32, rule: bool) -> bool {
            rule
        }
        fn grief_hooked(&self) -> bool {
            false
        }
        fn living_visibility(&self, _: &crate::mobs::PlayerView, _: u32, v: f64) -> f64 {
            v
        }
        fn can_entity_destroy(&self, mob: u32, pos: [i32; 3], vanilla: bool) -> bool {
            vanilla && !(mob == 1 && pos == [2, 64, 0])
        }
    }

    /// `RemoveBlockGoal.isValidTarget` asks the egg's `canEntityDestroy` for
    /// the zombie: refused, the egg at (2, 64, 0) is no target; the one at
    /// (4, 64, 0), and the same egg for another zombie, still are.
    #[test]
    #[ignore = "daily"]
    fn a_refused_turtle_egg_is_no_target() {
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
            let egg = registry.default_state("minecraft:turtle_egg").unwrap();
            world.set(2, 64, 0, egg).unwrap();
            world.set(4, 64, 0, egg).unwrap();
        };
        assert!(crate::mobs::world::with_built_test_world(
            &[],
            build,
            |world, _| {
                let mut world = world.clone();
                assert!(turtle_egg_target(&world, 1, [2, 64, 0]));
                world.mob_hooks = Some(&Keep);
                assert!(!turtle_egg_target(&world, 1, [2, 64, 0]));
                assert!(turtle_egg_target(&world, 2, [2, 64, 0]));
                assert!(turtle_egg_target(&world, 1, [4, 64, 0]));
            }
        ));
    }
}

#[cfg(test)]
mod baby_turtle_target_tests {
    use super::*;
    use crate::mobs::goals::Cx;
    use crate::mobs::world::with_test_world;
    use std::sync::Arc;

    /// Whether a freshly registered `species` takes a baby turtle three blocks
    /// away as its target within 200 target-selector ticks, the turtle in or out
    /// of water. `None` without the extracted mob data.
    fn hunts(species: &str, in_water: bool) -> Option<bool> {
        let mut kinds = None;
        if !with_test_world(&[], |_, types| {
            kinds = Some((
                Arc::new(types.types[species].clone()),
                Arc::new(types.types["minecraft:turtle"].clone()),
            ));
        }) {
            return None;
        }
        let (kind, turtle) = kinds?;
        let mut turtle = Mob::new(2, turtle, Vec3::new(3.5, 64.0, 0.5), 0.0);
        turtle.extra.age = -24000;
        turtle.fluids.in_water = in_water;
        let seen = [turtle.seen(None, &crate::items::Items::empty())];
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        register(&mut m);
        let mut out = None;
        with_test_world(&seen, |w, _| {
            let mut targets = std::mem::take(&mut m.ai.targets);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut level.level(),
                events: &mut events,
            };
            // `NearestAttackableTargetGoal`'s random interval of 10: tick until
            // the goal has had many turns.
            for _ in 0..200 {
                targets.tick(&mut m, &mut cx);
                if m.ai.target == Some(Who::Mob(2)) {
                    break;
                }
            }
            out = Some(m.ai.target == Some(Who::Mob(2)));
        });
        out
    }

    /// `Zombie.addBehaviourGoals`, `Drowned.addBehaviourGoals` and
    /// `AbstractSkeleton.registerGoals` target turtles through
    /// `Turtle.BABY_ON_LAND_SELECTOR` (`isBaby() && !isInWater()`): a hatchling
    /// on the beach is hunted, one that reached the water is not.
    #[test]
    #[ignore = "daily"]
    fn undead_hunt_baby_turtles_on_land_only() {
        for species in [
            "minecraft:zombie",
            "minecraft:drowned",
            "minecraft:skeleton",
        ] {
            let (Some(land), Some(water)) = (hunts(species, false), hunts(species, true)) else {
                eprintln!("skipped: no extracted mob data");
                return;
            };
            assert!(land, "{species} hunts a baby turtle on land");
            assert!(!water, "{species} leaves a swimming baby turtle alone");
        }
    }
}

#[cfg(test)]
mod drowned_target_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_built_test_world, with_test_world};
    use std::sync::Arc;

    /// `Drowned.okTarget` / `wantsToSwim`: the target's `isInWater` is its
    /// box touching water, so a player standing on the shore block whose
    /// box reaches the neighbouring water block counts as in water even in
    /// daylight; one clear of it does not.
    #[test]
    #[ignore = "daily"]
    fn a_drowned_targets_a_player_whose_box_touches_water() {
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            for cx in -2..2 {
                for cz in -2..2 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            let water = registry.default_state("minecraft:water").unwrap();
            for x in 1..4 {
                for z in -2..2 {
                    for y in 58..=66 {
                        world.set(x, y, z, water).unwrap();
                    }
                }
            }
        };
        let ran = with_built_test_world(&[], build, |w, types| {
            let kind = Arc::new(types.types["minecraft:drowned"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(-3.5, 64.0, 0.5), 0.0);
            let mut w = w.clone();
            w.daylight = true;
            // Feet block x=0 is dry; the box reaches x=1.2, into the water.
            w.player = Some(test_player(Vec3::new(0.9, 64.0, 0.5)));
            assert!(drowned_can_attack(&m, &w), "the shore player is in water");
            m.ai.target = Some(Who::Player);
            assert!(drowned_wants_to_swim(&m, &w), "and the drowned swims");
            // Clear of the water: bright daylight refuses it.
            w.player = Some(test_player(Vec3::new(-2.5, 64.0, 0.5)));
            assert!(!drowned_can_attack(&m, &w), "the dry player is refused");
            assert!(!drowned_wants_to_swim(&m, &w));
        });
        assert!(ran, "vanilla data is missing");
    }

    /// `Level.isBrightOutside` in a fixed-time dimension (the End): never
    /// bright, so a drowned may attack a dry player in what the overworld
    /// clock calls daylight.
    #[test]
    #[ignore = "daily"]
    fn a_drowned_is_not_refused_by_daylight_in_a_fixed_time_dimension() {
        let ran = with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:drowned"].clone());
            let m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            let mut w = w.clone();
            w.daylight = true;
            w.player = Some(test_player(Vec3::new(2.5, 64.0, 0.5)));
            assert!(
                !drowned_can_attack(&m, &w),
                "bright overworld daylight, dry player"
            );
            w.dimension_type = horizon_world::dimension_type::DimensionFacts::of_builtin_level(
                horizon_core::LevelKey::END,
            );
            assert!(
                drowned_can_attack(&m, &w),
                "the End's daylight is never bright outside"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// The gates on the target's water test (`isInWater`): the fluid
    /// interaction box deflated by 0.001 (a penetration of 0.000005 or
    /// 0.0005 into the neighbouring water block does not count, one of
    /// 0.002 does, and a box clear of the block does not) and each
    /// fluid's top reaching the deflated box bottom (the
    /// `water[level=7]` layer beside a player whose box bottom is at
    /// 64.5 tops out below it: no touch). Source water fills y 58..=63 at
    /// x >= 1, the shallow layer sits at y 64.
    #[test]
    #[ignore = "daily"]
    fn the_drowned_water_test_uses_the_fluid_interaction_box() {
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            for cx in -2..2 {
                for cz in -2..2 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            let source = registry.default_state("minecraft:water").unwrap();
            let shallow = registry
                .resolve(&horizon_world::chunk::BlockState {
                    name: "minecraft:water".into(),
                    properties: [("level".into(), "7".into())].into_iter().collect(),
                })
                .unwrap();
            for x in 1..4 {
                for z in -2..2 {
                    for y in 58..=63 {
                        world.set(x, y, z, source).unwrap();
                    }
                    world.set(x, 64, z, shallow).unwrap();
                }
            }
        };
        let ran = with_built_test_world(&[], build, |w, types| {
            let kind = Arc::new(types.types["minecraft:drowned"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(-3.5, 64.0, 0.5), 0.0);
            let mut w = w.clone();
            w.daylight = true;
            let (fluid, h) = w.fluid_height(1, 64, 0);
            assert_eq!(fluid, crate::blocks::Fluid::Water);
            assert!(h < 0.5, "the shallow layer tops out at {h}");
            let mut shore = |p: Vec3| {
                w.player = Some(test_player(p));
                drowned_can_attack(&m, &w)
            };
            // Box clear of the water block (max x 0.99): no touch.
            assert!(
                !shore(Vec3::new(0.69, 64.0, 0.5)),
                "clear of the water block"
            );
            // Box reaches at most 0.001 into the water block: the
            // 0.001-deflated interaction box stays clear of it.
            assert!(
                !shore(Vec3::new(0.700005, 64.0, 0.5)),
                "0.000005 penetration"
            );
            assert!(!shore(Vec3::new(0.7005, 64.0, 0.5)), "0.0005 penetration");
            assert!(shore(Vec3::new(0.702, 64.0, 0.5)), "0.002 penetration");
            // Box bottom at 64.5: the shallow top (64 + h) never reaches the
            // box bottom, however far the box penetrates.
            w.player = Some(test_player(Vec3::new(0.9, 64.5, 0.5)));
            m.ai.target = Some(Who::Player);
            assert!(
                !drowned_wants_to_swim(&m, &w),
                "a fluid top below the box bottom"
            );
            assert!(!drowned_can_attack(&m, &w), "and okTarget agrees");
        });
        assert!(ran, "vanilla data is missing");
    }
}
