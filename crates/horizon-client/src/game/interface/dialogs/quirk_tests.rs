use super::{Field, Game};
use horizon_client::{
    dialog::{Button, Input},
    text::Text,
};
use std::sync::Arc;
use winit::keyboard::KeyCode;

fn test_game(resources: &mut Option<Arc<crate::game::Resources>>) -> Option<Game<'_>> {
    std::env::var_os("HORIZON_TEST_RESOURCES")?;
    Some(crate::game::game_tests::tests::server_game(resources))
}

/// `EditBox`/`MultiLineEditBox.keyPressed` on a dialog's text input
/// word-steps on `hasControlDownWithQuirk`, so a physically held edit
/// modifier (no modifiers word bit) deletes the word, where plain Ctrl
/// would delete one character.
#[test]
fn a_word_modifier_backspace_deletes_the_word_on_a_dialog_input() {
    let mut resources = None;
    let Some(mut game) = test_game(&mut resources) else {
        return;
    };
    game.open_dialog(super::Dialog {
        kind: super::Kind::Notice(Button {
            label: Text::empty(),
            tooltip: None,
            width: 100,
            action: None,
        }),
        title: Text::empty(),
        external_title: None,
        can_close_with_escape: true,
        pause: false,
        after_action: super::AfterAction::Close,
        body: Vec::new(),
        inputs: vec![Input {
            key: "name".to_owned(),
            control: super::Control::Text {
                width: 200,
                label: Text::empty(),
                label_visible: false,
                initial: "hello world".to_owned(),
                max_length: 50,
                multiline: None,
            },
        }],
    });
    game.modifiers = winit::keyboard::ModifiersState::empty();
    if cfg!(target_os = "macos") {
        game.physical_keys.insert(KeyCode::SuperLeft);
    } else {
        game.physical_keys.insert(KeyCode::ControlLeft);
    }
    let open = game.dialogs.open.as_mut().expect("the dialog opened");
    open.focus = Some(0);
    if let Some(Some(Field::Line(edit))) = open.fields.get_mut(0) {
        edit.set_value("hello world");
    }
    game.dialog_key(KeyCode::Backspace, None, None).unwrap();
    let open = game.dialogs.open.as_mut().expect("the dialog stayed open");
    let Some(Some(Field::Line(edit))) = open.fields.first() else {
        panic!("the text field is gone");
    };
    assert_eq!(edit.value, "hello ");
}
