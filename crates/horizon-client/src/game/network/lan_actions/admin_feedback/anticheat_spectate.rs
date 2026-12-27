//! `/anticheat spectate` takes a moderator to a case only once they are in spectator mode.
use super::*;
use horizon_anticheat::{Check, CheckEvidence, Config, FlagReport, RuledOutFactors, Severity};

#[test]
#[ignore = "daily"]
fn a_moderator_kept_in_survival_is_not_teleported_to_the_case() {
    let mut resources = None;
    let mut game = crate::game::native_machines::tests::server_game(&mut resources);
    host(&mut game, false, 3, &[]);
    let mut host = game.lan.take().unwrap();
    host.hub.set_anticheat(Config {
        enabled: true,
        log: String::new(),
        ..Config::default()
    });
    let case = {
        let anticheat = host.hub.anticheat.as_ref().unwrap();
        let mut cases = anticheat.cases.lock().unwrap();
        let (id, _) = cases.record_flag(FlagReport {
            player_id: 42,
            player_name: "Steve",
            check: Check::Reach,
            now_ms: 1_000.0,
            vl: 3.0,
            confidence: 0.65,
            severity: Severity::High,
            alert: true,
            ping_ms: 40,
            jitter_ms: 5,
            server_tick_ms: 10.0,
            why: "test",
            ruled_out: RuledOutFactors::default(),
            data_reliability: "ok",
            flag_pos: [3.5, 210.0, 3.5],
            dimension: "minecraft:overworld",
            evidence: CheckEvidence::Generic {
                observed: 1.0,
                expected: 0.0,
            },
            samples: Vec::new(),
        });
        id
    };
    let start = [8.5, 200.0, 8.5];
    let (moderator, _rx) = guest(ISSUER, "Moderator", 4, start);
    host.hub.guests.extend([moderator]);
    game.lan = Some(host);
    game.restore_native_commands();
    let spectate = |game: &mut Game<'_>| {
        game.run_guest_command_told(GuestCommand {
            conn: ISSUER,
            command: format!("anticheat spectate {case}"),
            permission: 4,
            integrated: false,
            quiet: false,
        })
        .expect("the guest is connected");
        let guest = game.lan.as_ref().unwrap().hub.guest(ISSUER).unwrap();
        (guest.game_mode, guest.position)
    };

    // `/gamemode` changes nothing, as when a mod keeps the player's mode.
    let whole = game.ui.dispatcher.0.clone();
    let tree = Arc::make_mut(&mut game.ui.dispatcher.0);
    let gamemode = tree.find("gamemode").unwrap();
    tree.nodes[0].children.retain(|&child| child != gamemode);
    assert_eq!(spectate(&mut game), (0, start));

    game.ui.dispatcher.0 = whole;
    assert_eq!(spectate(&mut game), (3, [3.5, 210.0, 3.5]));
}
