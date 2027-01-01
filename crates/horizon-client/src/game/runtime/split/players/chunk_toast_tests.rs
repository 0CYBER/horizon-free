//! The integrated server's chunk and disk toasts are P1's: a splitscreen player drawing first
//! leaves them for P1. Prepared resources only.
use super::shared_parts_tests::connected;
use crate::game::{Game, native_entity_refs::tests::run_fresh_cases};
use horizon_client::hud::HudBatch;

fn draw_toasts(game: &mut Game<'_>) {
    let mut batch = HudBatch::new([854, 480], game.settings.gui_scale_inputs());
    game.draw_pack_toasts(&mut batch, false);
}

#[test]
#[ignore = "daily"]
fn a_guest_drawing_first_leaves_p1_the_chunk_toast() {
    if run_fresh_cases(
        "game::split::players::chunk_toast_tests::a_guest_drawing_first_leaves_p1_the_chunk_toast",
        "HORIZON_SPLIT_TOAST_CASE",
        &["1"],
    ) {
        return;
    }
    let mut p1 = connected("P1", false);
    let mut guest = connected("P2", true);
    // The frame's turns: P1 draws, the server thread reports, the guest draws.
    draw_toasts(&mut p1);
    horizon_client::chunk_io::report_save_failure(std::path::Path::new("."), 3, 4, &"disk full");
    draw_toasts(&mut guest);
    draw_toasts(&mut p1);
    assert!(
        guest.server_packs.chunk_io.iter().all(Option::is_none),
        "the guest took P1's toast"
    );
    assert!(p1.server_packs.chunk_io[2].is_some(), "P1's save failure");
}
