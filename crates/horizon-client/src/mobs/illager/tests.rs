use super::*;
use crate::mobs::Species;
use crate::mobs::sensor_scan_tests::kind;
use std::sync::Arc;

fn evoker(spell: u8) -> Mob {
    let mut kind = kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:evoker".into();
    k.species = Species::Evoker;
    let mut m = Mob::new(1, kind, Vec3::new(10.0, 64.0, -5.0), 0.0);
    m.extra.variant2 = spell;
    m.body_yaw = 90.0;
    m.age = 7;
    m
}

/// `SpellcasterIllager.tick`: two coloured particles at the hands while a
/// spell is cast, none otherwise; the colours are `IllagerSpell.spellColor`.
#[test]
fn a_casting_evoker_has_a_particle_in_each_hand() {
    let mut events = Vec::new();
    cast_particles(&evoker(0), &mut events);
    assert!(events.is_empty());
    for (id, want) in [
        (1, [0.7, 0.7, 0.8]),
        (2, [0.4, 0.3, 0.35]),
        (3, [0.7, 0.5, 0.2]),
        (4, [0.3, 0.3, 0.8]),
        (5, [0.1, 0.1, 0.2]),
    ] {
        events.clear();
        cast_particles(&evoker(id), &mut events);
        assert_eq!(events.len(), 2);
        let hands: Vec<([f64; 3], [f32; 3])> = events
            .iter()
            .map(|e| match e {
                MobEvent::ParticleColored { at, color } => (*at, *color),
                _ => panic!("not a coloured particle"),
            })
            .collect();
        assert_eq!(hands[0].1, want);
        assert_eq!(hands[1].1, want);
        // Both at y + 1.8, mirrored about the mob, 0.6 away.
        assert!((hands[0].0[1] - 65.8).abs() < 1e-9);
        assert!((hands[0].0[0] + hands[1].0[0] - 20.0).abs() < 1e-9);
        assert!((hands[0].0[2] + hands[1].0[2] + 10.0).abs() < 1e-9);
        let (dx, dz) = (hands[0].0[0] - 10.0, hands[0].0[2] + 5.0);
        assert!((dx.hypot(dz) - 0.6).abs() < 1e-6);
    }
}

/// `EvokerRenderer`'s `ItemInHandLayer` submits the held item only while
/// `isCastingSpell` (the casting data above 0): an equipped evoker at
/// rest shows empty hands.
#[test]
fn an_evoker_shows_its_item_only_while_casting() {
    assert!(!shows_item(&evoker(0)));
    assert!(shows_item(&evoker(2)));
}

/// `CrossbowItem.shootProjectile`: `distanceToTarget * 0.2F` widens the
/// float (at 16 blocks the lift is 3.200000047683716, not 3.2), and the
/// aim point is `getY(0.3333333333333333)`, a multiply, not a divide.
#[test]
fn crossbow_aim_matches_vanilla_widening() {
    let lift = crossbow_aim_dy(0.0, 0.0, 0.0, 16.0);
    assert_eq!(lift.to_bits(), 0x4009_9999_a000_0000);
    assert_eq!(lift, 3.200000047683716);
    // Height 0.01: vanilla's multiply by 0.3333333333333333 lands one ulp
    // below the division by 3.
    let third = crossbow_aim_dy(0.0, 0.0, 0.01, 0.0);
    assert_eq!(third.to_bits(), 0x3f6b_4e81_b4e8_1b4e);
}

#[test]
#[ignore = "daily"]
fn spellcasters_remember_an_unseen_player() {
    use crate::mobs::world::{test_player, with_test_world};
    let ran = with_test_world(&[], |w, types| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(3.5, 64.0, 0.5)));
        for name in [
            "minecraft:evoker",
            "minecraft:illusioner",
            "minecraft:pillager",
        ] {
            let kind = Arc::new(types.types[name].clone());
            let mut mob = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            let mut goals = std::mem::take(&mut mob.ai.targets);
            let mut events = Vec::new();
            let mut test_level = crate::health::TestLevel::new(0);
            let mut cx = Cx {
                w: &w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            for _ in 0..100 {
                mob.ai.seen_cache.clear();
                goals.tick(&mut mob, &mut cx);
                if mob.ai.target.is_some() {
                    break;
                }
            }
            assert_eq!(mob.ai.target, Some(Who::Player), "{name} acquired player");
            let limit = if name == "minecraft:pillager" {
                30
            } else {
                150
            };
            for _ in 0..limit {
                mob.ai.seen_cache = vec![(Who::Player, false)];
                goals.tick(&mut mob, &mut cx);
                assert_eq!(mob.ai.target, Some(Who::Player), "{name} lost player early");
            }
            mob.ai.seen_cache = vec![(Who::Player, false)];
            goals.tick(&mut mob, &mut cx);
            assert_eq!(mob.ai.target, None, "{name} should forget player");
        }
    });
    // Without the vanilla data under .local/horizon-client the world
    // cannot be built: the test has nothing to check.
    assert!(ran, "vanilla data is missing");
}

fn pillager() -> Mob {
    let mut kind = kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:pillager".into();
    k.species = Species::Pillager;
    Mob::new(1, kind, Vec3::ZERO, 0.0)
}

/// `CrossbowItem.setCharged`: the arrow lives in the stack's components,
/// and the model draws whatever the stack carries.
#[test]
fn a_charged_crossbow_carries_its_arrow() {
    let mut m = pillager();
    m.extra
        .set_main_hand_stack(Some(ItemStack::new("minecraft:crossbow", 1)));
    set_crossbow_charged(&mut m, true);
    let stack = m.extra.main_hand_stack().unwrap();
    let charged = &stack.data().unwrap().charged;
    assert_eq!(charged.len(), 1);
    assert_eq!(&*charged[0].item, "minecraft:arrow");
    set_crossbow_charged(&mut m, false);
    assert!(
        m.extra
            .main_hand_stack()
            .unwrap()
            .data()
            .unwrap()
            .charged
            .is_empty()
    );
}

/// `RangedCrossbowAttackGoal` plays nothing itself: the item's
/// `CrossbowItem.onUseTick` plays the start and middle sounds on Players
/// at volume 0.5 and pitch 1 when the charge is 20 % and 50 % done
/// (Quick Charge has its own start sound and no middle one), and the
/// load and the shot (`shootProjectile`, pitch 1 for one arrow) on the
/// mob's own Hostile source.
#[test]
#[ignore = "daily"]
fn a_pillager_s_crossbow_sounds_like_the_item_as_it_charges_and_fires() {
    use crate::mobs::world::{test_player, with_test_world};
    use mod_api::SoundSource::{Hostile, Players};
    // (Quick Charge level, charge ticks, sounds by tick of the charge).
    let cases: [(u32, i32, Vec<(i32, &str)>); 2] = [
        (
            0,
            25,
            vec![
                (6, "item.crossbow.loading_start"),
                (14, "item.crossbow.loading_middle"),
            ],
        ),
        (3, 10, vec![(3, "item.crossbow.quick_charge_3")]),
    ];
    let ran = with_test_world(&[], |w, types| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(4.5, 64.0, 0.5)));
        for (quick_charge, charge, want) in &cases {
            let kind = Arc::new(types.types["minecraft:pillager"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.extra
                .set_main_hand_stack(Some(ItemStack::new("minecraft:crossbow", 1)));
            if *quick_charge > 0 {
                crate::mobs::gear::set(
                    &mut m,
                    crate::mobs::gear::MAIN,
                    vec![("minecraft:quick_charge".into(), *quick_charge)],
                );
            }
            m.ai.target = Some(Who::Player);
            let mut goal = CrossbowAttack::new(1.0, 8.0);
            let mut test_level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut charging_tick = 0;
            let mut heard = Vec::new();
            let mut loaded = None;
            let mut shot = None;
            for _ in 0..200 {
                m.ai.seen_cache = vec![(Who::Player, true)];
                let was_charging = goal.state == Crossbow::Charging;
                events.clear();
                goal.tick(
                    &mut m,
                    &mut Cx {
                        w: &w,
                        level: &mut test_level.level(),
                        events: &mut events,
                    },
                );
                if was_charging {
                    charging_tick += 1;
                }
                for e in events.drain(..) {
                    match e {
                        MobEvent::SourcedSound(s, source, _, volume, pitch)
                            if s.starts_with("item.crossbow.loading_")
                                || s.starts_with("item.crossbow.quick_charge") =>
                        {
                            assert_eq!((source, volume, pitch), (Players, 0.5, 1.0), "{s}");
                            heard.push((charging_tick, s));
                        }
                        MobEvent::SourcedSound("item.crossbow.shoot", source, _, _, pitch) => {
                            shot = Some((source, pitch));
                        }
                        MobEvent::Sound(s, ..) if s.starts_with("item.crossbow") => {
                            panic!("{s} without the item's source")
                        }
                        MobEvent::CrossbowLoad { source, .. } => {
                            loaded = Some((charging_tick, source));
                        }
                        _ => {}
                    }
                }
                if shot.is_some() {
                    break;
                }
            }
            assert_eq!(&heard, want, "quick charge {quick_charge}");
            assert_eq!(
                loaded,
                Some((*charge, Hostile)),
                "quick charge {quick_charge}"
            );
            assert_eq!(shot, Some((Hostile, 1.0)), "quick charge {quick_charge}");
        }
    });
    assert!(ran, "vanilla data is missing");
}

/// `ProjectileUtil.getWeaponHoldingHand`: a crossbow in the off hand (the
/// main hand holding something else) is charged there, and the main hand
/// keeps its item; with crossbows in both hands the main hand is the
/// weapon hand.
#[test]
fn an_offhand_crossbow_is_the_weapon_hand() {
    let off = horizon_items::equipment::OFFHAND;
    let charged = |m: &Mob, slot: usize| {
        m.extra
            .slot_stack(slot)
            .and_then(|s| s.data())
            .map_or(0, |d| d.charged.len())
    };
    let mut m = pillager();
    m.extra
        .set_main_hand_stack(Some(ItemStack::new("minecraft:iron_sword", 1)));
    m.extra
        .set_slot_stack(off, Some(ItemStack::new("minecraft:crossbow", 1)));
    assert!(holding_crossbow(&m));
    assert_eq!(arm_pose(&m), ArmPose::CrossbowHold);
    set_crossbow_charged(&mut m, true);
    assert_eq!(charged(&m, off), 1, "the off-hand crossbow took the arrow");
    assert_eq!(
        &*m.extra.main_hand_stack().unwrap().item,
        "minecraft:iron_sword"
    );
    set_crossbow_charged(&mut m, false);
    assert_eq!(charged(&m, off), 0);
    m.extra
        .set_main_hand_stack(Some(ItemStack::new("minecraft:crossbow", 1)));
    set_crossbow_charged(&mut m, true);
    assert_eq!(
        charged(&m, horizon_items::equipment::MAINHAND),
        1,
        "both hands loaded: the main hand charges"
    );
    assert_eq!(charged(&m, off), 0);
}

/// A pillager whose crossbow sits in its off hand enters the crossbow
/// goal and fires from it: the shot's weapon is the off-hand crossbow,
/// its Piercing comes from that hand, and firing leaves the arrow with
/// the crossbow, not the main hand.
#[test]
#[ignore = "daily"]
fn an_offhand_crossbow_pillager_enters_the_goal_and_shoots() {
    use crate::mobs::world::{test_player, with_test_world};
    let ran = with_test_world(&[], |w, types| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(4.5, 64.0, 0.5)));
        let kind = Arc::new(types.types["minecraft:pillager"].clone());
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.extra
            .set_main_hand_stack(Some(ItemStack::new("minecraft:iron_sword", 1)));
        m.extra.set_slot_stack(
            horizon_items::equipment::OFFHAND,
            Some(ItemStack::new("minecraft:crossbow", 1)),
        );
        crate::mobs::gear::upgrade(&mut m, crate::mobs::gear::OFF, "minecraft:piercing", 2);
        m.ai.target = Some(Who::Player);
        let mut goal = CrossbowAttack::new(1.0, 8.0);
        let mut test_level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        assert!(
            goal.can_use(
                &mut m,
                &mut Cx {
                    w: &w,
                    level: &mut test_level.level(),
                    events: &mut events,
                },
            ),
            "off-hand crossbow starts the goal"
        );
        let mut fired_from = None;
        let mut pierce = None;
        for _ in 0..300 {
            m.ai.seen_cache = vec![(Who::Player, true)];
            events.clear();
            goal.tick(
                &mut m,
                &mut Cx {
                    w: &w,
                    level: &mut test_level.level(),
                    events: &mut events,
                },
            );
            if let Some(MobEvent::CrossbowShot { arrow, .. }) = events
                .iter()
                .find(|e| matches!(e, MobEvent::CrossbowShot { .. }))
            {
                fired_from = arrow
                    .arrow
                    .as_ref()
                    .and_then(|a| a.fired_from_weapon.as_ref().map(|s| s.item.clone()));
                pierce = Some(arrow.bonus.pierce);
                break;
            }
        }
        assert_eq!(
            fired_from.as_deref(),
            Some("minecraft:crossbow"),
            "the shot came from the off-hand crossbow"
        );
        assert_eq!(pierce, Some(2), "Piercing reads the off-hand crossbow");
        let off_stack = m
            .extra
            .slot_stack(horizon_items::equipment::OFFHAND)
            .unwrap();
        assert!(
            off_stack.data().is_none_or(|d| d.charged.is_empty()),
            "firing spent the loaded arrow"
        );
        assert_eq!(
            &*m.extra.main_hand_stack().unwrap().item,
            "minecraft:iron_sword",
            "the main hand kept its sword"
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// A piglin's fight activity pairs the brain `CrossbowAttack`
/// behaviour with `SetWalkTargetFromAttackTargetIfTargetOutOfReach`:
/// it starts charging within the crossbow's range (8) while the walk
/// target still stands, and the walk stops one block inside that
/// (`isWithinAttackRange` margin 1), so seven and a half blocks out it
/// charges and walks, and six blocks out it stands charging. Vanilla's
/// `closerThan` is strict at both ends: exactly eight blocks out does
/// not charge, and exactly seven still walks (the navigation path is
/// still set) — the walk stops only strictly inside seven.
#[test]
#[ignore = "daily"]
fn the_piglin_crossbow_charges_while_walking_in_and_stops_at_seven_blocks() {
    use crate::mobs::world::{test_player, with_built_test_world};
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        let stone = registry.default_state("minecraft:stone").unwrap();
        for cx in -1..2 {
            for cz in -1..2 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        for bx in -4..16 {
            for bz in -4..5 {
                world.set(bx, 63, bz, stone).unwrap();
            }
        }
    };
    let ran = with_built_test_world(&[], build, |w, types| {
        let kind = Arc::new(types.types["minecraft:piglin"].clone());
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.on_ground = true;
        m.extra
            .set_main_hand_stack(Some(ItemStack::new("minecraft:crossbow", 1)));
        m.ai.target = Some(Who::Player);
        let mut goal = crossbow_goal(1.0, 8.0);
        let mut test_level = crate::health::TestLevel::new(0);
        // Exactly eight blocks out: `closerThan(8)` is false, so no
        // charge yet, but the walk target stands — a navigation path
        // to the player is taken. (This first tick is the one that
        // calls `nav_move_to_entity`.)
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(8.5, 64.0, 0.5)));
        m.ai.seen_cache = vec![(Who::Player, true)];
        let mut events = Vec::new();
        goal.tick(
            &mut m,
            &mut Cx {
                w: &w,
                level: &mut test_level.level(),
                events: &mut events,
            },
        );
        assert_eq!(
            goal.state,
            Crossbow::Uncharged,
            "exactly eight blocks is not closerThan(8): no charge"
        );
        assert!(
            m.ai.nav.path.is_some(),
            "the walk target stands at eight blocks"
        );
        // Seven and a half blocks out: inside the charge range, outside
        // the walk-stop range.
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(8.0, 64.0, 0.5)));
        m.ai.seen_cache = vec![(Who::Player, true)];
        goal.tick(
            &mut m,
            &mut Cx {
                w: &w,
                level: &mut test_level.level(),
                events: &mut events,
            },
        );
        assert_eq!(
            goal.state,
            Crossbow::Charging,
            "charging starts at 7.5 blocks"
        );
        assert!(m.ai.nav.path.is_some(), "the walk target still stands");
        // Exactly seven blocks out: `closerThan(7)` is false, so the
        // walk target still stands (stopping it would clear the path).
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(7.5, 64.0, 0.5)));
        m.ai.seen_cache = vec![(Who::Player, true)];
        let mut events = Vec::new();
        goal.tick(
            &mut m,
            &mut Cx {
                w: &w,
                level: &mut test_level.level(),
                events: &mut events,
            },
        );
        assert_eq!(goal.state, Crossbow::Charging, "still charging");
        assert!(
            m.ai.nav.path.is_some(),
            "exactly seven blocks is not closerThan(7): the walk stands"
        );
        // Six blocks out: the walk stops (the goal rests it), charging
        // goes on.
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(6.5, 64.0, 0.5)));
        m.ai.seen_cache = vec![(Who::Player, true)];
        let mut events = Vec::new();
        goal.tick(
            &mut m,
            &mut Cx {
                w: &w,
                level: &mut test_level.level(),
                events: &mut events,
            },
        );
        assert_eq!(goal.state, Crossbow::Charging, "still charging");
        assert!(
            m.ai.nav.path.is_none(),
            "the walk stopped inside seven blocks"
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// A shot crossbow keeps its stack; only the loaded arrow goes.
#[test]
fn charging_leaves_anything_but_a_crossbow_alone() {
    let mut m = pillager();
    m.extra
        .set_main_hand_stack(Some(ItemStack::new("minecraft:iron_sword", 1)));
    set_crossbow_charged(&mut m, true);
    assert!(
        m.extra
            .main_hand_stack()
            .unwrap()
            .data()
            .is_none_or(|d| d.charged.is_empty())
    );
    assert!(
        m.extra
            .slot_stack(horizon_items::equipment::OFFHAND)
            .is_none(),
        "the empty off hand stays empty"
    );
}
/// `EvokerAttackSpellGoal.createSpellEntity` asks the block below for a
/// sturdy up face, not for a full cube. Soul sand is 14/16 high and still
/// supports a fang, which a full-collision test drops into the block.
#[test]
#[ignore = "daily"]
fn a_fang_stands_on_a_soul_sand_floor() {
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        let stone = registry.default_state("minecraft:stone").unwrap();
        let soul_sand = registry.default_state("minecraft:soul_sand").unwrap();
        for cx in -1..1 {
            for cz in -1..1 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        for x in -4..4 {
            for z in -4..4 {
                world.set(x, 63, z, stone).unwrap();
            }
        }
        world.set(0, 64, 0, soul_sand).unwrap();
    };
    let ran = crate::mobs::world::with_built_test_world(&[], build, |w, _| {
        // An evoker standing on the soul sand has its feet at 64.875, so
        // the cast asks for a floor from 65 down: the soul sand at 64 is
        // the first sturdy block and the fang sits at 65.
        assert_eq!(fang_floor(w, 0.5, 0.5, 64.0, 65.875), Some(65.0));
    });
    assert!(ran, "vanilla data is missing");
}

/// `Vindicator.setCustomName` latches `isJohnny` the first time the name is
/// `Johnny`, and nothing clears it: the Johnny goal keeps attacking every
/// living entity after the mob is renamed, and `addAdditionalSaveData`
/// saves the flag (only when set) so a reload keeps it. Horizon read the live name each
/// tick and saved no flag, so a renamed vindicator stopped, and a reloaded
/// one that was named Johnny but is now Bob never started.
#[test]
fn a_vindicator_that_was_named_johnny_stays_johnny() {
    use horizon_core::nbt::Tag;
    let mut m = Mob::new(
        1,
        {
            let mut kind = kind();
            let k = Arc::make_mut(&mut kind);
            k.id = "minecraft:vindicator".into();
            k.species = Species::Vindicator;
            kind
        },
        Vec3::new(0.5, 64.0, 0.5),
        0.0,
    );
    assert_eq!(i8::from(m.extra.johnny), 0, "a vindicator with no name");
    m.custom_name = Some("Bob".into());
    vindicator_server_ai_step(&mut m);
    assert_eq!(i8::from(m.extra.johnny), 0, "another name is no Johnny");
    m.custom_name = Some("Johnny".into());
    vindicator_server_ai_step(&mut m);
    assert_eq!(i8::from(m.extra.johnny), 1, "the name sets the latch");
    // Renamed, it stays Johnny: `setCustomName` only ever sets the flag.
    m.custom_name = Some("Bob".into());
    vindicator_server_ai_step(&mut m);
    assert_eq!(
        i8::from(m.extra.johnny),
        1,
        "a rename does not clear the latch"
    );
    // `Vindicator.addAdditionalSaveData` writes the flag, false or true.
    let types = [("minecraft:vindicator".into(), m.kind.clone())].into();
    let saved = crate::entity_nbt::mob_to_nbt(&m, [0; 4], None, None, |_| None);
    assert_eq!(saved.get("Johnny"), Some(&Tag::Byte(1)));
    let back = crate::entity_nbt::mob_from_nbt(&saved, &types, 2, None).unwrap();
    assert_eq!(i8::from(back.extra.johnny), 1, "the reloaded flag");
    // `readAdditionalSaveData`: `Johnny` absent is false, whatever the name
    // in the compound is.
    let mut silent = Tag::compound([
        ("id", Tag::String("minecraft:vindicator".into())),
        (
            "Pos",
            Tag::List(vec![
                Tag::Double(0.5_f64.to_bits()),
                Tag::Double(64.0_f64.to_bits()),
                Tag::Double(0.5_f64.to_bits()),
            ]),
        ),
        ("CustomName", Tag::String("Johnny".into())),
    ]);
    let loaded = crate::entity_nbt::mob_from_nbt(&silent, &types, 3, None).unwrap();
    assert_eq!(i8::from(loaded.extra.johnny), 0, "a save without the flag");
    // `addAdditionalSaveData` writes nothing for a vindicator that is not
    // Johnny, even over a compound that still carries `Johnny: 0b`.
    if let Tag::Compound(c) = &mut silent {
        c.insert("Johnny".into(), Tag::Byte(0));
    }
    let saved = crate::entity_nbt::mob_to_nbt(&loaded, [0; 4], Some(&silent), None, |_| None);
    assert_eq!(saved.get("Johnny"), None);
}
/// `EvokerWololoSpellGoal` finds blue sheep with
/// `TargetingConditions.forNonCombat().range(16)`: an invisible sheep at
/// five blocks is out of range, one at two blocks is not.
#[test]
#[ignore = "daily"]
fn an_invisible_blue_sheep_is_not_wololoed_from_five_blocks() {
    use crate::mobs::world::with_test_world;
    let mut outcomes = Vec::new();
    if !with_test_world(&[], |w, _| {
        for invisible in [false, true] {
            let mut world = w.clone();
            world.mob_griefing = true;
            let mut sheep_kind = (*kind()).clone();
            sheep_kind.species = Species::Sheep;
            let mut sheep = Mob::new(2, Arc::new(sheep_kind), Vec3::new(5.5, 64.0, 0.5), 0.0);
            sheep.extra.color = 11;
            if invisible {
                sheep.add_effect("minecraft:invisibility", 200, 0);
            }
            let seen = [sheep.seen(None, &crate::items::Items::empty())];
            let world = crate::mobs::MobWorld {
                others: &seen,
                ..world
            };
            let mut m = evoker(0);
            m.position = Vec3::new(0.5, 64.0, 0.5);
            m.ai.goals.add(6, UseSpell::new(Spell::Wololo));
            let mut lr = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut lr.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut m.ai.goals);
            goals.tick(&mut m, &mut cx);
            outcomes.push(goals.is_running("UseSpell"));
            m.ai.goals = goals;
        }
    }) {
        return;
    }
    assert_eq!(
        outcomes,
        vec![true, false],
        "a visible sheep is chosen at five; an invisible one is not"
    );
}
/// The same `TargetingConditions.forNonCombat().range(16)` against the
/// `invisible` entity flag rather than the effect: `getVisibilityPercent`
/// reads the flag, so a flagged sheep at fourteen blocks is out of range
/// (0.07 of 16, floored to 2) while a visible one is picked.
#[test]
#[ignore = "daily"]
fn a_flagged_invisible_blue_sheep_is_not_wololoed_from_fourteen_blocks() {
    use crate::mobs::world::with_test_world;
    let mut outcomes = Vec::new();
    if !with_test_world(&[], |w, _| {
        for invisible in [false, true] {
            let mut world = w.clone();
            world.mob_griefing = true;
            let mut sheep_kind = (*kind()).clone();
            sheep_kind.species = Species::Sheep;
            let mut sheep = Mob::new(2, Arc::new(sheep_kind), Vec3::new(14.5, 64.0, 0.5), 0.0);
            sheep.extra.color = 11;
            sheep.invisible = invisible;
            let seen = [sheep.seen(None, &crate::items::Items::empty())];
            let world = crate::mobs::MobWorld {
                others: &seen,
                ..world
            };
            let mut m = evoker(0);
            m.position = Vec3::new(0.5, 64.0, 0.5);
            m.ai.goals.add(6, UseSpell::new(Spell::Wololo));
            let mut test_level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut m.ai.goals);
            goals.tick(&mut m, &mut cx);
            outcomes.push(goals.is_running("UseSpell"));
            m.ai.goals = goals;
        }
    }) {
        return;
    }
    assert_eq!(
        outcomes,
        vec![true, false],
        "a visible sheep is chosen at fourteen; a flagged invisible one is not"
    );
}
