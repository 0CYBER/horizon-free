//! Witches (potion drinking and splash potion attacks) and the shared
//! `RangedAttackGoal` (also used by snow golems).
use super::{
    Mob, MobEvent, Species, Who,
    anim::{Poses, State},
    goals::{
        Cx, Float, Goal, HurtByTarget, LOOK, LookAtPlayer, MOVE, NearestTarget, RandomLookAround,
        Stroll, goal_clone,
    },
};
use crate::projectiles::{Projectile, ProjectileKind};
use horizon_core::geometry::trig::Mth;
use horizon_core::{geometry::Vec3, random::RandomSource};
use horizon_world::native_load_context::LoopContext;

pub fn register(m: &mut Mob) {
    let g = &mut m.ai.goals;
    g.add(1, Float);
    g.add(2, RangedAttack::new(1.0, 60, 60, 10.0, witch_attack));
    g.add(2, Stroll::avoiding_water(1.0));
    g.add(3, LookAtPlayer::new(8.0));
    g.add(3, RandomLookAround::default());
    // HurtByTargetGoal(this, Raider.class): a witch ignores the raider that
    // hit it, so raid friendly fire never turns the raid on itself.
    m.ai.targets.add(1, hurt_by());
    m.ai.targets.add(2, HealRaiders::default());
    // NearestAttackableWitchTargetGoal: only while not healing raiders.
    m.ai.targets.add(
        3,
        NearestTarget::player(true)
            .interval(10)
            .gate(|m, _| m.extra.counter2 <= 0)
            .named("NearestAttackableWitchTargetGoal"),
    );
}
/// `Witch.registerGoals`' `HurtByTargetGoal(this, Raider.class)`.
fn hurt_by() -> HurtByTarget {
    HurtByTarget::new().ignoring(&super::raider::RAIDERS)
}
/// `NearestHealableRaiderTargetGoal`: in a raid, target another raider to
/// heal, then wait 10 seconds (the cooldown lives in `extra.counter2`).
#[derive(Clone, Debug)]
struct HealRaiders(NearestTarget);
impl Default for HealRaiders {
    fn default() -> Self {
        Self(
            NearestTarget::new(
                super::goals::Prey::Filter(|s| {
                    super::raider::is_raider(s.species) && s.species != Species::Witch
                }),
                true,
            )
            .interval(0),
        )
    }
}
impl Goal for HealRaiders {
    goal_clone!();
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.extra.counter2 > 0 || !m.random.next_boolean() {
            return false;
        }
        if !super::raider::has_active_raid(m) {
            return false;
        }
        self.0.can_use(m, cx)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx)
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.extra.counter2 = super::goals::reduced(200);
        self.0.start(m, cx);
    }
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx);
    }
}
/// The callback a ranged mob uses to fire (`RangedAttackMob.performRangedAttack`).
pub type Fire = fn(&mut Mob, Who, f32, &mut Cx);

/// RangedAttackGoal(speed, intervalMin, intervalMax, radius).
#[derive(Clone, Debug)]
pub struct RangedAttack {
    speed: f64,
    min: i32,
    max: i32,
    radius: f32,
    fire: Fire,
    attack_time: i32,
    see_time: i32,
    stop_when_in_range: bool,
}
impl RangedAttack {
    pub fn new(speed: f64, min: i32, max: i32, radius: f32, fire: Fire) -> Self {
        Self {
            speed,
            min,
            max,
            radius,
            fire,
            attack_time: -1,
            see_time: 0,
            stop_when_in_range: true,
        }
    }
    /// `RangedAttackGoal.stopWhenInRange`: true (stand still once in range and seen for 5
    /// ticks) unless a subclass says otherwise, as the Frostbite's does.
    pub fn stop_when_in_range(mut self, stop: bool) -> Self {
        self.stop_when_in_range = stop;
        self
    }
    /// The interval suppliers of a goal whose delays change with the difficulty
    /// (`Frostbite.getRangedAttackIntervalMin` / `Max`).
    pub fn set_intervals(&mut self, min: i32, max: i32) {
        self.min = min;
        self.max = max;
    }
}
impl Goal for RangedAttack {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.target_info(cx.w).is_some_and(|t| t.alive)
    }
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.can_use(m, cx) || m.target_info(cx.w).is_some_and(|t| t.alive) && !m.ai.nav.is_done()
    }
    fn stop(&mut self, _: &mut Mob, _: &mut Cx) {
        self.see_time = 0;
        self.attack_time = -1;
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(who) = m.ai.target else { return };
        let Some(t) = cx.w.target_info(who) else {
            return;
        };
        let d2 = m.distance_sqr(t.position);
        let sees = m.sees(cx.w, who);
        if sees {
            self.see_time += 1;
        } else {
            self.see_time = 0;
        }
        if d2 <= f64::from(self.radius * self.radius)
            && self.see_time >= 5
            && self.stop_when_in_range
        {
            m.nav_stop();
        } else {
            m.nav_move_to_entity(
                cx.w,
                [t.position.x, t.position.y, t.position.z],
                1,
                self.speed,
            );
        }
        m.look_at_speed([t.position.x, t.eye_y, t.position.z], 30.0, 30.0);
        self.attack_time -= 1;
        if self.attack_time == 0 {
            if !sees {
                return;
            }
            let dist = (d2.sqrt() as f32) / self.radius;
            let power = dist.clamp(0.1, 1.0);
            (self.fire)(m, who, power, cx);
            self.attack_time =
                (dist * (self.max - self.min) as f32 + self.min as f32).floor() as i32;
        } else if self.attack_time < 0 {
            let f = d2.sqrt() / f64::from(self.radius);
            self.attack_time =
                (f64::from(self.min) + f * f64::from(self.max - self.min)).floor() as i32;
        }
    }
}
/// Witch.performRangedAttack: harming by default, slowness at range, poison
/// on healthy targets, weakness up close.
fn witch_attack(m: &mut Mob, who: Who, _power: f32, cx: &mut Cx) {
    // isDrinkingPotion
    if m.extra.flag {
        return;
    }
    let Some(t) = cx.w.target_info(who) else {
        return;
    };
    let motion = match who {
        Who::Player => cx.w.selected_player().map_or(Vec3::ZERO, |p| p.velocity),
        Who::Mob(id) => cx.w.seen(id).map_or(Vec3::ZERO, |s| s.velocity),
    };
    let xd = t.position.x + motion.x - m.position.x;
    let yd = t.eye_y - f64::from(1.1_f32) - m.position.y;
    let zd = t.position.z + motion.z - m.position.z;
    let dist = (xd * xd + zd * zd).sqrt();
    // `target.getHealth()`: the player's real health too, so one below 8
    // gets Harming (or Weakness up close) instead of Poison.
    let health = match who {
        Who::Player => cx.w.selected_player().map_or(20.0, |p| p.health),
        Who::Mob(id) => cx.w.seen(id).map_or(20.0, |s| s.health),
    };
    // A raider target is healed instead: Healing when nearly dead, else
    // Regeneration, and the witch drops the target afterwards.
    let heals = match who {
        Who::Mob(id) => {
            cx.w.seen(id)
                .is_some_and(|s| super::raider::is_raider(s.species))
        }
        Who::Player => false,
    };
    // `target.hasEffect`: a target that already has the effect gets the next one.
    let has = |effect: &str| match who {
        Who::Player => cx.w.selected_player().is_some_and(|p| p.has_effect(effect)),
        Who::Mob(id) => cx.w.seen(id).is_some_and(|s| s.has_effect(effect)),
    };
    // The potion it throws: `PotionContents.createItemStack(Items.SPLASH_POTION,
    // potion)` for the one `Witch.performRangedAttack` picks.
    let potion = if heals {
        m.set_ai_target(cx.w, None);
        if health <= 4.0 {
            "minecraft:healing"
        } else {
            "minecraft:regeneration"
        }
    } else if dist >= 8.0 && !has("slowness") {
        "minecraft:slowness"
    } else if health >= 8.0 && !has("poison") {
        "minecraft:poison"
    } else if dist <= 3.0 && !has("weakness") && m.random.next_float() < 0.25 {
        "minecraft:weakness"
    } else {
        "minecraft:harming"
    };
    let start = Vec3::new(m.position.x, m.eye_y() - f64::from(0.1_f32), m.position.z);
    let mut p = Projectile::new(
        ProjectileKind::potion(
            crate::items::ItemStack::new("minecraft:splash_potion", 1).with_potion(potion),
        ),
        start,
        Some(Who::Mob(m.id)),
    );
    // Splash potions throw with gravity 0.05.
    p.shoot_own(
        [xd, yd + dist * 0.2, zd],
        if dist <= 2.0 { 0.45 } else { 0.75 },
        8.0,
    );
    cx.events.push(MobEvent::Projectile(p));
    // Witch.performRangedAttack: the throw sound, and its pitch draw, only
    // when the witch is not silent.
    witch_sound(m, cx.events, "entity.witch.throw");
}
/// `Witch.isDrinkingPotion`: `DATA_USING_ITEM`, her own synched entry after
/// `Raider.IS_CELEBRATING`. The drink's countdown lives in `using_item`
/// (`Witch.usingTime`), but a drink is never a `LivingEntity` item use, so
/// the entry above -- not the living flags -- carries it to clients.
pub fn is_drinking(m: &Mob) -> bool {
    m.species() == Species::Witch && m.extra.flag
}

/// `Witch.setUsingItem`: a client's drinking flag from `DATA_USING_ITEM`.
/// It never starts a generic item use: `using_item` stays as it was.
pub fn set_drinking(m: &mut Mob, drinking: bool) {
    if m.species() == Species::Witch {
        m.extra.flag = drinking;
    }
}

/// The movement speed of a witch with `SPEED_MODIFIER_DRINKING` (-0.25,
/// `ADD_VALUE`) while it drinks: it stands still for the 32 ticks.
pub fn speed(m: &Mob, base: f64) -> f64 {
    if is_drinking(m) {
        (base - 0.25).max(0.0)
    } else {
        base
    }
}
/// Witch.aiStep before `super.aiStep()`: the healing cooldown, then drink
/// water breathing, fire resistance, healing or swiftness.
pub fn ai_step(
    m: &mut Mob,
    context: &LoopContext,
    cx_events: &mut Vec<MobEvent>,
    target_far: bool,
) {
    if !m.alive() {
        return;
    }
    // healRaidersGoal.decrementCooldown (the attack goal's canAttack reads it).
    m.extra.counter2 -= 1;
    drink(m, context, cx_events, target_far);
    // `broadcastEntityEvent(this, 15)`: the magic puffs over its hat on every client.
    if m.random.next_float() < 7.5E-4 {
        cx_events.push(MobEvent::EntityEvent {
            mob: m.id,
            event: 15,
            at: [m.position.x, m.position.y, m.position.z],
        });
    }
}
fn drink(m: &mut Mob, context: &LoopContext, cx_events: &mut Vec<MobEvent>, target_far: bool) {
    if m.extra.flag {
        // `usingTime-- <= 0`
        m.extra.using_item -= 1;
        if m.extra.using_item < 0 {
            m.extra.using_item = 0;
            // `setItemSlot(MAINHAND, EMPTY)`, then the effects of the stack
            // when it `is(Items.POTION)` with `POTION_CONTENTS`.
            let held = m.extra.main_hand_stack().cloned();
            m.extra.set_main_hand_stack(None);
            if let Some(held) = held.filter(|s| &*s.item == "minecraft:potion") {
                match held.potion() {
                    Some("minecraft:water_breathing") => {
                        m.add_effect("minecraft:water_breathing", 3600, 0)
                    }
                    Some("minecraft:fire_resistance") => {
                        m.add_effect("minecraft:fire_resistance", 3600, 0)
                    }
                    Some("minecraft:healing") => m.heal(context, 4.0),
                    Some("minecraft:swiftness") => m.add_effect("minecraft:speed", 3600, 0),
                    _ => {}
                }
            }
            // `this.gameEvent(GameEvent.DRINK)` at its own position, itself the
            // source, whatever the hand held; then the speed modifier goes.
            cx_events.push(MobEvent::GameEvent {
                event: "minecraft:drink",
                at: [m.position.x, m.position.y, m.position.z],
                source: m.id,
                state: horizon_world::registry::BlockStateId(0),
            });
            m.extra.flag = false;
        }
        return;
    }
    let potion = if m.random.next_float() < 0.15
        && m.fluids.eye_in_water
        && !m.has_effect("minecraft:water_breathing")
    {
        Some("minecraft:water_breathing")
    } else if m.random.next_float() < 0.15
        && (m.fire_ticks > 0
            || m.last_damage.is_some_and(|(d, t)| {
                // `LivingEntity.getLastDamageSource` is null once the damage
                // is more than 40 ticks old.
                d.is_fire() && i64::from(m.age) - t <= 40
            }))
        && !m.has_effect("minecraft:fire_resistance")
    {
        Some("minecraft:fire_resistance")
    } else if m.random.next_float() < 0.05 && m.health < m.attrs.max_health {
        Some("minecraft:healing")
    } else if m.random.next_float() < 0.5
        && m.ai.target.is_some()
        && !m.has_effect("minecraft:speed")
        && target_far
    {
        Some("minecraft:swiftness")
    } else {
        None
    };
    if let Some(p) = potion {
        // `PotionContents.createItemStack(Items.POTION, potion)`: a potion item
        // carrying the potion, the stack `dropCustomDeathLoot` drops if the
        // witch dies mid-drink. The potion's id is not an item (#19215).
        m.extra.set_main_hand_stack(Some(
            crate::items::ItemStack::new("minecraft:potion", 1).with_potion(p),
        ));
        // PotionItem use duration 32 ticks.
        m.extra.using_item = 32;
        m.extra.flag = true;
        // Witch.aiStep: the drink sound, and its pitch draw, only when the
        // witch is not silent.
        witch_sound(m, cx_events, "entity.witch.drink");
    }
}
/// `Witch` drink and throw sounds: volume 1, pitch `0.8 + nextFloat * 0.4`,
/// skipped entirely (including the pitch draw) when `isSilent()`.
fn witch_sound(m: &mut Mob, events: &mut Vec<MobEvent>, name: &'static str) {
    if m.silent {
        return;
    }
    let pitch = 0.8 + m.random.next_float() * 0.4;
    events.push(MobEvent::Sound(name, m.center(), 1.0, pitch));
}
/// `WitchRenderer.extractRenderState`'s `isHoldingPotion`: the main hand holds
/// a potion item (`drink` puts one there), or the potion's name an older
/// Horizon kept there while a witch drank.
pub fn holds_potion(item: &str) -> bool {
    matches!(
        item,
        "minecraft:potion"
            | "minecraft:water_breathing"
            | "minecraft:fire_resistance"
            | "minecraft:healing"
            | "minecraft:swiftness"
    )
}
/// WitchModel.setupAnim (VillagerModel base with a wobbling nose).
pub fn anim(m: &Mob, s: &State, p: &mut Poses) {
    p.yrot("head", s.y_rot.to_radians());
    p.xrot("head", s.x_rot.to_radians());
    p.xrot("right_leg", (s.pos * 0.6662).mcos() * 1.4 * s.speed * 0.5);
    p.xrot(
        "left_leg",
        (s.pos * 0.6662 + std::f32::consts::PI).mcos() * 1.4 * s.speed * 0.5,
    );
    let speed = 0.01 * (m.id % 10) as f32;
    let deg = horizon_core::geometry::trig::DEG_TO_RAD;
    p.xrot("nose", (s.age * speed).msin() * 4.5 * deg);
    p.zrot("nose", (s.age * speed).mcos() * 2.5 * deg);
    if m.extra.main_hand_id().is_some() {
        let n = p.get("nose");
        n[0] = 0.0;
        n[1] = 1.0;
        n[2] = -1.5;
        n[3] = -0.9;
    }
    let _ = Species::Witch;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Witch.registerGoals` passes `Raider.class` to `HurtByTargetGoal`, so a
    /// raider that hits a witch is not taken as its target. The list is the
    /// `Raider` class and nothing else: a vex is not a raider.
    #[test]
    fn a_witch_ignores_the_raider_that_hit_it() {
        let goal = hurt_by();
        assert_eq!(
            goal.ignore,
            vec![
                Species::Pillager,
                Species::Vindicator,
                Species::Evoker,
                Species::Illusioner,
                Species::Witch,
                Species::Ravager,
            ]
        );
        assert!(!goal.ignore.contains(&Species::Vex));
        assert!(!goal.ignore.contains(&Species::Zombie));
    }

    fn witch() -> Mob {
        use std::sync::Arc;
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:witch".into();
        kind.species = Species::Witch;
        kind.max_health = 26.0;
        Mob::new(1, Arc::new(kind), Vec3::ZERO, 0.0)
    }

    /// How many drink sounds forty attempts produce. Vanilla plays
    /// `entity.witch.drink` at volume 1, and skips it when the witch is silent.
    fn drink_sounds(silent: bool) -> usize {
        let mut m = witch();
        m.silent = silent;
        m.random.set_seed(1);
        m.fluids.eye_in_water = true;
        m.fire_ticks = 20;
        m.health = 1.0;
        m.ai.target = Some(Who::Player);
        let mut events = Vec::new();
        for _ in 0..40 {
            m.extra.flag = false;
            drink(
                &mut m,
                crate::test_resources::server_loop_context(),
                &mut events,
                true,
            );
        }
        events
            .iter()
            .filter(|e| {
                matches!(e, MobEvent::Sound(s, _, volume, _) if *s == "entity.witch.drink" && *volume == 1.0)
            })
            .count()
    }

    /// `Witch.aiStep` and `performRangedAttack` play at volume 1 only when
    /// the witch is not silent. The pitch draw stays inside that check.
    #[test]
    fn a_silent_witch_does_not_play_its_drink_or_throw_sound() {
        use horizon_core::random::LegacyRandom;
        assert!(drink_sounds(false) > 0);
        assert_eq!(drink_sounds(true), 0);

        let mut loud = witch();
        loud.random.set_seed(11);
        let mut quiet = witch();
        quiet.silent = true;
        quiet.random.set_seed(11);
        let mut oracle = LegacyRandom::new(11);
        // Vanilla: 0.8F + nextFloat() * 0.4F, volume 1.
        let pitch = 0.8 + oracle.next_float() * 0.4;
        let mut events = Vec::new();
        witch_sound(&mut loud, &mut events, "entity.witch.throw");
        match &events[0] {
            MobEvent::Sound(name, _, volume, got) => {
                assert_eq!(*name, "entity.witch.throw");
                assert_eq!(*volume, 1.0);
                assert!((got - pitch).abs() < 1.0e-5);
            }
            other => panic!("throw sound, got {other:?}"),
        }
        events.clear();
        witch_sound(&mut quiet, &mut events, "entity.witch.throw");
        assert!(events.is_empty());
        let mut untouched = LegacyRandom::new(11);
        assert_eq!(quiet.random.next_float(), untouched.next_float());
    }

    /// Whether a witch that is neither on fire nor in water starts drinking
    /// fire resistance within 500 ticks, given fire damage stamped `stamp`
    /// at age `age` (nothing else can start a drink: full health, no target).
    fn drinks_fire_resistance(age: u32, stamp: i64) -> bool {
        let context = crate::test_resources::server_loop_context();
        let mut m = witch();
        m.random.set_seed(3);
        m.age = age;
        m.health = m.attrs.max_health;
        m.last_damage = Some((
            crate::mobs::Damage::of(crate::mobs::DamageKind::OnFire),
            stamp,
        ));
        let mut events = Vec::new();
        for _ in 0..500 {
            drink(&mut m, context, &mut events, false);
            if m.extra.flag {
                return m
                    .extra
                    .main_hand_stack()
                    .is_some_and(|s| s.potion() == Some("minecraft:fire_resistance"));
            }
        }
        false
    }

    /// `LivingEntity.getLastDamageSource` is null once
    /// `gameTime - lastDamageStamp > 40`, so `Witch.aiStep` reaches for fire
    /// resistance over fire damage 40 ticks old but not over damage 41 ticks
    /// old when the witch is no longer on fire.
    #[test]
    fn a_witch_forgets_fire_damage_after_forty_ticks() {
        assert!(drinks_fire_resistance(40, 0), "40 ticks old still counts");
        assert!(!drinks_fire_resistance(41, 0), "41 ticks old is forgotten");
    }

    /// `Witch.aiStep`: the tick a drink ends emits one `GameEvent.DRINK` at the
    /// witch, with the witch as its source, so sculk sensors hear it; starting
    /// the drink emits none.
    #[test]
    fn a_witch_finishing_a_potion_emits_a_drink_game_event() {
        let context = crate::test_resources::server_loop_context();
        let mut m = witch();
        m.random.set_seed(3);
        m.position = Vec3::new(4.5, 64.0, -2.5);
        m.health = m.attrs.max_health;
        m.fluids.eye_in_water = true;
        let mut events = Vec::new();
        for _ in 0..500 {
            if m.extra.flag {
                break;
            }
            drink(&mut m, context, &mut events, false);
        }
        assert!(m.extra.flag, "the witch never started drinking");
        let drinks = |events: &[MobEvent]| {
            events
                .iter()
                .filter_map(|e| match e {
                    MobEvent::GameEvent {
                        event: "minecraft:drink",
                        at,
                        source,
                        ..
                    } => Some((*at, *source)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(drinks(&events).is_empty());
        events.clear();
        for _ in 0..40 {
            if !m.extra.flag {
                break;
            }
            drink(&mut m, context, &mut events, false);
        }
        assert!(!m.extra.flag);
        assert_eq!(drinks(&events), vec![([4.5, 64.0, -2.5], 1)]);
    }

    /// `Witch.aiStep` puts `PotionContents.createItemStack(Items.POTION, potion)`
    /// in the main hand: a witch killed mid-drink drops a `minecraft:potion`
    /// carrying the potion (`Mob.dropCustomDeathLoot`), never the potion's id
    /// as an item (#19215), and one that finishes drinking gets its effect.
    #[test]
    fn a_witch_killed_mid_drink_drops_a_potion_item() {
        use crate::mobs::drops::{self, Death, Drop};
        use crate::random_sequences::RandomSequences;
        use horizon_world::loot::{LootData, PackOverlay};
        let context = crate::test_resources::server_loop_context();
        let mut m = witch();
        m.random.set_seed(3);
        m.health = m.attrs.max_health;
        // Only water breathing can be drunk: under water, unhurt, no target.
        m.fluids.eye_in_water = true;
        let mut events = Vec::new();
        for _ in 0..500 {
            if m.extra.flag {
                break;
            }
            drink(&mut m, context, &mut events, false);
        }
        assert!(m.extra.flag, "the witch never started drinking");

        let mut drinker = m.clone();
        for _ in 0..40 {
            if !drinker.extra.flag {
                break;
            }
            drink(&mut drinker, context, &mut events, false);
        }
        assert!(!drinker.extra.flag);
        assert!(drinker.extra.main_hand_stack().is_none());
        assert!(drinker.has_effect("minecraft:water_breathing"));

        let root = std::env::temp_dir().join(format!("horizon-witch-drink-{}", std::process::id()));
        std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let loot = LootData::load(&root, &PackOverlay::default(), &defaults).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let death = Death {
            loot: &loot,
            damage: None,
            player: None,
            player_killed: true,
            luck: 0.0,
            vehicle: None,
            mob_drops: true,
            world_seed: 0,
            raid_at: false,
            custom_data: None,
        };
        m.extra.drop_chances = Some(Box::new([1.0; 8]));
        let (out, _) = drops::die(
            &mut m,
            &death,
            &mut RandomSequences::default(),
            &mut crate::mobs::world::level_random(7),
        );
        let items: Vec<_> = out
            .iter()
            .filter_map(|d| match d {
                Drop::Item(s) => Some((s.item.clone(), None)),
                Drop::Stack(s) => Some((s.item.to_string(), s.potion().map(str::to_owned))),
                _ => None,
            })
            .collect();
        assert_eq!(
            items,
            [(
                "minecraft:potion".to_owned(),
                Some("minecraft:water_breathing".to_owned())
            )]
        );
    }

    /// `Witch.performRangedAttack` reads the player's real health: 8 or more
    /// gets Poison, below 8 Harming (5 blocks away: no Slowness, no Weakness).
    #[test]
    #[ignore = "daily"]
    fn a_witch_throws_harming_at_a_player_below_8_health() {
        let mut thrown = Vec::new();
        let ran = crate::mobs::world::with_test_world(&[], |w, _| {
            for health in [20.0, 8.0, 7.0] {
                let mut w = w.clone();
                let mut player = crate::mobs::world::test_player(Vec3::new(5.5, 64.0, 0.5));
                player.health = health;
                w.player = Some(player);
                let mut m = witch();
                m.position = Vec3::new(0.5, 64.0, 0.5);
                let mut lr = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &w,
                    level: &mut lr.level(),
                    events: &mut events,
                };
                witch_attack(&mut m, Who::Player, 1.0, &mut cx);
                thrown.push(events.iter().find_map(|e| match e {
                    MobEvent::Projectile(p) => match &p.kind {
                        ProjectileKind::Potion(stack, _) => stack.potion().map(str::to_owned),
                        _ => None,
                    },
                    _ => None,
                }));
            }
        });
        if !ran {
            return;
        }
        assert_eq!(
            thrown,
            [
                Some("minecraft:poison".to_owned()),
                Some("minecraft:poison".to_owned()),
                Some("minecraft:harming".to_owned()),
            ]
        );
    }

    /// The hoisted list is exactly the set `is_raider` answers yes for.
    #[test]
    fn the_raider_list_is_the_raider_class() {
        for def in crate::mobs::species::ALL {
            assert_eq!(
                crate::mobs::raider::is_raider(def.species),
                super::super::raider::RAIDERS.contains(&def.species),
                "{:?}",
                def.species
            );
        }
    }
}
