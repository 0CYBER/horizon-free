//! `player_resend_command_tree` against real LAN guests: one player's command tree goes to that
//! player's client alone, and each refusal is its own name with nothing sent.

use super::native_entity_refs::tests::with_client_game;
use super::native_guest_turn_tests::with_guests;
use horizon_client::lan::{Out, PlayerSender};
use horizon_protocol::{buf::Reader, ids};
use mod_api::{EntityRef, PlayerRef, PlayerWorldRefusal as Refusal, WorldEpoch};
use std::sync::mpsc;

/// The handle of a player of an earlier open of the world.
fn stale(player: PlayerRef) -> PlayerRef {
    let entity = player.entity();
    mod_api::__private::game::player_ref(
        EntityRef::new(WorldEpoch::new(entity.epoch().get() + 1), entity.id()),
        player.uuid(),
    )
}

/// A fake player: no connection, not in the server's list.
fn fake(game: &mut super::Game<'_>) -> PlayerRef {
    game.next_entity = 100;
    let level = game.level(game.dim.id()).unwrap();
    game.fake_player(level, 1234, "machine").unwrap()
}

/// Gives the guest on `conn` a channel of its own and returns what its client is sent.
fn listen(game: &mut super::Game<'_>, conn: u32) -> mpsc::Receiver<Out> {
    let (tx, rx) = mpsc::channel();
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update_connection(conn, |g| {
            g.sender = PlayerSender::new(tx, Default::default());
        });
    rx
}

/// How many command trees (`ClientboundCommandsPacket`) the packets in `rx` hold.
fn trees(rx: &mpsc::Receiver<Out>) -> usize {
    let mut count = 0;
    for out in rx.try_iter() {
        let bodies = match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(_) => panic!("unexpected disconnect"),
        };
        for body in bodies {
            let mut r = Reader::new(&body);
            if r.varint().unwrap() == ids::play::clientbound::COMMANDS {
                count += 1;
            }
        }
    }
    count
}

/// The named player gets one tree again; the other online player gets none.
#[test]
#[ignore = "daily"]
fn resend_reaches_only_the_named_player() {
    with_guests(|game| {
        let b = game.player(13).unwrap();
        let rx_a = listen(game, 12);
        let rx_b = listen(game, 13);
        assert_eq!(game.player_resend_command_tree(b), Ok(()));
        assert_eq!(trees(&rx_b), 1, "the named player's tree is sent once");
        assert_eq!(trees(&rx_a), 0, "the other player is sent nothing");
    });
}

/// An unknown or stale player is `Stale`, a fake one `NoConnection`; none of them is sent a tree.
#[test]
#[ignore = "daily"]
fn each_resend_refusal_has_its_own_name_and_sends_nothing() {
    with_guests(|game| {
        let b = game.player(13).unwrap();
        let rx = listen(game, 13);
        let unknown = mod_api::__private::game::player_ref(b.entity(), 77);
        assert_eq!(
            game.player_resend_command_tree(unknown),
            Err(Refusal::Stale)
        );
        assert_eq!(
            game.player_resend_command_tree(stale(b)),
            Err(Refusal::Stale)
        );
        let machine = fake(game);
        assert_eq!(
            game.player_resend_command_tree(machine),
            Err(Refusal::NoConnection)
        );
        assert_eq!(trees(&rx), 0, "a refused resend sends nothing");
    });
}

/// On a client the resend answers `Client`.
#[test]
#[ignore = "daily"]
fn a_client_cannot_resend_a_command_tree() {
    with_client_game(|game| {
        let ghost = mod_api::__private::game::player_ref(EntityRef::new(WorldEpoch::new(0), 1), 1);
        assert_eq!(game.player_resend_command_tree(ghost), Err(Refusal::Client));
    });
}

/// A mod that resends the tree of every player whose tree the server decides.
struct ResendsEveryTree;

#[mod_api::__subscriptions]
impl mod_api::Hooks for ResendsEveryTree {
    fn player_commands_sent(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PlayerCommandsSentEvent<'_>,
    ) {
        if let Some(player) = host.player(event.player) {
            let _ = host.player_resend_command_tree(player);
        }
    }
}

/// A resend asked from inside `player_commands_sent` (the server is deciding the trees) waits for
/// that pass to end, then drops the player's kept answers and sends their tree once. The resend
/// the listener asks for again meanwhile is dropped, so a listener that always resends cannot
/// loop.
#[test]
#[ignore = "daily"]
fn a_resend_from_inside_player_commands_sent_comes_after_the_pass() {
    let mods = vec![mod_api::ModEntry::new(
        "resender",
        Box::new(ResendsEveryTree),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        with_guests(|game| {
            let rx = listen(game, 13);
            game.node_answers.insert(13, "test.kept", false);
            game.native_filter_commands(Some(13));
            assert_eq!(
                game.node_answers.get(13, "test.kept"),
                None,
                "the player's kept answers are asked again"
            );
            assert_eq!(trees(&rx), 1);
            assert!(!game.native_commands.filtering);
        })
    });
}

/// With regions on, `player_resend_command_tree` called from another region or the global server
/// forwards to the player's owning region (clearing kept answers and resending the command tree),
/// and returns `Stale` for offline or mismatched handles.
#[test]
#[ignore = "daily"]
fn resend_forwards_to_the_players_owning_region() {
    super::region_teleport_tests::on_server_stack(|| {
        super::regions::tests::region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            a.lan.as_ref().unwrap().hub.publish_roster();
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            let mut global = super::regions::tests::spare_game(a);
            global.copy_world_settings_from(a);
            global.lan = Some(a.lan.as_ref().unwrap().region_shell());
            global.regions.worker = false;

            let rx_a = listen(a, 12);
            let rx_b = listen(&mut b, 13);

            // Region A asks to resend the command tree for a player held by Region B.
            a.node_answers.insert(13, "test.kept", false);
            b.node_answers.insert(13, "test.kept", false);
            let p13 = a.player(13).expect("far player held by region B");
            assert!(a.lan.as_ref().unwrap().hub.guest(13).is_none());
            assert_eq!(a.player_resend_command_tree(p13), Ok(()));
            assert_eq!(
                a.node_answers.get(13, "test.kept"),
                None,
                "calling region drops its cached answers for the player"
            );
            a.run_region_tasks();
            assert_eq!(
                trees(&rx_b),
                0,
                "region A must not consume a task for region B's player"
            );
            b.run_region_tasks();
            assert_eq!(
                b.node_answers.get(13, "test.kept"),
                None,
                "owning region drops its cached answers before resending"
            );
            assert_eq!(trees(&rx_b), 1, "owning region sent the command tree once");
            assert_eq!(trees(&rx_a), 0, "the other region's player got nothing");

            // Global server game asks to resend the command tree for a player held by Region A.
            a.node_answers.insert(12, "test.kept", false);
            let p12 = global.player(12).expect("far player held by region A");
            assert!(global.lan.as_ref().unwrap().hub.guest(12).is_none());
            assert_eq!(global.player_resend_command_tree(p12), Ok(()));
            b.run_region_tasks();
            assert_eq!(trees(&rx_a), 0);
            a.run_region_tasks();
            assert_eq!(a.node_answers.get(12, "test.kept"), None);
            assert_eq!(trees(&rx_a), 1, "region A sent the command tree once");
            assert_eq!(trees(&rx_b), 0);

            // Offline, stale and mismatched handles return Stale without queueing tasks.
            let offline = mod_api::__private::game::player_ref(p13.entity(), 999);
            let wrong_entity = mod_api::__private::game::player_ref(p12.entity(), 13);
            for invalid in [offline, wrong_entity, stale(p13)] {
                assert_eq!(a.player_resend_command_tree(invalid), Err(Refusal::Stale));
                assert_eq!(
                    global.player_resend_command_tree(invalid),
                    Err(Refusal::Stale)
                );
            }
            assert_eq!(a.regions.tasks.entity_len(999), 0);
            assert_eq!(a.regions.tasks.entity_len(13), 0);
        });
    });
}
