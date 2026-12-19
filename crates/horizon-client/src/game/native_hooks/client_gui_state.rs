use super::*;
use std::cell::RefCell;
use std::collections::BTreeSet;

/// Per-mod holds that defer newly queued toasts until the last holder releases.
#[derive(Default)]
pub(in crate::game) struct ToastHolds {
    holders: RefCell<BTreeSet<&'static str>>,
}

impl ToastHolds {
    /// Set or clear the calling mod's hold. Returns `false` outside a mod call
    /// or when the caller is not an enabled installed mod.
    pub(in crate::game) fn set_for_current_mod(&self, held: bool) -> bool {
        let Some(owner) = mod_api::content::crash::current_native_mod() else {
            return false;
        };
        if !mod_api::__private::mod_index(owner).is_some_and(mod_api::__private::mod_index_on) {
            return false;
        }
        let mut holders = self.holders.borrow_mut();
        if held {
            holders.insert(owner);
        } else {
            holders.remove(owner);
        }
        true
    }

    /// Whether any currently installed, enabled mod holds new toasts back.
    /// Prunes holds owned by mods that were disabled or unloaded.
    pub(in crate::game) fn is_held(&self) -> bool {
        let mut holders = self.holders.borrow_mut();
        holders.retain(|id| {
            mod_api::__private::mod_index(id).is_some_and(mod_api::__private::mod_index_on)
        });
        !holders.is_empty()
    }

    /// Drop holds owned by mods present in `disabled`.
    pub(in crate::game) fn retire_disabled(&self, disabled: &BTreeSet<String>) {
        self.holders
            .borrow_mut()
            .retain(|id| !disabled.contains(*id));
    }

    /// Mask of toast slots unavailable to newly queued toasts: all slots while
    /// held, or `occupied` otherwise.
    pub(in crate::game) fn blocked_slots(&self, occupied: u32, slot_count: usize) -> u32 {
        if self.is_held() {
            (1u32 << slot_count) - 1
        } else {
            occupied
        }
    }
}

impl Game<'_> {
    /// The last window focus state reported by the window system.
    pub(in crate::game) fn window_focused(&self) -> bool {
        self.focused
    }

    /// The same screen identifier provided to screen hooks.
    pub(in crate::game) fn observed_screen_id(&self) -> Option<ScreenId> {
        self.observed_screen_view().map(|view| ScreenId {
            id: view.id.to_owned(),
        })
    }

    /// The live screen's identity, independent of render state or hook subscriptions.
    pub(in crate::game) fn current_screen(&self) -> Option<mod_api::ScreenIdentity> {
        let (id, menu) = self.current_screen_parts()?;
        Some(mod_api::ScreenIdentity {
            id: id.to_owned(),
            menu: menu.map(str::to_owned),
        })
    }

    /// The identity of the stock screen a mod screen replaced or covers, if any.
    pub(in crate::game) fn replaced_screen(&self) -> Option<mod_api::ScreenIdentity> {
        if self.screen != Screen::Mod {
            return None;
        }
        let replaced = self.native_replaced_screen?;
        Some(mod_api::ScreenIdentity {
            id: replaced.id().to_owned(),
            menu: match replaced {
                ReplacedScreen::Stock(screen) => self.screen_menu_name(screen).map(str::to_owned),
                ReplacedScreen::Title(_) => None,
            },
        })
    }

    pub(in crate::game) fn title_splash(&self) -> Option<String> {
        let title = self.title.as_ref()?;
        if !self.title_screen_render_uncovered() {
            return None;
        }
        title
            .visible_splash(self.settings.file.bool("hideSplashTexts"))
            .map(str::to_owned)
    }

    pub(in crate::game) fn set_toasts_held(&self, held: bool) -> bool {
        if self.is_logical_server() {
            return false;
        }
        self.toast_holds.set_for_current_mod(held)
    }

    pub(in crate::game) fn toasts_held(&self) -> bool {
        self.toast_holds.is_held()
    }
}
