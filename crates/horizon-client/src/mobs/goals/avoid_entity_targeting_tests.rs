use super::*;
use crate::mobs::world::test_player;
use crate::mobs::world::{with_built_test_world, with_test_world};

/// `(the player is inside the plain distance range, the goal picks them)`.
/// The wall stands at z 5..6, between the rabbit at z 0.5 and the player at
/// z 10.5, so sight is the only thing that changes between the two.
fn target(difficulty: u8, wall: bool) -> Option<(bool, bool)> {
    let build = move |world: &mut crate::world::World,
                      registry: &horizon_world::registry::BlockRegistry| {
        for cx in -1..1 {
            for cz in -1..1 {
                world.chunks.insert(
                    (cx, cz),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(cx, cz)),
                );
            }
        }
        let stone = registry.default_state("minecraft:stone").unwrap();
        for x in -4..5 {
            for z in -4..15 {
                world.set(x, 64, z, stone).unwrap();
            }
        }
        if wall {
            for x in -4..5 {
                for y in 65..68 {
                    for z in 5..7 {
                        world.set(x, y, z, stone).unwrap();
                    }
                }
            }
        }
    };
    let mut out = None;
    let ran = with_built_test_world(&[], build, |w, types| {
        let mut world = w.clone();
        world.difficulty = super::super::spawning::LocalDifficulty::new(difficulty, 0, 0, 0.0);
        let player = test_player(Vec3::new(0.5, 65.0, 10.5));
        world.player = Some(player.clone());
        let mut m = Mob::new(
            1,
            Arc::new(types.types["minecraft:rabbit"].clone()),
            Vec3::new(0.5, 65.0, 0.5),
            0.0,
        );
        let mut goal = AvoidEntity::new(Avoid::Player, 20.0, 1.0, 1.0);
        let mut test_level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w: &world,
            level: &mut test_level.level(),
            events: &mut events,
        };
        let in_range = m.distance_sqr(player.position) <= 20.0 * 20.0;
        out = Some((in_range, goal.avoid_target(&mut m, &mut cx).is_some()));
    });
    ran.then_some(out).flatten()
}

/// The species arm reads the species' slots in nearest-first order and
/// stops once a candidate is past `max_dist`: a closer non-species mob is
/// skipped, the nearest visible wolf is chosen, and a wolf only inside
/// the box corner (past max distance) is not chosen.
#[test]
#[ignore = "daily"]
fn a_species_avoid_search_reads_the_species_slots_without_changing_the_decision() {
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        for cx in -1..1 {
            for cz in -1..1 {
                world.chunks.insert(
                    (cx, cz),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(cx, cz)),
                );
            }
        }
        let stone = registry.default_state("minecraft:stone").unwrap();
        for x in -12..13 {
            for z in -12..13 {
                world.set(x, 64, z, stone).unwrap();
            }
        }
    };
    let mut outcomes = None;
    let ran = with_built_test_world(&[], build, |w, types| {
        let items = w.items.expect("items");
        let mut world = w.clone();
        let kind = |id: &str| Arc::new(types.types[id].clone());
        let seen = |id: u32, species: &str, at: Vec3| {
            Mob::new(id, kind(species), at, 0.0).seen(None, items)
        };
        let mut m = Mob::new(1, kind("minecraft:rabbit"), Vec3::new(0.5, 65.0, 0.5), 0.0);
        let mut level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut goal = AvoidEntity::new(Avoid::Species(vec![Species::Wolf]), 10.0, 1.0, 1.0);
        let mut run = |goal: &mut AvoidEntity, world: &MobWorld<'_>| {
            let mut cx = Cx {
                w: world,
                level: &mut level.level(),
                events: &mut events,
            };
            (goal.avoid_target(&mut m, &mut cx), goal.found)
        };

        // A cow is closer than either wolf; the nearest visible wolf wins.
        let first = vec![
            seen(2, "minecraft:cow", Vec3::new(0.5, 65.0, 1.5)),
            seen(3, "minecraft:wolf", Vec3::new(0.5, 65.0, 5.5)),
            seen(4, "minecraft:wolf", Vec3::new(0.5, 65.0, 9.5)),
        ];
        let slots = crate::mobs::species_slots::SpeciesSlots::new(&first);
        world.others = &first;
        world.species_slots = Some(&slots);
        let picked = run(&mut goal, &world);

        // A wolf at the box corner is within the axis range but past the
        // 10-block Euclidean range: the search stops before testing it.
        let corner = vec![seen(5, "minecraft:wolf", Vec3::new(8.5, 65.0, 8.5))];
        let slots = crate::mobs::species_slots::SpeciesSlots::new(&corner);
        world.others = &corner;
        world.species_slots = Some(&slots);
        let too_far = run(&mut goal, &world);
        outcomes = Some((picked, too_far));
    });
    if !ran {
        return;
    }
    let (picked, too_far) = outcomes.unwrap();
    assert_eq!(picked, (Some(Vec3::new(0.5, 65.0, 5.5)), Some(3)));
    assert_eq!(too_far, (None, None));
}

/// `Sensing.hasLineOfSight`: the player is ten blocks away, well inside the
/// 20 block range, but the wall is between them, so the goal must not pick
/// them (it did before: only the distance was checked).
#[test]
#[ignore = "daily"]
fn a_rabbit_does_not_flee_a_player_behind_a_wall() {
    if let Some((in_range, picked)) = target(2, true) {
        assert!(in_range, "the player is inside the plain distance range");
        assert!(!picked, "the rabbit picked a player it cannot see");
    }
}

/// `LivingEntity.canAttack`: in Peaceful no player is a target at all, so
/// the goal does not pick them even in plain sight.
#[test]
#[ignore = "daily"]
fn a_rabbit_does_not_flee_in_peaceful() {
    if let Some((in_range, picked)) = target(0, false) {
        assert!(in_range, "the player is inside the plain distance range");
        assert!(!picked, "the rabbit picked a player in Peaceful");
    }
}

/// The control: the same world on normal difficulty with nothing in the way
/// still picks the player.
#[test]
#[ignore = "daily"]
fn a_rabbit_flees_a_player_it_can_see() {
    if let Some((in_range, picked)) = target(2, false) {
        assert!(in_range, "the player is inside the plain distance range");
        assert!(picked, "the rabbit ignored a player in the open");
    }
}

/// Upstream's visibility regression, also through the selected-guest path.
#[test]
#[ignore = "daily"]
fn an_invisible_player_tempts_only_within_two_blocks() {
    let mut outcomes = Vec::new();
    if !with_test_world(&[], |w, types| {
        let kind = Arc::new(types.types["minecraft:cow"].clone());
        for guest in [false, true] {
            for (invisible, x) in [(false, 5.5), (true, 5.5), (true, 1.5)] {
                let mut world = w.clone();
                let mut p = test_player(Vec3::new(x, 64.0, 0.5));
                p.main_hand = Some("minecraft:wheat".into());
                p.invisible = invisible;
                let selection = super::super::player_selection::PlayerSelection::new(
                    vec![super::super::player_selection::TickPlayer {
                        entity_id: 42,
                        connection: Some(7),
                        view: p.clone(),
                    }],
                    Some(42),
                )
                .unwrap();
                world.player = Some(if guest {
                    test_player(Vec3::new(100.0, 64.0, 0.5))
                } else {
                    p
                });
                world.player_selection = guest.then_some(&selection);
                let mut m = Mob::new(1, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
                m.ai.goals.add(
                    3,
                    Tempt::new(1.25, Arc::from(vec!["minecraft:wheat".to_string()]), false),
                );
                let mut level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    w: &world,
                    level: &mut level.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut m.ai.goals);
                goals.tick(&mut m, &mut cx);
                outcomes.push(goals.is_running("Tempt"));
            }
        }
    }) {
        return;
    }
    assert_eq!(outcomes, vec![true, false, true, true, false, true]);
}

/// `TemptGoal` finds its player with `TargetingConditions.forNonCombat()`,
/// which never picks a spectator: a spectator holding wheat does not tempt
/// an animal.
#[test]
#[ignore = "daily"]
fn a_spectator_does_not_tempt_an_animal() {
    let mut outcomes = Vec::new();
    if !with_test_world(&[], |w, types| {
        let kind = Arc::new(types.types["minecraft:cow"].clone());
        for spectator in [false, true] {
            let mut world = w.clone();
            let mut p = test_player(Vec3::new(2.5, 64.0, 0.5));
            p.main_hand = Some("minecraft:wheat".into());
            p.spectator = spectator;
            world.player = Some(p);
            let mut m = Mob::new(1, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.ai.goals.add(
                3,
                Tempt::new(1.25, Arc::from(vec!["minecraft:wheat".to_string()]), false),
            );
            let mut lr = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut lr.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut m.ai.goals);
            goals.tick(&mut m, &mut cx);
            outcomes.push(goals.is_running("Tempt"));
            m.ai.goals = goals;
        }
    }) {
        return;
    }
    assert_eq!(
        outcomes,
        vec![true, false],
        "a survival player tempts; a spectator does not"
    );
}

/// `LookAtPlayerGoal`'s player targeting runs over `EntitySelector.notRiding(mob)`:
/// a pig does not look at the player riding it, while the same player standing
/// a block off is its look target.
#[test]
#[ignore = "daily"]
fn a_mob_does_not_look_at_the_player_riding_it() {
    let mut out = Vec::new();
    let ran = with_test_world(&[], |w, types| {
        for riding in [false, true] {
            let mut m = Mob::new(
                1,
                Arc::new(types.types["minecraft:pig"].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            let mut player = test_player(Vec3::new(0.5, 64.0, 1.5));
            player.passenger = riding;
            player.riding_vehicle = riding.then_some(m.id);
            let world = crate::mobs::MobWorld {
                player: Some(player),
                ..w.clone()
            };
            m.ai.goals.add(1, LookAtPlayer::new(6.0).probability(1.0));
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut level.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut m.ai.goals);
            goals.tick(&mut m, &mut cx);
            out.push(goals.is_running("LookAtPlayer"));
            m.ai.goals = goals;
        }
    });
    if !ran {
        return;
    }
    assert_eq!(
        out,
        vec![true, false],
        "a player beside the pig is looked at; the one riding it is not"
    );
}

/// `AvoidEntityGoal.canUse` gathers the candidates in the mob's box inflated by `(maxDist, 3.0,
/// maxDist)` (`getEntitiesOfClass`), so a player or mob whose box is more than three blocks above
/// or below the mob's box is never fled, however large `maxDist` is. Whether `goal`, on a mob of
/// `species` at (0.5, 65, 0.5) over a stone floor, finds a survival player (`other` `None`) or an
/// idle armadillo of `other`, standing `dy` above it. `None` without the vanilla data.
fn avoids_at(species: &str, other: Option<&str>, goal: &mut AvoidEntity, dy: f64) -> Option<bool> {
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        for cx in -1..1 {
            for cz in -1..1 {
                world.chunks.insert(
                    (cx, cz),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(cx, cz)),
                );
            }
        }
        let stone = registry.default_state("minecraft:stone").unwrap();
        for x in -4..5 {
            for z in -4..5 {
                world.set(x, 64, z, stone).unwrap();
            }
        }
    };
    let mut kinds = None;
    with_built_test_world(&[], build, |_, types| {
        kinds = Some((
            types.types[species].clone(),
            other.map(|k| types.types[k].clone()),
        ));
    });
    let (kind, other_kind) = kinds?;
    let mut out = None;
    with_built_test_world(&[], build, |w, _| {
        let mut world = w.clone();
        let armadillo = other_kind.map(|k| {
            Mob::new(2, Arc::new(k), Vec3::new(0.5, 65.0 + dy, 0.5), 0.0)
                .seen(None, w.items.expect("items"))
        });
        let slots = armadillo
            .as_ref()
            .map(|a| crate::mobs::species_slots::SpeciesSlots::new(std::slice::from_ref(a)));
        if let (Some(a), Some(s)) = (&armadillo, &slots) {
            world.others = std::slice::from_ref(a);
            world.species_slots = Some(s);
        }
        world.player = Some(test_player(Vec3::new(0.5, 65.0 + dy, 0.5)));
        let mut m = Mob::new(1, Arc::new(kind), Vec3::new(0.5, 65.0, 0.5), 0.0);
        let mut level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w: &world,
            level: &mut level.level(),
            events: &mut events,
        };
        out = Some(goal.avoid_target(&mut m, &mut cx).is_some());
    });
    out
}

/// `AbstractFish.registerGoals`: `AvoidEntityGoal(Player, 8.0, 1.6, 1.4)`. A cod's box is 0.3
/// tall and a player's 1.8 (`EntityType.COD`, `EntityType.PLAYER`): the cod's box inflated by 3
/// reaches up to y = 68.3, so a player at y = 68 (box 68..69.8) is fled and one at y = 69 (box
/// 69..70.8) is not, though both are within 8 blocks of the cod.
#[test]
#[ignore = "daily"]
fn a_fish_does_not_flee_a_player_more_than_three_blocks_above_it() {
    let mut cod = AvoidEntity::new(Avoid::Player, 8.0, 1.6, 1.4);
    let Some(near) = avoids_at("minecraft:cod", None, &mut cod, 3.0) else {
        return;
    };
    assert!(near, "a player three blocks above the cod is fled");
    let Some(far) = avoids_at("minecraft:cod", None, &mut cod, 4.0) else {
        return;
    };
    assert!(!far, "a player four blocks above the cod is fled");
}

/// `Spider.registerGoals`: `AvoidEntityGoal(Armadillo, 6.0, 1.0, 1.2)` for an armadillo that is
/// not scared. A spider's box is 0.9 tall and an armadillo's 0.65 (`EntityType.SPIDER`,
/// `EntityType.ARMADILLO`): the spider's box inflated by 3 reaches up to y = 68.9, so an armadillo
/// at y = 68 (box 68..68.65) is fled and one at y = 69 (box 69..69.65) is not, though both are
/// within 6 blocks of the spider.
#[test]
#[ignore = "daily"]
fn a_spider_does_not_flee_an_armadillo_more_than_three_blocks_above_it() {
    let mut spider = AvoidEntity::new(Avoid::Species(vec![Species::Armadillo]), 6.0, 1.0, 1.2)
        .seen_when(|s| !s.armadillo_scared);
    let Some(near) = avoids_at(
        "minecraft:spider",
        Some("minecraft:armadillo"),
        &mut spider,
        3.0,
    ) else {
        return;
    };
    assert!(near, "an armadillo three blocks above the spider is fled");
    let Some(far) = avoids_at(
        "minecraft:spider",
        Some("minecraft:armadillo"),
        &mut spider,
        4.0,
    ) else {
        return;
    };
    assert!(!far, "an armadillo four blocks above the spider is fled");
}

/// Two players, and `getNearestEntity` over them: the cod flees the nearest player that passes
/// `TargetingConditions.forCombat()`. One four blocks above it is no candidate, so the cod flees a second
/// player at its level, five or 7.5 blocks away, and `tick` measures that player for its speed: within seven
/// blocks it sprints (1.4) and from farther it walks (1.6), although the player above is within seven. With
/// the second player four blocks above as well nothing is fled. The tick starts on the player above, the
/// nearer one. `(whom the goal flees, the speed `tick` then sets)`.
fn flees_the_nearest_it_may(second: Vec3) -> Option<(Option<Vec3>, f64)> {
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        for cx in -1..1 {
            for cz in -1..1 {
                world.chunks.insert(
                    (cx, cz),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(cx, cz)),
                );
            }
        }
        let stone = registry.default_state("minecraft:stone").unwrap();
        for x in -4..9 {
            for z in -4..5 {
                world.set(x, 64, z, stone).unwrap();
            }
        }
    };
    let mut kind = None;
    with_built_test_world(&[], build, |_, types| {
        kind = Some(types.types["minecraft:cod"].clone())
    });
    let mut out = None;
    with_built_test_world(&[], build, |w, _| {
        let mut world = w.clone();
        let mut above = test_player(Vec3::new(0.5, 69.0, 0.5));
        above.uuid = [0, 0, 0, 1];
        let mut other = test_player(second);
        other.uuid = [0, 0, 0, 2];
        let selection = super::super::player_selection::PlayerSelection::new(
            vec![
                super::super::player_selection::TickPlayer {
                    entity_id: 100,
                    connection: None,
                    view: above.clone(),
                },
                super::super::player_selection::TickPlayer {
                    entity_id: 200,
                    connection: Some(7),
                    view: other.clone(),
                },
            ],
            Some(100),
        )
        .unwrap();
        world.player = Some(above);
        world.player_selection = Some(&selection);
        let mut m = Mob::new(
            1,
            Arc::new(kind.clone().unwrap()),
            Vec3::new(0.5, 65.0, 0.5),
            0.0,
        );
        let mut goal = AvoidEntity::new(Avoid::Player, 8.0, 1.6, 1.4);
        let mut level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w: &world,
            level: &mut level.level(),
            events: &mut events,
        };
        let target = goal.avoid_target(&mut m, &mut cx);
        goal.tick(&mut m, &mut cx);
        out = Some((target, m.ai.nav.speed_modifier));
    });
    out
}

/// `AvoidEntityGoal.canUse` passes over a player who is no candidate for a farther one who is, and `tick`
/// measures the player fled from.
#[test]
#[ignore = "daily"]
fn a_cod_flees_the_nearest_player_it_may_flee_and_measures_that_one_for_its_speed() {
    let Some((near, sprint)) = flees_the_nearest_it_may(Vec3::new(5.5, 65.0, 0.5)) else {
        return;
    };
    assert_eq!(
        near,
        Some(Vec3::new(5.5, 65.0, 0.5)),
        "the cod fled the player above it, or nobody"
    );
    assert_eq!(
        sprint, 1.4,
        "five blocks from the player it fled, the cod sprints"
    );
    let Some((far, walk)) = flees_the_nearest_it_may(Vec3::new(7.5, 65.0, 0.5)) else {
        return;
    };
    assert_eq!(far, Some(Vec3::new(7.5, 65.0, 0.5)));
    assert_eq!(
        walk, 1.6,
        "7.5 blocks from the player it fled, the cod walks: the player above is not measured"
    );
    let Some((none, _)) = flees_the_nearest_it_may(Vec3::new(5.5, 69.0, 0.5)) else {
        return;
    };
    assert_eq!(
        none, None,
        "two players four blocks above the cod are both no candidate"
    );
}
