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
