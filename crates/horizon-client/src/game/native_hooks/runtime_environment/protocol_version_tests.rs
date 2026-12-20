//! The protocol number and its name as a mod reads them: literal values for 26.4.1 (protocol 779).
use super::protocol_name_of;

#[test]
fn the_game_protocol_is_779_for_26_4_1() {
    assert_eq!(horizon_core::version::PROTOCOL_VERSION, 779);
}

#[test]
fn only_the_games_own_protocol_has_a_name() {
    assert_eq!(protocol_name_of(779), Some("26.4.1"));
    assert_eq!(protocol_name_of(778), None);
    assert_eq!(protocol_name_of(0), None);
    assert_eq!(protocol_name_of(-1), None);
}
