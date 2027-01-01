use super::*;
use horizon_client::{
    chunk::Chunk,
    containers::BlockEntity,
    lan::{Joined, PlayerSender, guest::Guest},
    sculk::Info,
};
use horizon_core::position::ChunkPos;
use horizon_protocol::packets::configuration::ClientInformation;
use std::sync::{Arc, atomic::AtomicI32, mpsc};

fn selected(game: &Game<'_>) -> Option<Info> {
    let Some(BlockEntity::Sculk(sensor)) = game.world.block_entities.get(&(9, 100, 4)) else {
        panic!("actual command-created sensor must exist");
    };
    sensor.vibration.selector.current.map(|(info, _)| info)
}
fn reset_listener(game: &mut Game<'_>) {
    assert!(game.run_command("setblock 9 100 4 air strict"));
    assert!(game.run_command("setblock 9 100 4 sculk_sensor strict"));
    game.sculk_prepare();
    game.sculk_sync_index();
    assert!(selected(game).is_none());
}
fn open(game: &mut Game<'_>, conn: u32, sequence: i32) -> i32 {
    game.lan_guest_packet(
        conn,
        S::UseItemOn(play::UseItemOn {
            hand: 0,
            pos: [6, 100, 4],
            face: 1,
            cursor: [0.5, 1.0, 0.5],
            inside: false,
            world_border: false,
            sequence,
        }),
    );
    let guest = game.lan.as_mut().unwrap().hub.guest(conn).unwrap();
    assert!(guest.ack_up_to.get() >= sequence);
    assert_eq!(guest.health, 20.0);
    assert_eq!(guest.position, [4.5, 100.0, 4.5]);
    let menu = guest
        .menu
        .as_ref()
        .expect("actual packet must open the chest menu");
    assert_eq!(menu.pos, Some((6, 100, 4)));
    assert_eq!(menu.size, 27);
    menu.window
}
fn close(game: &mut Game<'_>, conn: u32, window: i32) {
    game.lan_guest_packet(
        conn,
        S::ContainerClose(play::ContainerClose { container: window }),
    );
}

#[test]
#[ignore = "daily"]
fn ordinary_guest_final_close_posts_to_actual_listener() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
    );
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("forceload add 0 0 15 15"));
    assert!(game.run_command("fill 0 99 0 15 99 15 stone"));
    assert!(game.run_command("setblock 6 100 4 chest"));
    assert!(game.run_command("setblock 9 100 4 sculk_sensor strict"));
    game.sculk_prepare();
    game.sculk_sync_index();
    assert!(selected(&game).is_none());
    super::host_action_test(&mut game, "guest-close-test", 4);

    let mut receivers = Vec::new();
    for conn in 1..=3 {
        let (tx, rx) = mpsc::channel();
        receivers.push(rx);
        let mut guest = Guest::new(
            Joined {
                conn,
                uuid: u128::from(conn) + 11200,
                name: format!("CloseGuest{conn}"),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            conn as i32 + 100,
            [4.5, 100.0, 4.5],
            2,
        );
        guest.dimension = "minecraft:overworld".into();
        guest.placed = true;
        guest.loaded = true;
        guest.game_mode = if conn == 3 { 3 } else { 0 };
        guest.on_ground = true;
        assert_eq!(guest.health, 20.0);
        game.lan.as_mut().unwrap().hub.guests.push(guest);
    }
    let clock = game.world.game_time;
    let mut missing = Vec::new();
    let window = open(&mut game, 1, 1);
    assert_eq!(game.block_activity.lid_openers.get(&(6, 100, 4)), Some(&1));
    assert_eq!(selected(&game).unwrap().event, "minecraft:container_open");
    reset_listener(&mut game);
    close(&mut game, 1, window + 20);
    assert_eq!(
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guest(1)
            .unwrap()
            .menu
            .as_ref()
            .unwrap()
            .window,
        window
    );
    assert_eq!(game.block_activity.lid_openers.get(&(6, 100, 4)), Some(&1));
    assert!(selected(&game).is_none());
    close(&mut game, 1, window);
    assert!(
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guest(1)
            .unwrap()
            .menu
            .is_none()
    );
    assert!(!game.block_activity.lid_openers.contains_key(&(6, 100, 4)));
    match selected(&game) {
        Some(info) => {
            assert_eq!(info.event, "minecraft:container_close");
            assert_eq!(info.pos, [6.5, 100.5, 4.5]);
        }
        None => missing.push("single final close"),
    }
    reset_listener(&mut game);
    let first = open(&mut game, 1, 2);
    assert_eq!(selected(&game).unwrap().event, "minecraft:container_open");
    reset_listener(&mut game);
    let last = open(&mut game, 2, 1);
    assert_eq!(game.block_activity.lid_openers.get(&(6, 100, 4)), Some(&2));
    assert!(selected(&game).is_none());
    close(&mut game, 1, first);
    assert!(
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guest(2)
            .unwrap()
            .menu
            .is_some()
    );
    assert_eq!(game.block_activity.lid_openers.get(&(6, 100, 4)), Some(&1));
    assert!(selected(&game).is_none());
    close(&mut game, 2, last);
    assert!(!game.block_activity.lid_openers.contains_key(&(6, 100, 4)));
    match selected(&game) {
        Some(info) => {
            assert_eq!(info.event, "minecraft:container_close");
            assert_eq!(info.pos, [6.5, 100.5, 4.5]);
        }
        None => missing.push("shared final close"),
    }
    reset_listener(&mut game);
    let spectator = open(&mut game, 3, 1);
    assert!(!game.block_activity.lid_openers.contains_key(&(6, 100, 4)));
    assert!(selected(&game).is_none());
    close(&mut game, 3, spectator);
    assert!(
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guest(3)
            .unwrap()
            .menu
            .is_none()
    );
    assert!(selected(&game).is_none());
    assert!(game.run_command("setblock 6 100 4 air strict"));
    assert!(
        game.run_command("summon oak_chest_boat 6.5 100 4.5 {UUID:[I;112,0,0,9],NoGravity:1b}")
    );
    let boat = game.boats.last().unwrap().id;
    // Chest boats open for a sneaking guest; a plain empty-hand click boards.
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(1, |g| g.sneaking = true);
    game.lan_guest_packet(
        1,
        S::Interact(play::Interact {
            id: boat as i32,
            hand: 0,
            location: [0.0; 3],
            secondary: true,
        }),
    );
    let vehicle_window = game
        .lan
        .as_ref()
        .unwrap()
        .hub
        .guest(1)
        .unwrap()
        .menu
        .as_ref()
        .expect("actual vehicle interaction must open menu")
        .window;
    reset_listener(&mut game);
    close(&mut game, 1, vehicle_window);
    assert!(
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guest(1)
            .unwrap()
            .menu
            .is_none()
    );
    assert_eq!(selected(&game).unwrap().event, "minecraft:container_close");
    assert_eq!(selected(&game).unwrap().pos, [6.5, 100.0, 4.5]);
    for guest in &game.lan.as_mut().unwrap().hub.guests {
        assert_eq!(guest.uuid, u128::from(guest.conn) + 11200);
        assert_eq!(guest.health, 20.0);
        assert_eq!(guest.position, [4.5, 100.0, 4.5]);
    }
    assert_eq!(game.world.game_time, clock);
    assert!(
        missing.is_empty(),
        "actual ordinary guest final close must be heard: {missing:?}"
    );
    drop(receivers);
}
