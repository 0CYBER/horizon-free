use super::*;
use crate::prelude::*;
use crate::{Host, SoundRef};
use std::cell::{Cell, RefCell};

/// A client host with a clock the test moves, a clipboard and a record of the sounds played.
#[derive(Default)]
struct Fake {
    now: Cell<u64>,
    clipboard: RefCell<String>,
    sounds: RefCell<Vec<String>>,
}
impl Host for Fake {}
crate::impl_host_areas!(Fake);
impl ClientHost for Fake {}
crate::impl_client_host_areas!(Fake, except(client_input, effects));
impl ClientInputClientHost for Fake {
    fn millis(&self) -> u64 {
        self.now.get()
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn clipboard_text(&self) -> Option<String> {
        Some(self.clipboard.borrow().clone())
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn set_clipboard_text(&self, text: &str) -> bool {
        *self.clipboard.borrow_mut() = text.to_owned();
        true
    }
}
impl EffectsClientHost for Fake {
    fn play_local_sound(&self, sound: &SoundPlay, _: u32) -> Option<SoundRef> {
        self.sounds.borrow_mut().push(sound.identifier.clone());
        None
    }
}

/// What the widgets asked the game to draw: each button as (label, active, highlighted, sprites),
/// each field's view; every character 6 pixels wide, from 4 pixels in.
#[derive(Default)]
struct Recorder {
    buttons: Vec<(Text, bool, bool, Option<ButtonSprites>)>,
    fields: Vec<TextFieldView>,
}
impl DrawContext for Recorder {
    fn widget_button(
        &mut self,
        rect: [f32; 4],
        label: &Text,
        active: bool,
        highlighted: bool,
    ) -> Result<(), crate::text::TextFormError> {
        self.widget_button_with_sprites(rect, label, active, highlighted, None)
    }
    fn widget_button_with_sprites(
        &mut self,
        _: [f32; 4],
        label: &Text,
        active: bool,
        highlighted: bool,
        sprites: Option<&ButtonSprites>,
    ) -> Result<(), crate::text::TextFormError> {
        label.validate_depth()?;
        self.buttons
            .push((label.clone(), active, highlighted, sprites.cloned()));
        Ok(())
    }
    fn widget_text_field(&mut self, field: &TextFieldView) -> TextFieldLayout {
        self.fields.push(field.clone());
        let left = field.rect[0] + 4.0;
        let shown = char_len(&field.value) - field.scroll;
        TextFieldLayout::new(
            field.scroll,
            (0..=shown).map(|i| left + 6.0 * i as f32).collect(),
        )
    }
}

#[path = "widgets/tests/controls.rs"]
mod retained;

/// Two fields and two buttons, as the example screen has them.
fn screen() -> (Widgets, [WidgetId; 4]) {
    let mut widgets = Widgets::new();
    let a = widgets.add_text_field(TextField::new([10.0, 10.0, 100.0, 20.0], 32));
    let b = widgets.add_text_field(TextField::new([10.0, 40.0, 100.0, 20.0], 32));
    let copy = widgets.add_button(Button::new(
        [10.0, 70.0, 100.0, 20.0],
        Text::literal("Copy"),
    ));
    let done = widgets.add_button(Button::new(
        [10.0, 100.0, 100.0, 20.0],
        Text::literal("Done"),
    ));
    (widgets, [a, b, copy, done])
}

/// A press focuses the field under it and puts the cursor at the character it is on; typing,
/// Backspace and native clipboard shortcuts edit it; a press over nothing clears the focus.
#[test]
fn a_field_takes_clicks_typing_and_the_clipboard() {
    let host = Fake::default();
    let (mut widgets, [a, ..]) = screen();
    let mut draw = Recorder::default();
    widgets.text_field_mut(a).unwrap().set_value("hello");
    widgets.draw(&mut draw, &host, [0.0, 0.0]).unwrap();
    // Character boundaries at 14, 20, 26...: x 27 is after the second character.
    assert_eq!(
        widgets.mouse_pressed(&host, [27.0, 15.0], 0, 0),
        Outcome::Handled
    );
    assert_eq!(widgets.focused(), Some(a));
    assert_eq!(widgets.text_field(a).unwrap().edit.cursor, 2);
    assert_eq!(widgets.char_typed(&host, 'X'), Outcome::Changed(a));
    assert_eq!(widgets.char_typed(&host, '\u{7}'), Outcome::Ignored);
    assert_eq!(widgets.text_field(a).unwrap().value(), "heXllo");
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.backspace", 0),
        Outcome::Changed(a)
    );
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.a", CONTROL),
        Outcome::Handled
    );
    assert_eq!(widgets.text_field(a).unwrap().edit.selected(), (0, 5));
    #[cfg(not(target_arch = "wasm32"))]
    {
        assert_eq!(
            widgets.key_pressed(&host, "key.keyboard.c", CONTROL),
            Outcome::Handled
        );
        assert_eq!(*host.clipboard.borrow(), "hello");
        assert_eq!(
            widgets.key_pressed(&host, "key.keyboard.x", CONTROL),
            Outcome::Changed(a)
        );
        assert_eq!(widgets.text_field(a).unwrap().value(), "");
        assert_eq!(
            widgets.key_pressed(&host, "key.keyboard.v", CONTROL),
            Outcome::Changed(a)
        );
        assert_eq!(widgets.text_field(a).unwrap().value(), "hello");
    }
    #[cfg(target_arch = "wasm32")]
    for key in ["key.keyboard.c", "key.keyboard.x", "key.keyboard.v"] {
        assert_eq!(widgets.key_pressed(&host, key, CONTROL), Outcome::Ignored);
        assert_eq!(widgets.text_field(a).unwrap().value(), "hello");
        assert!(host.clipboard.borrow().is_empty());
    }
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.enter", 0),
        Outcome::Submitted(a)
    );
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.escape", 0),
        Outcome::Ignored
    );
    assert_eq!(
        widgets.mouse_pressed(&host, [300.0, 300.0], 0, 0),
        Outcome::Ignored
    );
    assert_eq!(widgets.focused(), None);
    assert_eq!(widgets.char_typed(&host, 'y'), Outcome::Ignored);
}

/// A second press within 250 ms selects the word; Shift extends the selection; a drag from a
/// press on the field follows the pointer until the release.
#[test]
fn double_clicks_select_words_and_drags_select_text() {
    let host = Fake::default();
    let (mut widgets, [a, ..]) = screen();
    let mut draw = Recorder::default();
    widgets.text_field_mut(a).unwrap().set_value("ab cd");
    widgets.draw(&mut draw, &host, [0.0, 0.0]).unwrap();
    host.now.set(1000);
    widgets.mouse_pressed(&host, [39.0, 15.0], 0, 0);
    widgets.mouse_released(0);
    host.now.set(1100);
    widgets.mouse_pressed(&host, [39.0, 15.0], 0, 0);
    let edit = &widgets.text_field(a).unwrap().edit;
    assert_eq!((edit.highlight, edit.cursor), (3, 5));
    widgets.mouse_released(0);
    host.now.set(2000);
    widgets.mouse_pressed(&host, [14.0, 15.0], 0, 0);
    assert_eq!(
        widgets.mouse_dragged(&host, [27.0, 15.0], 0),
        Outcome::Handled
    );
    let edit = &widgets.text_field(a).unwrap().edit;
    assert_eq!((edit.highlight, edit.cursor), (0, 2));
    assert_eq!(widgets.mouse_released(0), Outcome::Handled);
    assert_eq!(
        widgets.mouse_dragged(&host, [33.0, 15.0], 0),
        Outcome::Ignored
    );
    host.now.set(3000);
    widgets.mouse_pressed(&host, [39.0, 15.0], 0, SHIFT);
    let edit = &widgets.text_field(a).unwrap().edit;
    assert_eq!((edit.highlight, edit.cursor), (0, 4));
    // The right button clicks no widget.
    assert_eq!(
        widgets.mouse_pressed(&host, [14.0, 15.0], 1, 0),
        Outcome::Ignored
    );
    assert_eq!(widgets.focused(), Some(a));
}

/// Tab walks the widgets in the order added and wraps round, Shift+Tab goes back, and an
/// inactive button is skipped; Enter and Space press the focused button with its click sound,
/// as a left click does.
#[test]
fn tab_moves_the_focus_and_keys_press_the_focused_button() {
    let host = Fake::default();
    let (mut widgets, [a, b, copy, done]) = screen();
    let tab = |widgets: &mut Widgets, modifiers| {
        widgets.key_pressed(&host, "key.keyboard.tab", modifiers);
        widgets.focused()
    };
    assert_eq!(tab(&mut widgets, 0), Some(a));
    assert_eq!(tab(&mut widgets, 0), Some(b));
    assert_eq!(tab(&mut widgets, 0), Some(copy));
    assert_eq!(tab(&mut widgets, 0), Some(done));
    assert_eq!(tab(&mut widgets, 0), Some(a));
    assert_eq!(tab(&mut widgets, SHIFT), Some(done));
    widgets.button_mut(copy).unwrap().active = false;
    assert_eq!(tab(&mut widgets, SHIFT), Some(b));
    assert_eq!(tab(&mut widgets, 0), Some(done));
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.space", 0),
        Outcome::Pressed(done)
    );
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.keypad.enter", 0),
        Outcome::Pressed(done)
    );
    assert_eq!(
        widgets.mouse_pressed(&host, [20.0, 75.0], 0, 0),
        Outcome::Ignored
    );
    assert_eq!(
        widgets.mouse_pressed(&host, [20.0, 105.0], 0, 0),
        Outcome::Pressed(done)
    );
    assert_eq!(
        *host.sounds.borrow(),
        ["minecraft:ui.button.click"; 3].map(String::from)
    );
    let mut empty = Widgets::new();
    assert_eq!(
        empty.key_pressed(&host, "key.keyboard.tab", 0),
        Outcome::Ignored
    );
}

/// The game draws each widget once a frame: the hovered or focused button highlighted, an
/// inactive one greyed, and the focused field with its caret blinking every 300 ms from its
/// last move; the scroll the game answers is kept for the next frame and the next press.
#[test]
fn drawing_asks_the_game_for_each_widget() {
    let host = Fake::default();
    let (mut widgets, [a, b, copy, done]) = screen();
    widgets.button_mut(done).unwrap().active = false;
    widgets.set_focus(&host, Some(b));
    let mut draw = Recorder::default();
    widgets.draw(&mut draw, &host, [20.0, 75.0]).unwrap();
    assert_eq!(
        draw.buttons,
        [
            (Text::literal("Copy"), true, true, None),
            (Text::literal("Done"), false, false, None)
        ]
    );
    assert_eq!(
        draw.fields
            .iter()
            .map(|f| (f.focused, f.caret_shown))
            .collect::<Vec<_>>(),
        [(false, false), (true, true)]
    );
    host.now.set(350);
    let mut draw = Recorder::default();
    widgets.draw(&mut draw, &host, [0.0, 0.0]).unwrap();
    assert!(!draw.fields[1].caret_shown);
    assert_eq!(widgets.char_typed(&host, 'z'), Outcome::Changed(b));
    let mut draw = Recorder::default();
    widgets.draw(&mut draw, &host, [0.0, 0.0]).unwrap();
    assert!(draw.fields[1].caret_shown, "typing restarts the blink");
    widgets.text_field_mut(a).unwrap().active = false;
    widgets.set_focus(&host, Some(a));
    assert_eq!(widgets.focused(), None, "an inactive field takes no focus");
    let mut draw = Recorder::default();
    widgets.draw(&mut draw, &host, [0.0, 0.0]).unwrap();
    assert_eq!(draw.fields[0].text_color, TEXT_COLOR_INACTIVE);
    assert_eq!(
        widgets.widget(copy).map(|w| w.rect()),
        Some([10.0, 70.0, 100.0, 20.0])
    );
}

/// A widget made inactive while it has the focus takes no more input: Enter on a button
/// presses nothing and plays nothing, typing and the edit keys leave a field as it is, and a
/// drag no longer selects (`AbstractButton.keyPressed`, `EditBox.canConsumeInput`). Tab still
/// moves on from it.
#[test]
fn a_focused_widget_made_inactive_takes_no_input() {
    let host = Fake::default();
    let (mut widgets, [a, b, copy, _]) = screen();
    let mut draw = Recorder::default();
    widgets.draw(&mut draw, &host, [0.0, 0.0]).unwrap();
    widgets.set_focus(&host, Some(copy));
    widgets.button_mut(copy).unwrap().active = false;
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.enter", 0),
        Outcome::Ignored
    );
    assert!(host.sounds.borrow().is_empty());
    widgets.text_field_mut(a).unwrap().set_value("hello");
    widgets.mouse_pressed(&host, [14.0, 15.0], 0, 0);
    widgets.text_field_mut(a).unwrap().active = false;
    assert_eq!(widgets.char_typed(&host, 'x'), Outcome::Ignored);
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.delete", 0),
        Outcome::Ignored
    );
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.v", CONTROL),
        Outcome::Ignored
    );
    assert_eq!(
        widgets.mouse_dragged(&host, [33.0, 15.0], 0),
        Outcome::Ignored
    );
    let edit = &widgets.text_field(a).unwrap().edit;
    assert_eq!(
        (edit.value.as_str(), edit.highlight, edit.cursor),
        ("hello", 0, 0)
    );
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.tab", 0),
        Outcome::Handled
    );
    assert_eq!(widgets.focused(), Some(b));
}

/// Replacing all of a scrolled field's text scrolls back to show it (`EditBox.scrollTo` steps
/// back when the cursor is on the first shown character), instead of leaving it out of view.
#[test]
fn replacing_a_scrolled_text_scrolls_back_to_it() {
    let host = Fake::default();
    let (mut widgets, [a, ..]) = screen();
    let mut draw = Recorder::default();
    widgets.set_focus(&host, Some(a));
    widgets.text_field_mut(a).unwrap().set_value("hello world");
    widgets.text_field_mut(a).unwrap().scroll = 6;
    widgets.key_pressed(&host, "key.keyboard.a", CONTROL);
    assert_eq!(widgets.char_typed(&host, 'x'), Outcome::Changed(a));
    widgets.draw(&mut draw, &host, [0.0, 0.0]).unwrap();
    assert_eq!(draw.fields[0].value, "x");
    assert_eq!(draw.fields[0].scroll, 0);
}

/// A press over no widget is not the first click of a double click (`MouseHandler.onButton`
/// keeps the time only of a click the screen took): a click on a field right after it only
/// places the cursor.
#[test]
fn an_ignored_press_starts_no_double_click() {
    let host = Fake::default();
    let (mut widgets, [a, ..]) = screen();
    let mut draw = Recorder::default();
    widgets.text_field_mut(a).unwrap().set_value("hello");
    widgets.draw(&mut draw, &host, [0.0, 0.0]).unwrap();
    host.now.set(1000);
    assert_eq!(
        widgets.mouse_pressed(&host, [300.0, 300.0], 0, 0),
        Outcome::Ignored
    );
    host.now.set(1100);
    widgets.mouse_pressed(&host, [27.0, 15.0], 0, 0);
    let edit = &widgets.text_field(a).unwrap().edit;
    assert_eq!((edit.highlight, edit.cursor), (2, 2));
}

#[test]
fn gui_draw_item_tinted_default_skips_zero_alpha_and_forwards_visible() {
    struct ItemRecorder(Vec<([f32; 2], Option<String>)>);
    impl DrawContext for ItemRecorder {
        fn gui_draw_item_with(
            &mut self,
            _stack: &crate::ItemStack,
            at: [f32; 2],
            text: Option<&str>,
        ) {
            self.0.push((at, text.map(str::to_owned)));
        }
    }
    let stack = crate::ItemStack::of(crate::ItemKey(1));
    let mut rec = ItemRecorder(Vec::new());
    rec.gui_draw_item_tinted(&stack, [4.0, 8.0], Some("3"), 0x00FF_8040);
    assert!(rec.0.is_empty(), "zero alpha must draw nothing");
    rec.gui_draw_item_tinted(&stack, [4.0, 8.0], Some("3"), 0x80FF_8040);
    assert_eq!(rec.0, vec![([4.0, 8.0], Some("3".to_owned()))]);
}

/// Custom button sprites and label offset forward to `DrawContext::widget_button_with_sprites`, while
/// `Button::new` leaves them unset and keyboard/mouse input keep working.
#[test]
fn button_custom_sprites_forward_and_keep_input_behaviour() {
    let host = Fake::default();
    let mut widgets = Widgets::new();
    let vanilla = widgets.add_button(Button::new(
        [10.0, 10.0, 100.0, 20.0],
        Text::literal("Vanilla"),
    ));
    let mut custom_button = Button::new([10.0, 40.0, 100.0, 20.0], Text::literal("Custom"));
    let mut sprites = ButtonSprites::new("mymod:btn_normal");
    sprites.highlighted = Some("mymod:btn_hover".into());
    sprites.disabled = Some("mymod:btn_disabled".into());
    sprites.label_offset = [4.0, -1.0];
    custom_button.sprites = Some(sprites.clone());
    let custom = widgets.add_button(custom_button);

    assert_eq!(widgets.button(vanilla).unwrap().sprites, None);
    assert_eq!(
        widgets.button(custom).unwrap().sprites,
        Some(sprites.clone())
    );

    let mut draw = Recorder::default();
    widgets.draw(&mut draw, &host, [20.0, 45.0]).unwrap();
    assert_eq!(draw.buttons.len(), 2);
    assert_eq!(draw.buttons[0].3, None);
    assert!(draw.buttons[1].2);
    assert_eq!(draw.buttons[1].3, Some(sprites));

    // Tab focuses vanilla, then custom; Enter and Space press the custom button.
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.tab", 0),
        Outcome::Handled
    );
    assert_eq!(widgets.focused(), Some(vanilla));
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.tab", 0),
        Outcome::Handled
    );
    assert_eq!(widgets.focused(), Some(custom));
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.enter", 0),
        Outcome::Pressed(custom)
    );
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.space", 0),
        Outcome::Pressed(custom)
    );
}

#[test]
fn text_field_formatter_masks_view_without_altering_storage_editing_or_copying() {
    let host = Fake::default();
    let mut widgets = Widgets::new();
    let id = widgets.add_text_field(
        TextField::new([10.0, 10.0, 100.0, 20.0], 32)
            .with_formatter(|text, _offset| "*".repeat(text.chars().count())),
    );
    widgets.text_field_mut(id).unwrap().set_value("hunter2");
    assert_eq!(widgets.text_field(id).unwrap().value(), "hunter2");
    assert_eq!(widgets.text_field(id).unwrap().formatted_value(), "*******");

    // Drawn view (which also feeds EditBox narration) receives only the masked value.
    let mut draw = Recorder::default();
    widgets.draw(&mut draw, &host, [0.0, 0.0]).unwrap();
    assert_eq!(draw.fields.len(), 1);
    assert_eq!(draw.fields[0].value, "*******");

    // Clicking, typing, and backspacing operate on the stored real value while drawing stays masked.
    assert_eq!(
        widgets.mouse_pressed(&host, [27.0, 15.0], 0, 0),
        Outcome::Handled
    );
    assert_eq!(widgets.text_field(id).unwrap().edit.cursor, 2);
    assert_eq!(widgets.char_typed(&host, '!'), Outcome::Changed(id));
    assert_eq!(widgets.text_field(id).unwrap().value(), "hu!nter2");

    draw.fields.clear();
    widgets.draw(&mut draw, &host, [0.0, 0.0]).unwrap();
    assert_eq!(draw.fields[0].value, "********");

    // Copying copies the real value, not the masked characters.
    assert_eq!(
        widgets.key_pressed(&host, "key.keyboard.a", CONTROL),
        Outcome::Handled
    );
    #[cfg(not(target_arch = "wasm32"))]
    {
        assert_eq!(
            widgets.key_pressed(&host, "key.keyboard.c", CONTROL),
            Outcome::Handled
        );
        assert_eq!(*host.clipboard.borrow(), "hu!nter2");
    }

    // Clone preserves the formatter and equality.
    let field = widgets.text_field(id).unwrap().clone();
    assert_eq!(&field, widgets.text_field(id).unwrap());
    assert_eq!(field.formatted_value(), "********");

    // Clearing the formatter restores verbatim drawing.
    widgets.text_field_mut(id).unwrap().clear_formatter();
    draw.fields.clear();
    widgets.draw(&mut draw, &host, [0.0, 0.0]).unwrap();
    assert_eq!(draw.fields[0].value, "hu!nter2");
}

#[test]
fn text_field_formatter_keeps_character_positions_and_fullness() {
    let host = Fake::default();
    let mut widgets = Widgets::new();
    let id = widgets.add_text_field(
        TextField::new([10.0, 10.0, 100.0, 20.0], 2).with_formatter(|_, _| "*".into()),
    );
    let mut draw = Recorder::default();
    // One emoji fills two UTF-16 units, its mask only one: still drawn as full.
    widgets.text_field_mut(id).unwrap().set_value("\u{1F600}");
    widgets.draw(&mut draw, &host, [0.0, 0.0]).unwrap();
    assert_eq!(draw.fields[0].value, "*");
    assert_eq!(draw.fields[0].max_length, 1);

    // A formatter answering too few characters is filled out to the stored count.
    widgets.text_field_mut(id).unwrap().set_value("ab");
    assert_eq!(widgets.text_field(id).unwrap().formatted_value(), "**");
}
