//! A splitscreen player's distant simplification is its own, and its renderer knows: when
//! merged faces can no longer be read, the player's sections are meshed again though P1
//! merges none (#32532). Prepared resources and a display only.
use super::shared_parts_tests::connected;
use crate::game::Game;
use crate::game::native_entity_refs::tests::{run_fresh_cases, with_client_game};
use crate::game::shader_pack_looks_tests::{frame, scene, upload};
use horizon_client::mesher::packed;

/// Draws a resident section of `game`, then has the last frame's merged faces unreadable,
/// as a material, a ray scene or a pack leaves them until the renderer follows: whether the
/// section is still there after the next frame.
fn kept_through_a_decode_change(game: &mut Game<'_>, key: (i32, i32, i32)) -> bool {
    frame(game);
    upload(game, key);
    assert!(game.renderer.as_ref().unwrap().has_section(key), "resident");
    let mut other_view = packed::GreedyVeto::default();
    other_view.set(true);
    frame(game);
    let kept = game.renderer.as_ref().unwrap().has_section(key);
    drop(other_view);
    frame(game);
    assert!(packed::greedy_decodable(), "no view vetoes");
    kept
}

#[test]
#[ignore = "daily"]
fn a_guests_renderer_rebuilds_for_its_own_distant_merging() {
    if run_fresh_cases(
        "game::split::players::distant_merge_tests::a_guests_renderer_rebuilds_for_its_own_distant_merging",
        "HORIZON_SPLIT_DISTANT_CASE",
        &["1"],
    ) {
        return;
    }
    // The guest's game, with the client's own resources for its renderer.
    with_client_game(|guest| {
        // P1 has distant simplification off.
        let mut p1 = connected("P1", false);
        p1.apply_settings();
        guest.options.split_guest = true;
        let (_event_loop, key) = scene(guest);

        guest.settings.horizon.simple_distant_chunks = 8;
        guest.apply_settings();
        assert!(
            !kept_through_a_decode_change(guest, key),
            "the guest merges distant faces: its sections are meshed again"
        );

        // With nothing merged, the change drops nothing.
        guest.settings.horizon.simple_distant_chunks = 0;
        guest.apply_settings();
        assert!(kept_through_a_decode_change(guest, key));
    });
}
