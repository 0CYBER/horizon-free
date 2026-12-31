use super::*;
use crate::mobs::Damage;
use crate::mobs::finalize::base_value;
use crate::mobs::sensor_scan_tests::kind;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

/// Every vanilla horse armour item draws the `horse_body` texture its
/// `equippable.asset_id` equipment names (`items.json`, `equipment/*.json`).
#[test]
fn horse_armor_draws_its_equipment_asset_texture() {
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.4.1");
    let Ok(items) = std::fs::read(root.join("items.json")) else {
        return;
    };
    let items: serde_json::Value = serde_json::from_slice(&items).unwrap();
    let mut seen = 0;
    for (id, components) in items.as_object().unwrap() {
        let Some(item) = id
            .strip_prefix("minecraft:")
            .filter(|i| i.ends_with("_horse_armor"))
        else {
            continue;
        };
        let asset = components["minecraft:equippable"]["asset_id"]
            .as_str()
            .unwrap();
        let asset = asset.strip_prefix("minecraft:").unwrap();
        let file = root.join(format!("assets/minecraft/equipment/{asset}.json"));
        let equipment: serde_json::Value =
            serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let texture = equipment["layers"]["horse_body"][0]["texture"]
            .as_str()
            .unwrap();
        assert_eq!(
            horse_armor_asset(item),
            texture.strip_prefix("minecraft:"),
            "{id}"
        );
        seen += 1;
    }
    assert!(seen >= 6, "the vanilla horse armours: {seen}");
}

fn horse(species: Species) -> Mob {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let k = Arc::make_mut(&mut kind);
    k.species = species;
    k.max_health = 53.0;
    Mob::new(1, kind, Vec3::ZERO, 0.0)
}

/// `AbstractHorse` takes a saddled player rider's input; any other mob
/// (`Mob.getControllingPassenger`) does not, even with a saddle set, as a
/// mod mob on a wandering trader template may set it for its own saddle.
#[test]
fn only_an_abstract_horse_is_steered_by_its_saddled_player_rider() {
    for (species, expected) in [
        (Species::Horse, true),
        (Species::Donkey, true),
        (Species::Mule, true),
        (Species::SkeletonHorse, true),
        (Species::ZombieHorse, true),
        (Species::Camel, true),
        (Species::CamelHusk, true),
        (Species::Llama, true),
        (Species::TraderLlama, true),
        (Species::WanderingTrader, false),
        (Species::Villager, false),
    ] {
        let mut m = horse(species);
        m.rider = Some(Rider {
            client: true,
            steer: true, // The equipped saddle allows this species.
            ..Rider::default()
        });
        assert!(!controlled(&m), "{species:?} unsaddled");
        m.extra.set_saddled(true);
        assert_eq!(controlled(&m), expected, "{species:?} saddled");
        assert_eq!(moved_by_client(&m), expected, "{species:?} rider's client");
    }
}

#[test]
#[ignore = "daily"]
fn tame_listener_defers_the_successful_tame() {
    use horizon_core::random::{LegacyRandom, RandomSource};
    assert!(crate::mobs::world::with_test_world(&[], |world, _| {
        let seed = (0..1000)
            .find(|seed| LegacyRandom::new(*seed).next_int_bound(50) == Ok(0))
            .unwrap();
        for asks_animal_tame in [false, true] {
            let world = crate::mobs::MobWorld {
                goal_host: None,
                asks_animal_tame,
                ..world.clone()
            };
            let mut m = horse(Species::Horse);
            // A player aboard: `getFirstPassenger instanceof Player`.
            m.rider = Some(Rider::default());
            m.extra.equine_temper = 100;
            m.random = horizon_core::random::EntityRandom::own(LegacyRandom::new(seed));
            let mut test_level = crate::health::TestLevel::new(0);
            let level = &mut test_level.level();
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level,
                events: &mut events,
            };
            RunAroundLikeCrazy::new().tick(&mut m, &mut cx);
            assert_eq!(m.extra.tame, !asks_animal_tame);
            assert!(matches!(events.as_slice(), [MobEvent::Tamed { mob: 1 }]));
        }
    }));
}

/// `AbstractHorse.aiStep` grazing: `getBlockState(blockPosition().below())`
/// is the block under the feet block, `floor(y) - 1`. A horse whose feet
/// sit at a fraction of 0.6 over a grass block starts eating; grass one
/// block higher, where a `floor(y - 0.5)` probe would look, is not under
/// it and starts nothing.
#[test]
#[ignore = "daily"]
fn grazing_probes_the_block_below_the_feet_block() {
    use horizon_core::random::{EntityRandom, LegacyRandom, RandomSource};
    // `aiStep` draws `nextInt(900)` (the healing chance) before
    // `nextInt(300)` (the grazing chance).
    let seed = (0..100_000)
        .find(|seed| {
            let mut r = LegacyRandom::new(*seed);
            r.next_int_bound(900).unwrap();
            r.next_int_bound(300) == Ok(0)
        })
        .expect("a seed whose grazing draw lands");
    let eats = |grass_y: i32| {
        let mut eating = None;
        crate::mobs::world::with_built_test_world(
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
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
                let grass = registry.default_state("minecraft:grass_block").unwrap();
                let stone = registry.default_state("minecraft:stone").unwrap();
                world.set(0, grass_y, 0, grass).unwrap();
                world.set(0, 1 - grass_y, 0, stone).unwrap();
            },
            |w, _| {
                let mut m = horse(Species::Horse);
                m.position = Vec3::new(0.5, 1.6, 0.5);
                m.random = EntityRandom::own(LegacyRandom::new(seed));
                let mut events = Vec::new();
                ai_step(&mut m, w, &mut events);
                eating = Some(m.extra.flag);
            },
        );
        eating
    };
    let Some(on_grass) = eats(0) else {
        return;
    };
    assert!(
        on_grass,
        "grass under the feet block at y = 1.6 starts grazing"
    );
    assert_eq!(
        eats(1),
        Some(false),
        "grass at y = 1 is not below a horse at y = 1.6"
    );
}

/// A failed taming adds 5 to the temper, up to the species' most, and
/// throws the rider off before the angry rear.
#[test]
fn a_refused_rider_raises_the_temper_and_is_thrown() {
    let mut m = horse(Species::Horse);
    m.extra.equine_temper = 20;
    let mut events = Vec::new();
    refuse_rider(&mut m, &mut events);
    assert_eq!(m.extra.equine_temper, 25);
    assert!(matches!(events[0], MobEvent::Buck { mob: 1 }));
    assert_eq!(m.extra.counter, 20, "rears");
    m.extra.equine_temper = 98;
    refuse_rider(&mut m, &mut Vec::new());
    assert_eq!(temper(&m), max_temper(Species::Horse));
}

/// `RunAroundLikeCrazyGoal.tick`: the first passenger is not a player, so
/// the rider is ejected untamed (`ejectPassengers` + `makeMad` + event 6)
/// and no temper is rolled or added, however tameable the horse is.
#[test]
#[ignore = "daily"]
fn a_mob_rider_is_ejected_untamed_without_a_temper_roll() {
    use horizon_core::random::{LegacyRandom, RandomSource};
    assert!(crate::mobs::world::with_test_world(&[], |world, _| {
        let seed = (0..1000)
            .find(|seed| LegacyRandom::new(*seed).next_int_bound(50) == Ok(0))
            .unwrap();
        let mut m = horse(Species::Horse);
        m.extra.rider = Some(9);
        // Below the maximum, so a stray `modifyTemper(5)` cannot hide
        // behind the clamp at 100.
        m.extra.equine_temper = 20;
        m.random.set_seed(seed);
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut events = Vec::new();
        let mut cx = Cx {
            w: world,
            level,
            events: &mut events,
        };
        RunAroundLikeCrazy::new().tick(&mut m, &mut cx);
        assert!(!m.extra.tame, "a mob rider never tames the horse");
        assert_eq!(temper(&m), 20, "no temper is added either");
        assert!(
            matches!(events.first(), Some(MobEvent::Buck { mob: 1 })),
            "the rider is ejected: {events:?}"
        );
        // Independent expectation, not the `eject_rider` helper under
        // test: the buck roll, then `makeMad`'s angry-sound pitch (two
        // `next_float` draws for an adult horse; `standIfPossible`
        // draws nothing). If the ejection stops calling `makeMad`,
        // this continuation no longer matches.
        let mut probe = LegacyRandom::new(seed);
        assert_eq!(probe.next_int_bound(50).unwrap(), 0);
        probe.next_float();
        probe.next_float();
        assert_eq!(
            m.random.next_long(),
            probe.next_long(),
            "the buck roll and the ejection's draws only, no temper roll"
        );
    }));
}

/// The existing goal reads the loaded counter; only its failed attempt
/// modifies it, with the gameplay clamp. The random continuation is kept.
#[test]
#[ignore = "daily"]
fn temper_preservation_reaches_the_existing_taming_consumer() {
    use horizon_core::random::LegacyRandom;
    let ran = crate::mobs::world::with_test_world(&[], |w, types| {
        let kinds = types
            .types
            .iter()
            .map(|(n, k)| (n.clone(), Arc::new(k.clone())))
            .collect();
        for (name, max) in [("llama", 30), ("trader_llama", 30), ("horse", 100)] {
            for value in [1000, -7] {
                let raw = horizon_core::nbt::Tag::compound([
                    (
                        "id",
                        horizon_core::nbt::Tag::String(format!("minecraft:{name}").as_str().into()),
                    ),
                    ("Temper", horizon_core::nbt::Tag::Int(value)),
                    ("Pos", crate::save::doubles(&[0.5, 200.0, 0.5])),
                ]);
                let mut m = crate::entity_nbt::mob_from_nbt(&raw, &kinds, 7, None).unwrap();
                m.rider = Some(Rider::default());
                let seed = (0..10_000)
                    .find(|&seed| LegacyRandom::new(seed).next_int_bound(50).unwrap() == 0)
                    .unwrap();
                m.random.set_seed(seed);
                let mut expected = m.random.clone();
                assert_eq!(expected.next_int_bound(50).unwrap(), 0);
                expected.next_int_bound(max).unwrap();
                let mut test_level = crate::health::TestLevel::new(1);
                let mut events = Vec::new();
                RunAroundLikeCrazy::new().tick(
                    &mut m,
                    &mut Cx {
                        w,
                        level: &mut test_level.level(),
                        events: &mut events,
                    },
                );
                assert_eq!(m.extra.tame, value == 1000);
                if value < 0 {
                    expected.next_float();
                    expected.next_float();
                    assert!(
                        events
                            .iter()
                            .any(|e| matches!(e, MobEvent::Buck { mob: 7 }))
                    );
                } else {
                    assert!(
                        events
                            .iter()
                            .any(|e| matches!(e, MobEvent::Tamed { mob: 7 }))
                    );
                }
                assert_eq!(
                    m.random.next_long(),
                    expected.next_long(),
                    "{name}: RNG continuation"
                );
                let saved = crate::entity_nbt::mob_to_nbt(&m, [93, 0, 0, 1], None, None, |_| None);
                assert_eq!(
                    saved.get("Temper"),
                    Some(&horizon_core::nbt::Tag::Int(if value < 0 {
                        0
                    } else {
                        1000
                    })),
                    "{name}: actual goal uses the same modeled temper"
                );
            }
        }
    });
    assert!(ran, "the consumer test must actually run");
}

#[test]
fn temper_preservation_modification_keeps_limits_and_java_overflow() {
    for (species, name) in [
        (Species::Llama, "minecraft:llama"),
        (Species::TraderLlama, "minecraft:trader_llama"),
        (Species::Horse, "minecraft:horse"),
    ] {
        let mut m = equine(7, species, name);
        m.extra.variant3 = 217;
        let max = max_temper(species);
        for (value, amount, expected) in [
            (-7, 5, 0),
            (max - 1, 5, max),
            (1000, 5, max),
            (i32::MAX, 5, 0),
            (i32::MIN, -1, max),
        ] {
            m.extra.equine_temper = value;
            assert_eq!(temper(&m), value);
            assert_eq!(modify_temper(&mut m, amount), expected);
            assert_eq!(m.extra.equine_temper, expected);
            assert_eq!(m.extra.variant3, 217, "unrelated byte is untouched");
        }
    }
    // Camels inherit the same AbstractHorse counter: loaded unclamped,
    // clamped only by a modification.
    for (species, name) in [
        (Species::Camel, "minecraft:camel"),
        (Species::CamelHusk, "minecraft:camel_husk"),
    ] {
        let mut m = equine(7, species, name);
        let raw = horizon_core::nbt::Tag::compound([
            ("id", horizon_core::nbt::Tag::String(name.into())),
            ("Pos", crate::save::doubles(&[0.5, 200.0, 0.5])),
            ("Temper", horizon_core::nbt::Tag::Int(1000)),
        ]);
        let kinds = [(name.into(), m.kind.clone())].into();
        let decoded = crate::entity_nbt::mob_from_nbt(&raw, &kinds, 7, None).unwrap();
        assert_eq!(decoded.extra.equine_temper, 1000);
        assert_eq!(temper(&decoded), 1000);
        m.extra.variant3 = 97;
        m.extra.equine_temper = 98;
        assert_eq!(modify_temper(&mut m, 5), 100);
        assert_eq!(m.extra.equine_temper, 100);
        assert_eq!(m.extra.variant3, 97, "unrelated byte is untouched");
    }
}

/// The rolled health is the attribute's base, which the server syncs: a
/// rider's client draws the horse's hearts from it, not the type's 53.
#[test]
fn rolled_health_and_speed_are_attribute_bases() {
    for species in [Species::Horse, Species::Donkey, Species::Mule] {
        let mut m = horse(species);
        finalize(&mut m, &mut horizon_core::random::LegacyRandom::new(0));
        assert!((15.0..=30.0).contains(&m.attrs.max_health));
        assert_eq!(
            base_value(&m, Attr::MaxHealth),
            f64::from(m.attrs.max_health)
        );
        assert_eq!(m.health, m.attrs.max_health);
    }
    let mut m = horse(Species::Horse);
    finalize(&mut m, &mut horizon_core::random::LegacyRandom::new(0));
    assert_eq!(base_value(&m, Attr::MovementSpeed), m.attrs.speed);
}

fn equine(id: u32, species: Species, name: &str) -> Mob {
    let mut kind = kind();
    let k = Arc::make_mut(&mut kind);
    k.id = name.into();
    k.species = species;
    k.max_health = 30.0;
    Mob::new(id, kind, Vec3::new(f64::from(id), 64.0, 0.0), 0.0)
}
/// Hits `n` fresh mobs of a species once each; how many reared.
fn rears(level: &mut crate::health::DamageLevel<'_>, species: Species, name: &str, n: u32) -> u32 {
    (1..=n)
        .filter(|&id| {
            let mut m = equine(id, species, name);
            assert!(m.damage(level, 1.0, Damage::player([0.0, 64.0, 0.0])));
            m.extra.counter == 20
        })
        .count() as u32
}

#[test]
fn a_hurt_horse_rears_one_hit_in_three() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    // AbstractHorse.hurtServer: nextInt(3) == 0 -> standIfPossible (#3432).
    let n = rears(level, Species::Horse, "minecraft:horse", 300);
    assert!((60..=140).contains(&n), "{n} of 300 hits reared");
}

#[test]
fn a_synched_rear_lasts_until_the_flag_goes() {
    // The mount a client drives ticks `stand_tick` itself; the synched
    // standing flag, not that counter, decides when the rear is over.
    let mut m = equine(1, Species::Donkey, "minecraft:donkey");
    set_flags(&mut m, 32);
    for _ in 0..25 {
        stand_tick(&mut m);
        animate(&mut m);
    }
    assert!(m.extra.counter > 0, "still standing");
    assert_eq!(m.anim.v[STAND], 1.0);
    set_flags(&mut m, 4);
    assert_eq!(m.extra.counter, 0);
    stand_tick(&mut m);
    animate(&mut m);
    assert!(m.anim.v[STAND] < 1.0, "falls once the flag is gone");
}

#[test]
fn a_fed_horses_mouth_stays_open_thirty_ticks() {
    let mut m = equine(1, Species::Horse, "minecraft:horse");
    m.anim.v[MOUTH] = 1.0;
    for _ in 0..29 {
        animate(&mut m);
    }
    assert!(m.anim.v[MOUTH] > 0.0, "still open at 29 ticks");
    animate(&mut m);
    animate(&mut m);
    assert_eq!(m.anim.v[MOUTH], 0.0, "shut by 31 ticks");
}

#[test]
fn the_rear_ends_after_twenty_ticks() {
    // AbstractHorse.tick: standCounter runs down, then clearStanding.
    let mut m = equine(1, Species::Horse, "minecraft:horse");
    stand_if_possible(&mut m);
    for _ in 0..19 {
        stand_tick(&mut m);
    }
    assert!(m.extra.counter > 0);
    stand_tick(&mut m);
    assert_eq!(m.extra.counter, 0);
}

/// `Llama.isImmobile` is `isDeadOrDying() || isEating()`: an eating llama
/// runs no goals, and a llama does not stand (#18677).
#[test]
fn an_eating_llama_is_immobile() {
    for (species, id) in [
        (Species::Llama, "minecraft:llama"),
        (Species::TraderLlama, "minecraft:trader_llama"),
    ] {
        let mut m = equine(1, species, id);
        assert!(!immobile(&m), "{id}");
        m.extra.flag = true;
        assert!(immobile(&m), "{id} eating");
        m.extra.flag = false;
        m.extra.counter = 5;
        assert!(!immobile(&m), "{id} has no standing");
    }
}

/// `AbstractHorse.isImmobile` is `isEating() || isStanding()` with no
/// rider exception: a saddled horse steered by its rider is immobile
/// while it eats or rears all the same (its input is taken before the
/// zeroing, in `applyInput`).
#[test]
fn a_ridden_horse_eating_or_rearing_is_immobile() {
    let mut m = equine(1, Species::Horse, "minecraft:horse");
    m.rider = Some(Rider::default());
    m.extra.set_saddled(true);
    assert!(controlled(&m), "the rider steers it");
    assert!(!immobile(&m), "at rest");
    m.extra.flag = true;
    assert!(immobile(&m), "eating under its rider");
    m.extra.flag = false;
    m.extra.counter = 5;
    assert!(immobile(&m), "rearing under its rider");
}

#[test]
fn llamas_and_camels_never_rear_when_hurt() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    // Llama and Camel: canPerformRearing is false.
    assert_eq!(rears(level, Species::Llama, "minecraft:llama", 60), 0);
    assert_eq!(rears(level, Species::Camel, "minecraft:camel", 60), 0);
}

/// `SkeletonHorse.getSwimSound`: an undead horse has its own water sounds,
/// and one with someone on it counts its water steps on the same
/// `gallopSoundCounter` its hoof steps use - five splashes, then a gallop
/// through the water every third step and a swim sound in between.
#[test]
fn a_skeleton_horse_splashes_and_swims_with_its_own_sounds() {
    let sound = |m: &mut Mob| crate::mobs::ai::swim_sound(m);
    let mut m = equine(1, Species::SkeletonHorse, "minecraft:skeleton_horse");
    // In the water it swims; every other animal's default is the generic
    // splash (Entity.getSwimSound).
    m.on_ground = false;
    assert_eq!(sound(&mut m), "entity.skeleton_horse.swim");
    // Standing on the ground with nobody on it, it splashes.
    m.on_ground = true;
    assert_eq!(sound(&mut m), "entity.skeleton_horse.step_water");
    m.extra.rider = Some(9);
    let ridden: Vec<&str> = (0..9).map(|_| sound(&mut m)).collect();
    assert_eq!(
        ridden,
        [
            "entity.skeleton_horse.step_water",
            "entity.skeleton_horse.step_water",
            "entity.skeleton_horse.step_water",
            "entity.skeleton_horse.step_water",
            "entity.skeleton_horse.step_water",
            "entity.skeleton_horse.gallop_water",
            "entity.skeleton_horse.swim",
            "entity.skeleton_horse.swim",
            "entity.skeleton_horse.gallop_water",
        ]
    );
    assert_eq!(m.ai.steps.gallop, 9);
    // A plain horse keeps the generic splash.
    let mut horse = equine(2, Species::Horse, "minecraft:horse");
    assert_eq!(sound(&mut horse), "entity.generic.swim");
}

/// `SkeletonHorse.playSwimSound`: 0.3 on the ground, and no more than 0.1
/// in the water, where every other animal keeps the volume
/// `waterSwimSound` works out from its speed.
#[test]
fn a_skeleton_horses_splash_is_quiet_in_the_water() {
    let mut m = equine(1, Species::SkeletonHorse, "minecraft:skeleton_horse");
    m.on_ground = true;
    assert_eq!(swim_volume(&m, 0.35), 0.3);
    m.on_ground = false;
    assert_eq!(swim_volume(&m, 0.35), 0.1);
    assert_eq!(swim_volume(&m, 1.0), 0.1);
    assert!((swim_volume(&m, 0.001) - 0.025).abs() < 1.0e-6);
    let mut horse = equine(2, Species::Horse, "minecraft:horse");
    horse.on_ground = false;
    assert_eq!(swim_volume(&horse, 0.35), 0.35);
}

/// `RunAroundLikeCrazyGoal.canUse`: `isVehicle()` is any rider, so an
/// untamed horse with a mob on its back bolts; a zombie horse with a mob
/// rider is `isMobControlled()` and does not.
#[test]
#[ignore = "daily"]
fn a_mob_riding_an_untamed_horse_starts_the_bolt() {
    use crate::mobs::world::with_built_test_world;
    let mut horse = horse(Species::Horse);
    horse.position = Vec3::new(0.5, 1.0, 0.5);
    horse.on_ground = true;
    horse.extra.rider = Some(9);
    let mut zombie = zombie_horse();
    zombie.extra.rider = Some(9);
    let mut outcomes = Vec::new();
    if !with_built_test_world(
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
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in -16..32 {
                for z in -16..32 {
                    world.set(x, 0, z, stone).unwrap();
                }
            }
        },
        |w, _| {
            let mut lr = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut lr.level(),
                events: &mut events,
            };
            for m in [&mut horse, &mut zombie] {
                m.ai.goals.add(1, RunAroundLikeCrazy::new());
                let mut goals = std::mem::take(&mut m.ai.goals);
                goals.tick(m, &mut cx);
                outcomes.push(goals.is_running("RunAroundLikeCrazy"));
                m.ai.goals = goals;
            }
        },
    ) {
        return;
    }
    assert_eq!(
        outcomes,
        vec![true, false],
        "a mob-ridden horse bolts; a mob-ridden zombie horse is controlled"
    );
}

/// `ZombieHorse.addBehaviourGoals` tempts with `#minecraft:zombie_horse_food`,
/// which `VanillaItemTagsProvider` fills with the red mushroom alone
/// (`ZombieHorse.isFood` reads the same tag): a player holding one tempts a
/// zombie horse, one holding its family's wheat does not.
#[test]
fn a_red_mushroom_tempts_a_zombie_horse() {
    use crate::mobs::world::{test_player, with_test_world};
    let tempted = |hand: &str| -> Option<bool> {
        let mut out = None;
        let ran = with_test_world(&[], |w, types| {
            let mut world = w.clone();
            let mut p = test_player(Vec3::new(5.5, 64.0, 0.5));
            p.main_hand = Some(hand.into());
            world.player = Some(p);
            let kind = Arc::new(types.types["minecraft:zombie_horse"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            register(&mut m);
            m.on_ground = true;
            let mut lr = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut lr.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut m.ai.goals);
            goals.tick(&mut m, &mut cx);
            out = Some(goals.is_running("Tempt"));
            m.ai.goals = goals;
        });
        let _ = ran;
        out
    };
    let Some(mushroom) = tempted("minecraft:red_mushroom") else {
        return;
    };
    assert!(mushroom, "a red mushroom tempts a zombie horse");
    assert_eq!(
        tempted("minecraft:wheat"),
        Some(false),
        "wheat is horse food, not zombie horse food"
    );
}

/// The zombie-horse half of the test above, built like `horse`.
fn zombie_horse() -> Mob {
    let mut m = horse(Species::ZombieHorse);
    m.position = Vec3::new(0.5, 1.0, 0.5);
    m.on_ground = true;
    m
}

/// `ItemBasedSteering.boost` draws `nextIntBetweenInclusive(140, 700)`: the totals are
/// what vanilla 26.4.1's `LegacyRandomSource` answers for these seeds, both ends included.
#[test]
fn a_steering_boost_lasts_as_long_as_vanillas() {
    use horizon_core::random::{EntityRandom, LegacyRandom};
    for (seed, total) in [(0, 668), (1, 155), (2, 570), (626, 140), (74, 700)] {
        let mut pig = horse(Species::Pig);
        pig.random = EntityRandom::own(LegacyRandom::new(seed));
        assert!(
            boost(&mut pig),
            "seed {seed}: a resting pig takes the boost"
        );
        assert_eq!(pig.extra.counter2, total, "seed {seed}");
        assert!(
            !boost(&mut pig),
            "seed {seed}: a boosting pig refuses another"
        );
        assert_eq!(
            pig.extra.counter2, total,
            "seed {seed}: the first boost stands"
        );
    }
}
