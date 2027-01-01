//! The mesher is the process's, so it follows P1's video settings: a splitscreen player's
//! leave P1's sections meshed as before. Prepared resources only.
use super::shared_parts_tests::connected;
use crate::game::native_entity_refs::tests::run_fresh_cases;
use horizon_client_render::mesher::greedy_meshing;

#[test]
#[ignore = "daily"]
fn a_guests_video_settings_leave_p1s_meshing() {
    if run_fresh_cases(
        "game::split::players::mesher_tests::a_guests_video_settings_leave_p1s_meshing",
        "HORIZON_SPLIT_MESHER_CASE",
        &["1"],
    ) {
        return;
    }
    let mut p1 = connected("P1", false);
    p1.apply_settings();
    assert!(!greedy_meshing(), "P1 alone, smooth lighting on");

    // As a guest turns Greedy Meshing on, with what it needs.
    let mut guest = connected("P2", true);
    guest.settings.horizon.greedy_meshing = true;
    guest.settings.smooth_lighting = false;
    guest.settings.biome_blend = 0;
    guest.apply_settings();
    assert!(!greedy_meshing(), "P1's sections after the guest's change");

    // P1's own still does.
    p1.settings.horizon.greedy_meshing = true;
    p1.settings.smooth_lighting = false;
    p1.settings.biome_blend = 0;
    p1.apply_settings();
    assert!(greedy_meshing());
    guest.settings.smooth_lighting = true;
    guest.apply_settings();
    assert!(greedy_meshing(), "and a guest leaves it on");
}
