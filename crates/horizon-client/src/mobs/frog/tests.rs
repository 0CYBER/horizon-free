use super::*;
use horizon_core::random::LegacyRandom;

fn frog() -> Mob {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let k = std::sync::Arc::make_mut(&mut kind);
    k.id = "minecraft:frog".into();
    k.species = Species::Frog;
    Mob::new(1, kind, Vec3::new(0.5, 0.0, 0.5), 0.0)
}

#[test]
#[ignore = "daily"]
fn tongue_acquisition_honors_brain_hooks_and_edible_redirects() {
    use crate::mobs::{MobHooks, PlayerView, TargetChange};
    use std::cell::Cell;
    struct Hook(TargetChange, Cell<usize>);
    impl MobHooks for Hook {
        fn enderman_anger_suppressed(&self, _: u32, _: &PlayerView) -> bool {
            false
        }
        fn can_grief(&self, _: u32, rule: bool) -> bool {
            rule
        }
        fn grief_hooked(&self) -> bool {
            false
        }
        fn living_visibility(&self, _: &PlayerView, _: u32, v: f64) -> f64 {
            v
        }
        fn living_change_target(
            &self,
            _: &mut Mob,
            world: &MobWorld<'_>,
            brain: bool,
            proposed: Option<Who>,
        ) -> TargetChange {
            assert!(brain);
            assert_eq!(proposed, Some(Who::Mob(2)));
            self.1.set(self.1.get() + 1);
            // Mirror the native host selecting a redirected player.
            if self.0 == TargetChange::Set(Some(Who::Player))
                && let Some(selection) = world.player_selection
            {
                assert!(selection.select(100));
            }
            assert_eq!(world.selected_player_identity().map(|p| p.1), Some(99));
            self.0
        }
    }
    let mut others = Vec::new();
    assert!(crate::mobs::world::with_test_world(&[], |_, types| {
        for (id, name, size) in [
            (2, "slime", 1),
            (3, "magma_cube", 1),
            (4, "slime", 2),
            (5, "zombie", 1),
        ] {
            let kind = std::sync::Arc::new(types.types[&format!("minecraft:{name}")].clone());
            let mut seen = Mob::new(id, kind, Vec3::new(1.5, 64.0, 0.5), 0.0)
                .seen(None, &crate::items::Items::empty());
            seen.size = size;
            others.push(seen);
        }
    }));
    assert!(crate::mobs::world::with_built_test_world(
        &others,
        |world, registry| {
            for x in -1..=0 {
                for z in -1..=0 {
                    world.chunks.insert(
                        (x, z),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(x, z)),
                    );
                }
            }
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in -4..=4 {
                for z in -4..=4 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
        },
        |world, types| {
            for (with_hook, outcome, expected) in [
                (false, TargetChange::Keep, Some(2)),
                (true, TargetChange::Keep, None),
                (true, TargetChange::Set(None), None),
                (true, TargetChange::Set(Some(Who::Mob(2))), Some(2)),
                (true, TargetChange::Set(Some(Who::Mob(3))), Some(3)),
                (true, TargetChange::Set(Some(Who::Mob(4))), None),
                (true, TargetChange::Set(Some(Who::Mob(5))), None),
                (true, TargetChange::Set(Some(Who::Mob(999))), None),
                (true, TargetChange::Set(Some(Who::Player)), None),
            ] {
                let hook = Hook(outcome, Cell::new(0));
                let selection = crate::mobs::player_selection::PlayerSelection::new(
                    [99, 100]
                        .into_iter()
                        .map(|entity_id| crate::mobs::player_selection::TickPlayer {
                            entity_id,
                            connection: Some(entity_id),
                            view: crate::mobs::world::test_player(Vec3::new(3.5, 64.0, 0.5)),
                        })
                        .collect(),
                    Some(99),
                )
                .unwrap();
                let mut world = world.clone();
                world.player_selection = Some(&selection);
                world.mob_hooks = with_hook.then_some(&hook as &dyn MobHooks);
                let kind = std::sync::Arc::new(types.types["minecraft:frog"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                register(&mut m);
                m.on_ground = true;
                m.extra.frog.nearest = Some(2);
                let mut events = Vec::new();
                let mut fixture = crate::health::TestLevel::new(0);
                let mut cx = Cx {
                    w: &world,
                    level: &mut fixture.level(),
                    events: &mut events,
                };
                assert_eq!(
                    ShootTongue.can_use(&mut m, &mut cx),
                    expected.is_some(),
                    "{outcome:?}"
                );
                assert_eq!(attack_target(&m), expected.map(Who::Mob));
                assert_eq!(hook.1.get(), usize::from(with_hook));
                assert_eq!(selection.selected().unwrap().entity_id, 99);
                assert!(!selection.has_switched());
                if expected.is_some() {
                    ShootTongue.start(&mut m, &mut cx);
                    assert_eq!(m.extra.frog.tongue_target, expected);
                    ShootTongue.stop(&mut m, &mut cx);
                    assert_eq!(attack_target(&m), None);
                    assert_eq!(m.extra.frog.tongue_target, None);
                    assert_eq!(
                        hook.1.get(),
                        usize::from(with_hook),
                        "ShootTongue.stop erases memory directly"
                    );
                }
            }
        }
    ));
}

/// `TryFindLand`: a frog in water heads for the nearest standable block within 8
/// (not a random spot within 15), and looks again only after 60 ticks.
#[test]
#[ignore = "daily"]
fn try_find_land_takes_the_nearest_shore_after_its_cooldown() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            for x in -2..=1 {
                for z in -2..=1 {
                    world.chunks.insert(
                        (x, z),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(x, z)),
                    );
                }
            }
            let stone = registry.default_state("minecraft:stone").unwrap();
            let water = registry.default_state("minecraft:water").unwrap();
            for x in -16..=16 {
                for z in -16..=16 {
                    world.set(x, 63, z, stone).unwrap();
                    if x <= 3 {
                        world.set(x, 64, z, water).unwrap();
                    }
                }
            }
        },
        |w, _types| {
            let mut m = frog();
            m.position = Vec3::new(0.5, 64.0, 0.5);
            m.fluids.in_water = true;
            let mut events = Vec::new();
            let mut fixture = crate::health::TestLevel::new(0);
            let mut cx = Cx {
                w,
                level: &mut fixture.level(),
                events: &mut events,
            };
            let mut goal = TryFindLand::default();
            assert!(goal.can_use(&mut m, &mut cx), "land at distance 4");
            assert_eq!(goal.target, Some([4, 64, 0]));
            assert!(
                !goal.can_use(&mut m, &mut cx),
                "inside the 60 tick cooldown"
            );
            goal.last_try -= 60;
            assert!(goal.can_use(&mut m, &mut cx), "the cooldown has passed");
            goal.start(&mut m, &mut cx);
            assert_eq!(m.ai.nav.speed_modifier, 1.5, "TryFindLand walks at 1.5");
            goal.stop(&mut m, &mut cx);
            assert!(m.ai.nav.is_done(), "stopping drops the shore path");
        },
    );
    assert!(ran, "vanilla data is missing");
}

/// `Frog.travelInWater`: the move uses `getSpeed` (the speed the move
/// control stored, here 0.25, not the movement attribute 1.0 and not the
/// turtle's 0.1), then the whole motion is scaled by 0.9. Out of water
/// this path does not run.
#[test]
#[ignore = "daily"]
fn water_travel_uses_get_speed_and_scales_by_nine_tenths() {
    let ran = crate::mobs::world::with_test_world(&[], |w, _| {
        let mut m = frog();
        m.attrs.speed = 1.0;
        m.ai.speed = 0.25;
        m.yaw = 0.0;
        m.velocity = Vec3::new(1.0, -0.5, 0.125);
        let kept = m.velocity;
        let mut test_level = crate::health::TestLevel::new(0);
        assert!(!travel(
            &mut m,
            w,
            &mut test_level.level(),
            Vec3::new(0.0, 0.0, 1.0),
            &mut Vec::new()
        ));
        assert_eq!(m.velocity, kept);

        m.fluids.in_water = true;
        m.position = Vec3::new(0.5, 80.0, 0.5);
        m.travel(
            w,
            &mut test_level.level(),
            Vec3::new(0.0, 0.0, 1.0),
            &mut Vec::new(),
        );
        // (1, -0.5, 0.125) + (0, 0, getSpeed 0.25) = (1, -0.5, 0.375),
        // then * 0.9 = (0.9, -0.45, 0.3375).
        assert!((m.velocity.x - 0.9).abs() < 1.0e-9, "{}", m.velocity.x);
        assert!((m.velocity.y - -0.45).abs() < 1.0e-9, "{}", m.velocity.y);
        assert!((m.velocity.z - 0.3375).abs() < 1.0e-9, "{}", m.velocity.z);
    });
    // Without a test world the closure does not run; there is nothing else to check.
    assert!(ran, "vanilla data is missing");
}

/// `Frog.updateWalkAnimation`: target `min(distance * 25, 1)`, 0 while
/// the jump animation is started, eased by 0.4 (`WalkAnimationState.update`).
#[test]
fn a_frog_walks_its_legs_at_the_vanilla_rate() {
    let mut m = frog();
    m.previous = m.position;
    m.position.x += 0.02;
    m.update_walk_animation();
    assert!((m.limb_speed - 0.5 * 0.4).abs() < 1e-6, "{}", m.limb_speed);
    assert!((m.limb_position - m.limb_speed).abs() < 1e-6);

    let mut m = frog();
    m.previous = m.position;
    m.position.x += 0.1;
    m.update_walk_animation();
    assert!((m.limb_speed - 0.4).abs() < 1e-6, "{}", m.limb_speed);

    let mut m = frog();
    m.anim.states[JUMP].start(0.0);
    m.previous = m.position;
    m.position.x += 0.02;
    m.update_walk_animation();
    assert_eq!(m.limb_speed, 0.0);
}

/// `LongJumpToRandomPos.start`: the 9 x 5 x 9 box without the frog's own
/// block, x fastest, then y, then z, each weighted by its squared distance.
#[test]
fn the_candidates_cover_the_jump_box_in_vanilla_order() {
    let c = candidates([10, 64, -3], JUMP_WIDTH, JUMP_HEIGHT);
    assert_eq!(c.len(), 9 * 5 * 9 - 1);
    assert_eq!(c[0], ([6, 62, -7], 16 + 4 + 16));
    assert_eq!(c[1], ([7, 62, -7], 9 + 4 + 16));
    assert_eq!(c[9], ([6, 63, -7], 16 + 1 + 16));
    assert_eq!(c[45], ([6, 62, -6], 16 + 4 + 9));
    assert!(!c.iter().any(|(p, _)| *p == [10, 64, -3]));
    assert_eq!(c.last().unwrap().0, [14, 66, 1]);
}

/// A jump must survive the launch's division by its length. Even an arc
/// whose predicted duration overflows a Java int must still see the wall.
#[test]
#[ignore = "daily"]
fn gravity_changes_which_long_jumps_are_possible() {
    use std::sync::Arc;
    assert!(crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
            let stone = registry.default_state("minecraft:stone").unwrap();
            for y in 63..=70 {
                world.set(2, y, 0, stone).unwrap();
            }
        },
        |world, types| {
            let start = Vec3::new(0.5, 64.0, 0.5);
            let clear = Vec3::new(0.5, 64.5, 3.5);
            let blocked = Vec3::new(3.5, 64.5, 0.5);
            for name in ["minecraft:frog", "minecraft:goat"] {
                let mut m = Mob::new(1, Arc::new(types.types[name].clone()), start, 0.0);
                let mut jump = |gravity, target| {
                    m.extra
                        .live
                        .edit(
                            world.attributes,
                            name,
                            "minecraft:gravity",
                            true,
                            Vec::new,
                            |attr, observer| attr.set_base_value(gravity, observer),
                        )
                        .unwrap();
                    optimal_jump_vector(&m, world, target)
                };
                assert!(jump(0.0, clear).is_none());
                assert!(jump(0.08, start).is_none());
                assert!(jump(-0.04, clear).is_none());
                // Inverted gravity can carry the mob to a steep uphill target.
                let high = jump(-0.04, Vec3::new(0.5, 66.5, 1.5)).unwrap();
                assert!(high.is_finite() && high.y > 0.0);
                for gravity in [0.08, 1e-30] {
                    let v = jump(gravity, clear).unwrap();
                    assert!(v.is_finite() && v.y > 0.0 && v.z > 0.0);
                    assert!(jump(gravity, blocked).is_none());
                }
            }
        }
    ));
}

/// `WeightedRandom.getRandomItem`: `nextInt(total)` walked down the
/// list, and the drawn candidate is removed.
#[test]
fn a_draw_takes_the_weighted_candidate_out() {
    let mut j = LongJump {
        candidates: vec![([0, 0, 0], 1), ([1, 0, 0], 4), ([2, 0, 0], 9)],
        ..LongJump::default()
    };
    let mut r = LegacyRandom::new(7);
    let mut lr = LevelRandom::for_level(r.clone());
    let pick = r.next_int_bound(14).unwrap();
    let want = if pick < 1 {
        0
    } else if pick < 5 {
        1
    } else {
        2
    };
    assert_eq!(j.draw(&mut lr).unwrap().0, [want, 0, 0]);
    assert_eq!(j.candidates.len(), 2);
    assert!(!j.candidates.iter().any(|c| c.0 == [want, 0, 0]));
}

/// `CountDownCooldownTicks`: the memory falls by one a tick and is gone
/// the tick after it reached 0; the sample is 100..=140, halved after a
/// failed search, drawn from the level's random and not the frog's.
#[test]
fn pregnancy_is_a_memory_that_the_laying_erases() {
    let mut m = frog();
    assert!(!is_pregnant(&m));
    set_pregnant(&mut m, true);
    set_pregnant(&mut m, true);
    assert!(is_pregnant(&m));
    assert_eq!(
        m.extra.memories.iter().filter(|x| x.0 == PREGNANT).count(),
        1
    );
    set_pregnant(&mut m, false);
    assert!(!is_pregnant(&m));
}

#[test]
fn the_land_search_goes_out_by_manhattan_distance() {
    let all = manhattan_box([0, 0, 0], 8);
    assert_eq!(all[0], [0, 0, 0]);
    assert_eq!(all.len(), 17 * 17 * 17);
    // x, then y, and +z before -z, at distance 1.
    assert_eq!(
        all[1..7],
        [
            [-1, 0, 0],
            [0, -1, 0],
            [0, 0, 1],
            [0, 0, -1],
            [0, 1, 0],
            [1, 0, 0]
        ]
    );
}

#[test]
fn the_long_jump_cooldown_counts_down_and_is_erased() {
    let mut m = frog();
    let own = m.random.state();
    sample_cooldown(&mut m, &mut crate::mobs::world::level_random(3), 2);
    let t = jump_cooldown(&m).unwrap();
    assert!((50..=70).contains(&t));
    assert_eq!(m.random.state(), own);
    set_jump_cooldown(&mut m, Some(1));
    set_jump_cooldown(&mut m, Some(0));
    assert_eq!(jump_cooldown(&m), Some(0));
    set_jump_cooldown(&mut m, None);
    assert_eq!(jump_cooldown(&m), None);
    assert!(!m.extra.memories.iter().any(|x| x.0 == LONG_JUMP_COOLDOWN));
}

/// `FrogAi.initCoreActivity`: `AnimalPanic(2.0)`. A hurt frog starts the
/// panic goal with vanilla's 2.0 speed multiplier, which `PathNavigation`
/// stores for `SmoothSwimmingMoveControl` (`speedModifier * movement
/// speed`, so 0.2 on land and 0.04 in water). The brain's temptation and
/// long jump run at 1.25 and 1.0; 1.25 here would make a fleeing frog 60%
/// slower than vanilla's.
#[test]
#[ignore = "daily"]
fn a_hurt_frog_panics_at_vanillas_two_times_speed() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            for x in -2..=1 {
                for z in -2..=1 {
                    world.chunks.insert(
                        (x, z),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(x, z)),
                    );
                }
            }
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in -8..=8 {
                for z in -8..=8 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
        },
        |w, types| {
            let kind = std::sync::Arc::new(types.types["minecraft:frog"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            register(&mut m);
            m.on_ground = true;
            // An environmental hit inside the 40 tick panic window
            // (`DamageTypeTags.PANIC_CAUSES`).
            m.last_damage = Some((
                super::super::Damage::of(super::super::DamageKind::Freeze),
                i64::from(m.age),
            ));
            let mut events = Vec::new();
            let mut fixture = crate::health::TestLevel::new(0);
            let mut cx = Cx {
                w,
                level: &mut fixture.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut m.ai.goals);
            // `AnimalPanic` looks for a spot every tick until
            // `LandRandomPos` finds one; the walk target carries the
            // speed multiplier.
            for _ in 0..20 {
                goals.tick(&mut m, &mut cx);
                if m.ai.nav.speed_modifier == 2.0 {
                    break;
                }
            }
            assert!(goals.is_running("Panic"), "the hurt frog should flee");
            m.ai.goals = goals;
            assert!(m.ai.panicking);
            assert_eq!(m.ai.nav.speed_modifier, 2.0);
        },
    );
    assert!(ran, "vanilla data is missing");
}

/// `Frog` keeps its pregnancy as the `IS_PREGNANT` brain memory, and
/// `Brain.Packed` saves every memory: `mob_to_nbt`/`mob_from_nbt` are the
/// pair `Game::mob_tree_nbt` and `Game::load_mob` go through. Horizon read
/// the memory back but wrote no `Brain` for a frog, so a frog made
/// pregnant in play that unloaded with its chunk came back unpregnant and
/// never laid its frogspawn.
#[test]
fn a_pregnant_frog_keeps_its_pregnancy_through_a_save() {
    use crate::entity_nbt::{mob_from_nbt, mob_to_nbt};
    use horizon_core::nbt::Tag;
    let memory = |tag: &Tag| {
        tag.get("Brain")
            .and_then(|b| b.get("memories"))
            .and_then(|b| b.get("minecraft:is_pregnant"))
            .cloned()
    };
    let mut m = frog();
    set_pregnant(&mut m, true);
    let saved = mob_to_nbt(&m, [1, 2, 3, 4], None, None, |_| None);
    assert_eq!(
        memory(&saved),
        Some(Tag::compound([(
            "value",
            Tag::Compound(Default::default())
        )])),
        "the save names the pregnancy"
    );
    let types = std::collections::HashMap::from([(m.kind.id.clone(), m.kind.clone())]);
    let back = mob_from_nbt(&saved, &types, 2, None).unwrap();
    assert!(is_pregnant(&back), "the reloaded frog is pregnant");
    // A frog that laid its spawn saves no memory, even over a compound
    // that still names one.
    set_pregnant(&mut m, false);
    let saved = mob_to_nbt(&m, [1, 2, 3, 4], Some(&saved), None, |_| None);
    assert_eq!(memory(&saved), None, "a laid frog saves no pregnancy");
    let back = mob_from_nbt(&saved, &types, 3, None).unwrap();
    assert!(!is_pregnant(&back), "and does not come back pregnant");
}

/// `TryLaySpawnOnFluidNearLand`: the frogspawn is set, then
/// `block_place` is posted from the frog at the new block, then the lay
/// sound, and the pregnancy is erased.
#[test]
#[ignore = "daily"]
fn laying_frogspawn_posts_block_place_from_the_frog() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let water = registry.default_state("minecraft:water").unwrap();
            world.set(8, 63, 7, water).unwrap();
        },
        |w, _| {
            let mut m = frog();
            m.position = Vec3::new(8.5, 64.0, 8.5);
            m.on_ground = true;
            set_pregnant(&mut m, true);
            let mut lr = crate::health::TestLevel::new(3);
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut lr.level(),
                events: &mut events,
            };
            LaySpawn::lay(&mut m, &mut cx);
            let spawn = w.registry.default_state("minecraft:frogspawn").unwrap();
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, MobEvent::SetBlock { pos: [8, 64, 7], state } if *state == spawn)),
                "the frogspawn is set: {events:?}"
            );
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    MobEvent::GameEvent {
                        event: "minecraft:block_place",
                        at: [8.5, 64.5, 7.5],
                        source: 1,
                        state,
                    } if *state == spawn
                )),
                "the new frogspawn posts block_place from the frog: {events:?}"
            );
            assert!(!is_pregnant(&m), "laying erases the pregnancy");
        },
    );
    assert!(ran, "vanilla data is missing");
}

/// `Frog.canEat` reads `#frog_food` as the world's packs bind it: a type
/// a data pack adds to the tag is eaten, while a slime or magma cube is
/// eaten only at size 1.
#[test]
#[ignore = "daily"]
fn a_frog_eats_what_its_packs_put_in_frog_food() {
    use std::collections::{HashMap, HashSet};
    let mut outcomes = Vec::new();
    let ran = crate::mobs::world::with_test_world(&[], |w, types| {
        let seen = |name: &str, size: i32| {
            let kind = std::sync::Arc::new(types.types[&format!("minecraft:{name}")].clone());
            let mut seen = Mob::new(2, kind, Vec3::new(1.5, 64.0, 0.5), 0.0)
                .seen(None, &crate::items::Items::empty());
            seen.size = size;
            seen
        };
        outcomes.push(can_eat(w, &seen("slime", 1)));
        outcomes.push(can_eat(w, &seen("slime", 2)));
        outcomes.push(can_eat(w, &seen("magma_cube", 1)));
        outcomes.push(can_eat(w, &seen("zombie", 0)));
        let packs: HashMap<String, HashSet<String>> = HashMap::from([(
            "minecraft:frog_food".to_string(),
            [
                "minecraft:slime",
                "minecraft:magma_cube",
                "minecraft:zombie",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
        )]);
        let mut packed = w.clone();
        packed.entity_tags = Some(&packs);
        outcomes.push(can_eat(&packed, &seen("zombie", 0)));
        outcomes.push(can_eat(&packed, &seen("slime", 2)));
    });
    assert!(ran, "vanilla data is missing");
    assert_eq!(
        outcomes,
        [true, false, true, false, true, false],
        "vanilla: size-1 cubes only; with a zombie packed into \
             #frog_food the zombie is eaten and a size-2 slime still is not"
    );
}

#[test]
fn freshly_sampled_long_jump_cooldown_is_not_backdated_by_dab_step() {
    let mut fx = crate::mobs::villager_brain::test_world::Fixture::new();
    let mut lent = crate::health::LentLevel::take(&mut fx.world);

    for (id, kind_id, species) in [
        (1_u32, "minecraft:frog", Species::Frog),
        (2_u32, "minecraft:goat", Species::Goat),
    ] {
        let make_mob = || {
            let mut kind = crate::mobs::sensor_scan_tests::kind();
            let k = std::sync::Arc::make_mut(&mut kind);
            k.id = kind_id.into();
            k.species = species;
            let mut m = Mob::new(id, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.on_ground = true;
            m
        };

        // DAB-on turn representing 20 elapsed ticks: `LongJump::stop` samples a new cooldown,
        // and the same turn's `server_ai_step` / `goat::tick` must remove only 1 tick.
        let mut m = make_mob();
        m.age = 20;
        m.ai.dab_step = 20;
        let sampled = {
            let w = fx.mob_world(&[], 20, 20);
            let mut lr = fx.damage_level(&mut lent);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &w,
                level: &mut lr,
                events: &mut events,
            };
            let mut jump = LongJump {
                mid_jump: true,
                ..LongJump::default()
            };
            jump.stop(&mut m, &mut cx);
            let sampled = jump_cooldown(&m).expect("LongJump::end must sample a cooldown");
            if species == Species::Goat {
                crate::mobs::goat::tick(&mut m);
            } else {
                server_ai_step(&mut m, &w);
            }
            sampled
        };
        assert_eq!(
            jump_cooldown(&m),
            Some(sampled - 1),
            "{kind_id}: newly sampled cooldown must decrement by 1 on its sampling turn even when dab_step=20"
        );

        // On the next DAB turn (20 ticks later), the cooldown existed across the full interval.
        m.age = 40;
        m.ai.dab_step = 20;
        count_down_cooldown(&mut m);
        assert_eq!(
            jump_cooldown(&m),
            Some(sampled - 21),
            "{kind_id}: pre-existing cooldown must advance by the full 20-tick DAB step"
        );

        // DAB-off control (`dab_step == 1`): identical 1-tick decrement on sampling and next turn.
        let mut off = make_mob();
        off.age = 20;
        off.ai.dab_step = 1;
        let off_sampled = {
            let w = fx.mob_world(&[], 20, 20);
            let mut lr = fx.damage_level(&mut lent);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &w,
                level: &mut lr,
                events: &mut events,
            };
            let mut jump = LongJump {
                mid_jump: true,
                ..LongJump::default()
            };
            jump.stop(&mut off, &mut cx);
            let sampled = jump_cooldown(&off).expect("LongJump::end must sample a cooldown");
            if species == Species::Goat {
                crate::mobs::goat::tick(&mut off);
            } else {
                server_ai_step(&mut off, &w);
            }
            sampled
        };
        assert_eq!(jump_cooldown(&off), Some(off_sampled - 1));
        off.age = 21;
        off.ai.dab_step = 1;
        count_down_cooldown(&mut off);
        assert_eq!(jump_cooldown(&off), Some(off_sampled - 2));
    }
}
