use super::*;
use crate::game::{
    ItemStack,
    native_entity_refs::tests::{run_fresh_cases, with_client_game},
};
use std::sync::Arc;
use winit::keyboard::ModifiersState;

struct TestLoop;

impl EventLoopCtl for TestLoop {
    fn exit(&self) {}
    fn set_control_flow(&self, _: winit::event_loop::ControlFlow) {}
}

#[test]
#[ignore = "daily"]
fn tab_bound_to_drop_keeps_the_hovered_slot_while_focus_moves() {
    let name = "game::pad_menu::tab_drop_tests::tab_bound_to_drop_keeps_the_hovered_slot_while_focus_moves";
    if run_fresh_cases(name, "HORIZON_TAB_DROP_CHILD", &["window"]) {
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
        game.renderer = Some(game.new_renderer(window.clone()).unwrap());
        game.window = Some(window);
        game.title = None;
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::ZERO,
            )
            .unwrap(),
        );
        game.screen = Screen::Inventory;
        game.craft_size = 2;
        game.level.recipe_book.open = [false; 4];
        game.settings.keys.set("key.drop", "key.keyboard.tab");
        let slot = 9;
        game.inventory[slot] = Some(ItemStack::new("minecraft:stick", 3));
        let batch = game.gui_batch().unwrap();
        let (x, y) = game.inventory_origin(&batch);
        let (sx, sy) = game.slot_position(slot);
        let hovered = (x + sx + 8.0, y + sy + 8.0);
        game.cursor = hovered.into();
        assert_eq!(game.slot_at(&batch, hovered.0, hovered.1), Some(slot));
        widgets::record("Second focus target", [8.0, 8.0, 30.0, 20.0], true);
        widgets::end_frame(u64::MAX);

        // The real window handler sends these in this order for a Tab press.
        assert!(!game.key_focus_key(&TestLoop, KeyCode::Tab));
        let first_focus = game.pad.menu.focus.unwrap().rect;
        assert_eq!(game.cursor.input(), hovered);
        game.mapped_key_event(KeyCode::Tab, true, false).unwrap();
        let after_tab = game.inventory[slot].as_ref().unwrap().count;
        assert_eq!(after_tab, 2);
        game.mapped_key_event(KeyCode::Tab, false, false).unwrap();

        game.pad_menu_frame(&TestLoop);
        assert_eq!(game.cursor.input(), hovered);

        game.modifiers = ModifiersState::CONTROL;
        assert!(!game.key_focus_key(&TestLoop, KeyCode::Tab));
        let focus_advanced = game.pad.menu.focus.unwrap().rect != first_focus;
        assert!(focus_advanced);
        game.mapped_key_event(KeyCode::Tab, true, false).unwrap();
        let after_control_tab = game.inventory[slot].as_ref().map_or(0, |stack| stack.count);
        assert_eq!(after_control_tab, 0);
        if let Some(path) = std::env::var_os("HORIZON_TAB_DROP_OUTPUT") {
            std::fs::write(
                path,
                format!("true {after_tab}\n{focus_advanced} {after_control_tab}\n"),
            )
            .unwrap();
        }
    });
}
