//! Overlay screens (docs/layers.md, "Platform registries"): a crate above the engine registers
//! a screen drawn over the world without pausing it, opened from a key mapping, without an
//! engine file naming it. The engine forwards the trigger key, the digit keys, Escape, clicks
//! and the trigger key let go to the registered screen, and draws it through [`Canvas`]; what
//! it offers and does is the registering crate's, asked through [`Host`].
use std::sync::OnceLock;

use crate::TooLate;
use crate::registry::Registry;

#[derive(Clone, Debug, PartialEq, Eq)]
/// One thing an overlay screen offers: a stable `id` the host acts on, and its `label`.
pub struct Entry {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// A key the engine forwards to the open overlay screen. `Trigger` is the screen's own
/// trigger mapping pressed again; `Digit` is a digit key's 0-based slot.
pub enum Key {
    Escape,
    Trigger,
    Digit(u8),
}

/// The engine services an overlay screen asks for: `close` leaves to play, `choose` closes
/// and acts on an entry's id, `entries` is what it offers now, `refresh` reloads them.
pub trait Host {
    fn close(&mut self);
    fn choose(&mut self, id: &str);
    fn entries(&mut self) -> Vec<Entry>;
    fn refresh(&mut self);
}

/// What an overlay screen draws with, in GUI pixels. Colours are `0xAARRGGBB`.
/// `background` and `foreground` mark where the screen-render phases listeners draw.
pub trait Canvas {
    fn size(&self) -> (f32, f32);
    fn cursor(&self) -> (f32, f32);
    fn quad(&mut self, points: [[f32; 2]; 4], argb: u32);
    fn text(&mut self, x: f32, y: f32, text: &str, argb: u32, shadow: bool);
    fn text_key(&mut self, x: f32, y: f32, key: &str, argb: u32, shadow: bool);
    fn text_width(&self, text: &str) -> f32;
    fn key_width(&self, key: &str) -> f32;
    fn key_text(&self, key: &str) -> String;
    fn background(&mut self);
    fn foreground(&mut self);
}

/// One overlay screen. Its state lives in the crate (statics, per `crate::seat`).
pub trait OverlayScreen: Sync {
    fn id(&self) -> &'static str;
    fn title(&self) -> &'static str;
    fn control_name(&self) -> &'static str {
        self.id()
    }
    fn trigger(&self) -> Option<&'static str> {
        None
    }
    fn enabled(&self) -> bool {
        true
    }
    fn opened(&self, _host: &mut dyn Host) {}
    fn closed(&self) {}
    fn key(&self, _key: Key, _host: &mut dyn Host) {}
    fn click(&self, _host: &mut dyn Host) {}
    fn trigger_released(&self, _host: &mut dyn Host) {}
    fn draw(&self, _canvas: &mut dyn Canvas, _host: &mut dyn Host) {}
}

static REGISTRY: OnceLock<Registry<dyn OverlayScreen>> = OnceLock::new();

fn registry() -> &'static Registry<dyn OverlayScreen> {
    REGISTRY.get_or_init(Registry::new)
}

/// Registers an overlay screen. Too late once the engine has sealed the registries.
pub fn register(screen: &'static dyn OverlayScreen) -> Result<(), TooLate> {
    registry().register(screen)
}

pub mod engine {
    use super::*;

    pub fn all() -> &'static [&'static dyn OverlayScreen] {
        registry().all()
    }

    pub fn find(id: &str) -> Option<&'static dyn OverlayScreen> {
        all().iter().copied().find(|screen| screen.id() == id)
    }

    pub fn find_by_trigger(mapping: &str) -> Option<&'static dyn OverlayScreen> {
        all()
            .iter()
            .copied()
            .find(|screen| screen.trigger() == Some(mapping))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        id: &'static str,
        trigger: Option<&'static str>,
    }

    impl OverlayScreen for Fake {
        fn id(&self) -> &'static str {
            self.id
        }
        fn title(&self) -> &'static str {
            self.id
        }
        fn trigger(&self) -> Option<&'static str> {
            self.trigger
        }
    }

    static ONE: Fake = Fake {
        id: "test_one",
        trigger: Some("key.test_one"),
    };
    static TWO: Fake = Fake {
        id: "test_two",
        trigger: None,
    };

    #[test]
    fn registers_finds_and_seals() {
        register(&ONE).unwrap();
        register(&TWO).unwrap();
        assert_eq!(engine::find("test_one").unwrap().id(), "test_one");
        assert_eq!(
            engine::find_by_trigger("key.test_one").unwrap().id(),
            "test_one"
        );
        assert!(engine::find("missing").is_none());
        assert!(engine::find_by_trigger("key.missing").is_none());
        // The finds above sealed this registry only; sealing every
        // registry here would refuse the other registries' tests.
        assert_eq!(register(&ONE), Err(TooLate));
    }
}
