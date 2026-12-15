#![cfg(test)]

mod tests {
    use mod_api::prelude::{ClientInputClientHost, ScreensClientHost};
    use winit::{event::MouseButton, keyboard::KeyCode};

    #[test]
    #[ignore = "daily"]
    fn mapping_physical_down_follows_the_binding_and_ignores_the_logical_state() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            // Unknown mapping answers Ok(None), matching ClientHost::mapping.
            assert_eq!(
                ClientInputClientHost::mapping_physical_down(game, "key.mymod.boost"),
                Ok(None)
            );
            assert_eq!(
                ClientInputClientHost::mapping_physical_down(game, "nope"),
                Ok(None)
            );

            // Logical writes (held keys / mouse hold) do not affect physical state.
            // (`set_mapping_down` needs a player; the fixture has none.)
            game.screen = crate::game::Screen::Playing;
            game.keys
                .press(KeyCode::KeyW, horizon_client::held::Source::Mod);
            game.left = true;
            assert!(
                ClientInputClientHost::mapping(game, "key.forward")
                    .unwrap()
                    .unwrap()
                    .down
            );
            assert!(
                ClientInputClientHost::mapping(game, "key.attack")
                    .unwrap()
                    .unwrap()
                    .down
            );
            assert_eq!(
                ClientInputClientHost::mapping_physical_down(game, "key.forward"),
                Ok(Some(false))
            );
            assert_eq!(
                ClientInputClientHost::mapping_physical_down(game, "key.attack"),
                Ok(Some(false))
            );

            // Default keyboard binding reads physical_keys.
            game.physical_keys.insert(KeyCode::KeyW);
            assert_eq!(
                ClientInputClientHost::mapping_physical_down(game, "key.forward"),
                Ok(Some(true))
            );

            // Rebinding follows the new key and ignores the old default key.
            game.settings.keys.set("key.forward", "key.keyboard.up");
            assert_eq!(
                ClientInputClientHost::mapping_physical_down(game, "key.forward"),
                Ok(Some(false))
            );
            game.physical_keys.insert(KeyCode::ArrowUp);
            assert_eq!(
                ClientInputClientHost::mapping_physical_down(game, "key.forward"),
                Ok(Some(true))
            );
            game.physical_keys.clear();

            // Mouse-bound mapping reads the raw button identity, including side and higher buttons.
            game.raw_physical_buttons.insert(MouseButton::Left);
            assert_eq!(
                ClientInputClientHost::mapping_physical_down(game, "key.attack"),
                Ok(Some(true))
            );
            assert!(ScreensClientHost::is_key_down(game, "key.mouse.left"));
            assert!(!ScreensClientHost::is_key_down(game, "key.mouse.right"));

            game.settings.keys.set("key.attack", "key.mouse.4");
            assert_eq!(
                ClientInputClientHost::mapping_physical_down(game, "key.attack"),
                Ok(Some(false))
            );
            game.raw_physical_buttons.insert(MouseButton::Back);
            assert_eq!(
                ClientInputClientHost::mapping_physical_down(game, "key.attack"),
                Ok(Some(true))
            );
            assert!(ScreensClientHost::is_key_down(game, "key.mouse.4"));

            game.settings.keys.set("key.attack", "key.mouse.6");
            assert_eq!(
                ClientInputClientHost::mapping_physical_down(game, "key.attack"),
                Ok(Some(false))
            );
            game.raw_physical_buttons.insert(MouseButton::Other(5));
            assert_eq!(
                ClientInputClientHost::mapping_physical_down(game, "key.attack"),
                Ok(Some(true))
            );
            assert!(ScreensClientHost::is_key_down(game, "key.mouse.6"));
            assert!(!ScreensClientHost::is_key_down(game, "key.mouse.1"));
            assert!(!ScreensClientHost::is_key_down(game, "key.mouse.0"));
            assert!(!ScreensClientHost::is_key_down(game, "not-a-key"));

            // A cancelled press (out of physical_keys) and inputs set aside
            // for the loading-overlay preview still read as physically held.
            game.rejected_keys.insert(KeyCode::KeyW);
            assert!(ScreensClientHost::is_key_down(game, "key.keyboard.w"));
            game.rejected_keys.clear();
            game.loading_overlay_preview_input.keys.insert(KeyCode::KeyW);
            game.loading_overlay_preview_input
                .buttons
                .insert(MouseButton::Right);
            assert!(ScreensClientHost::is_key_down(game, "key.keyboard.w"));
            assert!(ScreensClientHost::is_key_down(game, "key.mouse.right"));

            // Unbound mapping answers Ok(Some(false)).
            game.settings
                .keys
                .set("key.forward", "key.keyboard.unknown");
            assert_eq!(
                ClientInputClientHost::mapping_physical_down(game, "key.forward"),
                Ok(Some(false))
            );
        });
    }
}
