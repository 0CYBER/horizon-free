//! `SpreadPlayersCommand.getNumberOfTeams` and `setPlayerPositions` key every
//! `Player` by `getTeam()`: a server's other players count by their team as
//! the player running the command does (#20669).
use super::*;
use crate::game::native_machines::tests::server_game;

#[test]
#[ignore = "daily"]
fn respect_teams_spreads_a_guest_with_its_team() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let _rx = crate::game::lan::world_spawn_sync_tests::host_for(&mut game);
    game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
        guest.name = "Guest".into();
        guest.dimension = "minecraft:overworld".into();
    });
    for command in [
        "forceload add 0 0",
        "fill 0 63 0 15 63 15 stone",
        "team add red",
        "team join red @a",
    ] {
        assert!(game.run_command(command), "{command}");
    }
    game.chat_capture = Some(Vec::new());
    assert!(game.run_command("spreadplayers 8 8 0 2 true @a"));
    let lines = game.chat_capture.take().unwrap();
    let line = lines
        .iter()
        .find(|l| l.translation_key() == Some("commands.spreadplayers.success.teams"))
        .unwrap_or_else(|| panic!("no spreadplayers reply in {lines:?}"));
    // The host and the guest are both on red: one team, one position.
    let teams = &line.component()["with"][0];
    let teams = teams.as_str().or_else(|| teams["text"].as_str());
    assert_eq!(teams, Some("1"), "{}", line.component());
    let host = game.target_position(Target::Player).unwrap();
    let guest = game.target_position(Target::Guest(1)).unwrap();
    assert_eq!([host[0], host[2]], [guest[0], guest[2]]);
}
