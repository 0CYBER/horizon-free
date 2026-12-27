//! The wandering trader (`WanderingTrader`): drinking invisibility at night
//! and milk by day, fleeing monsters, walking to the place it came to
//! visit, staying within its home, trading and leaving after its despawn
//! delay.
use super::{
    Mob, MobEvent, MobWorld, Species,
    goals::{
        Avoid, AvoidEntity, Cx, Float, Goal, JUMP, LOOK, LookAtPlayer, MOVE, Panic, Stroll,
        goal_clone,
    },
};
use horizon_core::random::RandomSource;

// Trader state: `point` the wander target, `ints[5]` the despawn delay, `flag2` whether
// a player is trading with it and `using_item` how long it has been
// drinking.

/// `WanderingTraderSpawner.spawn`: set the trader's visit and home.
pub fn start_visit(m: &mut Mob, reference: [i32; 3]) {
    m.extra.ints[5] = DESPAWN_DELAY;
    m.extra.point = Some(reference.map(f64::from));
    m.ai.restore_home(reference, 16);
}

/// `WanderingTraderSpawner`: how long a spawned trader stays.
pub const DESPAWN_DELAY: i32 = 48000;
const INVISIBILITY: &str = "minecraft:invisibility";
/// The `Zombie` subclasses a trader flees from: the avoid goal registered for
/// the Zombie class (8 blocks away) takes every subclass, a Frostbite through
/// `RangedZombie`.
const ZOMBIE_FAMILY: [Species; 6] = [
    Species::Zombie,
    Species::Husk,
    Species::Drowned,
    Species::Frostbite,
    Species::ZombieVillager,
    Species::ZombifiedPiglin,
];

pub fn register(m: &mut Mob) {
    let g = &mut m.ai.goals;
    g.add(0, Float);
    g.add(
        0,
        DrinkItem {
            item: "minecraft:potion",
            finish_sound: "entity.wandering_trader.disappeared",
            dark: true,
        },
    );
    g.add(
        0,
        DrinkItem {
            item: "minecraft:milk_bucket",
            finish_sound: "entity.wandering_trader.reappeared",
            dark: false,
        },
    );
    g.add(1, TradeWithPlayer);
    for (species, distance) in [
        (Species::Zombie, 8.0),
        (Species::Evoker, 12.0),
        (Species::Vindicator, 8.0),
        (Species::Vex, 8.0),
        (Species::Pillager, 15.0),
        (Species::Illusioner, 12.0),
        (Species::Zoglin, 10.0),
    ] {
        // `Zombie.class` covers the zombie family.
        let list = if species == Species::Zombie {
            ZOMBIE_FAMILY.to_vec()
        } else {
            vec![species]
        };
        g.add(
            1,
            AvoidEntity::new(Avoid::Species(list), distance, 0.5, 0.5),
        );
    }
    g.add(1, Panic::new(0.5));
    g.add(1, LookAtTradingPlayer);
    g.add(
        2,
        WanderToPosition {
            stop: 2.0,
            speed: 0.35,
        },
    );
    g.add(4, MoveTowardsRestriction::new(0.35));
    g.add(8, Stroll::avoiding_water(0.35));
    g.add(9, LookAtPlayer::interact(3.0, 1.0));
    g.add(10, LookAtPlayer::mobs(8.0));
}
fn invisible(m: &Mob) -> bool {
    m.extra.effects.iter().any(|e| e.id == INVISIBILITY)
}
/// `UseItemGoal`: drink a potion of invisibility once it is dark outside,
/// or milk to clear it by day.
#[derive(Clone, Debug)]
struct DrinkItem {
    item: &'static str,
    finish_sound: &'static str,
    dark: bool,
}
impl Goal for DrinkItem {
    goal_clone!();
    fn flags(&self) -> u8 {
        0
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // Level.isDarkOutside / isBrightOutside: a dimension with a fixed
        // time (the Nether and the End) is neither dark nor bright outside,
        // so neither potion is drunk.
        if cx.w.dimension_type.has_fixed_time {
            return false;
        }
        // `WanderingTrader.registerGoals`: `e.isInvisible()` is the shared
        // flag, flipped from the effects at sync time
        // (`LivingEntity.updateInvisibilityStatus`), not the effect itself.
        if self.dark {
            !cx.w.daylight && !m.is_invisible()
        } else {
            cx.w.daylight && m.is_invisible()
        }
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.extra.using_item > 0
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        // The potion of invisibility keeps its contents (the item model tints by them).
        if self.item == "minecraft:potion" {
            m.extra.set_main_hand_stack(Some(
                crate::items::ItemStack::new(self.item, 1).with_potion("minecraft:invisibility"),
            ));
        } else {
            m.extra.set_main_hand(Some(self.item.into()));
        }
        m.extra.using_item = 1;
        // `LivingEntity.startUsingItem`: `causeUseVibration(ITEM_INTERACT_START)`.
        use_vibration(m, cx, self.item, "minecraft:item_interact_start");
    }
    /// `UseItemGoal.stop`: the hand is emptied, then `mob.playSound` of the
    /// finish sound, whose pitch is drawn even from a silent trader.
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.extra.set_main_hand(None);
        m.extra.using_item = 0;
        let pitch = m.random.next_float() * 0.2 + 0.9;
        if !m.silent {
            let at = [m.position.x, m.position.y, m.position.z];
            cx.events
                .push(MobEvent::Sound(self.finish_sound, at, 1.0, pitch));
        }
    }
    // No `tick`: vanilla's `UseItemGoal` has none. The counting is
    // `LivingEntity.updateUsingItem`, which runs before the AI step (see
    // `update_using_item` below), so a use started this tick first counts
    // next tick and its gulps draw before the goals' `canUse` draws.
}

/// `LivingEntity.updatingUsingItem` of the trader's drink, in
/// `LivingEntity.tick` before the AI: `ItemStack.onUseTick`'s gulps
/// (`Consumable.emitParticlesAndSounds`, 5 particles) on the ticks
/// `shouldEmitParticlesAndSounds` picks, then `completeUsingItem` once
/// the use has run its `consumeTicks`. The goal's `stop` (the finish
/// sound) follows in the same tick's goal cleanup, on selector ticks.
pub fn update_using_item(m: &mut Mob, cx: &mut Cx) {
    if m.species() != Species::WanderingTrader || m.extra.using_item == 0 {
        return;
    }
    // `LivingEntity.updatingUsingItem`: a hand that no longer holds the
    // item being used stops the use (`stopUsingItem`), so `DrinkItem`'s
    // `can_continue` fails and its `stop` (hand emptied, finish sound)
    // follows in this tick's goal cleanup instead of the use hanging.
    let Some(stack) = m.extra.main_hand_stack().cloned() else {
        m.extra.using_item = 0;
        return;
    };
    let dark = match &*stack.item {
        "minecraft:potion" => true,
        "minecraft:milk_bucket" => false,
        _ => {
            m.extra.using_item = 0;
            return;
        }
    };
    let item = stack.item.clone();
    let consumable = drink_consumable(cx.w, &stack);
    // The ticks left (`getUseItemRemainingTicks`): the use began at 1.
    let remaining = consumable.ticks().wrapping_sub(m.extra.using_item - 1);
    if consumable.should_emit(remaining) {
        emit(&consumable, m, cx, stack.clone(), 5);
    }
    super::spear_use::count_use_tick(m);
    if m.extra.using_item > consumable.ticks() {
        // `Consumable.onConsume`: one more gulp (16 particles), the potion's
        // or the milk's effect, then `GameEvent.DRINK` at the trader.
        emit(&consumable, m, cx, stack, 16);
        if dark {
            m.retain_effects(|e| e.id != INVISIBILITY);
            m.add_effect(INVISIBILITY, 3600, 0);
        } else {
            m.retain_effects(|_| false);
        }
        let event = if consumable.animation == horizon_core::use_animation::UseAnimation::Drink {
            "minecraft:drink"
        } else {
            "minecraft:eat"
        };
        push_game_event(m, cx, event);
        // `completeUsingItem` → `stopUsingItem`: ITEM_INTERACT_FINISH.
        m.extra.using_item = 0;
        use_vibration(m, cx, &item, "minecraft:item_interact_finish");
    }
}
/// `WanderingTrader.getConsumeSound` (`OverrideConsumeSound`): milk or potion,
/// whatever the consumable's own sound.
fn trader_consume_sound(stack: &crate::items::ItemStack) -> String {
    if &*stack.item == "minecraft:milk_bucket" {
        "minecraft:entity.wandering_trader.drink_milk".into()
    } else {
        "minecraft:entity.wandering_trader.drink_potion".into()
    }
}
/// The drunk item's `minecraft:consumable`: the loaded item's, else
/// `Consumables.DEFAULT_DRINK` (and `MILK_BUCKET`, which only adds its effect).
fn drink_consumable(
    w: &MobWorld,
    stack: &crate::items::ItemStack,
) -> horizon_items::items::ItemConsumable {
    w.items
        .and_then(|items| items.items.get(&stack.item))
        .and_then(|info| stack.consumable(Some(info)))
        .cloned()
        .unwrap_or_else(|| horizon_world::consumable::Consumable {
            seconds: 1.6,
            animation: horizon_core::use_animation::UseAnimation::Drink,
            sound: Some("minecraft:entity.generic.drink".into()),
            particles: false,
            effects: Vec::new(),
        })
}
/// `Consumable.emitParticlesAndSounds` from the trader: its own random, its
/// own consume sound.
fn emit(
    consumable: &horizon_items::items::ItemConsumable,
    m: &mut Mob,
    cx: &mut Cx,
    stack: crate::items::ItemStack,
    particles: i32,
) {
    let _ = consumable.emit(
        &mut super::fox::Eater {
            m,
            events: &mut *cx.events,
            consume_sound: Some(trader_consume_sound),
        },
        (),
        stack,
        particles,
    );
}
/// `Entity.gameEvent(event)`: at the trader's position, the trader its source.
fn push_game_event(m: &Mob, cx: &mut Cx, event: &'static str) {
    cx.events.push(MobEvent::GameEvent {
        event,
        at: [m.position.x, m.position.y, m.position.z],
        source: m.id,
        state: horizon_world::registry::BlockStateId(0),
    });
}
/// `ItemStack.causeUseVibration`: only for an item whose `use_effects` has
/// `interact_vibrations` (`UseEffects.DEFAULT`, which every vanilla item has).
fn use_vibration(m: &Mob, cx: &mut Cx, item: &str, event: &'static str) {
    let vibrates =
        cx.w.items
            .and_then(|items| items.items.get(item))
            .is_none_or(|info| info.interact_vibrations);
    if vibrates {
        push_game_event(m, cx, event);
    }
}
/// `TradeWithPlayerGoal`: stand still while trading.
#[derive(Clone, Debug)]
struct TradeWithPlayer;
impl Goal for TradeWithPlayer {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE | JUMP
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `TradeWithPlayerGoal.canUse`: alive, dry, on the ground, not hurt
        // recently, and within four blocks of the trading player.
        m.extra.flag2
            && m.alive()
            && m.hurt_time <= 0
            && !m.fluids.in_water
            && m.on_ground
            && cx
                .w
                .selected_player()
                .is_some_and(|p| m.distance_sqr(p.position) <= 16.0)
    }
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
    }
}
/// `LookAtTradingPlayerGoal`.
#[derive(Clone, Debug)]
struct LookAtTradingPlayer;
impl Goal for LookAtTradingPlayer {
    goal_clone!();
    fn flags(&self) -> u8 {
        LOOK
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.extra.flag2 && cx.w.selected_player().is_some()
    }
    fn every_tick(&self) -> bool {
        true
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(p) = cx.w.selected_player() {
            m.look_at([p.position.x, p.eye[1], p.position.z]);
        }
    }
}
/// `WanderingTrader.WanderToPositionGoal`: head for the wander target, in
/// hops of ten blocks while it is far.
#[derive(Clone, Debug)]
struct WanderToPosition {
    stop: f64,
    speed: f64,
}
fn too_far(m: &Mob, p: [f64; 3], distance: f64) -> bool {
    // BlockPos.closerToCenterThan.
    let (x, y, z) = (p[0].floor() + 0.5, p[1].floor() + 0.5, p[2].floor() + 0.5);
    let d = (x - m.position.x).powi(2) + (y - m.position.y).powi(2) + (z - m.position.z).powi(2);
    d >= distance * distance
}
impl Goal for WanderToPosition {
    goal_clone!();
    fn flags(&self) -> u8 {
        MOVE
    }
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.extra.point.is_some_and(|p| too_far(m, p, self.stop))
    }
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.extra.point = None;
        m.nav_stop();
    }
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(p) = m.extra.point else { return };
        if !m.ai.nav.is_done() {
            return;
        }
        if too_far(m, p, 10.0) {
            let d = [
                p[0].floor() - m.position.x,
                p[1].floor() - m.position.y,
                p[2].floor() - m.position.z,
            ];
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-9);
            let at = [
                d[0] / len * 10.0 + m.position.x,
                d[1] / len * 10.0 + m.position.y,
                d[2] / len * 10.0 + m.position.z,
            ];
            m.nav_move_to(cx.w, at, self.speed);
        } else {
            m.nav_move_to(cx.w, [p[0].floor(), p[1].floor(), p[2].floor()], self.speed);
        }
    }
}
/// `Mob.isWithinHome`.
pub fn within_home(m: &Mob) -> bool {
    let Some((home, radius)) = m.ai.home else {
        return true;
    };
    let pos = [
        m.position.x.floor() as i32,
        m.position.y.floor() as i32,
        m.position.z.floor() as i32,
    ];
    super::goals::within_home(home, radius, pos)
}
/// `MoveTowardsRestrictionGoal`, also the guardian's priority-5 goal.
#[derive(Clone, Debug)]
pub(crate) struct MoveTowardsRestriction {
    speed: f64,
    wanted: [f64; 3],
    /// `setFlags(MOVE, LOOK)`, which `Guardian.registerGoals` adds to it.
    look: bool,
}
impl MoveTowardsRestriction {
    pub(crate) fn new(speed: f64) -> Self {
        Self {
            speed,
            wanted: [0.0; 3],
            look: false,
        }
    }
    pub(crate) fn looking(mut self) -> Self {
        self.look = true;
        self
    }
}
impl Goal for MoveTowardsRestriction {
    goal_clone!();
    fn flags(&self) -> u8 {
        if self.look { MOVE | LOOK } else { MOVE }
    }
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if within_home(m) {
            return false;
        }
        let Some((h, _)) = m.ai.home else {
            return false;
        };
        let to = [
            f64::from(h[0]) + 0.5,
            f64::from(h[1]),
            f64::from(h[2]) + 0.5,
        ];
        match m.default_random_pos_towards(cx.w, 16, 7, to, std::f64::consts::FRAC_PI_2) {
            Some(p) => {
                self.wanted = p;
                true
            }
            None => false,
        }
    }
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.nav_move_to(cx.w, self.wanted, self.speed);
    }
}
/// `WanderingTrader.maybeDespawn` in `aiStep`.
pub fn ai_step(m: &mut Mob, _w: &MobWorld) {
    if m.extra.ints[5] > 0 && !m.extra.flag2 {
        m.extra.ints[5] -= 1;
        if m.extra.ints[5] == 0 {
            m.removed = true;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use horizon_world::dimension_type::DimensionFacts;

    #[test]
    fn despawn_delay_is_two_days() {
        assert_eq!(DESPAWN_DELAY, 2 * 24000);
    }

    /// `WanderingTrader.registerGoals`: the `AvoidEntityGoal` built for the
    /// Zombie class flees every Zombie subclass, the Frostbite included.
    #[test]
    fn the_trader_flees_every_zombie_kind() {
        assert!(ZOMBIE_FAMILY.contains(&Species::Frostbite));
        assert_eq!(ZOMBIE_FAMILY.len(), 6);
    }

    /// `UseItemGoal` for the wandering trader: the End has a fixed time, so
    /// it is neither dark nor bright outside and the trader drinks nothing.
    #[test]
    #[ignore = "daily"]
    fn a_trader_does_not_drink_in_the_end() {
        use crate::mobs::world::with_test_world;
        use horizon_core::geometry::Vec3;
        use std::sync::Arc;
        assert!(
            with_test_world(&[], |w, types| {
                let kind = Arc::new(types.types["minecraft:wandering_trader"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 80.0, 0.5), 0.0);
                let mut potion = DrinkItem {
                    item: "minecraft:potion",
                    finish_sound: "entity.wandering_trader.disappeared",
                    dark: true,
                };
                let mut milk = DrinkItem {
                    item: "minecraft:milk_bucket",
                    finish_sound: "entity.wandering_trader.reappeared",
                    dark: false,
                };
                let decide = |world: &MobWorld,
                              m: &mut Mob,
                              potion: &mut DrinkItem,
                              milk: &mut DrinkItem| {
                    let mut test_level = crate::health::TestLevel::new(1);
                    let mut events = Vec::new();
                    let mut cx = Cx {
                        w: world,
                        level: &mut test_level.level(),
                        events: &mut events,
                    };
                    let dark = potion.can_use(m, &mut cx);
                    let day = milk.can_use(m, &mut cx);
                    (dark, day)
                };
                let mut night = w.clone();
                night.daylight = false;
                night.dimension_type = DimensionFacts::overworld();
                assert_eq!(
                    decide(&night, &mut m, &mut potion, &mut milk),
                    (true, false)
                );
                let mut end_dark = night.clone();
                end_dark.dimension_type = DimensionFacts::vanilla("minecraft:the_end").unwrap();
                assert_eq!(
                    decide(&end_dark, &mut m, &mut potion, &mut milk),
                    (false, false)
                );
                // `Entity.isInvisible`: the shared flag the sync flips from
                // the effect, which the goal predicate reads.
                m.invisible = true;
                let mut day = w.clone();
                day.daylight = true;
                day.dimension_type = DimensionFacts::overworld();
                assert_eq!(decide(&day, &mut m, &mut potion, &mut milk), (false, true));
                let mut end_bright = day.clone();
                end_bright.dimension_type = DimensionFacts::vanilla("minecraft:the_end").unwrap();
                assert_eq!(
                    decide(&end_bright, &mut m, &mut potion, &mut milk),
                    (false, false)
                );
            }),
            "vanilla data is missing"
        );
    }
}

#[cfg(test)]
mod trade_start_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_test_world};
    use horizon_core::geometry::Vec3;
    use std::sync::Arc;

    /// `TradeWithPlayerGoal.canUse`: alive, dry, on the ground, not hurt
    /// recently and within four blocks of the trading player. A hurt trader,
    /// or one whose customer walked away, must not start the stand-still goal.
    #[test]
    #[ignore = "daily"]
    fn a_trader_stops_trading_when_hurt_or_out_of_reach() {
        let mut outcomes = Vec::new();
        let ran = with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:wandering_trader"].clone());
            for (label, hurt_time, distance) in [
                ("trading", 0, 2.0),
                ("hurt", 5, 2.0),
                ("out of reach", 0, 5.0),
            ] {
                let mut m = Mob::new(1, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
                m.extra.flag2 = true;
                m.on_ground = true;
                m.hurt_time = hurt_time;
                m.ai.goals.add(1, TradeWithPlayer);
                let mut world = w.clone();
                world.player = Some(test_player(Vec3::new(0.5 + distance, 64.0, 0.5)));
                let mut fixture = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &world,
                    level: &mut fixture.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut m.ai.goals);
                goals.tick(&mut m, &mut cx);
                outcomes.push((label, goals.is_running("TradeWithPlayer")));
                m.ai.goals = goals;
            }
        });
        if !ran {
            return;
        }
        assert_eq!(
            outcomes,
            vec![("trading", true), ("hurt", false), ("out of reach", false)],
            "TradeWithPlayerGoal starts only for an unhurt trader within four blocks"
        );
    }
}

#[cfg(test)]
mod use_overflow_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_test_world};
    use horizon_core::geometry::Vec3;
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn trader_drink_completes_at_max_use_counter() {
        assert!(
            with_test_world(&[], |w, types| {
                let kind = Arc::new(types.types["minecraft:wandering_trader"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 80.0, 0.5), 0.0);
                m.extra.using_item = i32::MAX;
                let mut world = w.clone();
                world.player = Some(test_player(Vec3::new(2.5, 80.0, 0.5)));
                m.extra.set_main_hand_stack(Some(
                    crate::items::ItemStack::new("minecraft:potion", 1)
                        .with_potion("minecraft:invisibility"),
                ));
                let mut fixture = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                update_using_item(
                    &mut m,
                    &mut Cx {
                        w: &world,
                        level: &mut fixture.level(),
                        events: &mut events,
                    },
                );
                assert_eq!(m.extra.using_item, 0);
                assert!(invisible(&m));
            }),
            "prepared mob resources required"
        );
    }
}

#[cfg(test)]
mod hand_swap_tests {
    use super::*;
    use crate::mobs::world::with_test_world;
    use horizon_core::geometry::Vec3;
    use std::sync::Arc;

    /// `LivingEntity.updatingUsingItem`: when the hand no longer holds the
    /// item being used (an administrator swaps it mid-drink), the use stops
    /// instead of hanging with `using_item` set and no counting.
    #[test]
    #[ignore = "daily"]
    fn a_drink_stops_when_the_hand_no_longer_holds_the_drink() {
        assert!(with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:wandering_trader"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 80.0, 0.5), 0.0);
            let mut goal = DrinkItem {
                item: "minecraft:potion",
                finish_sound: "entity.wandering_trader.disappeared",
                dark: true,
            };
            let mut fixture = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut fixture.level(),
                events: &mut events,
            };
            for hand in [
                Some(crate::items::ItemStack::new("minecraft:stone", 1)),
                None,
            ] {
                goal.start(&mut m, &mut cx);
                assert_eq!(m.extra.using_item, 1);
                m.extra.set_main_hand_stack(hand);
                update_using_item(&mut m, &mut cx);
                assert_eq!(m.extra.using_item, 0, "the use must stop, not hang");
            }
        }));
    }
}

#[cfg(test)]
mod drink_sound_tests {
    use super::*;
    use crate::mobs::world::with_test_world;
    use horizon_core::{geometry::Vec3, random::LegacyRandom};
    use std::sync::Arc;

    /// `UseItemGoal` → `LivingEntity.updateUsingItem` → `ItemStack.onUseTick`:
    /// a 32-tick drink gulps at 24, 20, 16, 12, 8 and 4 ticks left and once
    /// more in `Consumable.onConsume`, each `getConsumeSound` at volume 0.5
    /// and pitch `Mth.randomBetween(0.9, 1.0)`, a gulp's only draw; the use
    /// raises ITEM_INTERACT_START, DRINK and ITEM_INTERACT_FINISH at the
    /// trader. Loop tick 0 is the first tick after `startUsingItem`
    /// (`updatingUsingItem` already ran on the start tick), so the first gulp
    /// is loop tick 8 (24 left).
    #[test]
    #[ignore = "daily"]
    fn a_drinking_trader_gulps_seven_times_at_half_volume_and_raises_drink() {
        let ran = with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:wandering_trader"].clone());
            for (goal, sound) in [
                (
                    DrinkItem {
                        item: "minecraft:potion",
                        finish_sound: "entity.wandering_trader.disappeared",
                        dark: true,
                    },
                    "minecraft:entity.wandering_trader.drink_potion",
                ),
                (
                    DrinkItem {
                        item: "minecraft:milk_bucket",
                        finish_sound: "entity.wandering_trader.reappeared",
                        dark: false,
                    },
                    "minecraft:entity.wandering_trader.drink_milk",
                ),
            ] {
                let mut goal = goal;
                let mut m = Mob::new(7, kind.clone(), Vec3::new(3.5, 70.0, -1.5), 0.0);
                m.random.set_seed(42);
                let mut fixture = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut gulps = Vec::new();
                let mut cx = Cx {
                    w,
                    level: &mut fixture.level(),
                    events: &mut events,
                };
                goal.start(&mut m, &mut cx);
                for tick in 0..40 {
                    if m.extra.using_item == 0 {
                        break;
                    }
                    let before = cx.events.len();
                    update_using_item(&mut m, &mut cx);
                    for e in &cx.events[before..] {
                        if let MobEvent::SoundId(name, at, volume, pitch) = e {
                            gulps.push((tick, name.clone(), *at, *volume, *pitch));
                        }
                    }
                }
                assert_eq!(m.extra.using_item, 0, "{sound}: the drink never finished");
                let mut r = LegacyRandom::new(42);
                let expected: Vec<_> = [8, 12, 16, 20, 24, 28, 31]
                    .into_iter()
                    .map(|tick| {
                        // `Mth.randomBetween`: `nextFloat * (max - min) + min` in float.
                        let pitch = r.next_float() * (1.0f32 - 0.9f32) + 0.9f32;
                        (tick, sound.to_owned(), [3.5, 70.0, -1.5], 0.5, pitch)
                    })
                    .collect();
                assert_eq!(gulps, expected);
                let game_events: Vec<_> = events
                    .iter()
                    .filter_map(|e| match e {
                        MobEvent::GameEvent {
                            event, at, source, ..
                        } => Some((*event, *at, *source)),
                        _ => None,
                    })
                    .collect();
                let at = [3.5, 70.0, -1.5];
                assert_eq!(
                    game_events,
                    vec![
                        ("minecraft:item_interact_start", at, 7),
                        ("minecraft:drink", at, 7),
                        ("minecraft:item_interact_finish", at, 7),
                    ]
                );
            }
        });
        assert!(ran, "vanilla data is missing");
    }
}

/// Whether the wandering trader currently has invisibility.
pub fn is_invisible(m: &Mob) -> bool {
    invisible(m)
}
