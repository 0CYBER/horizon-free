//! Real-game regressions for the integrated server's owner reads
//! (`Players::singleplayer_profile`, `PlayerRef::is_singleplayer_owner`).

use super::lan::LanSettings;
use horizon_client::lan::{
    Joined, NetConfig, OwnerProfile, PlayerSender, guest::Guest, hub::HubConfig,
};
use horizon_protocol::packets::configuration::ClientInformation;
use horizon_protocol::packets::login::Property;
use mod_api::prelude::*;
use mod_api::{GameProfile, ProfileProperty};
use std::sync::{
    Arc,
    atomic::{AtomicI32, AtomicUsize},
};

fn with_hub(
    integrated: bool,
    singleplayer_profile: Option<(String, u128)>,
    owner_profile: Option<Arc<OwnerProfile>>,
    test: impl FnOnce(&mut super::Game<'_>),
) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    super::native_entity_refs::tests::with_game_at(root, |game| {
        let settings = LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        };
        let net = NetConfig {
            listen: false,
            announce: false,
            lod_distance: 0,
            singleplayer_profile,
            owner_profile,
            ..NetConfig::lan(0, String::new(), 4)
        };
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: game.dim.id().to_owned(),
            allow_flight: true,
            seed: 0,
            max_players: 4,
            integrated,
            levels: game.level_shapes.clone(),
            level_seeds: game.levels.runtime.seeds(),
        };
        game.lan_host(settings, net, config).unwrap();
        test(game);
    });
}

fn push_player(
    game: &mut super::Game<'_>,
    conn: u32,
    entity_id: i32,
    uuid: u128,
    name: &str,
    permission: u8,
) -> mod_api::PlayerRef {
    let (tx, _rx) = std::sync::mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn,
            uuid,
            name: name.to_owned(),
            properties: Vec::new(),
            info: ClientInformation::new(8),
            brand: String::new(),
            sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:1".parse().unwrap(),
            expected: false,
        },
        entity_id,
        [3.0, 64.0, 5.0],
        10,
    );
    guest.placed = true;
    guest.permission = permission;
    game.lan.as_mut().unwrap().hub.guests.push(guest);
    game.players().player_by_name(name).unwrap()
}

#[test]
#[ignore = "daily"]
fn the_integrated_owner_is_the_launch_profile_matched_by_name() {
    let owner_uuid: u128 = 0x1111_2222_3333_4444_5555_6666_7777_8888;
    let texture = Property {
        name: "textures".into(),
        value: "e30=".into(),
        signature: Some("sig".into()),
    };
    let owner_profile = Arc::new(OwnerProfile::new(move || vec![texture]));
    // Wait once for the tiny background fetch to deliver so the assertion is deterministic.
    while owner_profile.properties().is_empty() {
        std::thread::yield_now();
    }
    let expected_profile = GameProfile::new(
        owner_uuid,
        "Owner".into(),
        vec![ProfileProperty::new(
            "textures".into(),
            "e30=".into(),
            Some("sig".into()),
        )],
    );

    with_hub(
        true,
        Some(("Owner".into(), owner_uuid)),
        Some(owner_profile),
        |game| {
            // Available before anyone joins.
            assert_eq!(
                game.players().singleplayer_profile(),
                Some(expected_profile.clone())
            );

            // A guest who joins first is not the owner, even at op level 4.
            let guest = push_player(game, 1, 101, 0xAAAA, "Guest", 4);
            assert!(!guest.is_singleplayer_owner(game));

            // The owner joins with commands off (permission 0) and still matches.
            let owner = push_player(game, 2, 102, owner_uuid, "Owner", 0);
            assert!(owner.is_singleplayer_owner(game));
            assert_eq!(owner.permission_level(game), Some(0));

            // After the owner leaves, the launch profile stays and the old handle is stale.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .retain(|g| g.conn != 2);
            assert_eq!(
                game.players().singleplayer_profile(),
                Some(expected_profile.clone())
            );
            assert!(!owner.is_singleplayer_owner(game));

            // Returning owner matches again.
            let returning = push_player(game, 3, 103, owner_uuid, "Owner", 0);
            assert!(returning.is_singleplayer_owner(game));

            // Case-insensitive name match (UUID is not compared), while launch profile keeps owner's UUID.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .retain(|g| g.conn != 3);
            let other_case = push_player(game, 4, 104, 0xBBBB, "oWNER", 0);
            assert!(other_case.is_singleplayer_owner(game));
            assert_eq!(
                game.players().singleplayer_profile(),
                Some(expected_profile)
            );
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_dedicated_server_has_no_singleplayer_owner() {
    with_hub(false, None, None, |game| {
        assert_eq!(game.players().singleplayer_profile(), None);
        let op = push_player(game, 1, 101, 0xCCCC, "Owner", 4);
        assert!(!op.is_singleplayer_owner(game));
        assert_eq!(game.players().singleplayer_profile(), None);
    });
}
