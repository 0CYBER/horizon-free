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
    pending_sort: Option<mod_api::MenuRef>,
}

impl State {
    /// Consume the key press on the next frame, even if its menu has since closed.
    fn begin_frame(&mut self, current: Option<mod_api::MenuRef>) -> Option<mod_api::MenuRef> {
        self.tweaks.select(current);
        self.pending_sort
            .take()
            .filter(|menu| Some(*menu) == current)
    }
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
        let buttons = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            sorting::buttons(host, menu, &mut state.tweaks)
        };
        sorting::draw_buttons(&buttons, event.screen.mouse, event.draw);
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
        state.tweaks.select(Some(menu));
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
                if prefs.sort {
                    let bound = host.key_mapping_matches_mouse(
                        settings::MOD_ID,
                        settings::KEYBIND_SORT,
                        button,
                        event.modifiers,
                    );
                    if bound || button == 0 {
                        let buttons = sorting::buttons(host, menu, &mut state.tweaks);
                        if bound && sorting::sort_hovered(host, menu, &buttons) {
                            return Flow::Cancel;
                        }
                        let cursor = host.cursor();
                        if button == 0 && sorting::press(host, menu, cursor, &buttons) {
                            return Flow::Cancel;
                        }
                    }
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
        if host.key_mapping_matches(
            settings::MOD_ID,
            settings::KEYBIND_SORT,
            event.key,
            event.modifiers,
        ) {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !event.repeat {
                state.pending_sort = host.screen_menu();
            }
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn render_frame_pre(&self, host: &mut dyn ClientHost, _: &mut RenderFramePreEvent) {
        let current = host.screen_menu();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(menu) = state.begin_frame(current) {
            let buttons = sorting::buttons(host, menu, &mut state.tweaks);
            drop(state);
            sorting::sort_hovered(host, menu, &buttons);
        }
    }
}
