//! Built-in client mod (`horizon_inventory`) providing Mouse Tweaks controls and
//! inventory stack sorting on Horizon's typed mod API.

#![forbid(unsafe_code)]

pub mod plan;
pub mod settings;
pub mod sorting;
pub mod tweaks;

use mod_api::{
    ClientHost, ContainerMouseInput, ContainerMouseInputPreEvent, Flow, Hooks, ModEntry, Registrar,
    RegistrationContext, RenderFramePreEvent, ScreenKeyPressedPostEvent,
    ScreenRenderForegroundEvent, Side,
};
use std::sync::Mutex;
use tweaks::TweaksState;

/// Embedded manifest for `horizon_inventory`.
pub const MANIFEST_TOML: &str = include_str!("../horizon-mod.toml");

/// Static built-in identity descriptor for `horizon-mod-host`.
pub const BUILT: mod_api::__private::native::BuiltMod = mod_api::__private::native::BuiltMod {
    id: settings::MOD_ID,
    version: "0.1.0",
    side: Side::Client,
};

/// Construct the `ModEntry` for `horizon_inventory`.
pub fn entry() -> ModEntry {
    ModEntry::new(settings::MOD_ID, Box::new(HorizonInventory::default()))
}

#[derive(Default)]
struct State {
    tweaks: TweaksState,
    pending_sort: bool,
}

#[derive(Default)]
pub struct HorizonInventory {
    state: Mutex<State>,
}

#[mod_api::horizon_mod]
impl Hooks for HorizonInventory {
    fn register(&self, reg: &mut dyn Registrar, _cx: &RegistrationContext) {
        settings::register(reg);
    }

    fn screen_render_foreground(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenRenderForegroundEvent<'_>,
    ) {
        if event.screen.id != "inventory" {
            return;
        }
        let prefs = settings::read_preferences(host);
        if !prefs.sort || !sorting::is_sortable_container(event.screen.menu) {
            return;
        }
        let Some(menu) = host.screen_menu() else {
            return;
        };
        sorting::draw_sort_buttons(host, menu, event.screen.mouse, event.draw);
    }

    fn container_mouse_input_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ContainerMouseInputPreEvent,
    ) -> Flow {
        let prefs = settings::read_preferences(host);
        let shift = (event.modifiers & 1) != 0;
        let menu = event.menu;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match event.input {
            ContainerMouseInput::Button { button, pressed } => {
                if !pressed {
                    return if state.tweaks.on_release(button) {
                        Flow::Cancel
                    } else {
                        Flow::Continue
                    };
                }
                // Check mouse-bound sort key first if configured.
                if prefs.sort
                    && mouse_matches_sort_key(host, button, event.modifiers)
                    && sorting::sort_hovered_section(host, menu)
                {
                    return Flow::Cancel;
                }
                let cursor = host.cursor();
                if prefs.sort && button == 0 && sorting::handle_button_press(host, menu, cursor) {
                    return Flow::Cancel;
                }
                if prefs.mouse_tweaks && (button == 0 || button == 1) {
                    let right = button == 1;
                    if state.tweaks.on_press(host, menu, right, shift) {
                        return Flow::Cancel;
                    }
                }
                Flow::Continue
            }
            ContainerMouseInput::Drag { .. } => {
                if prefs.mouse_tweaks && state.tweaks.on_drag(host, menu, shift) {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
            ContainerMouseInput::Scroll([_, dy]) => {
                if prefs.mouse_tweaks
                    && prefs.mouse_tweaks_wheel
                    && dy != 0.0
                    && state.tweaks.on_scroll(host, menu, dy)
                {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
            _ => Flow::Continue,
        }
    }

    fn screen_key_pressed_post(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenKeyPressedPostEvent<'_>,
    ) -> Flow {
        if event.screen.id != "inventory" {
            return Flow::Continue;
        }
        let prefs = settings::read_preferences(host);
        if !prefs.sort || !sorting::is_sortable_container(event.screen.menu) {
            return Flow::Continue;
        }
        let Some((bound_key, bound_mods)) = host.mod_key(settings::MOD_ID, settings::KEYBIND_SORT)
        else {
            return Flow::Continue;
        };
        if bound_key != "key.keyboard.unknown"
            && bound_key == event.key
            && (event.modifiers & 0b1111) == (bound_mods.bits & 0b1111)
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.pending_sort |= !event.repeat;
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn render_frame_pre(&self, host: &mut dyn ClientHost, _: &mut RenderFramePreEvent) {
        let should_sort = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if host.screen_menu().is_none() {
                state.tweaks.reset();
            }
            std::mem::take(&mut state.pending_sort)
        };
        if should_sort && let Some(menu) = host.screen_menu() {
            let _ = sorting::sort_hovered_section(host, menu);
        }
    }
}

fn mouse_matches_sort_key(host: &dyn ClientHost, button: i32, modifiers: u32) -> bool {
    let Some((bound_key, bound_mods)) = host.mod_key(settings::MOD_ID, settings::KEYBIND_SORT)
    else {
        return false;
    };
    let expected = match button {
        0 => "key.mouse.left",
        1 => "key.mouse.right",
        2 => "key.mouse.middle",
        n if n >= 3 => {
            return bound_key == format!("key.mouse.{}", n + 1)
                && (modifiers & 0b1111) == (bound_mods.bits & 0b1111);
        }
        _ => return false,
    };
    bound_key == expected && (modifiers & 0b1111) == (bound_mods.bits & 0b1111)
}
