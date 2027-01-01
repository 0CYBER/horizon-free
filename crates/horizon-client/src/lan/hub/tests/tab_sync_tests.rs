//! Each client's tab list against the players it should see, whatever order the hubs' joins,
//! leaves, hides, grants and region moves come in.
use super::pending_move_tests::with_input_context;
use super::tab_list::{BEFORE_SEND, ENTRIES_READ};
use super::*;
use crate::lan::{Body, Out, Ruling};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::Receiver;

/// The packets `rx` was sent since the last look.
fn delivered(rx: &Receiver<Out>) -> Vec<Vec<u8>> {
    rx.try_iter()
        .flat_map(|out| match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(_) => Vec::new(),
        })
        .collect()
}

fn decoded(packet: &[u8]) -> Option<C> {
    let mut reader = horizon_protocol::buf::Reader::new(packet);
    let id = reader.varint().ok()?;
    C::decode(id, reader.rest()).ok()
}

/// The players `packet` adds to the list.
fn added(packet: &[u8]) -> Vec<u128> {
    match decoded(packet) {
        Some(C::PlayerInfoUpdate(p)) if p.actions & 1 != 0 => {
            p.entries.iter().map(|e| e.uuid).collect()
        }
        _ => Vec::new(),
    }
}

/// Does to `list` what `packet` does to the client's.
fn follow(packet: &[u8], list: &mut BTreeSet<u128>) {
    list.extend(added(packet));
    if let Some(C::PlayerInfoRemove(p)) = decoded(packet) {
        list.retain(|uuid| !p.uuids.contains(uuid));
    }
}

fn replay(rx: &Receiver<Out>, list: &mut BTreeSet<u128>) {
    delivered(rx).iter().for_each(|packet| follow(packet, list));
}

fn joined(uuid: u128, conn: u32) -> (crate::lan::Joined, Receiver<Out>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let joined = crate::lan::Joined {
        conn,
        uuid,
        name: format!("Player{uuid}"),
        properties: Vec::new(),
        info: horizon_protocol::packets::configuration::ClientInformation::new(8),
        brand: "vanilla".into(),
        sender: PlayerSender::new(tx, Arc::default()),
        latency: Arc::default(),
        address: "127.0.0.1:25565".parse().unwrap(),
        expected: false,
    };
    (joined, rx)
}

fn node(name: &str) -> mod_api::PermissionNode {
    mod_api::PermissionNode::new(name, mod_api::PermissionValueType::Boolean)
}

fn vanish(hub: &mut Hub, uuid: u128, on: bool) {
    hub.set_node_hidden(uuid, on.then(|| node("staff-tools.vanish.see")));
}

/// `uuid` joins `hub` on the connection of the same number, hidden by its join hook or not.
fn join(hub: &mut Hub, uuid: u128, hidden: bool) -> Receiver<Out> {
    let conn = u32::try_from(uuid).unwrap();
    let (player, rx) = joined(uuid, conn);
    with_input_context(|ctx| {
        hub.admit(player, ctx);
        if hidden {
            vanish(hub, uuid, true);
        }
        hub.place_new_player(conn, ctx);
    });
    rx
}

fn leave(hub: &mut Hub, conn: u32) {
    let i = hub.guests.connection_index(conn).unwrap();
    let _ = hub.remove_guest(i, "");
}

/// What a tick does for the lists.
fn settle(hub: &mut Hub) {
    hub.sync_shared_names();
    hub.sync_tab_lists();
}

/// Three regions of one server, with no one in them.
fn hubs() -> [Hub; 3] {
    let (mut hub, _rx) = hub_with_a_guest();
    let _ = hub.hand_guests(&[1]);
    let others = [hub.region_shell(), hub.region_shell()];
    let [a, b] = others;
    [hub, a, b]
}

fn list(rx: &Receiver<Out>) -> BTreeSet<u128> {
    let mut list = BTreeSet::new();
    replay(rx, &mut list);
    list
}

fn set<const N: usize>(uuids: [u128; N]) -> BTreeSet<u128> {
    uuids.into()
}

/// The packets the client was staged for a mod to rule on, all ruled the same.
fn rule(sender: &PlayerSender, ruling: Ruling) {
    let staged = sender.take_staged();
    sender.release_ruled(staged.into_iter().map(|body| (body, ruling.clone())));
}

#[test]
fn a_hidden_newcomer_is_sent_its_own_entry() {
    let [mut hub, ..] = hubs();
    let rx = join(&mut hub, 7, true);
    settle(&mut hub);
    assert_eq!(list(&rx), set([7]));
}

/// `PlayerList.placeNewPlayer` sends the players already there, none here, before the newcomer.
#[test]
fn the_first_player_is_sent_an_empty_list_then_its_own_entry() {
    let [mut hub, ..] = hubs();
    let rx = join(&mut hub, 7, false);
    let updates: Vec<Vec<u128>> = delivered(&rx)
        .iter()
        .filter(|packet| matches!(decoded(packet), Some(C::PlayerInfoUpdate(_))))
        .map(|packet| added(packet))
        .collect();
    assert_eq!(updates, [vec![], vec![7]]);
}

/// The viewers' region has not taken the hide in, but reads the roster the newcomer is in.
#[test]
fn a_newcomer_hidden_elsewhere_is_named_to_no_one_before_the_hide_is_taken_in() {
    let [mut near, mut far, _] = hubs();
    let viewer = join(&mut near, 1, false);
    let _staff = join(&mut far, 2, true);
    near.sync_tab_lists();
    assert!(!near.hidden.contains_key(&2), "the hide is not taken in");
    let named = near.visible_online_players(near.guest(1));
    assert_eq!(named, [(1, "Player1".to_owned())]);
    let newcomer = join(&mut near, 3, false);
    assert_eq!(list(&viewer), set([1, 3]));
    assert_eq!(list(&newcomer), set([1, 3]));
}

/// The player is hidden between the look at the lists and its packets.
#[test]
fn a_player_hidden_during_a_look_is_not_named() {
    let [mut near, mut far, _] = hubs();
    let viewer = join(&mut near, 1, false);
    let _staff = join(&mut far, 2, false);
    BEFORE_SEND.set(Some(Box::new(move || vanish(&mut far, 2, true))));
    near.sync_tab_lists();
    assert_eq!(list(&viewer), set([1]));
}

/// The player leaves between the look at the lists and its packets.
#[test]
fn a_player_who_leaves_during_a_look_is_not_listed() {
    let [mut near, mut far, _] = hubs();
    let viewer = join(&mut near, 1, false);
    let _other = join(&mut far, 2, false);
    BEFORE_SEND.set(Some(Box::new(move || leave(&mut far, 2))));
    settle(&mut near);
    assert_eq!(list(&viewer), set([1]));
}

/// Two players join different regions, the second while the first is being sent its list.
#[test]
fn two_joins_at_once_in_different_regions_list_each_other() {
    let [mut near, mut far, _] = hubs();
    let second = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&second);
    BEFORE_SEND.set(Some(Box::new(move || {
        let rx = join(&mut far, 2, false);
        *slot.lock().unwrap() = Some((far, rx));
    })));
    let first = join(&mut near, 1, false);
    let (mut far, second) = second.lock().unwrap().take().unwrap();
    settle(&mut near);
    settle(&mut far);
    assert_eq!(list(&first), set([1, 2]));
    assert_eq!(list(&second), set([1, 2]));
}

/// A proxy's arrival has a list while it is held, is in no other, and once placed is in every
/// region's, unless it is hidden. Their file is held for the login until then.
#[test]
fn a_placed_arrival_is_listed_in_every_region() {
    for hidden in [false, true] {
        let [mut near, mut far, _] = hubs();
        let here = join(&mut near, 1, false);
        let there = join(&mut far, 2, false);
        let (mut arrival, arriving) = joined(3, 3);
        arrival.expected = true;
        with_input_context(|ctx| {
            near.admit(arrival, ctx);
            near.hold_login(3);
            near.place_new_player(3, ctx);
        });
        [&mut near, &mut far].into_iter().for_each(settle);
        assert_eq!(list(&arriving), set([1, 2, 3]));
        let mut lists = [list(&here), list(&there)];
        assert_eq!(lists, [set([1, 2]), set([1, 2])], "held");
        vanish(&mut near, 3, hidden);
        let uuid = near.guest(3).unwrap().uuid;
        assert!(near.player_logout_pending(uuid), "their file is held");
        near.place_arrival(near.guests.connection_index(3).unwrap(), true);
        assert!(!near.player_logout_pending(uuid));
        settle(&mut far);
        let mut lines = 0;
        for (rx, list) in [&here, &there].into_iter().zip(&mut lists) {
            for packet in delivered(rx) {
                lines += usize::from(matches!(decoded(&packet), Some(C::SystemChat(_))));
                follow(&packet, list);
            }
        }
        let expected = if hidden { set([1, 2]) } else { set([1, 2, 3]) };
        assert_eq!(lists, [expected.clone(), expected]);
        assert_eq!(lines, if hidden { 0 } else { 2 }, "the join line");
    }
}

/// A removal waits for a mod's ruling while its player is shown again.
#[test]
fn a_removal_held_for_a_ruling_does_not_outlive_a_show() {
    let [mut hub, ..] = hubs();
    let viewer = join(&mut hub, 1, false);
    let _staff = join(&mut hub, 2, false);
    let sender = hub.guest(1).unwrap().sender.clone();
    sender.set_staging(true);
    vanish(&mut hub, 2, true);
    settle(&mut hub);
    flush_all([&sender]);
    vanish(&mut hub, 2, false);
    settle(&mut hub);
    rule(&sender, Ruling::Keep);
    settle(&mut hub);
    assert_eq!(list(&viewer), set([1, 2]));
}

/// More changes than the names' journal holds between two ticks, a show or a hide the first of them.
#[test]
fn a_change_that_fell_out_of_the_journal_is_followed() {
    let [mut near, mut far, _] = hubs();
    let viewer = join(&mut near, 1, false);
    let _staff = join(&mut far, 2, true);
    let mut shown = list(&viewer);
    assert_eq!(shown, set([1]));
    let nicknames = |hub: &mut Hub| {
        (0..600).for_each(|i| hub.set_nickname(1000 + i, Some("Name".into())));
    };
    for (on, expected) in [(false, set([1, 2])), (true, set([1]))] {
        vanish(&mut far, 2, on);
        nicknames(&mut far);
        settle(&mut near);
        replay(&viewer, &mut shown);
        assert_eq!(shown, expected);
    }
}

/// What the server remembers of a client's list goes with the players it was about.
#[test]
fn players_who_come_and_go_leave_nothing_behind() {
    let [mut near, mut far, _] = hubs();
    let viewer = join(&mut near, 1, false);
    for uuid in 2..50 {
        let _other = join(&mut far, uuid, false);
        settle(&mut near);
        leave(&mut far, u32::try_from(uuid).unwrap());
        settle(&mut near);
    }
    settle(&mut near);
    assert_eq!(near.guests[0].tab.remembered(), 0);
    assert_eq!(list(&viewer), set([1]));
}

/// A mod cancels the removal of a player who left: it isn't sent every tick, but again once
/// something changes.
#[test]
fn a_cancelled_removal_is_repeated_only_once_something_changes() {
    let [mut near, mut far, _] = hubs();
    let viewer = join(&mut near, 1, false);
    let _other = join(&mut far, 2, false);
    settle(&mut near);
    leave(&mut far, 2);
    let sender = near.guest(1).unwrap().sender.clone();
    sender.set_staging(true);
    settle(&mut near);
    rule(&sender, Ruling::Cancel);
    let mut shown = list(&viewer);
    assert_eq!(shown, set([1, 2]));
    for _ in 0..3 {
        settle(&mut near);
        // An entry of a mod's own changes the client's list, but not what was cancelled.
        sender.send(add(99));
        settle(&mut near);
        sender.send(remove(99));
    }
    let packets = delivered(&viewer);
    assert_eq!(packets.len(), 6, "only the mod's own");
    let _third = join(&mut far, 3, false);
    settle(&mut near);
    replay(&viewer, &mut shown);
    assert_eq!(shown, set([1, 3]));
}

#[test]
fn a_cancelled_entry_is_repeated_only_once_something_changes() {
    let [mut near, mut far, _] = hubs();
    let viewer = join(&mut near, 1, false);
    let sender = near.guest(1).unwrap().sender.clone();
    let _other = join(&mut far, 2, false);
    sender.set_staging(true);
    settle(&mut near);
    rule(&sender, Ruling::Cancel);
    (0..3).for_each(|_| settle(&mut near));
    let mut shown = list(&viewer);
    assert_eq!(shown, set([1]));
    let _third = join(&mut far, 3, false);
    settle(&mut near);
    replay(&viewer, &mut shown);
    assert_eq!(shown, set([1, 2, 3]));
}

/// A mod's own entries (an NPC's) stay, also through leaves and hides.
#[test]
fn an_entry_a_mod_made_is_left_alone() {
    let [mut near, mut far, _] = hubs();
    let viewer = join(&mut near, 1, false);
    near.guest(1).unwrap().sender.send(add(99));
    let _other = join(&mut far, 2, false);
    settle(&mut near);
    vanish(&mut far, 2, true);
    settle(&mut near);
    leave(&mut far, 2);
    settle(&mut near);
    assert_eq!(list(&viewer), set([1, 99]));
}

/// A player gone and back between two ticks is another connection: a new entry, not the old one.
#[test]
fn a_player_back_before_the_next_tick_is_listed_anew() {
    let [mut near, mut far, _] = hubs();
    let viewer = join(&mut near, 1, false);
    let _other = join(&mut far, 2, false);
    settle(&mut near);
    let _ = delivered(&viewer);
    leave(&mut far, 2);
    let (back, _back) = joined(2, 20);
    with_input_context(|ctx| {
        far.admit(back, ctx);
        far.place_new_player(20, ctx);
    });
    settle(&mut near);
    let packets: Vec<C> = delivered(&viewer)
        .iter()
        .filter_map(|p| decoded(p))
        .collect();
    let changes: Vec<&C> = packets
        .iter()
        .filter(|p| !matches!(p, C::SystemChat(_)))
        .collect();
    assert!(
        matches!(changes[..], [C::PlayerInfoRemove(r), C::PlayerInfoUpdate(u)]
            if r.uuids == [2] && u.entries.len() == 1 && u.entries[0].uuid == 2),
        "{changes:?}"
    );
}

/// The server let a region go; its thread comes back and publishes its players again.
#[test]
fn a_region_that_was_let_go_brings_no_player_back() {
    let [mut near, mut far, _] = hubs();
    let viewer = join(&mut near, 1, false);
    let _other = join(&mut far, 2, false);
    settle(&mut near);
    let region = Arc::new(std::sync::atomic::AtomicBool::new(true));
    far.abandoned = Some(region.clone());
    far.hold_guests();
    assert_eq!(near.drop_away_players(&region, &literal("let go")), [2]);
    far.end_tick();
    settle(&mut near);
    assert_eq!(list(&viewer), set([1]));
}

/// The watchdog's leave line, for a player who vanished just before and one who came back in sight.
#[test]
fn the_watchdogs_leave_line_goes_to_those_who_see_the_player_now() {
    for hidden in [true, false] {
        let [mut near, mut far, mut third] = hubs();
        let rxs = [join(&mut near, 1, false), join(&mut third, 3, false)];
        let _staff = join(&mut far, 2, !hidden);
        [&mut near, &mut third].into_iter().for_each(settle);
        rxs.iter().for_each(|rx| drop(delivered(rx)));
        vanish(&mut far, 2, hidden);
        let region = Arc::new(std::sync::atomic::AtomicBool::new(true));
        far.abandoned = Some(region.clone());
        far.hold_guests();
        assert_eq!(near.drop_away_players(&region, &literal("let go")), [2]);
        for rx in &rxs {
            let line = |p: &Vec<u8>| matches!(decoded(p), Some(C::SystemChat(_)));
            assert_eq!(delivered(rx).iter().any(line), !hidden);
        }
    }
}

/// A grant for one node says nothing of the next one the player is hidden by.
#[test]
fn a_grant_for_an_earlier_node_does_not_show_the_player() {
    let [mut near, mut far, _] = hubs();
    let viewer = join(&mut near, 1, false);
    let _staff = join(&mut far, 2, true);
    near.sync_shared_names();
    near.update_guest(1, |g| g.tracker.set_sees_hidden([2].into_iter().collect()));
    settle(&mut near);
    let mut shown = list(&viewer);
    assert_eq!(shown, set([1, 2]));
    far.set_node_hidden(2, Some(node("staff.admin.see")));
    near.sync_tab_lists();
    replay(&viewer, &mut shown);
    assert_eq!(shown, set([1]), "before the node is taken in");
    settle(&mut near);
    replay(&viewer, &mut shown);
    assert_eq!(shown, set([1]), "and after");
}

/// The updates of an entry reach the clients that have it, also one that is still on its way.
#[test]
fn an_update_goes_to_the_clients_that_have_the_entry() {
    let [mut near, mut far, _] = hubs();
    let rxs = [join(&mut near, 1, false), join(&mut far, 3, false)];
    let _staff = join(&mut near, 2, true);
    let sender = near.guest(1).unwrap().sender.clone();
    let latency = |rx| {
        let update = |p: &Vec<u8>| match decoded(p) {
            Some(C::PlayerInfoUpdate(u)) if u.actions == 16 => u.entries.len(),
            _ => 0,
        };
        delivered(rx).iter().map(update).sum::<usize>()
    };
    let update = C::PlayerInfoUpdate(play::PlayerInfoUpdate {
        actions: 16,
        entries: vec![play::PlayerInfo {
            uuid: 2,
            latency: Some(5),
            ..Default::default()
        }],
    });
    near.broadcast_tab(&update);
    assert_eq!(rxs.each_ref().map(latency), [0, 0]);
    vanish(&mut near, 2, false);
    sender.set_staging(true);
    [&mut near, &mut far].into_iter().for_each(settle);
    near.broadcast_tab(&update);
    // Out for the ruling: neither with the client nor held.
    let staged = sender.take_staged();
    near.broadcast_tab(&update);
    sender.release_ruled(staged.into_iter().map(|body| (body, Ruling::Keep)));
    assert_eq!(rxs.each_ref().map(latency), [2, 2]);
}

/// The names and modes of `uuid` that `rx` was sent since the last look, in order.
fn told(rx: &Receiver<Out>, uuid: u128) -> Vec<(Option<Option<String>>, Option<i32>)> {
    let packets = delivered(rx);
    let updates = packets.iter().filter_map(|p| match decoded(p) {
        Some(C::PlayerInfoUpdate(u)) => Some(u),
        _ => None,
    });
    updates
        .flat_map(|u| {
            let entry = u.entries.into_iter().find(|e| e.uuid == uuid);
            entry.map(|e| {
                let name = (u.actions & 0x20 != 0).then(|| e.display_name.flatten());
                let mode = e.game_mode.filter(|_| u.actions & 0x04 != 0);
                (name.map(|n| n.map(|n| format!("{n:?}"))), mode)
            })
        })
        .collect()
}

/// A name set again as it was is told again in every region: a mod's format shows it otherwise.
#[test]
fn a_name_set_as_it_was_is_told_in_every_region() {
    let [mut near, mut far, _] = hubs();
    let _named = join(&mut near, 1, false);
    let rx = join(&mut far, 2, false);
    [&mut near, &mut far].into_iter().for_each(settle);
    assert_eq!(list(&rx), set([1, 2]));
    let names: [fn(&mut Hub); 2] = [|h| h.set_list_name(1, None), |h| h.set_nickname(1, None)];
    for set_name in names {
        set_name(&mut near);
        settle(&mut far);
        assert_eq!(told(&rx, 1), [(Some(None), None)]);
        // From the viewer's region too, which doesn't have the player.
        set_name(&mut far);
        assert_eq!(told(&rx, 1), [(Some(None), None)]);
    }
}

/// A team label survives the next global rename, and clearing it sends the viewer that new name.
#[test]
fn a_private_name_changes_only_one_viewers_entry() {
    let [mut near, mut far, _] = hubs();
    let target = join(&mut near, 1, false);
    let viewer = join(&mut far, 2, false);
    let other = join(&mut far, 3, false);
    [&mut near, &mut far].into_iter().for_each(settle);
    for rx in [&target, &viewer, &other] {
        assert_eq!(list(rx), set([1, 2, 3]));
    }
    let label = crate::scoreboard::component_tag(&Text::legacy("\u{a7}cScout").component());
    far.set_list_name_for(2, 1, Some(label.clone())).unwrap();
    let got = delivered(&viewer);
    assert_eq!(got.len(), 1);
    let Some(C::PlayerInfoUpdate(update)) = decoded(&got[0]) else {
        panic!("expected only the private name")
    };
    assert_eq!(update.actions, 0x20);
    assert_eq!(update.entries.len(), 1);
    assert_eq!(update.entries[0].uuid, 1);
    assert_eq!(update.entries[0].display_name, Some(Some(label)));
    assert!(delivered(&target).is_empty());
    assert!(delivered(&other).is_empty());

    near.set_list_name(1, Some(Text::literal("Captain")));
    let public = told(&other, 1);
    let [(Some(Some(name)), None)] = &public[..] else {
        panic!("one public name")
    };
    assert!(name.contains(&java("Captain")));
    assert_eq!(told(&target, 1), public);
    settle(&mut far);
    assert!(told(&viewer, 1).is_empty());
    let _ = delivered(&other);
    far.set_list_name_for(2, 1, None).unwrap();
    assert_eq!(told(&viewer, 1), public);
    assert!(delivered(&target).is_empty());
    assert!(delivered(&other).is_empty());
}

/// A hide takes effect before the viewer's next tick. Re-adding the entry drops the override.
#[test]
fn a_private_name_never_reveals_a_hidden_player() {
    use mod_api::TabListNameRefusal::NotListed;
    let [mut near, mut far, _] = hubs();
    let _target = join(&mut near, 1, false);
    let viewer = join(&mut far, 2, false);
    settle(&mut far);
    assert_eq!(list(&viewer), set([1, 2]));
    far.set_list_name_for(2, 1, Some(literal("Scout"))).unwrap();
    assert_eq!(told(&viewer, 1).len(), 1);
    vanish(&mut near, 1, true);
    assert_eq!(
        far.set_list_name_for(2, 1, Some(literal("Secret"))),
        Err(NotListed)
    );
    assert!(delivered(&viewer).is_empty());
    settle(&mut far);
    let _ = delivered(&viewer);
    vanish(&mut near, 1, false);
    assert_eq!(far.set_list_name_for(2, 1, None), Err(NotListed));
    assert!(delivered(&viewer).is_empty());
    let sender = far.guest(2).unwrap().sender.clone();
    sender.set_staging(true);
    settle(&mut far);
    // An add that a mod can still cancel is not an existing entry.
    assert_eq!(
        far.set_list_name_for(2, 1, Some(literal("Scout"))),
        Err(NotListed)
    );
    rule(&sender, Ruling::Keep);
    assert_eq!(list(&viewer), set([1]));
    near.set_nickname(1, Some("Captain".into()));
    let [(Some(Some(name)), None)] = &told(&viewer, 1)[..] else {
        panic!("one public name")
    };
    assert!(name.contains(&java("Captain")));
}

/// `text` as a decoded packet prints it.
fn java(text: &str) -> String {
    format!("{:?}", horizon_core::nbt::JavaString::from(text))
}

fn change(hub: &mut Hub, mode: i32, name: &str) {
    with_input_context(|ctx| hub.set_game_mode(1, mode, ctx.world, ctx.collision));
    hub.set_nickname(1, Some(name.into()));
}

/// What changed while a player was hidden is in the entry that shows them again.
#[test]
fn a_player_shown_again_is_listed_as_they_are_now() {
    let [mut near, mut far, _] = hubs();
    let _staff = join(&mut near, 1, false);
    let rx = join(&mut far, 2, false);
    vanish(&mut near, 1, true);
    settle(&mut far);
    let _ = delivered(&rx);
    change(&mut near, 3, "Ghost");
    settle(&mut far);
    assert_eq!(told(&rx, 1), []);
    vanish(&mut near, 1, false);
    settle(&mut far);
    let [(Some(Some(name)), mode)] = &told(&rx, 1)[..] else {
        panic!("one entry, with a name")
    };
    assert!(name.contains(&java("Ghost")), "{name}");
    assert_eq!(*mode, Some(3));
}

/// The player changes between a look at the lists and its packets.
#[test]
fn a_player_who_changes_during_a_look_is_listed_as_they_are_now() {
    let [mut near, mut far, _] = hubs();
    let rx = join(&mut far, 2, false);
    let _other = join(&mut near, 1, false);
    BEFORE_SEND.set(Some(Box::new(move || change(&mut near, 3, "Ghost"))));
    far.sync_tab_lists();
    let (name, mode) = told(&rx, 1).pop().unwrap();
    assert!(name.unwrap().unwrap().contains(&java("Ghost")));
    assert_eq!(mode, Some(3));
}

/// A tick in which nothing changed reads no roster entry, however many players there are.
#[test]
fn a_tick_without_changes_does_no_work_per_player() {
    let [mut near, mut far, _] = hubs();
    let _rxs: Vec<_> = (1..=20)
        .map(|uuid| {
            join(
                if uuid % 2 == 0 { &mut near } else { &mut far },
                uuid,
                uuid == 7,
            )
        })
        .collect();
    for _ in 0..3 {
        [&mut near, &mut far].into_iter().for_each(settle);
    }
    ENTRIES_READ.set(0);
    for _ in 0..10 {
        [&mut near, &mut far].into_iter().for_each(settle);
        near.end_tick();
    }
    assert_eq!(ENTRIES_READ.get(), 0);
    leave(&mut far, 1);
    settle(&mut near);
    assert!(ENTRIES_READ.get() > 0, "the count counts");
}

fn add(uuid: u128) -> Vec<u8> {
    C::PlayerInfoUpdate(play::PlayerInfoUpdate {
        actions: 0xFF,
        entries: vec![play::PlayerInfo {
            uuid,
            name: Some("Player".into()),
            ..Default::default()
        }],
    })
    .encode()
}

fn remove(uuid: u128) -> Vec<u8> {
    C::PlayerInfoRemove(play::PlayerInfoRemove { uuids: vec![uuid] }).encode()
}

#[test]
fn two_threads_leave_the_set_as_the_queue_leaves_the_client() {
    const ROUNDS: usize = 20_000;
    let (tx, rx) = std::sync::mpsc::channel();
    let sender = PlayerSender::new(tx, Arc::default());
    let turn = std::sync::Barrier::new(3);
    let done = std::sync::Barrier::new(3);
    // Spun on after the barrier, so both send at once rather than as each wakes.
    let ready = std::sync::atomic::AtomicUsize::new(0);
    let mut list = BTreeSet::new();
    std::thread::scope(|scope| {
        for body in [add(2), remove(2)] {
            let (sender, turn, done, ready) = (sender.clone(), &turn, &done, &ready);
            scope.spawn(move || {
                for round in 0..ROUNDS {
                    turn.wait();
                    ready.fetch_add(1, Ordering::AcqRel);
                    for _ in 0..10_000 {
                        if ready.load(Ordering::Acquire) >= 2 * round + 2 {
                            break;
                        }
                        std::hint::spin_loop();
                    }
                    sender.send(body.clone());
                    done.wait();
                }
            });
        }
        let mut wrong = 0;
        for _ in 0..ROUNDS {
            turn.wait();
            done.wait();
            replay(&rx, &mut list);
            wrong += usize::from(sender.has_tab_entry(2) != list.contains(&2));
        }
        assert_eq!(wrong, 0);
    });
}

struct Client {
    conn: u32,
    hub: usize,
    placed: bool,
    sender: PlayerSender,
    rx: Receiver<Out>,
    /// Every packet it was delivered.
    got: Vec<Vec<u8>>,
    /// Packets out for a mod's ruling.
    staged: Option<Vec<Body>>,
    /// How many of its packets, delivered or not, were looked at.
    looked_at: usize,
    grants: BTreeSet<u128>,
}

struct Server {
    hubs: [Hub; 3],
    clients: BTreeMap<u128, Client>,
    vanished: BTreeSet<u128>,
}

impl Server {
    fn sees(&self, viewer: u128, other: u128) -> bool {
        viewer == other
            || self.clients.get(&other).is_some_and(|o| o.placed)
                && (!self.vanished.contains(&other)
                    || self.clients[&viewer].grants.contains(&other))
    }

    /// What the game does for a hub whose hides changed: asks its players' grants.
    fn ask_grants(&mut self, at: usize) {
        let hub = &mut self.hubs[at];
        let hidden: Vec<u128> = hub.node_hidden.keys().copied().collect();
        for (uuid, client) in self.clients.iter().filter(|(_, c)| c.hub == at) {
            let sees = |&target: &u128| target != *uuid && client.grants.contains(&target);
            let sees = hidden.iter().copied().filter(sees).collect();
            hub.update_guest(client.conn, |g| g.tracker.set_sees_hidden(sees));
        }
    }

    fn tick(&mut self, at: usize) {
        self.hubs[at].sync_shared_names();
        if self.hubs[at].take_node_sight_dirty() {
            self.ask_grants(at);
        }
        self.hubs[at].sync_tab_lists();
        // The region's own question who sees whom (melee, the recorder) is answered as the lists are.
        let hub = &self.hubs[at];
        for (viewer, other) in hub
            .guests
            .iter()
            .flat_map(|v| hub.guests.iter().map(move |o| (v, o)))
            .filter(|(v, o)| v.conn != o.conn && o.placed)
        {
            assert_eq!(
                hub.viewer_sees_guest(viewer, other),
                self.sees(viewer.uuid, other.uuid),
                "{} sees {}",
                viewer.uuid,
                other.uuid
            );
        }
    }

    fn release(&mut self, uuid: u128) {
        let client = self.clients.get_mut(&uuid).unwrap();
        let staged = client.staged.take();
        let staged = staged.unwrap_or_else(|| client.sender.take_staged());
        let ruled = staged.into_iter().map(|body| (body, Ruling::Keep));
        client.sender.release_ruled(ruled);
    }

    /// No packet queued since the last look adds a player its client may not see now.
    fn check_names(&mut self, seed: u64) {
        let uuids: Vec<u128> = self.clients.keys().copied().collect();
        for uuid in uuids {
            let client = self.clients.get_mut(&uuid).unwrap();
            client.got.extend(delivered(&client.rx));
            let mut all = client.got.clone();
            let waiting = client.staged.iter().flatten().cloned();
            let waiting = waiting.chain(client.sender.held_bodies());
            all.extend(waiting.flat_map(Body::into_packets));
            let new = all.split_off(client.looked_at);
            client.looked_at += new.len();
            for other in new.iter().flat_map(|packet| added(packet)) {
                assert!(
                    self.sees(uuid, other),
                    "seed {seed}: {uuid} is told of {other}"
                );
            }
        }
    }
}

/// Several regions join, leave, hide, show, grant and move at random, packets held by ticks and for
/// rulings and let go at random, their ticks in any order. No client is ever told of a player hidden
/// from it then, and once all has settled each lists exactly the players it should see.
#[test]
fn every_list_ends_as_it_should_whatever_the_order() {
    for seed in 1..400_u64 {
        let mut state = seed;
        let mut random = move |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % below
        };
        let mut server = Server {
            hubs: hubs(),
            clients: BTreeMap::new(),
            vanished: BTreeSet::new(),
        };
        let mut conn = 0;
        let mut holding: Option<Holding> = None;
        for _ in 0..80 {
            let uuid = u128::from(random(5) + 1);
            let at = random(3) as usize;
            let client = server.clients.get(&uuid);
            match (random(12), client.map(|c| (c.hub, c.conn, c.placed))) {
                (0 | 1, None) => {
                    conn += 1;
                    let (mut player, rx) = joined(uuid, conn);
                    player.expected = random(3) == 0;
                    let client = Client {
                        conn,
                        hub: at,
                        placed: !player.expected,
                        sender: player.sender.clone(),
                        rx,
                        got: Vec::new(),
                        staged: None,
                        looked_at: 0,
                        grants: Default::default(),
                    };
                    server.clients.insert(uuid, client);
                    let hub = &mut server.hubs[at];
                    with_input_context(|ctx| {
                        hub.admit(player, ctx);
                        // The join hooks hide again a player who left hidden.
                        if server.vanished.contains(&uuid) {
                            vanish(hub, uuid, true);
                        }
                        hub.place_new_player(conn, ctx);
                    });
                }
                (0 | 1, Some((hub, conn, false))) => {
                    server.clients.get_mut(&uuid).unwrap().placed = true;
                    let i = server.hubs[hub].guests.connection_index(conn).unwrap();
                    server.hubs[hub].place_arrival(i, true);
                }
                (2, Some((hub, conn, _))) => {
                    leave(&mut server.hubs[hub], conn);
                    server.clients.remove(&uuid);
                }
                (3 | 4, Some((hub, ..))) => {
                    let on = !server.vanished.remove(&uuid);
                    if on {
                        server.vanished.insert(uuid);
                    }
                    vanish(&mut server.hubs[hub], uuid, on);
                    server.ask_grants(hub);
                }
                (5, Some((hub, ..))) => {
                    let grants = &mut server.clients.get_mut(&uuid).unwrap().grants;
                    let target = u128::from(random(5) + 1);
                    if !grants.remove(&target) {
                        grants.insert(target);
                    }
                    server.ask_grants(hub);
                }
                (6, Some((hub, conn, true))) if hub != at => {
                    let moved = server.hubs[hub].hand_guests(&[conn]);
                    server.hubs[at].guests.extend(moved);
                    server.clients.get_mut(&uuid).unwrap().hub = at;
                }
                (7 | 8, _) => server.tick(at),
                (9, _) => {
                    holding = match holding {
                        Some(_) => None,
                        None => Some(Holding::start()),
                    }
                }
                // A mod rules on its packets, and takes its time.
                (10, Some(_)) => {
                    let client = server.clients.get_mut(&uuid).unwrap();
                    if !client.sender.staging() {
                        client.sender.set_staging(true);
                    } else if client.staged.is_none() {
                        client.staged = Some(client.sender.take_staged());
                    } else {
                        server.release(uuid);
                    }
                }
                (11, _) => {
                    let guests = server.hubs[at].guests.iter();
                    flush_all(guests.map(|g| &g.sender));
                }
                _ => {}
            }
            server.check_names(seed);
        }
        drop(holding);
        let uuids: Vec<u128> = server.clients.keys().copied().collect();
        uuids.iter().for_each(|&uuid| server.release(uuid));
        for _ in 0..3 {
            (0..3).for_each(|at| server.tick(at));
            server.check_names(seed);
        }
        for &uuid in &uuids {
            let mut list = BTreeSet::new();
            let got = &server.clients[&uuid].got;
            got.iter().for_each(|packet| follow(packet, &mut list));
            let seen = uuids.iter().copied().filter(|&o| server.sees(uuid, o));
            assert_eq!(list, seen.collect(), "seed {seed}, client {uuid}");
        }
    }
}
