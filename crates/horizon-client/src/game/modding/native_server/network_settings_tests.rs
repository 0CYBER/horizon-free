use super::*;
#[test]
#[ignore = "daily"]
fn server_settings_follow_the_network_config() {
    use horizon_client::lan::{NetConfig, OnlineMode};
    let mut config = NetConfig::loopback(25565, String::new(), 20);
    // online-mode=false, no proxy: no key, no forwarding secret.
    assert!(!online_mode_of(&config));
    assert_eq!(proxy_forwarding_of(&config), "none");
    // online-mode=false behind Velocity: the secret is set.
    config.forwarding_secret = Some(b"secret".to_vec());
    assert!(!online_mode_of(&config));
    assert_eq!(proxy_forwarding_of(&config), "velocity");
    // online-mode=true: the server's key, and forwarding stays off.
    config.forwarding_secret = None;
    config.online = Some(std::sync::Arc::new(OnlineMode::generate(false).unwrap()));
    assert!(online_mode_of(&config));
    assert_eq!(proxy_forwarding_of(&config), "none");
}

#[test]
fn far_player_selector_resolves_name_nickname_uuid_and_at_a() {
    use horizon_client::command::{Reader, Registries, args::Selector, selector};
    use horizon_client::lan::{
        Joined, Lan, NetConfig, PlayerSender,
        chunks::ChunkEncoder,
        data::SyncData,
        hub::{Hub, HubConfig},
    };
    use horizon_protocol::packets::configuration::ClientInformation;
    use horizon_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs, LoopSide};
    use std::sync::{atomic::AtomicI32, mpsc};

    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "FarSelectorTest".into(), 4)
    };
    let sync = Arc::new(SyncData::empty());
    let lan = Lan::start_with(sync.clone(), config).unwrap();
    let encoder = ChunkEncoder::new(
        [] as [(Arc<str>, bool); 0],
        &horizon_protocol::registry::Builtin::default(),
        &[],
        &[],
    );
    let hub_config = HubConfig {
        default_game_mode: 0,
        guest_commands: false,
        force_game_mode: false,
        hardcore: false,
        view_distance: 10,
        simulation_distance: 10,
        dimension: "minecraft:overworld".into(),
        allow_flight: false,
        seed: 0,
        max_players: 20,
        integrated: false,
        levels: Default::default(),
        level_seeds: Default::default(),
    };
    let loop_ctx = Arc::new(
        LoadContext::new(
            DataLoadOrigin::ServerDataLoad,
            Arc::new(LoadInputs::new(
                Default::default(),
                std::path::PathBuf::new(),
            )),
            [],
        )
        .loop_context(LoopSide::Server, []),
    );
    let mut region_a = Hub::new(lan, sync, encoder, hub_config, loop_ctx);
    let mk_guest = |conn: u32, uuid: u128, name: &str| {
        let (tx, _rx) = mpsc::channel();
        let mut g = Guest::new(
            Joined {
                conn,
                uuid,
                name: name.into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: "vanilla".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            (100 + conn) as i32,
            [0.5, 64.0, 0.5],
            8,
        );
        g.placed = true;
        g.loaded = true;
        g
    };

    region_a.guests.push(mk_guest(1, 11, "Alice"));
    region_a.publish_roster();

    let mut region_b = region_a.region_shell();
    region_b.guests.push(mk_guest(2, 22, "Bob"));
    region_b.publish_roster();
    region_a.nicknames.insert(22, "~Bobby".into());

    let epoch = mod_api::WorldEpoch::new(1);

    // Name lookup (case-insensitive) finds Bob in Region B.
    let by_name = match_far_players_for_selector(
        &region_a,
        epoch,
        &Selector {
            player_name: Some("bob".into()),
            ..Selector::default()
        },
        true,
        &[],
    );
    assert_eq!(by_name.len(), 1);
    assert_eq!(by_name[0].uuid(), 22);
    assert_eq!(by_name[0].entity().id(), 102);

    // Nickname lookup finds Bob in Region B.
    let by_nick = match_far_players_for_selector(
        &region_a,
        epoch,
        &Selector {
            player_name: Some("bobby".into()),
            ..Selector::default()
        },
        true,
        &[],
    );
    assert_eq!(by_nick.len(), 1);
    assert_eq!(by_nick[0].uuid(), 22);

    // UUID lookup finds Bob in Region B.
    let by_uuid = match_far_players_for_selector(
        &region_a,
        epoch,
        &Selector {
            uuid: Some(22),
            ..Selector::default()
        },
        true,
        &[],
    );
    assert_eq!(by_uuid.len(), 1);
    assert_eq!(by_uuid[0].uuid(), 22);

    let reg = Registries::default();
    let parse_selector = |src: &str| {
        let mut reader = Reader::new(src);
        let parsed = selector::parse(&mut reader, &reg, true).unwrap();
        assert!(!reader.can_read());
        parsed
    };

    // Unbounded `@a` (parsed through the real selector parser, which populates
    // `types: [("minecraft:player", false)]`) includes Bob while skipping local Alice (UUID 11).
    let at_a = match_far_players_for_selector(&region_a, epoch, &parse_selector("@a"), true, &[11]);
    assert_eq!(at_a.len(), 1);
    assert_eq!(at_a[0].uuid(), 22);

    // Negated or non-player type filters must not match far players.
    let negated_player = match_far_players_for_selector(
        &region_a,
        epoch,
        &parse_selector("@a[type=!player]"),
        true,
        &[11],
    );
    assert!(negated_player.is_empty());

    let non_player = match_far_players_for_selector(
        &region_a,
        epoch,
        &parse_selector("@a[type=zombie]"),
        true,
        &[11],
    );
    assert!(non_player.is_empty());
}
