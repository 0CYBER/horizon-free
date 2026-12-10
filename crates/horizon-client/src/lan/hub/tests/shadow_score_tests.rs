//! Blatant's shadow score in the hub: a would-be kick is a line in the anticheat log, and the
//! player plays on.
use super::*;
use crate::lan::prediction::Over;
use horizon_anticheat::Config;

#[test]
fn a_would_be_kick_is_logged_and_the_player_stays() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("anticheat.log");
    let (mut hub, _rx) = hub_with_a_guest();
    let mut config = Config {
        log: log.to_str().unwrap().to_owned(),
        strikes: String::new(),
        ..Config::default()
    };
    config.blatant.kick = 1000.0;
    hub.set_anticheat(config);
    let conn = hub.guests[0].conn;
    let at = hub.guests[0].position;
    // Six ticks of a ten-block blink: weighing 5 each, 30 is past the shadow's 28.
    let over = Over {
        gross: 6,
        gross_weight: 30.0,
        gross_from: Some(at),
        ..Over::default()
    };
    hub.anticheat_prediction(conn, &over, at, None, "minecraft:overworld", "none");
    assert!(hub.guests[0].left_reason.is_empty(), "the player stays");
    hub.anticheat = None;
    let text = std::fs::read_to_string(&log).unwrap();
    let name = &hub.guests[0].name;
    assert!(
        text.contains(&format!(
            "{name} would be kicked by blatant's shadow score (level 30.0 of 28)"
        )),
        "{text}"
    );
}
