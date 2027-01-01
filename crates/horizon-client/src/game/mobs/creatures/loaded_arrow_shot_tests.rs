use crate::game::commands::Target;
use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
use horizon_client::{
    chunk::Chunk,
    mobs::Who,
    motion::PlayerMotion,
    projectiles::{Projectile, ProjectileKind},
};
use horizon_core::nbt::Tag;
use horizon_core::{geometry::Vec3, position::ChunkPos, random::RandomSource};
use std::sync::Arc;
fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.game_dir = Some(
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join(format!("h114-{:?}", std::thread::current().id())),
    );
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.build_registries();
    game.set_allow_commands(true);

    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("difficulty normal"));
    assert!(game.run_command("forceload add 0 0"));
    for (x, z) in [(0, 1), (1, 0), (1, 1)] {
        game.world
            .chunks
            .insert((x, z), Arc::new(Chunk::empty(x, z)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(x, z))
            .unwrap();
    }
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5)).unwrap());
    game.creative = true;
    assert!(game.run_command("fill 0 199 0 31 199 31 stone"));
    assert!(game.run_command("summon pig 13.5 200 2.5 {UUID:[I;114,0,0,99],NoAI:1b,NoGravity:1b}"));
    game.world.random.set_seed(114);
    test(&mut game);
}
fn start_events() {
    crate::game::sculk::TEST_POSTED_EVENTS.with(|v| *v.borrow_mut() = Some(Vec::new()));
}
fn take_shots() -> Vec<(&'static str, [f64; 3], Option<Who>)> {
    crate::game::sculk::TEST_POSTED_EVENTS.with(|v| {
        std::mem::take(v.borrow_mut().as_mut().unwrap())
            .into_iter()
            .filter(|e| e.0 == "minecraft:projectile_shoot")
            .collect()
    })
}
fn stop_events() {
    crate::game::sculk::TEST_POSTED_EVENTS.with(|v| *v.borrow_mut() = None);
}
fn owner(game: &Game<'_>) -> u32 {
    game.mobs
        .iter()
        .find(|m| game.persist.uuid_of(m.id) == Some([114, 0, 0, 99]))
        .unwrap()
        .id
}
/// `Shulker.hurtServer`: damage tagged `is_projectile` by a shulker bullet makes an open shulker
/// teleport (`hitByShulkerBullet`), also from `/damage ... by <bullet>`; a closed one stays.
#[test]
#[ignore = "daily"]
fn damage_by_a_shulker_bullet_teleports_an_open_shulker() {
    with_game(|game| {
        assert!(game.run_command(
            "summon shulker 7.5 200 7.5 {UUID:[I;114,0,0,1],Peek:100b,PersistenceRequired:1b}"
        ));
        assert!(game.run_command(
            "summon shulker 20.5 200 20.5 {UUID:[I;114,0,0,2],Peek:0b,PersistenceRequired:1b}"
        ));
        assert!(
            game.run_command(
                "summon shulker_bullet 9.5 202 9.5 {UUID:[I;114,0,0,20],NoGravity:1b}"
            )
        );
        // Give both shulkers a teleport candidate on the fixture's stone floor.
        for n in [1, 2] {
            let shulker = game
                .mobs
                .iter_mut()
                .find(|mob| game.persist.uuid_of(mob.id) == Some([114, 0, 0, n]))
                .unwrap();
            shulker.random.set_seed(13);
        }
        let at = |game: &Game<'_>, n: i32| {
            game.mobs
                .iter()
                .find(|m| game.persist.uuid_of(m.id) == Some([114, 0, 0, n]))
                .unwrap()
                .position
        };
        let (open, closed) = (at(game, 1), at(game, 2));
        assert!(game.run_command("damage 00000072-0000-0000-0000-000000000001 1 minecraft:mob_projectile by 00000072-0000-0000-0000-000000000014"));
        assert!(game.run_command("damage 00000072-0000-0000-0000-000000000002 1 minecraft:mob_projectile by 00000072-0000-0000-0000-000000000014"));
        assert_ne!(at(game, 1), open);
        assert_eq!(at(game, 2), closed);
    });
}
/// `Projectile.tick`: a rocket loaded without `HasBeenShot` posts
/// `projectile_shoot` on its first tick, once; one loaded shot posts none.
/// `FireworkRocketEntity.tick`'s launch sound skips a silent one.
#[test]
#[ignore = "daily"]
fn a_rocket_posts_its_shot_once_and_a_silent_one_launches_quietly() {
    with_game(|game| {
        let launch = "minecraft:entity.firework_rocket.launch";
        assert!(game.run_command(
            "summon firework_rocket 6.5 201.5 10.5 {LifeTime:100,Silent:1b,NoGravity:1b}"
        ));
        assert!(
            game.run_command("summon firework_rocket 9.5 201.5 10.5 {LifeTime:100,HasBeenShot:1b}")
        );
        assert!(
            game.rockets
                .iter()
                .all(|r| r.has_been_shot == (r.position.x == 9.5))
        );
        game.audio.heard.clear();
        start_events();
        game.tick_rockets();
        let first = take_shots();
        game.tick_rockets();
        let second = take_shots();
        stop_events();
        assert_eq!(
            first,
            vec![("minecraft:projectile_shoot", [6.5, 201.5, 10.5], None)]
        );
        assert!(second.is_empty());
        assert!(game.rockets.iter().all(|r| r.has_been_shot));
        // Only the rocket that isn't silent launches with a sound.
        assert_eq!(game.audio.heard.get(launch), Some(&1));
    });
}
/// #14440: an orb's move adds its drop to the fall outside water; landing
/// after a fall posts HIT_GROUND and forgets the fall (`Entity.checkFallDamage`);
/// in water the drop adds nothing, so a landing posts nothing.
#[test]
#[ignore = "daily"]
fn a_landing_orb_posts_hit_ground_after_a_fall() {
    use horizon_client::entities::OrbMove;
    with_game(|game| {
        assert!(game.run_command("summon experience_orb 6.5 200 10.5 {Value:1,fall_distance:2d}"));
        let i = game.orbs.len() - 1;
        let from = Vec3::new(6.5, 200.5, 10.5);
        let down = Vec3::new(0.0, -0.5, 0.0);
        start_events();
        // In the air: the drop adds to the fall.
        game.orbs[i].on_ground = false;
        game.orb_moved(
            i,
            OrbMove {
                was_on_fire: false,
                cactuses: 0,
                skipped: false,
                from,
                original: Some(down),
                in_lava: false,
                in_water: false,
                reset_fall: false,
                clear_freeze: false,
            },
        );
        assert_eq!(game.orbs[i].fall_distance, 2.5);
        // On the ground: HIT_GROUND, then the fall is gone.
        game.orbs[i].on_ground = true;
        game.orb_moved(
            i,
            OrbMove {
                was_on_fire: false,
                cactuses: 0,
                skipped: false,
                from,
                original: Some(down),
                in_lava: false,
                in_water: false,
                reset_fall: false,
                clear_freeze: false,
            },
        );
        assert_eq!(game.orbs[i].fall_distance, 0.0);
        // In water with no fall: no drop, so no landing event.
        game.orb_moved(
            i,
            OrbMove {
                was_on_fire: false,
                cactuses: 0,
                skipped: false,
                from,
                original: Some(down),
                in_lava: false,
                in_water: true,
                reset_fall: false,
                clear_freeze: false,
            },
        );
        let events: Vec<_> = crate::game::sculk::TEST_POSTED_EVENTS.with(|v| {
            std::mem::take(v.borrow_mut().as_mut().unwrap())
                .into_iter()
                .filter(|e| e.0 == "minecraft:hit_ground")
                .collect()
        });
        stop_events();
        assert_eq!(events.len(), 1);
        assert_eq!(game.orbs[i].fall_distance, 0.0);
    });
}
#[test]
#[ignore = "daily"]
fn a_canceled_orb_move_keeps_fluid_contact_without_landing() {
    use horizon_client::entities::OrbMove;
    with_game(|game| {
        assert!(game.run_command("summon experience_orb 6.5 200 10.5 {Value:1}"));
        let i = game.orbs.len() - 1;
        start_events();
        for (in_water, ticks, expected) in [(true, 2, 0.0), (false, 1, 4.0), (false, 2, 2.0)] {
            let orb = &mut game.orbs[i];
            orb.fall_distance = 4.0;
            orb.on_ground = true;
            orb.ticks = ticks;
            let from = orb.position;
            game.orb_moved(
                i,
                OrbMove {
                    was_on_fire: false,
                    cactuses: 0,
                    skipped: true,
                    from,
                    original: None,
                    in_water,
                    in_lava: !in_water,
                    reset_fall: false,
                    clear_freeze: false,
                },
            );
            assert_eq!(game.orbs[i].fall_distance, expected);
        }
        let events =
            crate::game::sculk::TEST_POSTED_EVENTS.with(|v| v.borrow_mut().take().unwrap());
        assert!(!events.iter().any(|e| e.0 == "minecraft:hit_ground"));
    });
}

/// `Entity.applyEffectsFromBlocks`: a half-block drop adds to the fall after
/// a web resets it, but water brushing the side erases even this drop.
#[test]
#[ignore = "daily"]
fn an_orb_counts_its_drop_after_a_web_but_not_in_water() {
    with_game(|game| {
        assert!(game.run_command("setblock 6 201 10 cobweb"));
        assert!(game.run_command("setblock 7 201 12 water"));
        for z in [10, 12, 14] {
            assert!(game.run_command(&format!(
                "summon experience_orb 6.875 202.125 {z}.5 {{Value:1,NoGravity:1b,fall_distance:4d,Motion:[0d,-0.5d,0d]}}"
            )));
        }
        game.tick_world(true).unwrap();
        assert_eq!(game.orbs.len(), 3);
        for orb in game.orbs.iter() {
            assert_eq!(orb.position.y, 201.625);
            let expected = match orb.position.z as i32 {
                10 => 0.5,
                12 => 0.0,
                14 => 4.5,
                _ => unreachable!(),
            };
            assert_eq!(orb.fall_distance, expected, "at {:?}", orb.position);
        }
    });
}
/// The covered column clears the previous fall before `Entity.applyEffectsFromBlocks`
/// adds this tick's drop. Only the deeper orb reaches the water and loses that drop too.
#[test]
#[ignore = "daily"]
fn an_orb_dropping_into_a_bubble_column_forgets_its_fall() {
    with_game(|game| {
        // Vanilla 26.4.1: z, initial vertical motion, y and fall_distance after one tick.
        let cases = [
            (10, -0.07, 200.95000000000002, 0.09999999999999432),
            (14, -0.17, 200.85000000000002, 0.0),
        ];
        game.orbs.clear();
        for (z, motion, ..) in cases {
            assert!(game.run_command(&format!("setblock 6 199 {z} soul_sand")));
            assert!(game.run_command(&format!("setblock 6 200 {z} bubble_column[drag=false]")));
            assert!(game.run_command(&format!("setblock 6 201 {z} glass_pane")));
            assert!(game.run_command(&format!(
                "summon experience_orb 6.15 201.05 {z}.15 {{Value:1,fall_distance:2d,Motion:[0d,{motion}d,0d]}}"
            )));
        }
        game.tick_world(true).unwrap();
        assert_eq!(game.orbs.len(), cases.len());
        for (z, _, y, fall) in cases {
            let orb = game.orbs.iter().find(|o| o.position.z as i32 == z).unwrap();
            assert_eq!(orb.position.y, y);
            assert_eq!(orb.fall_distance, fall, "at {:?}", orb.position);
        }
    });
}
/// `Entity.checkFallDamage`: an orb landing after a fall runs the block's
/// `fallOn` before HIT_GROUND: honey slides (its sound), farmland draws one
/// level float (before its LivingEntity check); stone does neither.
#[test]
#[ignore = "daily"]
fn a_landing_orb_runs_the_blocks_fall_on() {
    use horizon_client::entities::OrbMove;
    with_game(|game| {
        let slide = "minecraft:block.honey_block.slide";
        for (block, slides, draws) in [("stone", 0, 0), ("honey_block", 1, 0), ("farmland", 0, 1)] {
            assert!(game.run_command(&format!("setblock 6 200 10 {block}")));
            game.orbs.clear();
            assert!(
                game.run_command("summon experience_orb 6.5 201 10.5 {Value:1,fall_distance:2d}")
            );
            game.orbs[0].on_ground = true;
            game.audio.heard.clear();
            let mut expected = game.world.random.clone();
            for _ in 0..draws {
                expected.next_float();
            }
            game.orb_moved(
                0,
                OrbMove {
                    was_on_fire: false,
                    cactuses: 0,
                    skipped: false,
                    from: Vec3::new(6.5, 201.5, 10.5),
                    original: Some(Vec3::new(0.0, -0.5, 0.0)),
                    in_water: false,
                    in_lava: false,
                    reset_fall: false,
                    clear_freeze: false,
                },
            );
            assert_eq!(game.orbs[0].fall_distance, 0.0);
            assert_eq!(
                game.audio.heard.get(slide).copied().unwrap_or(0),
                slides,
                "{block}"
            );
            assert_eq!(
                game.world.random.clone().next_long(),
                expected.next_long(),
                "{block}: one draw per farmland landing"
            );
        }
    });
}
/// `Entity.applyEffectsFromBlocks`: an item that drops onto honey in one tick
/// slides (`HoneyBlock.fallOn`), but water it touches on the way takes its
/// fall first (`EntityFluidInteraction.getFallDistanceMultiplier`), so then it
/// only splashes (`updateFluidInteraction`'s water entry).
#[test]
#[ignore = "daily"]
fn an_item_dropping_onto_honey_slides_but_through_water_only_splashes() {
    with_game(|game| {
        assert!(game.run_command("setblock 6 200 10 honey_block"));
        for (above, expected) in [
            ("air", "minecraft:block.honey_block.slide"),
            ("water", "minecraft:entity.generic.splash"),
        ] {
            game.run_command(&format!("setblock 6 201 10 {above}"));
            game.dropped.clear();
            game.spawn_item(
                crate::items::ItemStack::new("minecraft:stone", 1),
                [6.5, 202.05, 10.5],
                [0.0, -1.2, 0.0],
                10,
            );
            game.dropped[0].ticks = 1;
            game.ticked_entities_through = u32::MAX;
            game.audio.capture = Some(Vec::new());
            game.tick_items();
            let sounds = game.audio.capture.take().unwrap();
            let order: Vec<&str> = sounds
                .iter()
                .map(|s| &*s.event)
                .filter(|e| *e == "minecraft:block.honey_block.slide" || e.ends_with(".splash"))
                .collect();
            assert_eq!(
                order,
                [expected],
                "{above}: {sounds:?} at {:?}",
                game.dropped.first().map(|i| i.position)
            );
        }
    });
}
/// `Entity.checkInsideBlocks` visits water under just one edge of the rocket
/// before `checkFallDamage` can post HIT_GROUND. Both rockets start above the water.
#[test]
#[ignore = "daily"]
fn water_grazed_by_a_landing_rocket_prevents_its_ground_event() {
    with_game(|game| {
        assert!(game.run_command("setblock 7 200 10 water"));
        for z in [10, 12] {
            assert!(game.run_command(&format!(
                "summon firework_rocket 6.9375 200.9375 {z}.5 {{LifeTime:100,HasBeenShot:1b,ShotAtAngle:1b,Motion:[0d,-1d,0d]}}"
            )));
        }
        start_events();
        game.tick_rockets();
        let landings: Vec<_> = crate::game::sculk::TEST_POSTED_EVENTS.with(|v| {
            std::mem::take(v.borrow_mut().as_mut().unwrap())
                .into_iter()
                .filter(|e| e.0 == "minecraft:hit_ground")
                .map(|e| e.1[2])
                .collect()
        });
        stop_events();
        assert_eq!(game.rockets.len(), 2);
        assert!(game.rockets.iter().all(|r| r.on_ground));
        assert_eq!(landings, [12.5]);
    });
}

/// `EntityFluidInteraction.getFallDistanceMultiplier` halves the whole
/// fall in lava, including on the first tick and the tick the rocket leaves.
#[test]
#[ignore = "daily"]
fn a_rocket_in_lava_halves_the_fall_including_its_drop() {
    with_game(|game| {
        assert!(game.run_command("setblock 6 202 10 lava"));
        assert!(game.run_command(
            "summon firework_rocket 6.5 202.75 10.5 {LifeTime:100,HasBeenShot:1b,ShotAtAngle:1b,fall_distance:4d,Motion:[0d,-0.5d,0d]}"
        ));
        game.update_chunk_tickets();
        for (height, fall) in [(202.25, 2.25), (201.75, 1.375)] {
            game.tick_rockets();
            assert_eq!(game.rockets[0].position.y, height);
            assert_eq!(game.rockets[0].fall_distance, fall);
        }
    });
}

/// #14318: an angled rocket falling onto stone builds up its fall and posts
/// HIT_GROUND when it lands (`Entity.checkFallDamage`); one falling into water
/// splashes once (`Entity.doWaterSplashEffect`: the sound and SPLASH) and lands
/// with no fall.
#[test]
#[ignore = "daily"]
fn a_falling_rocket_hits_the_ground_and_one_in_water_splashes() {
    with_game(|game| {
        assert!(game.run_command("setblock 20 200 10 water"));
        for x in [6, 20] {
            assert!(game.run_command(&format!(
            "summon firework_rocket {x}.5 202 10.5 {{LifeTime:100,HasBeenShot:1b,ShotAtAngle:1b,Motion:[0d,-0.5d,0d]}}"
        )));
        }
        game.audio.heard.clear();
        start_events();
        let mut falls = Vec::new();
        for _ in 0..6 {
            game.tick_rockets();
            falls.push(game.rockets[0].fall_distance);
        }
        let events: Vec<_> = crate::game::sculk::TEST_POSTED_EVENTS.with(|v| {
            std::mem::take(v.borrow_mut().as_mut().unwrap())
                .into_iter()
                .map(|e| (e.0, e.1[0].floor() as i32))
                .filter(|e| matches!(e.0, "minecraft:hit_ground" | "minecraft:splash"))
                .collect()
        });
        stop_events();
        // The fourth move ends on the stone without a collision; the fifth lands.
        assert_eq!(falls, [0.5, 1.0, 1.5, 2.0, 0.0, 0.0]);
        assert_eq!(game.rockets[1].fall_distance, 0.0);
        assert_eq!(
            events,
            [("minecraft:splash", 20), ("minecraft:hit_ground", 6)]
        );
        assert_eq!(
            game.audio.heard.get("minecraft:entity.generic.splash"),
            Some(&1)
        );
    });
}

/// Primed TNT that falls onto a block runs its `Block.fallOn`, though it isn't
/// living: honey plays its slide sound (`HoneyBlock.fallOn`), and farmland
/// draws one float from the level random (`FarmlandBlock.fallOn`, before its
/// LivingEntity check); stone does neither.
#[test]
#[ignore = "daily"]
fn primed_tnt_landing_runs_the_blocks_fall_on() {
    with_game(|game| {
        let slide = "minecraft:block.honey_block.slide";
        for (block, slides, draws) in [("stone", 0, 0), ("honey_block", 1, 0), ("farmland", 0, 1)] {
            assert!(game.run_command(&format!("setblock 6 200 10 {block}")));
            game.tnts.clear();
            game.add_primed_tnt(
                horizon_core::position::BlockPos::new(6, 203, 10),
                0.0,
                80,
                None,
                None,
            );
            game.tnts[0].velocity = Vec3::ZERO;
            game.audio.heard.clear();
            let mut expected = game.world.random.clone();
            for _ in 0..draws {
                expected.next_float();
            }
            let mut landed = false;
            for _ in 0..40 {
                game.tick_one_tnt(0, &[]).unwrap();
                if game.tnts[0].on_ground {
                    landed = true;
                    break;
                }
            }
            assert!(landed, "the TNT lands on {block}");
            assert_eq!(
                game.audio.heard.get(slide).copied().unwrap_or(0),
                slides,
                "{block}"
            );
            let (mut after, mut want) = (game.world.random.clone(), expected);
            assert_eq!(
                after.next_long(),
                want.next_long(),
                "{block}: one draw per farmland landing"
            );
        }
    });
}
/// `FallingBlockEntity.causeFallDamage`: an anvil that hurts something wears
/// by `this.random`, its own random; the level random is left alone (the
/// farmland it may land on draws from that one).
#[test]
#[ignore = "daily"]
fn an_anvils_wear_leaves_the_level_random_alone() {
    with_game(|game| {
        assert!(game.run_command(
            "summon husk 6.5 200 10.5 {NoAI:1b,Silent:1b,attributes:[{id:\"minecraft:max_health\",base:100d}],Health:100f}"
        ));
        assert!(game.run_command(
            "summon falling_block 6.5 200 10.5 {BlockState:{id:\"minecraft:anvil\"},Time:1,HurtEntities:1b,FallHurtAmount:2f,FallHurtMax:40}"
        ));
        let registry = &game.pack.assets.registry.clone();
        let mut anvil = game.falling.last().unwrap().clone();
        anvil.state = registry.default_state("minecraft:anvil").unwrap();
        let mut level = game.world.random.clone();
        game.falling_block_impact(&mut anvil, 30.0);
        // A fall of 30 wears it for sure (0.05 + 29 * 0.05 > 1).
        let chipped = registry.default_state("minecraft:chipped_anvil");
        assert_eq!(Some(anvil.state), chipped, "the anvil wore");
        let husk = game
            .mobs
            .iter()
            .find(|m| m.species() == horizon_client::mobs::Species::Husk)
            .unwrap();
        assert!(husk.health < 100.0, "the anvil hit the husk");
        assert_eq!(game.world.random.clone().next_long(), level.next_long());
    });
}
/// 26.4.1 `IcicleBlock` is a `SpeleothemBlock`: what it falls on is hurt by
/// `falling_stalactite`, and it breaks with its own level event, 1055.
#[test]
#[ignore = "daily"]
fn a_falling_icicle_hurts_as_a_stalactite_and_breaks_with_its_own_event() {
    use horizon_client::mobs::{DamageKind, Species};
    use horizon_world::level::LevelEvent;
    with_game(|game| {
        assert!(game.run_command("summon husk 6.5 200 10.5 {NoAI:1b,Silent:1b}"));
        assert!(game.run_command(
            "summon falling_block 6.5 200 10.5 {BlockState:{id:\"minecraft:icicle\"},Time:1,HurtEntities:1b,FallHurtAmount:1f,FallHurtMax:40}"
        ));
        let mut icicle = game.falling.last().unwrap().clone();
        icicle.damage.cancel_drop = true;
        game.falling_block_impact(&mut icicle, 5.0);
        let husk = (game.mobs.iter())
            .find(|m| m.species() == Species::Husk)
            .unwrap();
        assert_eq!(
            husk.last_damage.map(|(damage, _)| damage.kind),
            Some(DamageKind::FallingStalactite)
        );
        game.level_events.clear();
        game.finish_falling_block(icicle, [6, 200, 10]);
        let events: Vec<_> = (game.level_events.iter())
            .filter_map(|event| match event {
                LevelEvent::LevelEvent { id, pos, .. } => Some((*id, [pos.x, pos.y, pos.z])),
                _ => None,
            })
            .collect();
        assert_eq!(events, [(1055, [6, 200, 10])]);
    });
}
#[test]
#[ignore = "daily"]
fn loaded_arrow_first_tick_dispatches_once_with_its_real_owner() {
    with_game(|game| {
        let owner = owner(game);
        // Already-shot is an independent silent control before the old failure.
        for (n, flag) in [(1, Some(1)), (2, None), (3, Some(0))] {
            let extra = flag
                .map(|f| format!(",HasBeenShot:{f}b"))
                .unwrap_or_default();
            assert!(game.run_command(&format!("summon arrow 6.5 201.5 10.5 {{UUID:[I;114,0,0,{n}],NoGravity:1b,Motion:[0d,0d,0d],Owner:[I;114,0,0,99]{extra}}}")));
            let id = game
                .creatures
                .projectiles
                .iter()
                .find(|p| game.persist.uuid_of(p.id) == Some([114, 0, 0, n]))
                .unwrap()
                .id;
            let p = game
                .creatures
                .projectiles
                .iter()
                .find(|p| p.id == id)
                .unwrap();
            assert_eq!(p.owner_uuid, Some([114, 0, 0, 99]));
            assert_eq!(p.arrow.as_ref().unwrap().has_been_shot, flag == Some(1));
            assert!(p.no_gravity);
            assert_eq!(p.velocity, Vec3::ZERO);
            start_events();
            game.tick_projectiles().unwrap();
            let p = game
                .creatures
                .projectiles
                .iter()
                .find(|p| p.id == id)
                .unwrap();
            assert!(p.arrow.as_ref().unwrap().has_been_shot);
            assert_eq!(p.position, Vec3::new(6.5, 201.5, 10.5));
            assert_eq!(p.velocity, Vec3::ZERO);
            let first = take_shots();
            game.tick_projectiles().unwrap();
            let second = take_shots();
            stop_events();
            assert!(second.is_empty(), "no repeated shot on tick2");
            let expected = if flag == Some(1) {
                Vec::new()
            } else {
                vec![(
                    "minecraft:projectile_shoot",
                    [6.5, 201.5, 10.5],
                    Some(Who::Mob(owner)),
                )]
            };
            assert_eq!(first, expected, "actual first tick, input={flag:?}");
            assert!(game.run_command(&format!(
                "kill {}",
                horizon_protocol::crypto::uuid_string(horizon_client::lan::playerdata::ints_uuid(
                    [114, 0, 0, n]
                ))
            )));
        }
    });
}
fn natural(kind: &str) {
    with_game(|game| {
        let shooter = owner(game);
        match kind {
            "bow"=>{
                assert!(game.run_command("item replace entity @s weapon.mainhand with bow"));
                assert!(game.run_command("item replace entity @s hotbar.1 with arrow 4"));
            },
            "crossbow"=>assert!(game.run_command("item replace entity @s weapon.mainhand with crossbow[charged_projectiles=[{id:\"minecraft:arrow\",count:1}]]")),
            _=>{}
        }
        let clock = game.world.game_time;
        start_events();
        match kind {
            "bow" => {
                let bow = game.held().unwrap().clone();
                game.release_bow(&bow, 20);
            }
            "crossbow" => {
                let bow = game.held().unwrap().clone();
                assert!(game.use_crossbow(&bow));
            }
            "mob" => {
                let mut p = Projectile::new(
                    ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: None,
                    },
                    Vec3::new(6.5, 201.5, 6.5),
                    Some(Who::Mob(shooter)),
                );
                p.velocity = Vec3::new(0.0, 0.0, 1.0);
                game.launch_mob_projectile(p);
            }
            _ => unreachable!(),
        }
        assert_eq!(game.creatures.projectiles.len(), 1, "real launch {kind}");
        let p = &game.creatures.projectiles[0];
        let id = p.id;
        assert!(id > 0);
        assert!(
            !p.arrow.as_ref().unwrap().has_been_shot,
            "saved pre-tick state"
        );
        let launch = take_shots();
        game.tick_projectiles().unwrap();
        let p = game
            .creatures
            .projectiles
            .iter()
            .find(|p| p.id == id)
            .unwrap();
        assert!(p.arrow.as_ref().unwrap().has_been_shot);
        let at = [p.position.x, p.position.y, p.position.z];
        let first = take_shots();
        game.tick_projectiles().unwrap();
        let second = take_shots();
        stop_events();
        assert_eq!(
            game.world.game_time, clock,
            "fixture directly invokes actual projectile ticks; runtime clocks independently admitted"
        );
        println!("H114_RNG {kind} {}", game.world.random.next_long());
        assert_eq!(
            [launch.len(), first.len(), second.len()],
            [0, 1, 0],
            "actual launch/tick1/tick2 counts {kind}"
        );
        assert_eq!(
            first[0],
            (
                "minecraft:projectile_shoot",
                at,
                Some(if kind == "mob" {
                    Who::Mob(shooter)
                } else {
                    Who::Player
                })
            )
        );
    });
}
#[test]
#[ignore = "daily"]
fn bow_launch_uses_only_the_first_tick_event() {
    natural("bow")
}
#[test]
#[ignore = "daily"]
fn crossbow_launch_uses_only_the_first_tick_event() {
    natural("crossbow")
}
#[test]
#[ignore = "daily"]
fn mob_launch_uses_only_the_first_tick_event() {
    natural("mob")
}
#[test]
#[ignore = "daily"]
fn rocket_and_mob_trident_post_only_on_their_first_tick() {
    with_game(|game| {
        assert!(game.run_command("item replace entity @s weapon.mainhand with crossbow[charged_projectiles=[{id:\"minecraft:firework_rocket\",count:1}]]"));
        start_events();
        let bow = game.held().unwrap().clone();
        assert!(game.use_crossbow(&bow));
        assert_eq!(game.rockets.len(), 1);
        assert!(take_shots().is_empty(), "no rocket shot before its tick");
        game.tick_rockets();
        assert_eq!(take_shots().len(), 1, "rocket first tick");
        game.tick_rockets();
        assert!(take_shots().is_empty(), "no repeated rocket shot");
        stop_events();
        for route in ["flight", "finish_hit", "breeze"] {
            if route == "breeze" {
                assert!(game.run_command("summon breeze 6.5 201.5 7.5 {NoAI:1b,NoGravity:1b}"));
            }
            let mut p = Projectile::new(
                ProjectileKind::Trident { critical: false },
                Vec3::new(6.5, 201.5, 6.5),
                Some(Who::Mob(owner(game))),
            );
            p.velocity = Vec3::new(0.0, 0.0, 1.0);
            start_events();
            game.launch_mob_projectile(p);
            let id = game.creatures.projectiles.last().unwrap().id;
            assert!(
                take_shots().is_empty(),
                "no trident shot before its tick: {route}"
            );
            if route == "finish_hit" {
                let p = game.creatures.projectiles.pop().unwrap();
                game.finish_arrow_hit(p, super::EntityHit::Deflected);
            } else {
                game.tick_projectiles().unwrap();
            }
            assert_eq!(take_shots().len(), 1, "trident first tick: {route}");
            if route == "breeze" {
                let p = game
                    .creatures
                    .projectiles
                    .iter()
                    .find(|p| p.id == id)
                    .unwrap();
                assert!(
                    p.velocity.z < 0.0,
                    "the actual breeze deflected the trident"
                );
            }
            game.tick_projectiles().unwrap();
            assert!(take_shots().is_empty(), "no repeated trident shot: {route}");
            stop_events();
        }
    });
}
#[test]
#[ignore = "daily"]
fn finish_hit_dispatches_once_and_the_next_tick_does_not_repeat_it() {
    with_game(|game| {
        assert!(game.run_command("summon arrow 6.5 201.5 10.5 {UUID:[I;114,0,0,20],NoGravity:1b,Motion:[0d,0d,0d],Owner:[I;114,0,0,99]}"));
        let mut arrow = game.creatures.projectiles.pop().unwrap();
        let owner = owner(game);
        assert_eq!(arrow.owner_uuid, Some([114, 0, 0, 99]));
        // Resolve through the actual registered owner, as tick_projectiles does.
        arrow.owner = game.who_by_uuid(arrow.owner_uuid.unwrap());
        assert_eq!(arrow.owner, Some(Who::Mob(owner)));
        assert!(!arrow.arrow.as_ref().unwrap().has_been_shot);
        let id = arrow.id;
        start_events();
        game.finish_arrow_hit(arrow, super::EntityHit::Deflected);
        let first = take_shots();
        assert!(
            game.creatures
                .projectiles
                .iter()
                .find(|p| p.id == id)
                .unwrap()
                .arrow
                .as_ref()
                .unwrap()
                .has_been_shot
        );
        game.tick_projectiles().unwrap();
        assert!(take_shots().is_empty());
        stop_events();
        assert_eq!(
            first,
            vec![(
                "minecraft:projectile_shoot",
                [6.5, 201.5, 10.5],
                Some(Who::Mob(owner))
            )]
        );
    });
}
#[test]
#[ignore = "daily"]
fn finish_hit_uses_registered_guest_context_and_restores_the_host() {
    use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::{atomic::AtomicI32, mpsc};
    with_game(|game| {
        game.lan_host(
            crate::game::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::loopback(0, "arrow-test".into(), 2)
            },
            HubConfig {
                default_game_mode: 1,
                guest_commands: true,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                dimension: "minecraft:overworld".into(),
                allow_flight: false,
                seed: 0,
                max_players: 2,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
        )
        .unwrap();
        let (tx, _rx) = mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn: 2,
                uuid: 114,
                name: "ArrowGuest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [6.5, 200.0, 6.5],
            2,
        );
        guest.dimension = "minecraft:overworld".into();
        guest.placed = true;
        guest.loaded = true;
        guest.permission = 4;
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        let host_uuid = game.acting_player_uuid();
        game.as_guest(2,|g| {
            assert_eq!(g.lan_acting,Some(2));
            assert_eq!(g.acting_player_uuid(),[0,0,0,114]);
            assert!(g.run_command("item replace entity @s weapon.mainhand with crossbow[charged_projectiles=[{id:\"minecraft:arrow\",count:1}]]"));
            let bow=g.held().unwrap().clone();assert!(g.use_crossbow(&bow));
        }).unwrap();
        assert_eq!(game.acting_player_uuid(), host_uuid);
        assert_eq!(game.lan_acting, None);
        let arrow = game.creatures.projectiles.pop().unwrap();
        assert_eq!(arrow.guest, Some(2));
        assert_eq!(arrow.owner, Some(Who::Player));
        assert_eq!(arrow.owner_uuid, Some([0, 0, 0, 114]));
        assert!(!arrow.arrow.as_ref().unwrap().has_been_shot);
        let at = [arrow.position.x, arrow.position.y, arrow.position.z];
        let id = arrow.id;
        start_events();
        game.finish_arrow_hit(arrow, super::EntityHit::Deflected);
        let first = take_shots();
        assert_eq!(game.acting_player_uuid(), host_uuid);
        assert_eq!(game.lan_acting, None);
        assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].uuid, 114);
        assert!(
            game.creatures
                .projectiles
                .iter()
                .find(|p| p.id == id)
                .unwrap()
                .arrow
                .as_ref()
                .unwrap()
                .has_been_shot
        );
        game.tick_projectiles().unwrap();
        assert!(take_shots().is_empty());
        stop_events();
        assert_eq!(
            first,
            vec![("minecraft:projectile_shoot", at, Some(Who::Player))]
        );
    });
}

/// `Projectile.addAdditionalSaveData` writes the owner reference of any projectile: a bullet a
/// mob shot (its owner a `Who`, no loaded reference) saves its shooter's UUID.
#[test]
#[ignore = "daily"]
fn a_bullet_a_mob_shot_saves_its_owner() {
    with_game(|game| {
        let shooter = owner(game);
        let mut bullet = Projectile::new(
            ProjectileKind::ShulkerBullet {
                target: None,
                dir: None,
                steps: 0,
                delta: [0.0; 3],
                seed: 1,
            },
            Vec3::new(6.5, 201.5, 6.5),
            Some(Who::Mob(shooter)),
        );
        bullet.velocity = Vec3::ZERO;
        // A command finds an entity by its id.
        game.next_entity += 1;
        bullet.id = game.next_entity;
        game.creatures.projectiles.push(bullet);
        let index = game.creatures.projectiles.len() - 1;
        assert_eq!(game.projectile_owner_uuid(index), Some([114, 0, 0, 99]));
        let id = game.creatures.projectiles[index].id;
        let owner_of = |tag: &Tag| tag.get("Owner").cloned();
        let ints = |u: [i32; 4]| Tag::IntArray(u.to_vec());
        // `/data get entity` and the chunk save both write the owner's UUID.
        let command = game.command_target_nbt(Target::Projectile(id)).unwrap();
        assert_eq!(owner_of(&command), Some(ints([114, 0, 0, 99])));
        let keys = std::collections::HashSet::from([(0, 0)]);
        let saved = game.entity_chunks(&keys, false);
        let tag = saved
            .iter()
            .flat_map(|(_, tags)| tags)
            .find(|t| t.get("id") == Some(&Tag::String("minecraft:shulker_bullet".into())))
            .unwrap();
        assert_eq!(owner_of(tag), Some(ints([114, 0, 0, 99])));
        // A loaded reference wins over the shooter.
        game.creatures
            .projectiles
            .update(index, |p| p.owner_uuid = Some([5, 6, 7, 8]));
        assert_eq!(game.projectile_owner_uuid(index), Some([5, 6, 7, 8]));
        let command = game.command_target_nbt(Target::Projectile(id)).unwrap();
        assert_eq!(owner_of(&command), Some(ints([5, 6, 7, 8])));
        let saved = game.entity_chunks(&keys, false);
        let tag = saved
            .iter()
            .flat_map(|(_, tags)| tags)
            .find(|t| t.get("id") == Some(&Tag::String("minecraft:shulker_bullet".into())))
            .unwrap();
        assert_eq!(owner_of(tag), Some(ints([5, 6, 7, 8])));
    });
}

#[test]
#[ignore = "daily"]
fn bounced_arrow_keeps_tick_order_without_refiring_projectile_launch() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct LaunchCounter(Arc<AtomicUsize>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for LaunchCounter {
        fn projectile_launch(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::ProjectileLaunchEvent<'_>,
        ) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    let launches = Arc::new(AtomicUsize::new(0));
    let mods = vec![mod_api::ModEntry::new(
        "launch_counter",
        Box::new(LaunchCounter(launches.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            assert!(
                game.run_command("summon arrow 6.5 201.5 10.5 {NoGravity:1b,Motion:[0d,0d,1d]}")
            );
            assert!(
                game.run_command("summon arrow 8.5 201.5 10.5 {NoGravity:1b,Motion:[0d,0d,1d]}")
            );
            let ids: Vec<u32> = game.creatures.projectiles.iter().map(|p| p.id).collect();
            assert_eq!(ids.len(), 2);
            let (first_id, second_id) = (ids[0], ids[1]);
            let before_bounce = launches.load(Ordering::Relaxed);

            // Simulate the first arrow bouncing off an entity: it must stay ahead of the second
            // projectile and must not fire `projectile_launch` again.
            let first = game.creatures.projectiles.remove(0);
            game.finish_arrow_hit(first, super::EntityHit::Deflected);

            let after_ids: Vec<u32> = game.creatures.projectiles.iter().map(|p| p.id).collect();
            assert_eq!(after_ids, vec![first_id, second_id]);
            assert_eq!(launches.load(Ordering::Relaxed), before_bounce);
        });
    });
}
