//! `MinecraftServer.onGameRuleChanged` in a running server: a changed
//! `reduced_debug_info` reaches each player as their own entity event 22
//! (reduced) or 23 (full), so a server owner can hide the F3 screen (#20809).
use super::mob_swing_sync_tests::guest_at;
use crate::game::native_machines::tests::server_game;
use horizon_client::lan::Out;
use horizon_protocol::{buf::Reader, packets::play::Clientbound};
use std::sync::mpsc;

/// The entity events the guest was sent, as (entity id, event).
fn entity_events(rx: &mpsc::Receiver<Out>) -> Vec<(i32, i8)> {
    rx.try_iter()
        .flat_map(|out| match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(_) => panic!("unexpected disconnect"),
        })
        .filter_map(|body| {
            let mut r = Reader::new(&body);
            let id = r.varint().ok()?;
            match Clientbound::decode(id, r.rest()).ok()? {
                Clientbound::EntityEvent(e) => Some((e.id, e.event)),
                _ => None,
            }
        })
        .collect()
}

#[test]
#[ignore = "daily"]
fn reduced_debug_info_gamerule_reaches_a_servers_players() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let rx = guest_at(&mut game, [8.5, 80.0, 8.5]);
    let id = game.lan.as_ref().unwrap().hub.guests[0].entity_id;
    game.tick_lan(true);
    assert!(
        !entity_events(&rx).contains(&(id, 23)),
        "the rule's default sends nothing"
    );

    assert!(game.run_command("gamerule reduced_debug_info true"));
    game.tick_lan(true);
    assert!(
        entity_events(&rx).contains(&(id, 22)),
        "the player is told the F3 screen is reduced"
    );
    game.tick_lan(true);
    assert!(
        !entity_events(&rx).contains(&(id, 22)),
        "an unchanged rule is not sent again"
    );

    assert!(game.run_command("gamerule reduced_debug_info false"));
    game.tick_lan(true);
    assert!(
        entity_events(&rx).contains(&(id, 23)),
        "the player is told the full F3 screen is back"
    );
}
