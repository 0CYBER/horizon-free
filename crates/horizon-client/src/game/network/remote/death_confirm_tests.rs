//! `DeathScreen.TitleConfirmScreen` replaces the death screen and draws only
//! its background, so the server's cause line goes with it.
use super::super::Screen;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_client::{hud::HudBatch, text::Text};

fn glyphs(batch: &HudBatch) -> usize {
    batch.vertices.iter().filter(|v| v.text != 0).count()
}

/// `DeathScreen` draws the cause line it was given; clicking Title Screen
/// swaps in a `TitleConfirmScreen`, whose only override is the death
/// background (`extractBackground`), so no cause line is drawn there.
#[test]
#[ignore = "daily"]
fn the_title_confirm_screen_draws_no_death_cause() {
    with_client_game(|game| {
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "death-confirm-test").unwrap();
        game.remote.as_mut().unwrap().death_message = Some(Text::literal("Player was killed"));
        game.screen = Screen::Dead;

        let mut batch = HudBatch::scratch([427, 240]);
        game.remote_hud(&mut batch);
        assert!(glyphs(&batch) > 0, "DeathScreen draws the cause line");

        game.ui.death_confirm = Some(std::time::Instant::now());
        let mut batch = HudBatch::scratch([427, 240]);
        game.remote_hud(&mut batch);
        assert_eq!(glyphs(&batch), 0, "TitleConfirmScreen draws no cause line");
    });
}
