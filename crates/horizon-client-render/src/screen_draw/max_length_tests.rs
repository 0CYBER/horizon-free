use super::*;

fn atlas() -> HudAtlas {
    HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        "/nonexistent/horizon-test-assets".into(),
    ))
    .unwrap()
}

/// `EditBox.maxLength` counts Java `String.length()` (UTF-16 code units),
/// and the chat box is this field: ChatScreen's 256 takes 128 emoji, not
/// 256, and a half-fitted emoji is dropped rather than split.
#[test]
fn the_chat_box_maximum_counts_utf16_units() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let mut field = TextField::new(0, 0, 200, 20);
    field.max_length = 3;
    field.insert_text(&m, "ab😀");
    assert_eq!(
        field.value, "ab",
        "three units: a, b and one of the emoji's"
    );
    field.set_value(&m, "");
    field.max_length = 4;
    field.insert_text(&m, "ab😀");
    assert_eq!(field.value, "ab😀", "four units, both of the emoji's");
}

#[test]
fn a_hovered_chat_field_requests_its_cursor() {
    use crate::widgets::{Cursor, take_cursor};
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let mut field = TextField::new(0, 0, 200, 20);
    field.set_value(&m, "abc");
    let draw = |field: &TextField, hovered: bool| {
        let _ = take_cursor();
        field.draw_hovered(&mut Vec::new(), &m, 0, None, hovered);
        take_cursor()
    };
    assert_eq!(draw(&field, true), Cursor::Ibeam);
    assert_eq!(draw(&field, false), Cursor::Arrow);
    // A read-only field asks for the forbidden sign instead.
    field.editable = false;
    assert_eq!(draw(&field, true), Cursor::NotAllowed);
    // The plain draw asks for nothing.
    let _ = take_cursor();
    field.draw(&mut Vec::new(), &m, 0, None);
    assert_eq!(take_cursor(), Cursor::Arrow);
}

#[test]
fn formatted_text_field_narrates_formatted_value() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let mut field = TextField::new(0, 0, 200, 20);
    field.message = "Password".into();
    field.focused = true;
    field.set_value(&m, "secret");
    let mask = |text: &str, _offset: usize| Text::literal("*".repeat(text.chars().count()));

    crate::widgets::set_narrating(true);
    crate::widgets::begin_screen(|| crate::widgets::ScreenInfo::new("login", "Login"));
    field.draw_hovered(&mut Vec::new(), &m, 0, Some(&mask), false);
    crate::widgets::end_frame(1);
    let narration = crate::widgets::take_last_narration();
    crate::widgets::set_narrating(false);

    assert_eq!(narration.items.len(), 1);
    assert!(matches!(
        &narration.items[0].what,
        crate::widgets::What::EditBox { message, value, .. }
            if message == "Password" && value == "******"
    ));
}
