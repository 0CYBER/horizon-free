use super::*;

fn with_fixture(
    mut f: impl FnMut(
        &mut World,
        &BlockFacts,
        &BlockCollisionRegistry,
        &crate::motion::FluidResources,
        &crate::assets::Assets,
    ),
) {
    let Some(v) = crate::test_fixtures::vanilla() else {
        eprintln!("orb lava fixture unavailable: prepared resources missing");
        return;
    };
    let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
    let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
    let collision = &v.collision;
    let mut world = World::test_scene(assets, render, 3).unwrap();
    f(&mut world, facts, collision, &fluids, assets);
}

fn sample_orb(at: Vec3, health: i32) -> ExperienceOrb {
    ExperienceOrb {
        stuck: horizon_core::geometry::Vec3::ZERO,
        attachment_lifetime: Default::default(),
        fall_distance: 0.0,
        rotation: [0.0, 0.0],
        join: Default::default(),
        section_order: 0,
        no_gravity: false,
        id: 1,
        position: at,
        previous: at,
        velocity: Vec3::ZERO,
        value: 1,
        age: 0,
        on_ground: false,
        support: Default::default(),
        count: 1,
        ticks: 0,
        health,
        air: 300,
        following: None,
        first_tick: false,
        fire_ticks: 0,
        size_answer: None,
    }
}

/// `ExperienceOrb.tick`'s client prologue: a fresh client orb's first tick
/// only clears `firstTick` — it does not move, age or take gravity — while
/// the second client tick and a server orb's first tick run in full.
#[test]
#[ignore = "daily"]
fn a_client_orbs_first_tick_only_clears_first_tick() {
    with_fixture(|world, facts, collision, fluids, _assets| {
        let tick = |orb: &mut ExperienceOrb, server: bool| {
            orb.tick(
                world,
                facts,
                collision,
                None,
                server,
                &mut || 0.0,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |_, _| {},
            )
        };
        let at = Vec3::new(20.5, 5.0, 20.5);
        let mut orb = ExperienceOrb::new(1, at, Vec3::ZERO, 1);
        assert!(orb.first_tick);
        assert!(tick(&mut orb, false), "the orb stays");
        assert!(!orb.first_tick, "the prologue only clears the flag");
        assert_eq!(orb.position, at);
        assert_eq!(orb.velocity, Vec3::ZERO);
        assert_eq!((orb.age, orb.ticks), (0, 0));
        // The second client tick is full: gravity 0.03, then the air drag.
        tick(&mut orb, false);
        assert_eq!(orb.age, 1);
        assert!(
            (orb.velocity.y + 0.03 * f64::from(0.98_f32)).abs() < 1.0e-12,
            "{}",
            orb.velocity.y
        );
        assert!(orb.position.y < at.y, "{}", orb.position.y);
        // A server orb's first tick is full from the start.
        let mut server_orb = ExperienceOrb::new(2, at, Vec3::ZERO, 1);
        tick(&mut server_orb, true);
        assert!(!server_orb.first_tick);
        assert_eq!(server_orb.age, 1);
        assert!(
            (server_orb.velocity.y + 0.03 * f64::from(0.98_f32)).abs() < 1.0e-12,
            "{}",
            server_orb.velocity.y
        );
    });
}

/// `ExperienceOrb.tick` applies the blocks' effects after its move and before its drag,
/// a bubble column's among them: an orb at rest in a column over soul sand rises 5e-4
/// (the water's buoyancy), then the column adds 0.06 and the drag keeps 0.98 of it
/// (vanilla 26.3: Motion y 0.05929000117721967 after the first tick). Over magma it
/// drags down instead.
#[test]
#[ignore = "daily"]
fn an_orb_in_a_bubble_column_is_lifted_or_dragged() {
    with_fixture(|world, facts, collision, fluids, assets| {
        let registry = &assets.registry;
        for (floor, drag, up) in [
            ("minecraft:soul_sand", "false", true),
            ("minecraft:magma_block", "true", false),
        ] {
            let mut column = registry
                .state(registry.default_state("minecraft:bubble_column").unwrap())
                .unwrap()
                .clone();
            column.properties.insert("drag".into(), drag.into());
            let column = registry.id(&column).unwrap();
            world
                .set(20, 3, 20, registry.default_state(floor).unwrap())
                .unwrap();
            for y in 4..8 {
                world.set(20, y, 20, column).unwrap();
            }
            let mut orb = sample_orb(Vec3::new(20.5, 5.0, 20.5), 5);
            orb.tick_among(
                world,
                facts,
                collision,
                None,
                true,
                &mut || 0.0,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |_, _| {},
                &[],
            );
            if up {
                assert!(
                    (orb.velocity.y - 0.05929000117721967).abs() < 1.0e-9,
                    "lifted: {}",
                    orb.velocity.y
                );
            } else {
                assert!(orb.velocity.y < -0.02, "dragged: {}", orb.velocity.y);
            }
        }
    });
}

fn tick_in_lifting_column(
    [x, z]: [i32; 2],
    submerged: bool,
    at: Vec3,
    velocity: Vec3,
    check: impl Fn(&ExperienceOrb, &OrbMove),
) {
    with_fixture(|world, facts, collision, fluids, assets| {
        let registry = &assets.registry;
        let mut column = registry
            .state(registry.default_state("minecraft:bubble_column").unwrap())
            .unwrap()
            .clone();
        column.properties.insert("drag".into(), "false".into());
        let column = registry.id(&column).unwrap();
        world
            .set(
                x,
                3,
                z,
                registry.default_state("minecraft:soul_sand").unwrap(),
            )
            .unwrap();
        let top = if submerged { 7 } else { 8 };
        for y in 4..top {
            world.set(x, y, z, column).unwrap();
        }
        if submerged {
            world
                .set(x, 7, z, registry.default_state("minecraft:water").unwrap())
                .unwrap();
        }
        let mut orb = sample_orb(at, 5);
        orb.velocity = velocity;
        let (_, step) = orb.tick_among(
            world,
            facts,
            collision,
            None,
            true,
            &mut || 0.0,
            None,
            fluids,
            crate::test_resources::server_loop_context(),
            &mut |_, _| {},
            &[],
        );
        check(&orb, &step);
    });
}

/// `Entity.applyEffectsFromBlocks` walks the tick's move: an orb that starts in a bubble
/// column and leaves it sideways in one tick still takes the column's last lift.
#[test]
#[ignore = "daily"]
fn an_orb_leaving_a_bubble_column_sideways_takes_its_last_lift() {
    tick_in_lifting_column(
        [20, 20],
        false,
        Vec3::new(20.5, 5.0, 20.5),
        Vec3::new(1.0, 0.0, 0.0),
        |orb, _| {
            assert!(
                orb.position.x - 0.25 > 21.0,
                "clear of the column: {:?}",
                orb.position
            );
            assert!(orb.velocity.y > 0.05, "the last lift: {}", orb.velocity.y);
        },
    );
}

/// `Entity.applyEffectsFromBlocks` walks the blocks the box sweeps, not the box around
/// the whole move: an orb moving diagonally past a submerged column that lies inside that
/// box but off its path takes no lift and keeps its fall.
#[test]
#[ignore = "daily"]
fn an_orb_moving_diagonally_past_a_bubble_column_is_not_pushed() {
    tick_in_lifting_column(
        [21, 23],
        true,
        Vec3::new(20.5, 5.0, 20.5),
        Vec3::new(3.0, 0.0, 3.0),
        |orb, step| {
            assert!(orb.position.x > 23.0, "it went past: {:?}", orb.position);
            assert!(orb.velocity.y < 0.0, "no lift: {}", orb.velocity.y);
            assert!(!step.reset_fall, "the fall is kept");
        },
    );
}

/// The walk follows Entity.move's axis-ordered path, as the lava contact does: an orb
/// moving (3, 0, 3) goes along x first, so a submerged column at (22, 20) on that leg
/// lifts it and resets its fall although the straight diagonal misses it.
#[test]
#[ignore = "daily"]
fn an_orb_crossing_a_bubble_column_on_its_x_leg_is_pushed() {
    tick_in_lifting_column(
        [22, 20],
        true,
        Vec3::new(20.5, 5.0, 20.5),
        Vec3::new(3.0, 0.0, 3.0),
        |orb, step| {
            assert!(orb.position.z > 23.0, "it went past: {:?}", orb.position);
            assert!(
                orb.velocity.y > 0.0,
                "the column's lift: {}",
                orb.velocity.y
            );
            assert!(step.reset_fall, "the column resets the fall");
        },
    );
}

/// `BubbleColumnBlock.entityInside` acts only on a precise visit: a column cell the final
/// box meets (or any on a long move). An orb rising 0.06 out of the lower of two column
/// cells it spans is pushed once, by the cell it ends in (vanilla 26.3 hand row 995401:
/// Motion y 0.11760000097453592 on that tick, not 0.1764).
#[test]
#[ignore = "daily"]
fn an_orb_rising_out_of_a_column_cell_is_pushed_by_the_cell_it_ends_in() {
    tick_in_lifting_column(
        [20, 20],
        false,
        Vec3::new(20.5, 4.96, 20.5),
        Vec3::new(0.0, 0.06, 0.0),
        |orb, _| {
            assert!(
                orb.position.y > 5.0,
                "it left the lower cell: {:?}",
                orb.position
            );
            assert!(
                (orb.velocity.y - 0.11760000097453592).abs() < 1.0e-6,
                "one push: {}",
                orb.velocity.y
            );
        },
    );
}

/// `Entity.baseTick`: a server orb with `remainingFireTicks > 0` is hurt for
/// 1 on every tick where the counter is a multiple of 20, and the counter
/// drops by 1 each tick. `Fire: 100` meets that at 100, 80, 60, 40 and 20,
/// so the five health are gone on the 81st tick, with 19 fire ticks left.
/// A client copy only clears the fire; a fire-free orb stays at 5 health,
/// and a saved `Fire:-5s` is back to 0 after one server tick.
#[test]
#[ignore = "daily"]
fn a_burning_server_orb_is_hurt_every_twenty_ticks_and_burns_out() {
    with_fixture(|world, facts, collision, fluids, _| {
        let at = Vec3::new(20.5, 6.0, 20.5);
        let tick = |orb: &mut ExperienceOrb, server: bool| {
            orb.tick(
                world,
                facts,
                collision,
                None,
                server,
                &mut || 0.0,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |_, _| {},
            )
        };
        let mut orb = sample_orb(at, 5);
        orb.fire_ticks = 100;
        let mut health = Vec::new();
        for n in 1..=81 {
            let stays = tick(&mut orb, true);
            if n == 1 || n == 21 || n == 41 || n == 61 {
                health.push((n, orb.fire_ticks, orb.health, stays));
            }
            assert_eq!(stays, n < 81, "tick {n}");
        }
        assert_eq!(
            health,
            [
                (1, 99, 4, true),
                (21, 79, 3, true),
                (41, 59, 2, true),
                (61, 39, 1, true)
            ]
        );
        assert_eq!((orb.health, orb.fire_ticks), (0, 19));
        let mut client = sample_orb(at, 5);
        client.fire_ticks = 100;
        assert!(tick(&mut client, false));
        assert_eq!((client.health, client.fire_ticks), (5, 0));
        let mut cool = sample_orb(at, 5);
        cool.fire_ticks = -5;
        for _ in 0..40 {
            assert!(tick(&mut cool, true));
        }
        assert_eq!((cool.health, cool.fire_ticks), (5, 0));
    });
}

#[test]
#[ignore = "daily"]
fn a_server_orb_takes_lava_damage_after_moving_and_discards_at_zero() {
    with_fixture(|world, facts, collision, fluids, assets| {
        let lava = assets.registry.default_state("minecraft:lava").unwrap();
        world.set(20, 4, 20, lava).unwrap();
        let at = Vec3::new(20.5, 4.1, 20.5);
        let mut orb = sample_orb(at, 5);
        let mut client = orb.clone();
        for expected_age in 1..=2 {
            assert!(client.tick(
                world,
                facts,
                collision,
                None,
                false,
                &mut || 0.0,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |_, _| {}
            ));
            assert_eq!((client.health, client.age), (5, expected_age));
        }
        let mut sounds = Vec::new();
        assert!(orb.tick(
            world,
            facts,
            collision,
            None,
            true,
            &mut || 0.0,
            None,
            fluids,
            crate::test_resources::server_loop_context(),
            &mut |pos, pitch| sounds.push((pos, pitch)),
        ));
        assert_eq!((orb.health, orb.age), (1, 1));
        assert_eq!(sounds.len(), 1);
        sounds.clear();
        assert!(!orb.tick(
            world,
            facts,
            collision,
            None,
            true,
            &mut || 0.0,
            None,
            fluids,
            crate::test_resources::server_loop_context(),
            &mut |pos, pitch| sounds.push((pos, pitch)),
        ));
        assert_eq!((orb.health, orb.age), (-3, 2));
        assert_eq!(sounds.len(), 1);
    });
}

/// An `Invulnerable` orb refuses its burn too (`ExperienceOrb.hurtServer`'s
/// `isInvulnerableToBase`): the 20th tick asks the hook for `on_fire`, and a
/// refusal keeps the health while the fire burns on.
#[test]
#[ignore = "daily"]
fn an_invulnerable_orb_keeps_its_health_on_fire() {
    with_fixture(|world, facts, collision, fluids, _| {
        for refuses in [true, false] {
            let mut orb = sample_orb(Vec3::new(20.5, 30.0, 20.5), 5);
            orb.fire_ticks = 20;
            let mut asked = Vec::new();
            orb.tick_among_with_hook(
                world,
                facts,
                collision,
                None,
                true,
                &mut || 0.0,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                Some(&mut |_, _| {}),
                &[],
                None,
                None,
                &mut |_, damage| {
                    asked.push(damage.to_string());
                    refuses
                },
            );
            assert_eq!(asked, ["minecraft:on_fire"]);
            assert_eq!(orb.health, if refuses { 5 } else { 4 });
            assert_eq!(orb.fire_ticks, 19);
        }
    });
}

#[test]
#[ignore = "daily"]
fn an_invulnerable_orb_keeps_its_health_and_makes_no_lava_sound() {
    with_fixture(|world, facts, collision, fluids, assets| {
        let lava = assets.registry.default_state("minecraft:lava").unwrap();
        world.set(20, 4, 20, lava).unwrap();
        let mut orb = sample_orb(Vec3::new(20.5, 4.1, 20.5), 5);
        let mut sounds = 0;
        let mut calls = 0;
        assert!(
            orb.tick_among_with_hook(
                world,
                facts,
                collision,
                None,
                true,
                &mut || 0.0,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                Some(&mut |_, _| sounds += 1),
                &[],
                None,
                None,
                &mut |_, damage| {
                    assert_eq!(damage, "minecraft:lava");
                    calls += 1;
                    true
                },
            )
            .0
        );
        assert_eq!(orb.health, 5);
        assert_eq!(calls, 1);
        // Entity.lavaHurt plays the burn (and draws its pitch) only for a
        // hurt hurtServer took.
        assert_eq!(sounds, 0);
    });
}

#[test]
#[ignore = "daily"]
fn legacy_orb_in_air_or_water_or_non_lava_does_not_play_sound_or_consume_random() {
    with_fixture(|world, facts, collision, fluids, assets| {
        // Air scenario
        {
            let mut orb_air = sample_orb(Vec3::new(20.5, 6.0, 20.5), 5);
            let mut draws = 0;
            let mut next_float = || {
                draws += 1;
                0.5
            };
            let mut sounds = Vec::new();
            assert!(orb_air.tick(
                world,
                facts,
                collision,
                None,
                true,
                &mut next_float,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |pos, pitch| sounds.push((pos, pitch)),
            ));
            assert!(sounds.is_empty(), "orb in air must not play burn sound");
            assert_eq!(
                draws, 0,
                "orb in air must not consume random float for lava"
            );
            assert_eq!(orb_air.health, 5);
        }

        // Water scenario
        {
            let water = assets.registry.default_state("minecraft:water").unwrap();
            world.set(20, 4, 20, water).unwrap();
            let mut orb_water = sample_orb(Vec3::new(20.5, 4.1, 20.5), 5);
            let mut draws = 0;
            let mut next_float = || {
                draws += 1;
                0.5
            };
            let mut sounds = Vec::new();
            assert!(orb_water.tick(
                world,
                facts,
                collision,
                None,
                true,
                &mut next_float,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |pos, pitch| sounds.push((pos, pitch)),
            ));
            assert!(sounds.is_empty(), "orb in water must not play burn sound");
            assert_eq!(
                draws, 0,
                "orb in water must not consume random float for lava"
            );
            assert_eq!(orb_water.health, 5);
        }
    });
}

#[test]
#[ignore = "daily"]
fn negative_case_non_contact_or_client_orb_does_not_play_burn_sound() {
    with_fixture(|world, facts, collision, fluids, assets| {
        let lava = assets.registry.default_state("minecraft:lava").unwrap();
        world.set(20, 4, 20, lava).unwrap();

        // Distant orb (no contact)
        let mut orb_away = sample_orb(Vec3::new(22.5, 4.1, 22.5), 5);
        let mut draws = 0;
        let mut next_float = || {
            draws += 1;
            0.5
        };
        let mut sounds = Vec::new();
        assert!(orb_away.tick(
            world,
            facts,
            collision,
            None,
            true,
            &mut next_float,
            None,
            fluids,
            crate::test_resources::server_loop_context(),
            &mut |pos, pitch| sounds.push((pos, pitch)),
        ));
        assert!(
            sounds.is_empty(),
            "non-contact orb must not play burn sound"
        );
        assert_eq!(draws, 0, "non-contact orb must not consume random float");
        assert_eq!(orb_away.health, 5);

        // Client orb in lava (server = false)
        let mut client_orb = sample_orb(Vec3::new(20.5, 4.1, 20.5), 5);
        sounds.clear();
        assert!(client_orb.tick(
            world,
            facts,
            collision,
            None,
            false,
            &mut || 0.5,
            None,
            fluids,
            crate::test_resources::server_loop_context(),
            &mut |pos, pitch| sounds.push((pos, pitch)),
        ));
        assert!(
            sounds.is_empty(),
            "client orb in lava must not play burn sound"
        );
        assert_eq!(client_orb.health, 5);

        // A loaded zero-health orb survives in air until lava actually damages it (vanilla
        // checks health only inside `ExperienceOrb.hurtServer`).
        let mut zero_health_air = sample_orb(Vec3::new(22.5, 4.1, 22.5), 0);
        sounds.clear();
        let mut air_draws = 0;
        let discarded_in_air = !zero_health_air.tick(
            world,
            facts,
            collision,
            None,
            true,
            &mut || {
                air_draws += 1;
                0.5
            },
            None,
            fluids,
            crate::test_resources::server_loop_context(),
            &mut |pos, pitch| sounds.push((pos, pitch)),
        );
        assert!(
            !discarded_in_air,
            "zero-health orb in air survives until damaged"
        );
        assert!(
            sounds.is_empty(),
            "zero-health orb in air must not play burn sound"
        );
        assert_eq!(
            air_draws, 0,
            "zero-health orb in air must not consume random float"
        );

        // Once lava contacts a zero-health orb, hurt() discards it and plays the burn sound.
        let mut zero_health_lava = sample_orb(Vec3::new(19.5, 4.1, 20.5), 0);
        zero_health_lava.velocity.x = 1.0;
        sounds.clear();
        let mut lava_draws = 0;
        let discarded_in_lava = !zero_health_lava.tick(
            world,
            facts,
            collision,
            None,
            true,
            &mut || {
                lava_draws += 1;
                0.5
            },
            None,
            fluids,
            crate::test_resources::server_loop_context(),
            &mut |pos, pitch| sounds.push((pos, pitch)),
        );
        assert!(
            discarded_in_lava,
            "zero-health orb in lava is discarded on contact damage"
        );
        assert_eq!(sounds.len(), 1, "lava contact plays burn sound");
        assert_eq!(lava_draws, 1, "lava contact consumes one random float");
    });
}

#[test]
#[ignore = "daily"]
fn positive_case_server_orb_in_lava_plays_generic_burn_sound() {
    with_fixture(|world, facts, collision, fluids, assets| {
        let lava = assets.registry.default_state("minecraft:lava").unwrap();
        world.set(20, 4, 20, lava).unwrap();

        let at = Vec3::new(20.5, 4.1, 20.5);
        let mut orb = sample_orb(at, 5);
        let mut sounds = Vec::new();
        let float_val = 0.35_f32;
        let stays = orb.tick(
            world,
            facts,
            collision,
            None,
            true,
            &mut || float_val,
            None,
            fluids,
            crate::test_resources::server_loop_context(),
            &mut |pos, pitch| sounds.push((pos, pitch)),
        );
        assert!(stays, "orb survives first contact with 1 HP");
        assert_eq!(orb.health, 1);
        assert_eq!(sounds.len(), 1, "exactly one burn sound played");
        let expected_pitch = 2.0_f32 + float_val * 0.4_f32;
        assert!((sounds[0].1 - expected_pitch).abs() < 1e-6);
        assert_eq!(
            sounds[0].0,
            [orb.position.x, orb.position.y, orb.position.z]
        );
    });
}

#[test]
#[ignore = "daily"]
fn boundary_case_surviving_and_discarding_and_multi_contact_in_one_tick() {
    with_fixture(|world, facts, collision, fluids, assets| {
        let lava = assets.registry.default_state("minecraft:lava").unwrap();
        world.set(20, 4, 20, lava).unwrap();

        // 1. Surviving at 1 HP vs discarding at <= 0 HP
        let mut orb = sample_orb(Vec3::new(20.5, 4.1, 20.5), 5);
        let mut sounds = Vec::new();

        // Tick 1: 5 HP -> 1 HP (survives)
        assert!(orb.tick(
            world,
            facts,
            collision,
            None,
            true,
            &mut || 0.1,
            None,
            fluids,
            crate::test_resources::server_loop_context(),
            &mut |pos, pitch| sounds.push((pos, pitch)),
        ));
        assert_eq!(orb.health, 1);
        assert_eq!(sounds.len(), 1);
        assert!((sounds[0].1 - (2.0 + 0.1 * 0.4)).abs() < 1e-6);

        // Tick 2: 1 HP -> -3 HP (discarded)
        sounds.clear();
        assert!(!orb.tick(
            world,
            facts,
            collision,
            None,
            true,
            &mut || 0.9,
            None,
            fluids,
            crate::test_resources::server_loop_context(),
            &mut |pos, pitch| sounds.push((pos, pitch)),
        ));
        assert_eq!(orb.health, -3);
        assert_eq!(sounds.len(), 1);
        assert!((sounds[0].1 - (2.0 + 0.9 * 0.4)).abs() < 1e-6);

        // 2. Multiple lava contacts in a single tick
        world.set(21, 4, 20, lava).unwrap();
        let mut multi_orb = sample_orb(Vec3::new(19.5, 4.1, 20.5), 5);
        multi_orb.velocity = Vec3::new(2.0, 0.0, 0.0);
        let mut float_draws = vec![0.2_f32, 0.8_f32];
        let mut multi_sounds = Vec::new();
        let discarded = !multi_orb.tick(
            world,
            facts,
            collision,
            None,
            true,
            &mut || float_draws.remove(0),
            None,
            fluids,
            crate::test_resources::server_loop_context(),
            &mut |pos, pitch| multi_sounds.push((pos, pitch)),
        );
        assert!(discarded, "orb is discarded after two contacts");
        assert_eq!(multi_orb.health, -3);
        assert_eq!(multi_sounds.len(), 2, "both contacts triggered burn sound");
        assert!((multi_sounds[0].1 - (2.0 + 0.2 * 0.4)).abs() < 1e-6);
        assert!((multi_sounds[1].1 - (2.0 + 0.8 * 0.4)).abs() < 1e-6);
    });
}
