//! The packets around ServerLevel.broadcastEntityEvent on a guest connection.
use super::{Game, mob_swing_sync_tests::guest_at};
use crate::game::{
    game_tests::tests::server_game, native_sound_refs::tests::guest, native_stations_tests::sent,
};
use horizon_client::{
    lan::{Out, entity::States, playerdata::ints_uuid},
    mobs::Mob,
};
use horizon_core::geometry::Vec3;
use horizon_protocol::packets::play::Clientbound;
use std::sync::mpsc::Receiver;

const COW: u32 = 37;
const AT: [f64; 3] = [8.5, 64.0, 8.5];

#[derive(Debug, PartialEq)]
enum Packet {
    Spawn,
    Event(i8),
    Remove,
}
use Packet::*;

fn cow_packets(rx: &Receiver<Out>) -> Vec<Packet> {
    sent(rx)
        .into_iter()
        .filter_map(|packet| match packet {
            Clientbound::AddEntity(p) if p.id == COW as i32 => Some(Spawn),
            Clientbound::EntityEvent(p) if p.id == COW as i32 => Some(Event(p.event)),
            Clientbound::RemoveEntities(p) if p.ids.contains(&(COW as i32)) => Some(Remove),
            _ => None,
        })
        .collect()
}

fn setup(game: &mut Game<'_>) -> Receiver<Out> {
    let rx = guest_at(game, AT);
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(1, |g| {
            g.sent_chunks.insert((0, 0));
        })
        .unwrap();
    let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
    game.mobs
        .push(Mob::new(COW, kind, Vec3::new(8.5, 64.0, 8.5), 0.0));
    rx
}

fn join(game: &mut Game<'_>) -> Receiver<Out> {
    let (mut joining, rx) = guest(2, 2, AT);
    joining.sent_chunks.insert((0, 0));
    game.lan.as_mut().unwrap().hub.guests.push(joining);
    rx
}

#[test]
#[ignore = "daily"]
fn a_late_pair_gets_the_event_before_unpairing_in_the_same_pass() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let rx = setup(&mut game);
    let mut states = States::default();
    game.lan_entities(&mut states, false, 0, None);
    game.lan_entity_uuids(&mut states);
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .note_joined(states.as_slice());
    game.lan_entity_event(COW as i32, 18, AT);
    let uuid = ints_uuid(game.uuid_for(COW));
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .set_entity_hidden_from(1, uuid, true)
        .unwrap();
    game.lan_entity_event(COW as i32, 2, AT);
    game.tick_lan(true);
    assert_eq!(cow_packets(&rx), [Spawn, Event(18), Remove]);
}

#[test]
#[ignore = "daily"]
fn a_joining_guest_misses_earlier_events_and_sees_the_last_one_before_removal() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let first = setup(&mut game);
    game.tick_lan(true);
    game.lan_entity_event(COW as i32, 18, AT);
    let second = join(&mut game);
    game.tick_lan(true);
    game.lan_entity_event(COW as i32, 3, AT);
    game.mobs.clear();
    game.tick_lan(true);
    assert_eq!(cow_packets(&first), [Spawn, Event(18), Event(3), Remove]);
    assert_eq!(cow_packets(&second), [Spawn, Event(3), Remove]);
}

#[test]
#[ignore = "daily"]
fn a_fresh_cows_event_follows_its_spawn() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let rx = setup(&mut game);
    game.lan_entity_event(COW as i32, 18, AT);
    let second = join(&mut game);
    game.tick_lan(true);
    assert_eq!(cow_packets(&rx), [Spawn, Event(18)]);
    assert_eq!(cow_packets(&second), [Spawn]);
}

#[test]
#[ignore = "daily"]
fn only_the_committed_transaction_reaches_the_viewer() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let rx = setup(&mut game);
    game.tick_lan(true);
    assert_eq!(cow_packets(&rx), [Spawn]);
    let cow = game.entity(COW).unwrap();
    for (event, commit) in [(3, false), (18, true)] {
        let seal = game.transaction_open();
        assert!(game.entity_broadcast_event(cow, event));
        game.lan_flush_effects();
        assert!(cow_packets(&rx).is_empty());
        game.transaction_close(&seal, commit);
        game.tick_lan(true);
        let expected = if commit { vec![Event(18)] } else { vec![] };
        assert_eq!(cow_packets(&rx), expected);
    }
}
