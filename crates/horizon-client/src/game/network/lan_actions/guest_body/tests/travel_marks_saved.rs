//! `ServerPlayer.readAdditionalSaveData` / `addAdditionalSaveData`: a player's
//! `entered_nether_pos` and `last_explosion_impact_pos` survive a rejoin (#20760).
use super::guest;
use crate::game::Game;
use horizon_client::lan::{NetConfig, hub::HubConfig, playerdata};
use horizon_core::nbt::Tag;
use std::sync::Arc;

fn vec3(at: [f64; 3]) -> Tag {
    Tag::List(at.iter().map(|v| Tag::Double(v.to_bits())).collect())
}

/// A server with one guest whose file was saved in the Nether, mid-launch.
fn scene(resources: &mut Option<Arc<crate::game::Resources>>) -> Game<'_> {
    let mut g = crate::game::game_tests::tests::server_game(resources);
    g.lan_host(
        crate::game::lan::LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        NetConfig {
            listen: false,
            announce: false,
            ..NetConfig::loopback(0, "guest-travel-marks".into(), 2)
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
    let mut guest = guest(1);
    guest.placed = true;
    guest.loaded = true;
    guest.load_timeout = 0;
    guest.saved = Some(Tag::compound([
        ("entered_nether_pos", vec3([1200.5, 70.0, -8.25])),
        ("last_explosion_impact_pos", vec3([3.0, 65.0, 4.0])),
    ]));
    g.lan.as_mut().unwrap().hub.guests.push(guest);
    g
}

/// The guest's file as it would be written now.
fn saved_key(g: &Game<'_>, key: &str) -> Option<Tag> {
    let guest = &g.lan.as_ref().unwrap().hub.guests[0];
    playerdata::player_tag(guest).get(key).cloned()
}

#[test]
#[ignore = "daily"]
fn a_guests_nether_entry_and_blast_impact_come_back_from_their_file_and_are_saved() {
    let mut resources = None;
    let mut g = scene(&mut resources);
    // The first turn reads both positions from the file; the blast's cause is not saved.
    let seen = g.as_guest(1, |g| (g.adv.marks.nether, g.adv.marks.blast.clone()));
    let (nether, blast) = seen.unwrap();
    assert_eq!(nether, Some([1200.5, 70.0, -8.25]));
    assert_eq!(
        blast.map(|b| (b.0, b.1.is_none())),
        Some(([3.0, 65.0, 4.0], true))
    );
    // They stay the guest's between turns.
    let kept = g.as_guest(1, |g| g.adv.marks.nether).unwrap();
    assert_eq!(kept, Some([1200.5, 70.0, -8.25]));
    // A new trip into the Nether is what the next save stores; a spent blast drops its key.
    g.as_guest(1, |g| {
        g.trigger_dimension(
            crate::game::Dim::Overworld,
            crate::game::Dim::Nether,
            [-40.0, 80.0, 16.5],
        );
        g.adv.marks.blast = None;
    })
    .unwrap();
    assert_eq!(
        saved_key(&g, "entered_nether_pos"),
        Some(vec3([-40.0, 80.0, 16.5]))
    );
    assert_eq!(saved_key(&g, "last_explosion_impact_pos"), None);
}
