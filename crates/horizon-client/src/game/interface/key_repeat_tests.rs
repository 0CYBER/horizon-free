//! `KeyboardHandler.keyPress` (#20883): a held key's system repeat clicks its mapping again,
//! as a press does, so the mappings `Minecraft.handleKeybinds` consumes act on every repeat.
use crate::game::{Screen, game_tests::tests::server_game};
use horizon_client::camera::CameraType;
use horizon_client::held::Source;
use horizon_client::items::ItemStack;
use winit::keyboard::KeyCode;

#[test]
#[ignore = "daily"]
fn a_held_key_repeats_its_mapping_like_a_press() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.title = None;
    game.screen = Screen::Playing;
    let repeat = |game: &mut crate::game::Game<'_>, key: KeyCode| {
        game.mapped_key(key, true, true, key, Source::Keyboard)
            .unwrap();
    };

    // key.togglePerspective: first person, then back, then front.
    game.mapped_key(KeyCode::F5, true, false, KeyCode::F5, Source::Keyboard)
        .unwrap();
    assert_eq!(game.camera_type, CameraType::ThirdPersonBack);
    repeat(&mut game, KeyCode::F5);
    assert_eq!(game.camera_type, CameraType::ThirdPersonFront);
    game.mapped_key(KeyCode::F5, false, false, KeyCode::F5, Source::Keyboard)
        .unwrap();

    // key.toggleGui: the HUD hides on the press and shows again on the repeat.
    let hidden = game.ui.hide_gui;
    game.mapped_key(KeyCode::F1, true, false, KeyCode::F1, Source::Keyboard)
        .unwrap();
    assert_eq!(game.ui.hide_gui, !hidden);
    repeat(&mut game, KeyCode::F1);
    assert_eq!(game.ui.hide_gui, hidden);
    game.mapped_key(KeyCode::F1, false, false, KeyCode::F1, Source::Keyboard)
        .unwrap();

    // key.swapOffhand: one swap per click.
    let selected = game.selected;
    game.inventory[selected] = Some(ItemStack::new("minecraft:diamond_sword", 1));
    game.offhand = None;
    game.mapped_key(KeyCode::KeyF, true, false, KeyCode::KeyF, Source::Keyboard)
        .unwrap();
    assert!(game.inventory[selected].is_none());
    repeat(&mut game, KeyCode::KeyF);
    assert_eq!(
        game.inventory[selected].as_ref().map(|s| &*s.item),
        Some("minecraft:diamond_sword")
    );
    assert!(game.offhand.is_none());
    game.mapped_key(KeyCode::KeyF, false, false, KeyCode::KeyF, Source::Keyboard)
        .unwrap();

    // key.inventory opens the inventory; its repeat reaches
    // `AbstractContainerScreen.keyPressed`, which closes it.
    game.mapped_key(KeyCode::KeyE, true, false, KeyCode::KeyE, Source::Keyboard)
        .unwrap();
    assert!(matches!(game.screen, Screen::Inventory | Screen::Creative));
    repeat(&mut game, KeyCode::KeyE);
    assert!(game.screen == Screen::Playing);
}
