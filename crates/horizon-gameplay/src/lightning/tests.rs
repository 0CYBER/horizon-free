use super::*;

#[test]
fn viewer_box_reaches_15_around_and_down_and_21_up() {
    let bolt = [0.0, 64.0, 0.0];
    assert!(in_viewer_box(bolt, [15.0, 49.0, -15.0]));
    assert!(in_viewer_box(bolt, [0.0, 85.0, 0.0]));
    assert!(!in_viewer_box(bolt, [0.0, 85.5, 0.0]));
    assert!(!in_viewer_box(bolt, [0.0, 48.5, 0.0]));
    assert!(!in_viewer_box(bolt, [15.5, 64.0, 0.0]));
}

/// `findLightningTargetAround` picks among the living entities whose box
/// meets its search box, players included.
#[test]
fn lightning_can_strike_the_players_a_server_serves() {
    let served = |x: f64, y: f64, alive: bool| StrikePlayer {
        position: Vec3::new(x, y, 0.5),
        bounds: Aabb::new(Vec3::new(x - 0.3, y, 0.2), Vec3::new(x + 0.3, y + 1.8, 0.8)),
        alive,
    };
    let open = |p: [i32; 3]| p != [1, 64, 0];
    let search = lightning_search_box([0, 64, 0], 319);
    assert_eq!(
        players_to_strike([served(2.5, 64.0, true)], search, open),
        vec![[2, 64, 0]]
    );
    assert_eq!(
        players_to_strike([served(4.2, 64.0, true)], search, open),
        vec![[4, 64, 0]]
    );
    let players = [
        served(2.5, 64.0, false),
        served(1.5, 64.0, true),
        served(4.5, 64.0, true),
        served(0.5, 58.0, true),
        served(-2.5, 61.0, true),
        served(0.5, 60.0, true),
    ];
    assert_eq!(
        players_to_strike(players, search, open),
        vec![[-3, 61, 0], [0, 60, 0]]
    );
}

/// `ServerLevel.tickThunder` picks its strike column from `Level.randValue`
/// (`Ticks::block_random_pos`), using bits `2..=5` for X and `10..=13` for Z.
#[test]
fn thunder_strike_column_uses_block_random_pos_lcg_bits() {
    let mut ticks = Ticks::new(12345);
    let mut expected_lcg = 12345i32;
    for (cx, cz) in [(0, 0), (-3, 5), (12, -8)] {
        expected_lcg = expected_lcg.wrapping_mul(3).wrapping_add(1_013_904_223);
        let r = expected_lcg >> 2;
        let expected = (cx * 16 + (r & 15), cz * 16 + ((r >> 8) & 15));
        assert_eq!(thunder_strike_column(&mut ticks, cx, cz), expected);
    }
}
