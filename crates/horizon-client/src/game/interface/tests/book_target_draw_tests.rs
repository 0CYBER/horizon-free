//! The targets `draw_book` registers for keyboard and controller focus,
//! read back from the drawn frame: which widgets each book screen offers,
//! and the conditions on them (a blank title cannot sign, page buttons
//! only turn the way there is a page, a lectern's Take Book needs build
//! permission). The hand-built arrays in `key_focus`'s book target tests
//! cannot catch a registration dropped or gated wrongly here.
use super::{BookScreen, Game};
use crate::game::game_tests::tests::server_game;
use horizon_client::command::args::GameMode;
use horizon_client::hud::HudBatch;
use horizon_client::text::Text;
use horizon_client::widgets::{self, Kind};

/// One drawn frame's registered targets as (rect, is the text field),
/// sorted, with the GUI width the rects were placed in. `frame` must
/// differ per draw: `end_frame` only publishes a new frame count.
fn drawn(game: &mut Game<'_>, frame: u64) -> (f32, Vec<([i32; 4], bool)>) {
    let mut batch = HudBatch::new([854, 480], game.settings.gui_scale_inputs());
    let w = batch.width;
    game.draw_book(&mut batch, None);
    widgets::end_frame(frame);
    let mut targets: Vec<([i32; 4], bool)> = widgets::last_targets()
        .iter()
        .map(|t| (t.rect.map(|v| v.round() as i32), t.kind == Kind::Field))
        .collect();
    targets.sort();
    (w, targets)
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> ([i32; 4], bool) {
    ([x, y, w, h].map(|v| v.round() as i32), false)
}

/// The page field every editing screen registers (`BOOK_TEXT` on the book).
fn field(w: f32) -> ([i32; 4], bool) {
    let left = ((w - 192.0) / 2.0).floor();
    let [x, y, bw, bh] = super::BOOK_TEXT;
    ([left + x, 2.0 + y, bw, bh].map(|v| v.round() as i32), true)
}

fn page_back(w: f32) -> ([i32; 4], bool) {
    rect(((w - 192.0) / 2.0).floor() + 43.0, 159.0, 23.0, 13.0)
}

fn page_forward(w: f32) -> ([i32; 4], bool) {
    rect(((w - 192.0) / 2.0).floor() + 116.0, 159.0, 23.0, 13.0)
}

/// The left and right half-width buttons under the book.
fn left_button(w: f32) -> ([i32; 4], bool) {
    rect(w / 2.0 - 100.0, 196.0, 98.0, 20.0)
}

fn right_button(w: f32) -> ([i32; 4], bool) {
    rect(w / 2.0 + 2.0, 196.0, 98.0, 20.0)
}

fn wide_done(w: f32) -> ([i32; 4], bool) {
    rect((w - 200.0) / 2.0, 196.0, 200.0, 20.0)
}

fn sorted(mut targets: Vec<([i32; 4], bool)>) -> Vec<([i32; 4], bool)> {
    targets.sort();
    targets
}

fn edit(signing: bool, title: &str, page: usize) -> BookScreen {
    BookScreen::Edit {
        slot: 0,
        pages: vec!["one".to_owned(), "two".to_owned()],
        page,
        signing,
        title: title.to_owned(),
        title_edit: super::book_title_box(),
        page_edit: super::book_page_box(),
    }
}

fn view(page: usize, lectern: Option<(i32, i32, i32)>) -> BookScreen {
    BookScreen::View {
        pages: vec![Text::literal("one"), Text::literal("two")],
        page,
        lectern,
    }
}

/// `BookSignScreen`: Sign is there only while the title is not blank;
/// Cancel and the title field always are.
#[test]
#[ignore = "daily"]
fn signing_targets_gate_sign_on_a_non_blank_title() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.book = Some(edit(true, "  ", 0));
    let (w, targets) = drawn(&mut game, 1);
    assert_eq!(targets, sorted(vec![field(w), right_button(w)]));
    game.book = Some(edit(true, "Title", 0));
    let (w, targets) = drawn(&mut game, 2);
    assert_eq!(
        targets,
        sorted(vec![field(w), left_button(w), right_button(w)])
    );
}

/// `BookEditScreen`: the page field, Sign and Done, the forward page
/// button always, the back one only past the first page.
#[test]
#[ignore = "daily"]
fn edit_targets_gate_page_back_on_the_page() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.book = Some(edit(false, "", 0));
    let (w, targets) = drawn(&mut game, 1);
    assert_eq!(
        targets,
        sorted(vec![
            field(w),
            page_forward(w),
            left_button(w),
            right_button(w)
        ])
    );
    game.book = Some(edit(false, "", 1));
    let (w, targets) = drawn(&mut game, 2);
    assert_eq!(
        targets,
        sorted(vec![
            field(w),
            page_back(w),
            page_forward(w),
            left_button(w),
            right_button(w)
        ])
    );
}

/// `BookViewScreen`: no field, a wide Done, and page buttons only the
/// way there is a page to turn to.
#[test]
#[ignore = "daily"]
fn view_targets_gate_page_buttons_on_the_page() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.book = Some(view(0, None));
    let (w, targets) = drawn(&mut game, 1);
    assert_eq!(targets, sorted(vec![page_forward(w), wide_done(w)]));
    game.book = Some(view(1, None));
    let (w, targets) = drawn(&mut game, 2);
    assert_eq!(targets, sorted(vec![page_back(w), wide_done(w)]));
}

/// `LecternScreen`: Done and Take Book as half buttons only with build
/// permission; without it, the view's wide Done.
#[test]
#[ignore = "daily"]
fn lectern_targets_gate_take_book_on_build_permission() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.set_mode(GameMode::Survival);
    game.book = Some(view(0, Some((0, 0, 0))));
    let (w, targets) = drawn(&mut game, 1);
    assert_eq!(
        targets,
        sorted(vec![page_forward(w), left_button(w), right_button(w)])
    );
    game.set_mode(GameMode::Adventure);
    let (w, targets) = drawn(&mut game, 2);
    assert_eq!(targets, sorted(vec![page_forward(w), wide_done(w)]));
}
