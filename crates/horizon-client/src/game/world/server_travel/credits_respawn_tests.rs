use crate::game::Game;
use horizon_client::lan::{
    Joined, NetConfig, PlayerSender,
    guest::{Guest, SPECTATOR},
    hub::HubConfig,
};
use horizon_protocol::packets::configuration::ClientInformation;
use std::sync::{Arc, atomic::AtomicI32, mpsc};

fn credits_guest(
    game: &mut Game<'_>,
    case: &str,
) -> (
    std::path::PathBuf,
    Guest,
    mpsc::Receiver<horizon_client::lan::Out>,
) {
    let scratch = std::env::temp_dir().join(format!(
        "horizon-credits-{case}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&scratch).unwrap();
    game.world_root = scratch.clone();
    // The world spawn a player without a point of its own comes back to.
    game.level.world_spawn = Some([0, 100, 0]);
    game.lan_host(
        super::super::lan::LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        NetConfig {
            announce: false,
            ..NetConfig::loopback(0, format!("credits-{case}-test"), 2)
        },
        HubConfig {
            default_game_mode: 0,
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
    let (tx, rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: 2,
            uuid: 330,
            name: "CreditsGuest".into(),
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
    (scratch, guest, rx)
}

/// `ServerGamePacketListenerImpl.handleClientCommand(PERFORM_RESPAWN)` for a
/// player who won the game: `restartClientLoadTimerAfterRespawn`, so the
/// respawned player is not loaded (its actions wait, `isInvulnerableTo`
/// spares it) until the client says so or 60 ticks pass.
#[test]
#[ignore = "daily"]
fn the_credits_respawn_waits_for_the_client_to_load() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    let (scratch, mut guest, _rx) = credits_guest(&mut game, "respawn");
    guest.saved = Some(horizon_core::nbt::Tag::compound([
        (
            "raid_omen_position",
            horizon_core::nbt::Tag::IntArray(vec![1, 64, 2]),
        ),
        (
            "NeoForgeData",
            horizon_core::nbt::Tag::compound([
                ("outside", horizon_core::nbt::Tag::Int(1)),
                (
                    "PlayerPersisted",
                    horizon_core::nbt::Tag::compound([("inside", horizon_core::nbt::Tag::Int(2))]),
                ),
            ]),
        ),
    ]));
    let [x, y, z] = guest.position;
    let mut body = horizon_client::motion::PlayerMotion::new(
        game.motion,
        horizon_core::geometry::Vec3::new(x, y, z),
    )
    .unwrap();
    body.health.hurt.hurt_time = 7;
    guest.motion = Some(Box::new(body));
    guest.placed = true;
    guest.won_game = true;
    guest.loaded = true;
    guest.loading = false;
    guest.load_timeout = 0;
    let mut host = game.lan.take().unwrap();
    host.hub.guests.push(guest);
    let play = host.play.entry(2).or_default();
    play.respawn_requested = true;
    play.cooldowns.add("minecraft:ender_pearl".into(), 20);
    play.using = Some((0, 5));
    assert!(host.hub.guests[0].client_loaded());

    game.lan = Some(host);
    game.handle_server_portal(2);
    let host = game.lan.take().unwrap();
    assert!(!host.hub.guests[0].won_game, "the credits are over");
    assert!(
        host.play[&2].cooldowns.is_empty(),
        "PlayerList.respawn's new player keeps no item cooldown"
    );
    assert_eq!(host.play[&2].using, None, "nor the use of an item");
    let guest = &host.hub.guests[0];
    let hurt_time = match &guest.motion {
        Some(body) => body.health.hurt.hurt_time,
        None => guest.carried_hurt_time,
    };
    assert_eq!(hurt_time, 0, "the new player was not hit");
    assert!(
        guest
            .saved
            .as_ref()
            .unwrap()
            .get("raid_omen_position")
            .is_none()
    );
    assert_eq!(guest.load_timeout, 60);
    assert!(guest.loading);
    assert!(!guest.client_loaded());
    assert_eq!(
        guest.saved.as_ref().and_then(|tag| tag.get("NeoForgeData")),
        Some(&horizon_core::nbt::Tag::compound([(
            "PlayerPersisted",
            horizon_core::nbt::Tag::compound([("inside", horizon_core::nbt::Tag::Int(2))]),
        )])),
        "the real first-End-exit path drops only data outside PlayerPersisted"
    );
    drop(host);
    drop(game);
    std::fs::remove_dir_all(scratch).unwrap();
}

/// The player's own point in the tests here: a respawn anchor in the Nether.
const ANCHOR: [i32; 3] = [10, 100, 10];

/// A server on a scratch world with one guest, placed in the Overworld,
/// whose own point is a respawn anchor in the Nether.
pub(crate) fn server_with_a_nether_anchor<'a>(
    resources: &'a mut Option<Arc<crate::game::Resources>>,
) -> (Game<'a>, std::path::PathBuf) {
    let mut game = crate::game::game_tests::tests::server_game(resources);
    let (scratch, mut guest, _rx) = credits_guest(&mut game, "anchor");
    guest.placed = true;
    guest.loaded = true;
    guest.loading = false;
    guest.load_timeout = 0;
    guest.respawn_elsewhere = Some(("minecraft:the_nether".into(), ANCHOR, 0.0, 0.0, false));
    game.lan.as_mut().unwrap().hub.guests.push(guest);
    (game, scratch)
}

/// A player whose own point is a charged Nether anchor and who has seen the
/// credits comes back at that anchor, in the Nether, and the anchor keeps
/// its charge: `PlayerList.respawn(keepAllPlayerData = true)` resolves the
/// point in the config's own level and does not use the block up
/// (`ServerPlayer.findRespawnPositionAndUseSpawnBlock(false, ..)`).
#[test]
#[ignore = "daily"]
fn the_credits_respawn_returns_to_a_nether_anchor_and_keeps_its_charge() {
    use horizon_client::chunk::Chunk;
    let mut resources = None;
    let (mut game, scratch) = server_with_a_nether_anchor(&mut resources);
    let host = game.lan.as_mut().unwrap();
    host.hub.update_guest(2, |g| g.won_game = true).unwrap();
    let play = host.play.entry(2).or_default();
    play.respawn_requested = true;

    game.handle_server_portal(2);
    assert_eq!(
        game.lan.as_ref().unwrap().hub.guests[0].dimension,
        "minecraft:the_nether",
        "the credits respawn goes to the config's level, not the Overworld's"
    );

    // The Nether loads around the anchor, which holds one charge.
    game.enter_level(super::Dim::Nether).unwrap();
    for x in -2..=2 {
        for z in -2..=2 {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, z));
        }
    }
    let charged = {
        let registry = &game.pack.assets.registry;
        let id = registry.default_state("minecraft:respawn_anchor").unwrap();
        let mut value = registry.state(id).unwrap().clone();
        value.properties.insert("charges".into(), "1".into());
        registry.resolve(&value).unwrap()
    };
    game.world
        .set(ANCHOR[0], ANCHOR[1], ANCHOR[2], charged)
        .unwrap();
    game.tick_server_travel();

    // RespawnAnchorBlock.findStandUpPosition: the block's top is the only
    // spot with a floor under it here (`DismountHelper.findSafeDismountLocation`).
    let guest = &game.lan.as_ref().unwrap().hub.guests[0];
    assert_eq!(
        guest.position,
        [10.5, 101.0, 10.5],
        "the player stands on its anchor"
    );
    // PlayerList.respawn copies the point when its block resolved.
    assert_eq!(
        guest.respawn_elsewhere.as_ref().map(|r| r.1),
        Some(ANCHOR),
        "the point stays the player's own"
    );
    assert_eq!(
        game.world.block(ANCHOR[0], ANCHOR[1], ANCHOR[2]),
        charged,
        "the anchor keeps its charge"
    );
    assert!(!game.on_server_trip(2), "the trip has arrived");
    drop(game);
    std::fs::remove_dir_all(scratch).unwrap();
}

/// A spectator that right-clicks the exit portal in the End leaves for the
/// level of its own point, not the Overworld: a spectator is a
/// `ServerPlayer`, so `EndPortalBlock.getPortalDestination` resolves its
/// point too (`findRespawnPositionAndUseSpawnBlock(false, ..)`).
#[test]
#[ignore = "daily"]
fn a_spectator_leaves_the_end_for_its_nether_point() {
    use horizon_client::chunk::Chunk;
    let mut resources = None;
    let (mut game, scratch) = server_with_a_nether_anchor(&mut resources);
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.game_mode = SPECTATOR;
        g.seen_credits = true;
        g.dimension = "minecraft:the_end".into();
    });
    game.enter_level(super::Dim::End).unwrap();
    game.streaming
        .insert_remote(&mut game.world, Chunk::empty(0, 0));
    let portal = [0, 100, 0];
    assert!(
        game.set_state_named(portal, "minecraft:end_portal", &[])
            .unwrap()
    );
    assert!(game.spectator_use_portal(2, 0, portal));
    assert_eq!(
        game.lan.as_ref().unwrap().hub.guests[0].dimension,
        "minecraft:the_nether",
        "a spectator's exit from the End goes to its point's level"
    );
    assert!(game.on_server_trip(2), "the player is on its way there");
    drop(game);
    std::fs::remove_dir_all(scratch).unwrap();
}
