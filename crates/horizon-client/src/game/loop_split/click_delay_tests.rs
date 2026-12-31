//! Click delay resolution unit tests.

use super::resolve_click_delays;

fn base_input() -> mod_api::ClickInput {
    mod_api::ClickInput {
        miss_time: 0,
        right_click_delay: 4,
        use_delay: 4,
        attack_clicks: 0,
        use_clicks: 0,
        attack_down: false,
        use_down: false,
    }
}

#[test]
fn resolve_click_delays_syncs_right_click_delay_and_use_delay() {
    let vanilla = base_input();

    // Mod changes only `right_click_delay` -> syncs into `use_delay` (clamping negatives).
    let only_rcd = mod_api::ClickInput {
        miss_time: 7,
        right_click_delay: 1,
        ..vanilla
    };
    assert_eq!(resolve_click_delays(vanilla, only_rcd), (7, 1, 1));

    let negative_rcd = mod_api::ClickInput {
        right_click_delay: -3,
        ..vanilla
    };
    assert_eq!(resolve_click_delays(vanilla, negative_rcd), (0, 0, 0));

    // Mod changes only `use_delay` -> syncs into `right_click_delay` (saturating to i32::MAX).
    let only_ud = mod_api::ClickInput {
        use_delay: 2,
        ..vanilla
    };
    assert_eq!(resolve_click_delays(vanilla, only_ud), (0, 2, 2));

    let huge_ud = mod_api::ClickInput {
        use_delay: u32::MAX,
        ..vanilla
    };
    assert_eq!(
        resolve_click_delays(vanilla, huge_ud),
        (0, u32::MAX, i32::MAX)
    );

    // When both change, `use_delay` takes precedence.
    let both = mod_api::ClickInput {
        right_click_delay: 9,
        use_delay: 0,
        ..vanilla
    };
    assert_eq!(resolve_click_delays(vanilla, both), (0, 0, 0));
}
