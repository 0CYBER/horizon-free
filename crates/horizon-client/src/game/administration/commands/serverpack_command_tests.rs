//! `/serverpack push|pop` (ServerPackCommand): both send their packet to
//! every connection, with no feedback and a 0 result.
use crate::game::{Dim, Game, game_tests::tests::server_game};
use horizon_client::lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig};
use horizon_protocol::packets::{
    configuration::{ClientInformation, ResourcePackPop, ResourcePackPush},
    play::Clientbound,
};
use std::sync::{Arc, atomic::AtomicI32, mpsc};

/// The pack packets a guest's connection was sent, decoded.
fn pack_packets(receiver: &mpsc::Receiver<Out>) -> Vec<Clientbound> {
    let mut out = Vec::new();
    for sent in receiver.try_iter() {
        let bodies = match sent {
            Out::Packet(p) => vec![p],
            Out::Packets(p) => p,
            Out::Disconnect(_) => panic!("unexpected disconnect"),
        };
        for body in bodies {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let id = reader.varint().unwrap();
            out.extend(
                Clientbound::decode(id, reader.rest())
                    .into_iter()
                    .filter(|p| {
                        matches!(
                            p,
                            Clientbound::ResourcePackPush(_) | Clientbound::ResourcePackPop(_)
                        )
                    }),
            );
        }
    }
    out
}

/// A server with two guests on it (`conn` 2 and 7), as in the `/random` tests.
fn server_with_guests<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> (Game<'a>, Vec<mpsc::Receiver<Out>>) {
    let mut game = server_game(resources);
    // Vanilla registers /serverpack only in development builds
    // (`SharedConstants.DEBUG_DEV_COMMANDS`); run on that tree.
    game.ui.dispatcher.0 = Arc::new(horizon_client::command::vanilla::dispatcher().clone());
    game.build_registries();
    game.set_allow_commands(true);
    game.lan_host(
        crate::game::lan::LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        NetConfig {
            announce: false,
            ..NetConfig::loopback(0, "serverpack".into(), 4)
        },
        HubConfig {
            default_game_mode: 0,
            guest_commands: true,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: Dim::Overworld.id().into(),
            allow_flight: false,
            seed: 0,
            max_players: 4,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();
    let mut receivers = Vec::new();
    for conn in [2, 7] {
        let (tx, rx) = mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn,
                uuid: u128::from(conn),
                name: format!("Pack{conn}"),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            (1_000 + conn) as i32,
            [8.5, 200.0, 8.5],
            2,
        );
        guest.placed = true;
        guest.loaded = true;
        guest.permission = 2;
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        receivers.push(rx);
    }
    (game, receivers)
}

/// `pushPack` with no uuid or hash: the id is `UUID.nameUUIDFromBytes` of the
/// url's UTF-8 bytes (505917cf-dcdc-3d15-be0a-747debad6ec6 for this url,
/// computed independently of this code), the hash is empty, the pack is not
/// required and carries no prompt; every connection gets it.
#[test]
#[ignore = "daily"]
fn push_without_uuid_or_hash_reaches_every_connection() {
    let mut resources = None;
    let (mut game, receivers) = server_with_guests(&mut resources);
    assert!(game.run_command("serverpack push \"https://example.test/pack.zip\""));
    for rx in &receivers {
        assert_eq!(
            pack_packets(rx),
            vec![Clientbound::ResourcePackPush(ResourcePackPush {
                id: 0x5059_17cf_dcdc_3d15_be0a_747d_ebad_6ec6,
                url: "https://example.test/pack.zip".into(),
                hash: String::new(),
                required: false,
                prompt: None,
            })]
        );
    }
}

/// `pushPack` with an explicit uuid and hash sends them as given; `popPack`
/// then names that uuid.
#[test]
#[ignore = "daily"]
fn push_with_uuid_and_hash_then_pop() {
    let mut resources = None;
    let (mut game, receivers) = server_with_guests(&mut resources);
    assert!(game.run_command(
        "serverpack push \"https://example.test/pack.zip\" 00112233-4455-6677-8899-aabbccddeeff abc123"
    ));
    assert!(game.run_command("serverpack pop 00112233-4455-6677-8899-aabbccddeeff"));
    for rx in &receivers {
        assert_eq!(
            pack_packets(rx),
            vec![
                Clientbound::ResourcePackPush(ResourcePackPush {
                    id: 0x0011_2233_4455_6677_8899_aabb_ccdd_eeff,
                    url: "https://example.test/pack.zip".into(),
                    hash: "abc123".into(),
                    required: false,
                    prompt: None,
                }),
                Clientbound::ResourcePackPop(ResourcePackPop {
                    id: Some(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff),
                }),
            ]
        );
    }
}

/// `ClientboundResourcePackPushPacket` refuses a hash over 40 characters:
/// the command fails and nothing is sent.
#[test]
#[ignore = "daily"]
fn push_with_an_overlong_hash_sends_nothing() {
    let mut resources = None;
    let (mut game, receivers) = server_with_guests(&mut resources);
    let hash = "a".repeat(41);
    assert!(!game.run_command(&format!(
        "serverpack push \"https://example.test/pack.zip\" 00112233-4455-6677-8899-aabbccddeeff {hash}"
    )));
    for rx in &receivers {
        assert!(pack_packets(rx).is_empty());
    }
}
