use crate::game::{
    Dim, Game,
    boats::Boat,
    minecarts::{CartKind, Minecart},
    native_entity_refs::tests::{bind_local_player, with_game},
    native_guest_turn_tests::with_guests,
    viewed_worlds::tests::{client, close, layered, open, run},
};
use horizon_client::{chunk::Chunk, mobs::Mob};
use horizon_core::geometry::Vec3;
use horizon_protocol::{
    entity_data::Value,
    packets::play::{self, Clientbound as C},
};
use mod_api::{EntityRef, LevelRef, WorldEpoch};
use std::sync::Arc;

pub(super) fn empty_column(game: &mut Game<'_>) -> LevelRef {
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.level("minecraft:overworld").unwrap()
}

#[test]
#[ignore = "daily"]
fn block_context_and_border_follow_the_source_at_its_current_position() {
    with_game(|game| {
        let level = empty_column(game);
        bind_local_player(game, 1, 1);
        let source = Some(game.entity(1).unwrap());
        let registry = &game.pack.assets.registry;
        let scaffolding = registry.default_state("minecraft:scaffolding").unwrap();
        let snow = registry.default_state("minecraft:powder_snow").unwrap();
        game.world.set(4, 64, 5, scaffolding).unwrap();
        game.world.set(6, 64, 5, snow).unwrap();
        let ledge = [4.1, 64.9, 5.1, 4.9, 65.0, 5.9];
        let powder = [6.1, 64.9, 5.1, 6.9, 65.0, 5.9];
        let player = game.player.as_mut().unwrap();
        player.position = Vec3::new(4.5, 65.0, 5.5);
        player.shift_key_down = false;
        player.leather_boots = false;
        assert_eq!(level.no_collision(game, source, ledge), Some(false));
        assert_eq!(level.no_collision(game, source, powder), Some(true));
        game.player.as_mut().unwrap().leather_boots = true;
        assert_eq!(level.no_collision(game, source, powder), Some(false));
        game.player.as_mut().unwrap().shift_key_down = true;
        assert_eq!(level.no_collision(game, source, ledge), Some(true));
        assert_eq!(level.no_collision(game, None, ledge), Some(false));
        assert_eq!(level.no_collision(game, None, powder), Some(true));

        // Crossing x = 8 matters only when the source is close to this wall.
        game.border.set_center([0.0, 0.0]);
        game.border.set_size(16.0);
        let wall = [7.9, 65.1, 5.2, 8.1, 66.0, 5.8];
        assert_eq!(level.no_collision(game, source, wall), Some(true));
        game.player.as_mut().unwrap().position.x = 7.5;
        assert_eq!(level.no_collision(game, source, wall), Some(false));
        assert_eq!(level.no_collision(game, None, wall), Some(true));
        assert_eq!(level.has_collisions(game, wall), Some(false));
        let flush = [7.9, 65.1, 5.2, 8.0, 66.0, 5.8];
        assert_eq!(level.no_collision(game, source, flush), Some(true));
    });
}

#[test]
#[ignore = "daily"]
fn colliders_exclude_the_source_and_riders_and_track_removal() {
    with_game(|game| {
        let level = empty_column(game);
        let boat_pos = Vec3::new(4.5, 64.0, 5.5);
        game.boats.push(Boat::new(101, "oak".into(), boat_pos, 0.0));
        let boat = game.entity(101).unwrap();
        let hull = [4.3, 64.1, 5.3, 4.7, 64.5, 5.7];
        assert_eq!(level.has_collisions(game, hull), Some(false));
        assert_eq!(level.no_collision(game, None, hull), Some(false));
        assert_eq!(level.no_collision(game, Some(boat), hull), Some(true));
        // A boat is 0.5625 high. EntityGetter inflates the query by 1e-7 but
        // ignores a point even when it lies inside the boat.
        let top = [4.3, 64.5625, 5.3, 4.7, 65.0, 5.7];
        let above = [4.3, 64.562_501, 5.3, 4.7, 65.0, 5.7];
        let point = [4.5, 64.1, 5.5, 4.5, 64.1, 5.5];
        assert_eq!(level.no_collision(game, None, top), Some(false));
        assert_eq!(level.no_collision(game, None, above), Some(true));
        assert_eq!(level.no_collision(game, None, point), Some(true));

        let kind = game
            .res
            .mob_types()
            .get("minecraft:shulker")
            .unwrap()
            .clone();
        game.mobs
            .push(Mob::new(102, kind, Vec3::new(7.5, 64.0, 5.5), 0.0));
        let shulker = game.entity(102).unwrap();
        let shell = [7.2, 64.1, 5.2, 7.8, 64.8, 5.8];
        assert_eq!(level.no_collision(game, None, shell), Some(false));
        assert_eq!(level.no_collision(game, Some(shulker), shell), Some(true));
        assert_eq!(level.no_collision(game, Some(shulker), hull), Some(false));
        game.mobs.get_mut(0).unwrap().extra.mount = Some(101);
        assert_eq!(level.no_collision(game, Some(shulker), hull), Some(true));
        assert_eq!(level.no_collision(game, Some(boat), shell), Some(true));
        game.mobs.get_mut(0).unwrap().extra.mount = None;
        game.mobs.get_mut(0).unwrap().health = 0.0;
        assert_eq!(level.no_collision(game, None, shell), Some(true));

        let seal = game.transaction_open();
        assert!(boat.discard(game));
        assert_eq!(level.no_collision(game, None, hull), Some(true));
        assert_eq!(level.no_collision(game, Some(boat), hull), None);
        game.transaction_close(&seal, false);
        assert_eq!(level.no_collision(game, None, hull), Some(false));
    });
}

#[test]
#[ignore = "daily"]
fn vehicles_count_pushable_bodies_and_experimental_carts_skip_their_rail_support() {
    with_guests(|game| {
        let level = empty_column(game);
        game.carts.push(Minecart::new(
            101,
            CartKind::Rideable,
            Vec3::new(8.5, 64.1, 5.5),
        ));
        let cart = Some(game.entity(101).unwrap());
        let guests = [2.9, 64.1, 4.9, 3.1, 64.5, 5.1];
        assert_eq!(level.no_collision(game, None, guests), Some(true));
        assert_eq!(level.no_collision(game, cart, guests), Some(false));
        for id in [12, 13] {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(id, |g| g.game_mode = 3)
                .unwrap();
        }
        assert_eq!(level.no_collision(game, cart, guests), Some(true));

        let registry = &game.pack.assets.registry;
        let rail = registry
            .tolerant_state_id("minecraft:rail", &[("shape", "ascending_east")])
            .unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        game.world.set(8, 64, 5, rail).unwrap();
        game.world.set(8, 63, 5, stone).unwrap();
        game.world.set(9, 64, 5, stone).unwrap();
        game.world.set(7, 64, 5, stone).unwrap();
        let below = [8.2, 63.1, 5.2, 8.8, 63.9, 5.8];
        let uphill = [9.2, 64.1, 5.2, 9.8, 64.9, 5.8];
        let downhill = [7.2, 64.1, 5.2, 7.8, 64.9, 5.8];
        assert_eq!(level.no_collision(game, cart, below), Some(false));
        let mut flags = game.level.enabled_features.to_vec();
        flags.push("minecraft:minecart_improvements".into());
        game.level.enabled_features = flags.into();
        assert_eq!(level.no_collision(game, cart, below), Some(true));
        assert_eq!(level.no_collision(game, cart, uphill), Some(true));
        assert_eq!(level.no_collision(game, cart, downhill), Some(false));
        assert_eq!(level.no_collision(game, None, below), Some(false));
    });
}

#[test]
#[ignore = "daily"]
fn an_invalid_box_or_unavailable_handle_never_reports_free_space() {
    with_guests(|game| {
        let level = empty_column(game);
        let actor = game.entity(12).unwrap();
        let spare = [6.0, 65.0, 6.0, 6.5, 66.0, 6.5];
        assert_eq!(level.no_collision(game, Some(actor), spare), Some(true));
        for bad in [
            [0.0, 9.0, 0.0, 0.5, 8.0, 0.5],
            [f64::NAN; 6],
            [0.0, 1.0, 2.0, f64::INFINITY, 3.0, 4.0],
            [0.0, 0.0, 0.0, 100.0, 100.0, 100.0],
            [-f64::MAX, 1.0, 2.0, f64::MAX, 3.0, 4.0],
        ] {
            assert_eq!(level.no_collision(game, None, bad), None);
        }
        let epoch = WorldEpoch::new(level.epoch().get() + 1);
        let stale_level = LevelRef::new(epoch, level.dimension());
        let stale_actor = EntityRef::new(epoch, actor.id());
        assert_eq!(stale_level.no_collision(game, None, spare), None);
        assert_eq!(level.no_collision(game, Some(stale_actor), spare), None);
        // Vanilla's server walk skips a missing chunk and never loads it.
        assert_eq!(
            level.no_collision(game, None, [32.0, 65.0, 32.0, 33.0, 66.0, 33.0]),
            Some(true)
        );
        assert!(!game.world.loaded(32, 32));
        assert_eq!(game.enter_command_level(Dim::Nether), Some(Dim::Overworld));
        assert_eq!(level.no_collision(game, None, spare), None);
        let nether = game.level("minecraft:the_nether").unwrap();
        assert_eq!(nether.no_collision(game, Some(actor), spare), None);
    });
}

pub(super) fn add_entity(id: i32, kind: i32, position: [f64; 3]) -> C {
    C::AddEntity(play::AddEntity {
        id,
        uuid: id as u128,
        kind,
        position,
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    })
}

#[test]
#[ignore = "daily"]
fn a_client_checks_its_own_and_viewed_entities_in_separate_worlds() {
    let mut resources = None;
    let mut game = client(&mut resources);
    game.handle_packet(layered(0, 0, 0)).unwrap();
    game.handle_packet(open(1, "minecraft:the_nether")).unwrap();
    let builtin = game.remote.as_ref().unwrap().builtin.clone();
    let types = builtin.get("minecraft:entity_type").unwrap();
    let add = |name, x| add_entity(21, types.id(name).unwrap(), [x, 64.0, 5.5]);
    game.handle_packet(add("minecraft:oak_boat", 4.5)).unwrap();
    game.handle_packet(run(1, &[layered(0, 0, 0), add("minecraft:shulker", 9.5)]))
        .unwrap();
    let own = game.level("minecraft:overworld").unwrap();
    let viewed = game.level("minecraft:the_nether").unwrap();
    let boat = game.entity(21).unwrap();
    let hull = [4.3, 64.1, 5.3, 4.7, 64.5, 5.7];
    let shell = [9.3, 64.1, 5.3, 9.7, 64.5, 5.7];
    let lid = [9.3, 65.7, 5.3, 9.7, 65.9, 5.7];
    assert_eq!(own.no_collision(&game, None, hull), Some(false));
    assert_eq!(own.no_collision(&game, Some(boat), hull), Some(true));
    assert_eq!(own.no_collision(&game, None, shell), Some(true));
    assert_eq!(viewed.no_collision(&game, Some(boat), hull), None);
    assert_eq!(viewed.no_collision(&game, None, hull), Some(true));
    assert_eq!(viewed.no_collision(&game, None, shell), Some(false));
    let peek = C::SetEntityData(play::SetEntityData {
        id: 21,
        values: vec![(17, 0, Value::Byte(100))],
    });
    game.handle_packet(run(1, &[peek])).unwrap();
    assert_eq!(viewed.no_collision(&game, None, lid), Some(true));
    for _ in 0..20 {
        game.remote
            .as_mut()
            .unwrap()
            .viewed
            .tick_shulkers(&game.be_anims);
    }
    assert_eq!(viewed.no_collision(&game, None, lid), Some(false));
    let missing = [15.1, 64.1, 5.3, 17.0, 64.8, 5.7];
    assert_eq!(own.no_collision(&game, None, missing), None);
    assert_eq!(viewed.no_collision(&game, None, missing), None);
    game.handle_packet(close(1)).unwrap();
    assert_eq!(viewed.no_collision(&game, None, shell), None);
}
