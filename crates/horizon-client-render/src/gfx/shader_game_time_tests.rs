use super::shader_game_time;

/// Java's `%` keeps the sign: a positive game time wraps to a day, a negative one stays
/// negative, partial tick included.
#[test]
fn game_time_keeps_its_sign_as_javas_remainder_does() {
    assert_eq!(shader_game_time(30_000, 0.5), 6_000.5 / 24_000.0);
    assert_eq!(shader_game_time(0, 0.0), 0.0);
    assert_eq!(shader_game_time(-750, 0.0), -750.0 / 24_000.0);
    assert_eq!(shader_game_time(-24_001, 0.0), -1.0 / 24_000.0);
    assert_eq!(shader_game_time(-24_001, 0.5), -0.5 / 24_000.0);
}

/// A GUI pack that reads its screen state from a negative GameTime (GameUI's Hexo shaders:
/// `floor(-GameTime * 24000 / 375)`) reads what the server set: game time -6100 is state 16,
/// whose flag 8 hides the container's background.
#[test]
fn a_gui_pack_reads_the_state_a_negative_game_time_carries() {
    let game_time = shader_game_time(-6_100, 0.0);
    assert!(game_time < 0.0);
    let state = (-game_time * 24_000.0 / 375.0).floor() as i32;
    assert_eq!(state, 16);
    assert_ne!((state >> 1) & 8, 0);
}
