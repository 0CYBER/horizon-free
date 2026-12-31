use horizon_client::lan::{Joined, Out, PlayerSender, guest::Guest};
use horizon_core::geometry::Vec3;
use horizon_protocol::packets::{configuration::ClientInformation, play::Clientbound};
use std::sync::{Arc, atomic::AtomicI32, mpsc};

/// PlayerList.respawn sends world respawn data, independently of the personal landing.
#[test]
#[ignore = "daily"]
fn guest_respawn_keeps_world_information_distinct_from_personal_landing() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    let scratch = std::env::temp_dir().join(format!(
        "horizon-respawn-point-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&scratch).unwrap();
    game.world_root = scratch.clone();
    let world = [0, 100, 0];
    let personal = [5.5, 101.0, 5.5];
    game.level.world_spawn = Some(world);
    game.spawn = Some(Vec3::new(0.5, 100.0, 0.5));
    super::host_action_test(&mut game, "respawn-test", 2);
    let (tx, rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: 2,
            uuid: 330,
            name: "RespawnGuest".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        2,
        [0.5, 100.0, 0.5],
        2,
    );
    guest.dimension = "minecraft:overworld".into();
    guest.placed = true;
    guest.loaded = true;
    guest.spawn = Some(personal);
    guest.health = 0.0;
    guest.dead = true;
    game.lan.as_mut().unwrap().hub.guests.push(guest);
    game.guest_respawn(2);
    let guest = &game.lan.as_ref().unwrap().hub.guests[0];
    assert_eq!(guest.uuid, 330);
    assert_eq!(guest.position, personal);
    assert_eq!(guest.health, 20.0);
    assert!(!guest.dead);
    let mut packets = Vec::new();
    for out in rx.try_iter() {
        match out {
            Out::Packet(body) => packets.push(body),
            Out::Packets(bodies) => packets.extend(bodies),
            Out::Disconnect(_) => panic!("unexpected disconnect"),
        }
    }
    let mut sequence = Vec::new();
    let mut points = Vec::new();
    for body in packets {
        let mut r = horizon_protocol::buf::Reader::new(&body);
        let id = r.varint().unwrap();
        match Clientbound::decode(id, r.rest()).unwrap() {
            Clientbound::Respawn(_) => sequence.push(84),
            Clientbound::SetDefaultSpawnPosition(p) => {
                sequence.push(99);
                points.push((
                    p.pos.dimension,
                    p.pos.pos,
                    p.yaw.to_bits(),
                    p.pitch.to_bits(),
                ));
            }
            _ => {}
        }
    }
    assert_eq!(sequence, [84, 99, 99]);
    assert_eq!(points, vec![("minecraft:overworld".into(), world, 0, 0); 2]);
    drop(game);
    std::fs::remove_dir_all(scratch).unwrap();
}
