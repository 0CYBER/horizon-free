//! Buttons a crate above the engine adds to the title screen (`docs/layers.md`, "Title screen
//! buttons"). A crate implements [`Button`] and [`register`]s it before the game starts; the
//! engine asks each registered button whether it is [`shown`](Button::shown) and gives each shown
//! button a full-width row below Minecraft Realms. With none shown, the title keeps vanilla's
//! layout.
use crate::{TooLate, registry::Registry};

/// What the title screen knows when asking whether an added button should show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Title {
    /// The number of mod packages installed in the mods folder.
    pub mods: usize,
}

impl Title {
    pub fn new(mods: usize) -> Self {
        Self { mods }
    }
}

/// The engine screen pressing an added title button opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Opens {
    /// The Mods screen.
    Mods,
}

/// A button a crate above the engine adds to the title screen.
pub trait Button: Sync {
    /// Translation key for the button's label.
    fn label(&self) -> &'static str;

    /// Whether the button is shown on the title screen given its current state.
    fn shown(&self, _title: &Title) -> bool {
        true
    }

    /// Which engine screen pressing this button opens.
    fn opens(&self) -> Opens;
}

static BUTTONS: Registry<dyn Button> = Registry::new();

/// Registers a title screen button before the game starts.
pub fn register(button: &'static dyn Button) -> Result<(), TooLate> {
    BUTTONS.register(button)
}

/// The engine's side. Only the engine calls it.
pub mod engine {
    /// The registered title buttons, sealing the list on the first call.
    pub fn all() -> &'static [&'static dyn super::Button] {
        super::BUTTONS.all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct WhenMods;

    impl Button for WhenMods {
        fn label(&self) -> &'static str {
            "example.mods"
        }

        fn shown(&self, title: &Title) -> bool {
            title.mods > 0
        }

        fn opens(&self) -> Opens {
            Opens::Mods
        }
    }

    static WHEN_MODS: WhenMods = WhenMods;

    #[test]
    fn registered_buttons_are_returned_and_late_ones_are_refused() {
        register(&WHEN_MODS).unwrap();
        let all = engine::all();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].label(), "example.mods");
        assert!(!all[0].shown(&Title::new(0)));
        assert!(all[0].shown(&Title::new(1)));
        assert_eq!(all[0].opens(), Opens::Mods);
        assert_eq!(register(&WHEN_MODS), Err(TooLate));
    }
}
