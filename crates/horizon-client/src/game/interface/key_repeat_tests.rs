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

/// A shared physical key reaches the actual inventory and moves the hovered
/// stack once per press, even when a second gameplay mapping also uses it.
#[cfg(any(target_os = "linux", target_os = "windows"))]
#[test]
#[ignore = "daily"]
fn a_shared_offhand_key_swaps_the_hovered_stack_once() {
    use crate::game::native_entity_refs::tests::{run_fresh_cases, with_client_game};
    use horizon_client::hud::HudBatch;
    use std::sync::Arc;

    let name = "game::key_repeat_tests::a_shared_offhand_key_swaps_the_hovered_stack_once";
    if run_fresh_cases(name, "HORIZON_SHARED_OFFHAND_KEY_CHILD", &["window"]) {
        return;
    }
    let mut builder = winit::event_loop::EventLoop::builder();
    #[cfg(target_os = "linux")]
    {
        use winit::platform::x11::EventLoopBuilderExtX11;
        builder.with_x11().with_any_thread(true);
    }
    #[cfg(target_os = "windows")]
    {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        builder.with_any_thread(true);
    }
    let event_loop = builder.build().unwrap();
    #[allow(deprecated)]
    let window = Arc::new(
        event_loop
            .create_window(
                winit::window::Window::default_attributes()
                    .with_visible(false)
                    .with_inner_size(winit::dpi::PhysicalSize::new(320, 240)),
            )
            .unwrap(),
    );

    with_client_game(|game| {
        game.options.offscreen = true;
        game.renderer = Some(game.new_renderer(window).unwrap());
        game.title = None;
        game.screen = Screen::Inventory;
        game.craft_size = 2;
        game.level.recipe_book.open = [false; 4];
        game.settings.keys.set("key.swapOffhand", "key.keyboard.g");
        game.settings.keys.set("key.quickActions", "key.keyboard.g");

        let slot = 9;
        game.inventory[slot] = Some(ItemStack::new("minecraft:stick", 3));
        game.offhand = None;
        let renderer = game.renderer.as_ref().unwrap();
        let size = [renderer.config.width, renderer.config.height];
        let batch = HudBatch::new(size, game.settings.gui_scale_inputs());
        let (x, y) = game.inventory_origin(&batch);
        let (sx, sy) = game.slot_position(slot);
        game.cursor = (x + sx + 8.0, y + sy + 8.0).into();
        assert_eq!(
            game.slot_at(&batch, game.cursor.input().0, game.cursor.input().1),
            Some(slot)
        );

        game.mapped_key_event(KeyCode::KeyG, true, false).unwrap();
        assert_eq!(
            game.offhand.as_ref().map(|s| (&*s.item, s.count)),
            Some(("minecraft:stick", 3))
        );
        assert!(game.inventory[slot].is_none());

        game.mapped_key_event(KeyCode::KeyG, true, true).unwrap();
        game.mapped_key_event(KeyCode::KeyG, false, false).unwrap();
        assert!(game.offhand.is_none());
        assert_eq!(
            game.inventory[slot].as_ref().map(|s| (&*s.item, s.count)),
            Some(("minecraft:stick", 3))
        );
    });
}
