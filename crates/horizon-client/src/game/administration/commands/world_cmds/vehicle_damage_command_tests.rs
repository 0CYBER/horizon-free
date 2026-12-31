use crate::game::Game;
use horizon_client::chunk::Chunk;
use horizon_core::position::ChunkPos;
use std::sync::Arc;
/// A server game with commands allowed and chunk 0 0 force-loaded.
pub(super) fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join(format!("h050-{:?}", std::thread::current().id()))
    );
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
    test(&mut game);
}

#[test]
#[ignore = "daily"]
fn generic_commands_reach_actual_vehicle_damage_and_drop() {
    with_game(|game| {
        game.creative = true; // issuer creative is not an attacker
        let clock = game.world.game_time;
        for (kind, n) in [("oak_boat", 1), ("minecart", 2)] {
            let uuid = format!("000001f4-0000-0000-0000-{n:012x}");
            assert!(game.run_command(&format!(
                "summon {kind} 4.5 200 5.5 {{UUID:[I;500,0,0,{n}],NoGravity:1b}}"
            )));
            let id = game
                .boats
                .iter()
                .map(|b| b.id)
                .chain(game.carts.iter().map(|c| c.id))
                .find(|id| game.persist.uuid_of(*id) == Some([500, 0, 0, n]))
                .unwrap();
            assert!(
                game.run_command(&format!("damage {uuid} 1 minecraft:generic")),
                "accepted small hit must reach vehicle"
            );
            let damage = if kind == "oak_boat" {
                game.boats.iter().find(|b| b.id == id).unwrap().damage
            } else {
                game.carts.iter().find(|c| c.id == id).unwrap().damage
            };
            assert_eq!(damage, 10.0);
            assert!(game.run_command(&format!("damage {uuid} 4 minecraft:generic")));
            assert!(!game.boats.iter().any(|b| b.id == id));
            assert!(!game.carts.iter().any(|c| c.id == id));
            assert_eq!(
                game.dropped
                    .iter()
                    .filter(|d| d.stack.item.as_ref() == format!("minecraft:{kind}")
                        && d.stack.count == 1)
                    .count(),
                1
            );
            let n = n + 2;
            let uuid = format!("000001f4-0000-0000-0000-{n:012x}");
            assert!(game.run_command(&format!(
                "summon {kind} 8.5 200 5.5 {{UUID:[I;500,0,0,{n}],NoGravity:1b}}"
            )));
            let id = game
                .boats
                .iter()
                .map(|b| b.id)
                .chain(game.carts.iter().map(|c| c.id))
                .find(|id| game.persist.uuid_of(*id) == Some([500, 0, 0, n]))
                .unwrap();
            assert!(game.run_command(&format!("damage {uuid} 4 minecraft:generic")));
            let damage = if kind == "oak_boat" {
                game.boats.iter().find(|b| b.id == id).unwrap().damage
            } else {
                game.carts.iter().find(|c| c.id == id).unwrap().damage
            };
            assert_eq!(damage, 40.0, "exact threshold survives");
        }
        // Fresh rejected subjects avoid relying on vehicle data adoption.
        for (kind, n) in [("oak_boat", 5), ("minecart", 6)] {
            let uuid = format!("000001f4-0000-0000-0000-{n:012x}");
            assert!(game.run_command(&format!(
                "summon {kind} 11.5 200 5.5 {{UUID:[I;500,0,0,{n}],NoGravity:1b,Invulnerable:1b}}"
            )));
            let id = game
                .boats
                .iter()
                .map(|b| b.id)
                .chain(game.carts.iter().map(|c| c.id))
                .find(|id| game.persist.uuid_of(*id) == Some([500, 0, 0, n]))
                .unwrap();
            assert!(!game.run_command(&format!("damage {uuid} 4 minecraft:generic")));
            let damage = if kind == "oak_boat" {
                game.boats.iter().find(|b| b.id == id).unwrap().damage
            } else {
                game.carts.iter().find(|c| c.id == id).unwrap().damage
            };
            assert_eq!(damage, 0.0);
        }
        assert_eq!(game.world.game_time, clock);
    });
}
fn attribute_guests(
    game: &mut Game<'_>,
) -> Vec<std::sync::mpsc::Receiver<horizon_client::lan::Out>> {
    use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::{atomic::AtomicI32, mpsc};
    game.world_root = game.options.game_dir.as_ref().unwrap().join("h082-world");
    std::fs::create_dir_all(&game.world_root).unwrap();
    game.lan_host(
        crate::game::lan::LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        NetConfig {
            announce: false,
            ..NetConfig::loopback(0, "attribute-test".into(), 2)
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
            max_players: 3,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();
    let mut receivers = Vec::new();
    for (conn, name, position) in [
        (2, "Bob", [7.5, 100.0, 4.5]),
        (3, "Carol", [10.5, 100.0, 4.5]),
    ] {
        let (tx, rx) = mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn,
                uuid: horizon_protocol::crypto::offline_uuid(name),
                name: name.into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            conn as i32,
            position,
            2,
        );
        guest.dimension = "minecraft:overworld".into();
        guest.placed = true;
        guest.loaded = true;
        guest.game_mode = 1;
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        receivers.push(rx);
    }
    let host = game.lan.as_mut().unwrap();
    for name in ["Bob", "Carol"] {
        host.hub
            .ops
            .insert(horizon_protocol::crypto::offline_uuid(name), 2);
    }
    host.hub.refresh_permissions();
    assert!(host.hub.guests.iter().all(|guest| guest.permission == 2));
    receivers
}
fn attribute_chat_count(rx: &std::sync::mpsc::Receiver<horizon_client::lan::Out>) -> usize {
    use horizon_client::lan::Out;
    use horizon_protocol::packets::play::Clientbound;
    let mut bodies = Vec::new();
    for out in rx.try_iter() {
        match out {
            Out::Packet(body) => bodies.push(body),
            Out::Packets(more) => bodies.extend(more),
            Out::Disconnect(_) => panic!("actual registered guest disconnected"),
        }
    }
    bodies
        .iter()
        .filter(|body| {
            let mut r = horizon_protocol::buf::Reader::new(body);
            let id = r.varint().unwrap();
            matches!(
                Clientbound::decode(id, r.rest()).unwrap(),
                Clientbound::SystemChat(_)
            )
        })
        .count()
}
#[test]
#[ignore = "daily"]
fn direct_guest_attributes_adopt_the_target_and_restore_the_issuer() {
    use crate::game::commands::Target;
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::Vec3;
    with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 100.0, 4.5)).unwrap());
        crate::game::native_entity_refs::tests::bind_local_player(game, 1, 99);
        game.creative = true;
        assert!(game.run_command("fill 0 99 0 15 99 15 stone"));
        assert!(game.run_command("attribute @s minecraft:armor base set 2"));
        let host_uuid = game.acting_uuid();
        let clock = game.world.game_time;
        let dimension = game.dim;
        let receivers = attribute_guests(game);
        for (conn, name) in [(2, "Bob"), (3, "Carol")] {
            let g = game.command_guest(conn).unwrap();
            assert_eq!(g.uuid, horizon_protocol::crypto::offline_uuid(name));
            assert_eq!(g.health, 20.0);
            assert!(g.loaded && g.placed);
            assert_eq!(g.game_mode, 1);
            assert_eq!(
                game.for_player(Target::Guest(conn), |g| g
                    .player
                    .as_mut()
                    .unwrap()
                    .attribute("minecraft:armor")
                    .unwrap()),
                Some(0.0)
            );
        }
        // Existing guest-issued Player path is positive before direct Guest dispatch.
        assert_eq!(
            game.for_player(Target::Guest(2), |g| g
                .run_command("attribute @s minecraft:armor base set 3")),
            Some(true)
        );
        assert_eq!(
            game.for_player(Target::Guest(2), |g| g
                .player
                .as_mut()
                .unwrap()
                .attribute("minecraft:armor")
                .unwrap()),
            Some(3.0)
        );
        for rx in &receivers {
            attribute_chat_count(rx);
        }
        game.chat_capture = Some(Vec::new());
        let accepted = game.run_command("attribute Bob minecraft:armor base set 4");
        let issuer = game.chat_capture.take().unwrap();
        // This assertion fails old on the actual guest model, not feedback alone.
        assert_eq!(
            game.for_player(Target::Guest(2), |g| g
                .player
                .as_mut()
                .unwrap()
                .attribute("minecraft:armor")
                .unwrap()),
            Some(4.0)
        );
        assert!(accepted);
        assert_eq!(issuer.len(), 1);
        assert!(issuer[0].plain().contains("Bob"));
        assert_eq!(
            attribute_chat_count(&receivers[0]),
            0,
            "success belongs to issuer, not Bob"
        );
        assert_eq!(
            game.player
                .as_mut()
                .unwrap()
                .attribute("minecraft:armor")
                .unwrap(),
            2.0
        );
        assert_eq!(
            game.for_player(Target::Guest(3), |g| g
                .player
                .as_mut()
                .unwrap()
                .attribute("minecraft:armor")
                .unwrap()),
            Some(0.0)
        );
        assert_eq!(
            game.for_player(Target::Guest(2), |g| g
                .player
                .as_mut()
                .unwrap()
                .attribute("minecraft:max_health")
                .unwrap()),
            Some(20.0)
        );
        game.chat_capture = Some(Vec::new());
        assert!(!game.run_command("attribute Bob minecraft:armor modifier remove h082:missing"));
        let errors = game.chat_capture.take().unwrap();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].plain().contains("h082:missing"));
        assert_eq!(
            attribute_chat_count(&receivers[0]),
            0,
            "error returns to issuer"
        );
        game.chat_capture = Some(Vec::new());
        assert!(game.run_command("attribute Bob minecraft:armor base reset"));
        assert_eq!(game.chat_capture.take().unwrap().len(), 1);
        assert_eq!(
            game.for_player(Target::Guest(2), |g| g
                .player
                .as_mut()
                .unwrap()
                .attribute("minecraft:armor")
                .unwrap()),
            Some(0.0)
        );
        assert_eq!(game.acting_uuid(), host_uuid);
        assert_eq!(game.lan_acting, None);
        assert_eq!(game.dim, dimension);
        assert_eq!(game.world.game_time, clock);
        assert_eq!(game.player.as_ref().unwrap().health.health(), 20.0);
    });
}
#[test]
#[ignore = "daily"]
fn existing_attribute_operations_keep_their_exact_success_messages() {
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::Vec3;
    with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 200.0, 4.5)).unwrap());
        crate::game::native_entity_refs::tests::bind_local_player(game, 1, 99);
        assert!(
            game.run_command("summon pig 6.5 200 4.5 {UUID:[I;82,0,0,1],NoAI:1b,NoGravity:1b}")
        );
        assert!(
            game.run_command("summon armor_stand 8.5 200 4.5 {UUID:[I;82,0,0,2],NoGravity:1b}")
        );
        for target in [
            "@s",
            "00000052-0000-0000-0000-000000000001",
            "00000052-0000-0000-0000-000000000002",
        ] {
            for operation in [
                "get",
                "base get",
                "base set 2",
                "base get",
                "base reset",
                "modifier add h082:reply 1 add_value",
                "modifier value get h082:reply",
                "get",
                "modifier remove h082:reply",
            ] {
                let command = format!("attribute {target} minecraft:armor {operation}");
                game.chat_capture = Some(Vec::new());
                game.cmds.results = Some(Vec::new());
                assert!(game.run_command(&command), "{command}");
                let messages = game.chat_capture.take().unwrap();
                assert_eq!(messages.len(), 1, "{command}");
                let components: Vec<_> = messages.iter().map(|m| m.component()).collect();
                println!(
                    "H082_EXISTING {}",
                    serde_json::json!({"command":command,"messages":components,"results":game.cmds.results.take().unwrap()})
                );
            }
        }
    });
}
