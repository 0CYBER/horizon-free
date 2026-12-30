//! Gravity at the tick's actual application point, including client prediction.
use super::native_entity_refs::tests::{with_client_game, with_game};
use horizon_client::chunk::Chunk;
use horizon_client::{mobs::Mob, motion::PlayerMotion, sprint::Keys};
use horizon_core::geometry::Vec3;
use horizon_core::position::ChunkPos;
use horizon_protocol::packets::play::{self, Clientbound as C};
use mod_api::{EntityGravityEvent, EntityRef, Hooks, LoopContext};
use std::sync::Arc;

struct Field {
    coast: Option<EntityRef>,
}

#[mod_api::__subscriptions]
impl Hooks for Field {
    fn entity_gravity(&self, _: &dyn LoopContext, event: &mut EntityGravityEvent<'_>) {
        let down = event.gravity[1];
        *event.gravity = match event.kind {
            _ if Some(event.entity) == self.coast => [0.0; 3],
            "minecraft:item" if event.position[0] >= 9.0 => [0.5, f64::NAN, 0.0],
            "minecraft:item" if event.position[0] >= 8.0 => [0.5, 0.0, 0.0],
            "minecraft:item" => [-down, 0.0, 0.0],
            "minecraft:falling_block" => [0.0, 0.0, down * 0.5],
            "minecraft:spectral_arrow" => [0.0, -down, 0.0],
            "minecraft:arrow" if event.position[0] > 6.0 => [down, 0.0, 0.0],
            "minecraft:player" if event.position[0] >= 6.0 => [down * 0.5, 0.0, 0.0],
            "minecraft:pig" => [0.0, 0.0, down * 0.5],
            _ => [0.0, 0.0, 1.01],
        };
    }
}

fn with_field(coast: Option<EntityRef>, run: impl FnOnce()) {
    let mods: mod_api::Mods =
        vec![mod_api::ModEntry::new("field", Box::new(Field { coast }))].into();
    mod_platform::testing::with_mods(mods, run);
}

#[test]
#[ignore = "daily"]
fn gravity_redirects_before_item_and_sand_moves_and_after_arrow_drag() {
    with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        game.refresh_prediction_epoch();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        game.load_ticking_neighbourhood(0, 0);
        assert!(game.run_command("forceload add 0 0"));
        for command in [
            "fill 1 203 13 3 205 15 water",
            "setblock 9 204 12 stone",
            r#"summon item 2.5 204 2.5 {Item:{id:"minecraft:stone",count:1},Motion:[0d,0d,0d]}"#,
            r#"summon item 5.5 204 2.5 {Item:{id:"minecraft:stone",count:1},Motion:[0d,0d,0.25d]}"#,
            r#"summon item 8.5 204 2.5 {Item:{id:"minecraft:stone",count:1},NoGravity:1b,Motion:[0d,0d,0d]}"#,
            r#"summon item 11.5 204 2.5 {Item:{id:"minecraft:stone",count:1},Motion:[0d,0d,0d]}"#,
            r#"summon item 2.5 204 14.5 {Item:{id:"minecraft:stone",count:1},Motion:[0d,0d,0d]}"#,
            r#"summon falling_block 4.5 204 6.5 {BlockState:"minecraft:sand",Motion:[0d,0d,0d]}"#,
            "summon arrow 5.5 204 9.5 {Motion:[1d,0d,0d]}",
            "summon spectral_arrow 11.5 204 9.5 {Motion:[0d,0d,0.25d]}",
            "summon arrow 1.5 204 12.5 {Motion:[0d,0d,0.25d]}",
            "summon arrow 8.5 204.5 12.5 {Motion:[1d,0d,0d]}",
        ] {
            assert!(game.run_command(command), "{command}");
        }
        let coast = game.entity(game.dropped[1].id).unwrap();
        with_field(Some(coast), || game.tick().unwrap());

        let drag = f64::from(0.98_f32);
        assert_eq!(game.dropped[0].position, Vec3::new(2.54, 204.0, 2.5));
        assert_eq!(game.dropped[0].velocity, Vec3::new(0.04 * drag, 0.0, 0.0));
        assert_eq!(game.dropped[1].position, Vec3::new(5.5, 204.0, 2.75));
        assert_eq!(game.dropped[2].position, Vec3::new(8.5, 204.0, 2.5));
        // A NaN rejects the whole change, including the finite X component.
        assert_eq!(game.dropped[3].position, Vec3::new(11.5, 203.96, 2.5));
        // The submerged item takes buoyancy instead of the sideways pull.
        assert_eq!(
            game.dropped[4].position,
            Vec3::new(2.5, 204.0 + f64::from(0.0005_f32), 14.5)
        );
        assert_eq!(game.falling[0].position, Vec3::new(4.5, 204.0, 6.48));
        assert_eq!(game.falling[0].velocity, Vec3::new(0.0, 0.0, -0.02 * drag));

        let shots = &game.creatures.projectiles;
        let drag = f64::from(0.99_f32);
        // Only the post-move position has crossed the field boundary at X = 6.
        assert_eq!(shots[0].position, Vec3::new(6.5, 204.0, 9.5));
        assert_eq!(shots[0].velocity, Vec3::new(drag - 0.05, 0.0, 0.0));
        assert_eq!(shots[1].velocity, Vec3::new(0.0, 0.05, 0.25 * drag));
        // This arrow's out-of-range proposal falls back to its downward pull.
        assert_eq!(shots[2].velocity, Vec3::new(0.0, -0.05, 0.25 * drag));
        assert!(shots[3].stuck);
        assert_eq!(shots[3].velocity, Vec3::ZERO);
    });
}

#[test]
#[ignore = "daily"]
fn client_predicts_free_fall_only_with_matching_gameplay_mods() {
    with_client_game(|game| {
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "gravity").unwrap();
        let remote = game.remote.as_mut().unwrap();
        remote.external_server = true;
        let kind = remote
            .builtin
            .registries
            .get("minecraft:entity_type")
            .unwrap()
            .id("minecraft:falling_block")
            .unwrap();
        let sand = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sand")
            .unwrap();
        for (id, matches) in [(101, false), (102, true)] {
            Arc::make_mut(&mut game.remote.as_mut().unwrap().registries).matching_mods = matches;
            game.refresh_prediction_epoch();
            game.handle_packet(C::AddEntity(play::AddEntity {
                id,
                uuid: id as u128,
                kind,
                position: [4.5, 204.0, 6.5],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: sand.0 as i32,
            }))
            .unwrap();
            with_field(None, || game.tick_remote_entities(true));
            let position = game
                .falling
                .iter()
                .find(|f| f.id == id as u32)
                .unwrap()
                .position;
            let expected = if matches {
                Vec3::new(4.5, 204.0, 6.48)
            } else {
                Vec3::new(4.5, 203.96, 6.5)
            };
            assert_eq!(position, expected);
        }
    });
}

#[test]
#[ignore = "daily"]
fn player_crosses_the_field_with_input_and_replays_the_same_acceleration() {
    with_client_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let start = Vec3::new(5.875, 204.0, 4.5);
        let keys = Keys {
            forward: true,
            ..Default::default()
        };
        let mut step = |matching: bool, replay, flying| {
            game.refresh_prediction_epoch();
            if !matching {
                Arc::make_mut(&mut game.loop_context).prediction_epoch = None;
            }
            let mut player = PlayerMotion::new(game.motion, start).unwrap();
            player.client_side = true;
            player.may_fly = flying;
            player.flying = flying;
            player.velocity.x = 0.25;
            game.player = Some(player);
            game.with_displacement_motion(|world| {
                if replay {
                    world.replayed_tick(keys, false).unwrap();
                } else {
                    world.controlled_simulation_tick(keys).unwrap();
                }
                (world.player.position, world.player.velocity)
            })
        };
        with_field(None, || {
            let (position, velocity) = step(true, false, false);
            assert_eq!(position.x, 6.125);
            assert!(position.z > start.z);
            assert_eq!(velocity.x, (0.25 - 0.04) * f64::from(0.91_f32));
            assert_eq!(velocity.y, 0.0);
            assert_eq!(step(true, true, false), (position, velocity));
            let vanilla = step(false, false, false).1;
            assert_eq!(vanilla.y, -0.08 * f64::from(0.98_f32));
            assert_eq!(step(true, false, true), step(false, false, true));
        });
    });
}

#[test]
#[ignore = "daily"]
fn grounded_server_travel_and_replay_take_the_pull_after_landing() {
    with_game(|game| {
        game.refresh_prediction_epoch();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(8, 63, 4, stone).unwrap();
        let start = Vec3::new(8.5, 64.0, 4.5);
        for replay in [false, true] {
            let mut player = PlayerMotion::new(game.motion, start).unwrap();
            player.client_side = replay;
            game.player = Some(player);
            game.with_displacement_motion(|world| {
                for _ in 0..2 {
                    world.controlled_simulation_tick(Keys::default()).unwrap();
                }
                assert!(world.player.ground.on_ground);
                with_field(None, || {
                    if replay {
                        world.replayed_tick(Keys::default(), false).unwrap();
                    } else {
                        world.server_travel().unwrap();
                    }
                });
                assert_eq!(world.player.position, start);
                let sideways = -0.04 * f64::from(0.6_f32 * 0.91);
                assert_eq!(world.player.velocity, Vec3::new(sideways, 0.0, 0.0));
            });
        }
    });
}

#[test]
#[ignore = "daily"]
fn mob_redirects_its_effective_attribute_before_drag_unless_levitating() {
    with_game(|game| {
        game.refresh_prediction_epoch();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let start = Vec3::new(8.5, 204.0, 4.5);
        let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        game.mobs.push(Mob::new(12, pig, start, 0.0));
        let handle = game.living(game.entity(12).unwrap()).unwrap();
        assert!(handle.set_attribute_base(game, "minecraft:gravity", 0.125));
        let world = game.mob_world_base(&[]);
        let step = |mut mob: Mob| {
            let mut level = crate::health::TestLevel::new(0);
            with_field(None, || {
                mob.travel(&world, &mut level.level(), Vec3::ZERO, &mut Vec::new());
            });
            assert_eq!(mob.position, start);
            mob.velocity
        };
        let mut pig = game.mobs[0].clone();
        let drag = f64::from(0.91_f32);
        assert_eq!(step(pig.clone()), Vec3::new(0.0, 0.0, -0.0625 * drag));
        pig.add_effect("minecraft:slow_falling", 20, 0);
        assert_eq!(step(pig.clone()), Vec3::new(0.0, 0.0, -0.005 * drag));
        pig.add_effect("minecraft:levitation", 20, 0);
        assert_eq!(
            step(pig),
            Vec3::new(0.0, 0.05 * 0.2 * f64::from(0.98_f32), 0.0)
        );
    });
}
