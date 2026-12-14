//! Registers the title screen's Mods button through `horizon_hooks::title`.
use horizon_hooks::title::{Button, Opens, Title};

struct ModsButton;

impl Button for ModsButton {
    fn label(&self) -> &'static str {
        "horizon.mods.screen.title"
    }

    fn shown(&self, title: &Title) -> bool {
        title.mods > 0
    }

    fn opens(&self) -> Opens {
        Opens::Mods
    }
}

static MODS_BUTTON: ModsButton = ModsButton;

pub(crate) fn register() {
    let _ = horizon_hooks::title::register(&MODS_BUTTON);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mods_button_shows_only_when_at_least_one_mod_is_installed() {
        assert_eq!(MODS_BUTTON.label(), "horizon.mods.screen.title");
        assert_eq!(MODS_BUTTON.opens(), Opens::Mods);
        assert!(!MODS_BUTTON.shown(&Title::new(0)));
        assert!(MODS_BUTTON.shown(&Title::new(1)));
        assert!(MODS_BUTTON.shown(&Title::new(4)));
    }
}
