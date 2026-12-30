use super::*;
use crate::mobs::world::with_built_test_world;

#[test]
#[ignore = "daily"]
fn effective_components_admit_food_and_preserve_removed_consumables() {
    assert!(
        with_built_test_world(
            &[],
            |_, _| {},
            |w, types| {
                let kind = std::sync::Arc::new(types.types["minecraft:fox"].clone());
                let mut fox = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                fox.on_ground = true;
                fox.extra.ints[TICKS_SINCE_EATEN] = 601;
                for removed in ["!minecraft:food", "!minecraft:consumable"] {
                    let mut stack = crate::items::ItemStack::new("minecraft:golden_apple", 2);
                    stack.data_mut().set_other(
                        removed,
                        Some(horizon_core::nbt::Tag::Compound(Default::default())),
                    );
                    fox.extra.set_main_hand_stack(Some(stack.clone()));
                    assert!(decide_consumption(&fox, w).is_none(), "{removed}");
                    let mut events = Vec::new();
                    ai_step(
                        &mut fox,
                        w,
                        &mut crate::health::TestLevel::new(0).level(),
                        &mut events,
                    );
                    assert_eq!(fox.extra.main_hand_stack(), Some(&stack), "{removed}");
                    assert!(!events.iter().any(|event| matches!(
                        event,
                        MobEvent::GameEvent {
                            event: "minecraft:eat",
                            ..
                        }
                    )));
                }
                let mut stack = crate::items::ItemStack::new("minecraft:stone", 2);
                stack.data_mut().set_other(
                    "minecraft:food",
                    Some(
                        horizon_core::nbt::parse_snbt("{nutrition:1,saturation:0.1f}")
                            .unwrap()
                            .0,
                    ),
                );
                stack.data_mut().set_other(
                    "minecraft:consumable",
                    Some(horizon_core::nbt::Tag::Compound(Default::default())),
                );
                fox.extra.set_main_hand_stack(Some(stack));
                let decision =
                    decide_consumption(&fox, w).expect("effective components make stone edible");
                let mut events = Vec::new();
                assert!(apply_consumption(
                    &decision,
                    w,
                    &mut fox,
                    &mut crate::health::TestLevel::new(0).level(),
                    &mut events
                ));
                assert_eq!(fox.extra.main_hand_stack().unwrap().count, 1);
                assert!(events.iter().any(|event| matches!(
                    event,
                    MobEvent::GameEvent {
                        event: "minecraft:eat",
                        source: 1,
                        ..
                    }
                )));
                // A one-count food leaves the effective remainder, not its prototype's.
                for (patch, expected) in [
                    (None, Some("minecraft:bowl")),
                    (Some("minecraft:use_remainder"), Some("minecraft:diamond")),
                    (Some("!minecraft:use_remainder"), None),
                ] {
                    let mut stack = crate::items::ItemStack::new("minecraft:mushroom_stew", 1);
                    if let Some(component) = patch {
                        stack.data_mut().set_other(
                            component,
                            Some(
                                horizon_core::nbt::parse_snbt(
                                    r#"{id:"minecraft:diamond",count:1}"#,
                                )
                                .unwrap()
                                .0,
                            ),
                        );
                    }
                    fox.extra.set_main_hand_stack(Some(stack));
                    fox.extra.ints[TICKS_SINCE_EATEN] = 601;
                    let decision = decide_consumption(&fox, w).unwrap();
                    assert!(apply_consumption(
                        &decision,
                        w,
                        &mut fox,
                        &mut crate::health::TestLevel::new(0).level(),
                        &mut Vec::new()
                    ));
                    assert_eq!(
                        fox.extra.main_hand_id(),
                        expected,
                        "remainder patch: {patch:?}"
                    );
                }
            },
        ),
        "vanilla data is missing"
    );
}

#[test]
#[ignore = "daily"]
fn explicit_consume_sounds_keep_effect_order_even_for_a_silent_fox() {
    assert!(
        with_built_test_world(
            &[],
            |_, _| {},
            |w, types| {
                let kind = std::sync::Arc::new(types.types["minecraft:fox"].clone());
                let mut fox = Mob::new(1, kind, Vec3::new(-1.2, 64.25, 3.75), 0.0);
                fox.on_ground = true;
                fox.silent = true;
                fox.extra.ints[TICKS_SINCE_EATEN] = 601;
                let mut stack = crate::items::ItemStack::new("minecraft:golden_apple", 1);
                stack.data_mut().set_other("minecraft:consumable", Some(horizon_core::nbt::parse_snbt(r#"{has_consume_particles:0b,on_consume_effects:[{type:"minecraft:play_sound",sound:"horizon:first"},{type:"minecraft:play_sound",sound:"horizon:second"}]}"#).unwrap().0));
                fox.extra.set_main_hand_stack(Some(stack));
                let decision = decide_consumption(&fox, w).unwrap();
                let mut events = Vec::new();
                assert!(apply_consumption(
                    &decision,
                    w,
                    &mut fox,
                    &mut crate::health::TestLevel::new(0).level(),
                    &mut events
                ));
                let effects: Vec<_> = events
                    .iter()
                    .filter_map(|event| match event {
                        MobEvent::SoundId(sound, at, volume, pitch)
                            if sound.starts_with("horizon:") =>
                        {
                            Some((sound.as_str(), *at, *volume, *pitch))
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    effects,
                    [
                        ("horizon:first", [-1.5, 64.5, 3.5], 1.0, 1.0),
                        ("horizon:second", [-1.5, 64.5, 3.5], 1.0, 1.0)
                    ]
                );
                assert!(matches!(
                    events.last(),
                    Some(MobEvent::GameEvent {
                        event: "minecraft:eat",
                        source: 1,
                        ..
                    })
                ));
                assert!(fox.extra.main_hand_stack().is_none());
            },
        ),
        "vanilla data is missing"
    );
}

/// `Item.finishUsingItem` → `Consumable.onConsume`: a fox that finishes a
/// chorus fruit takes `TeleportRandomlyConsumeEffect`'s teleport, with its
/// own sound and the portal trail (level event 2017).
#[test]
#[ignore = "daily"]
fn a_chorus_fruit_carries_the_fox_to_free_ground() {
    let ran = with_built_test_world(
        &[],
        |world, registry| {
            for (cx, cz) in [
                (-1, -1),
                (-1, 0),
                (-1, 1),
                (0, -1),
                (0, 0),
                (0, 1),
                (1, -1),
                (1, 0),
                (1, 1),
            ] {
                world.chunks.insert(
                    (cx, cz),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(cx, cz)),
                );
            }
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in -16..32 {
                for z in -16..32 {
                    world.set(x, 0, z, stone).unwrap();
                }
            }
        },
        |w, types| {
            let kind = std::sync::Arc::new(types.types["minecraft:fox"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 1.0, 0.5), 0.0);
            m.on_ground = true;
            let velocity = Vec3::new(0.2, 0.0, -0.1);
            m.velocity = velocity;
            m.extra.set_main_hand(Some("minecraft:chorus_fruit".into()));
            // Past the 600 ticks `Fox.aiStep` waits before it finishes the item.
            m.extra.ints[TICKS_SINCE_EATEN] = 601;
            let mut events = Vec::new();
            ai_step(
                &mut m,
                w,
                &mut crate::health::TestLevel::new(0).level(),
                &mut events,
            );
            assert_ne!(m.position, Vec3::new(0.5, 1.0, 0.5), "the fruit moved it");
            // `Entity.randomTeleport` drops the drawn height by one per
            // step until the block below it is ground: just above the stone.
            assert!(
                (1.0..2.0).contains(&m.position.y),
                "it stands on the stone floor, got {}",
                m.position.y
            );
            assert_eq!(m.velocity, velocity, "randomTeleport preserves motion");
            let entity = events
                .iter()
                .position(|e| matches!(e, MobEvent::EntityEvent { event: 46, .. }))
                .unwrap();
            let game = events
                .iter()
                .position(|e| {
                    matches!(
                        e,
                        MobEvent::GameEvent {
                            event: "minecraft:teleport",
                            ..
                        }
                    )
                })
                .unwrap();
            let sound = events
                .iter()
                .position(|e| matches!(e, MobEvent::Sound("entity.fox.teleport", ..)))
                .unwrap();
            let trail = events
                .iter()
                .position(|e| matches!(e, MobEvent::LevelEvent { id: 2017, .. }))
                .unwrap();
            assert!(
                entity < game && game < sound && sound < trail,
                "the normal landing, game event, sound and trail preserve vanilla order"
            );
            assert_eq!(m.extra.main_hand_id(), None, "the fruit was eaten");
            assert_eq!(m.extra.ints[TICKS_SINCE_EATEN], 0);
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, MobEvent::Sound("entity.fox.teleport", ..))),
                "the fox's teleport sound: {events:?}"
            );
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, MobEvent::LevelEvent { id: 2017, .. })),
                "the portal trail: {events:?}"
            );
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, MobEvent::EntityEvent { event: 46, .. })),
                "entity event 46: {events:?}"
            );
            // `Consumable.onConsume` ends with `user.gameEvent(EAT)`, at the
            // fox's new position and from the fox itself.
            let eat = events.iter().position(
                |e| matches!(e, MobEvent::GameEvent { event, .. } if *event == "minecraft:eat"),
            );
            let Some(eat) = eat else {
                panic!("the eat game event: {events:?}");
            };
            assert!(
                matches!(&events[eat], MobEvent::GameEvent { at, source: 1, .. } if *at == [m.position.x, m.position.y, m.position.z]),
                "at its feet, from itself: {:?}",
                events[eat]
            );
        },
    );
    // Without the vanilla data under .local/horizon-client (CI's unit
    // tests) there is no fox to feed: the test has nothing to check.
    assert!(ran, "vanilla data is missing");
}

/// `Consumable.onConsume` runs the whole of a golden apple's consume, not
/// just its effects: the two eat sounds (the consumable's, then the food
/// component's own), `ApplyStatusEffectsConsumeEffect`'s regeneration and
/// absorption, and `GameEvent.EAT` once they are in place. Vanilla draws the
/// crumbs of `spawnItemParticles` but hands them to `Level.addParticle`,
/// which a server does nothing with.
#[test]
#[ignore = "daily"]
fn a_golden_apple_feeds_the_fox_and_posts_the_eat_event() {
    let ran = with_built_test_world(
        &[],
        |_, _| {},
        |w, types| {
            let kind = std::sync::Arc::new(types.types["minecraft:fox"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.on_ground = true;
            m.extra.set_main_hand(Some("minecraft:golden_apple".into()));
            m.extra.ints[TICKS_SINCE_EATEN] = 601;
            let mut events = Vec::new();
            ai_step(
                &mut m,
                w,
                &mut crate::health::TestLevel::new(0).level(),
                &mut events,
            );
            // `ApplyStatusEffectsConsumeEffect`: regeneration II for 100
            // ticks, then absorption for 2400.
            assert!(
                m.extra
                    .effects
                    .iter()
                    .any(|e| (e.id, e.duration, e.amplifier) == ("minecraft:regeneration", 100, 1)),
                "{:?}",
                m.extra.effects
            );
            assert!(
                m.extra
                    .effects
                    .iter()
                    .any(|e| (e.id, e.duration, e.amplifier) == ("minecraft:absorption", 2400, 0)),
                "{:?}",
                m.extra.effects
            );
            assert_eq!(m.absorption, 4.0, "a level of absorption is four halves");
            let eat_sounds: Vec<_> = events
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    matches!(e, MobEvent::SoundId(name, ..) if name == "minecraft:entity.generic.eat")
                })
                .collect();
            assert_eq!(eat_sounds.len(), 2, "{events:?}");
            let MobEvent::SoundId(_, at, volume, pitch) = eat_sounds[1].1 else {
                unreachable!()
            };
            assert_eq!(*volume, 1.0, "the food's own sound is at full volume");
            assert_eq!(*at, [0.5, 64.0, 0.5]);
            // `Mth.randomBetween`/`triangle(1.0, 0.4)`: 0.6 to 1.4.
            assert!((0.6..=1.4).contains(pitch), "its pitch is drawn: {pitch}");
            assert_eq!(m.extra.main_hand_id(), None, "the apple was eaten");
            assert_eq!(m.extra.ints[TICKS_SINCE_EATEN], 0);
            let eat = events.iter().position(
                |e| matches!(e, MobEvent::GameEvent { event, .. } if *event == "minecraft:eat"),
            );
            let Some(eat) = eat else {
                panic!("the eat game event: {events:?}");
            };
            assert!(
                eat > eat_sounds[1].0,
                "the event comes after the sounds, as vanilla's last step"
            );
            assert!(
                matches!(&events[eat], MobEvent::GameEvent { at, source: 1, .. } if *at == [0.5, 64.0, 0.5]),
                "at its feet, from itself: {:?}",
                events[eat]
            );
        },
    );
    // Without the vanilla data under .local/horizon-client (CI's unit
    // tests) there is no fox to feed: the test has nothing to check.
    assert!(ran, "vanilla data is missing");
}
#[cfg(test)]
mod alertable_tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;
    use crate::mobs::world::{test_player, with_test_world};
    use std::sync::Arc;

    /// `Fox.FoxBehaviorGoal.alertable` uses
    /// `TargetingConditions.forCombat().range(12)`, so an invisible player at
    /// eleven blocks does not keep the fox alert, while a visible one does.
    #[test]
    #[ignore = "daily"]
    fn an_invisible_player_far_away_is_not_alerting() {
        let mut outcomes = Vec::new();
        if !with_test_world(&[], |w, _| {
            for invisible in [false, true] {
                let mut world = w.clone();
                let mut p = test_player(Vec3::new(11.5, 64.0, 0.5));
                p.invisible = invisible;
                world.player = Some(p);
                let mut fox_kind = (*kind()).clone();
                fox_kind.species = Species::Fox;
                let mut fox = Mob::new(1, Arc::new(fox_kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
                fox.ai.goals.add(
                    1,
                    Perch {
                        rel: [1.0, 0.0],
                        look_time: 0,
                        looks_remaining: 0,
                    },
                );
                let mut lr = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &world,
                    level: &mut lr.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut fox.ai.goals);
                let mut ran = false;
                for _ in 0..5000 {
                    goals.tick(&mut fox, &mut cx);
                    if goals.is_running("Perch") {
                        ran = true;
                        break;
                    }
                }
                outcomes.push(ran);
                fox.ai.goals = goals;
            }
        }) {
            return;
        }
        assert_eq!(
            outcomes,
            vec![false, true],
            "a visible player at eleven keeps it alert; an invisible one does not"
        );
    }
}

mod sleep_tests {
    use super::*;
    use crate::health::TestLevel;
    use crate::mobs::sensor_scan_tests::kind;
    use crate::mobs::world::with_test_world;
    use std::sync::Arc;

    /// `Fox.FoxSleepGoal.canUse` refuses to sleep while `xxa`, `yya` or
    /// `zza` is nonzero, even when already asleep.
    #[test]
    #[ignore = "daily"]
    fn a_fox_with_movement_input_does_not_sleep() {
        let mut outcomes = Vec::new();
        if !with_test_world(&[], |w, _| {
            for moving in [false, true] {
                let mut kind = (*kind()).clone();
                kind.species = Species::Fox;
                let mut fox = Mob::new(1, Arc::new(kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
                set_flag(&mut fox, SLEEPING, true);
                if moving {
                    fox.ai.xxa = 1.0;
                }
                fox.ai.goals.add(1, Sleep { countdown: 0 });
                let mut lr = TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w,
                    level: &mut lr.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut fox.ai.goals);
                goals.tick(&mut fox, &mut cx);
                outcomes.push(goals.is_running("Sleep"));
                fox.ai.goals = goals;
            }
        }) {
            return;
        }
        assert_eq!(
            outcomes,
            vec![true, false],
            "a still fox stays asleep; a moving one does not"
        );
    }
}

fn shade(world: &mut crate::world::World, registry: &horizon_world::registry::BlockRegistry) {
    use std::sync::Arc;

    for cx in -1..=1 {
        for cz in -1..=1 {
            world
                .chunks
                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
        }
    }
    let stone = registry.default_state("minecraft:stone").unwrap();
    world.set(0, 0, 0, stone).unwrap();
    // Skylight 14 at the fox's head block (0, 2, 0): not the full
    // sky `canSeeSky` asks for, but bright enough that the animal
    // walk-target value (magic brightness - 0.5) is not negative.
    let chunk = Arc::make_mut(world.chunks.get_mut(&(0, 0)).unwrap());
    let section = Arc::make_mut(&mut chunk.sections[4]);
    let head = crate::chunk::index(0, 2, 0);
    section.light =
        crate::chunk::Light::full(&std::array::from_fn(|i| if i == head { 0xE0 } else { 0 }));
}

#[test]
#[ignore = "daily"]
fn a_fox_can_sleep_and_stay_asleep_near_either_breeder() {
    use crate::health::TestLevel;
    use crate::mobs::sensor_scan_tests::kind;
    use crate::mobs::world::test_player;
    use std::sync::Arc;

    let first = [1, 2, 3, 4];
    let second = [5, 6, 7, 8];
    let stranger = [1, 2, 3, 5];
    let ran = with_built_test_world(&[], shade, |w, _| {
        let mut world = w.clone();
        let mut fox_kind = (*kind()).clone();
        fox_kind.species = Species::Fox;
        let mut fox = Mob::new(1, Arc::new(fox_kind), Vec3::new(0.5, 1.0, 0.5), 0.0);
        trust_breeders(&mut fox, Some(first), Some(second));
        for (uuid, trusted) in [(first, true), (second, true), (stranger, false)] {
            let mut player = test_player(Vec3::new(1.5, 1.0, 0.5));
            player.uuid = uuid;
            world.player = Some(player);
            let mut level = TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut level.level(),
                events: &mut events,
            };
            let mut sleep = Sleep { countdown: 0 };
            set_flag(&mut fox, SLEEPING, false);
            assert_eq!(sleep.can_use(&mut fox, &mut cx), trusted, "{uuid:?}");
            set_flag(&mut fox, SLEEPING, true);
            assert_eq!(sleep.can_continue(&mut fox, &mut cx), trusted, "{uuid:?}");
        }
    });
    assert!(ran, "requires extracted vanilla resources");
}

/// `FoxSleepGoal.canSleep` reads `Level.isBrightOutside`: a sheltered
/// fox sleeps by overworld day, but never in a fixed-time dimension,
/// however bright its sky.
#[test]
#[ignore = "daily"]
fn a_sheltered_fox_never_sleeps_in_a_fixed_time_dimension() {
    use crate::mobs::sensor_scan_tests::kind;
    use std::sync::Arc;
    let mut outcomes = Vec::new();
    if !with_built_test_world(&[], shade, |w, _| {
        for end in [false, true] {
            let mut world = w.clone();
            if end {
                world.dimension_type =
                    horizon_world::dimension_type::DimensionFacts::vanilla("minecraft:the_end")
                        .unwrap();
            }
            let mut fox_kind = (*kind()).clone();
            fox_kind.species = Species::Fox;
            let fox = Mob::new(1, Arc::new(fox_kind), Vec3::new(0.5, 1.0, 0.5), 0.0);
            outcomes.push(Sleep { countdown: 0 }.can_sleep(&fox, &world));
        }
    }) {
        return;
    }
    assert_eq!(
        outcomes,
        vec![true, false],
        "sheltered by day it sleeps overworld-side; in the End, never"
    );
}
