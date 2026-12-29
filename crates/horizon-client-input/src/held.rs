//! The keys a player's mappings hold, as their vanilla default keys, and which
//! devices hold each one. A key stays held while any device holds it, so one
//! device letting go (splitscreen moving the keyboard to another player, say)
//! can't release what another still presses.

use crate::actions::Action;
use std::collections::HashMap;
use winit::keyboard::KeyCode;

/// Where a press came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The keyboard and mouse.
    Keyboard,
    Pad,
    /// `horizon-ctl`'s `key` and `mouse` and the agent commands that walk and click.
    Agent,
    /// A mod's `set_mapping_down`.
    Mod,
    /// On-screen touch controls (Android touch input, part 11a).
    Touch,
}

impl Source {
    fn bit(self) -> u8 {
        match self {
            Source::Keyboard => 1,
            Source::Pad => 2,
            Source::Agent => 4,
            Source::Mod => 8,
            Source::Touch => 16,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeldKeys {
    held: HashMap<KeyCode, u8>,
}

impl HeldKeys {
    // An in-flight move and an explicit key-down can overlap, even on the
    // same key. Both count as agent input for movement and toggle handling.
    const TASK: u8 = 32;

    pub fn press_task(&mut self, key: KeyCode) {
        *self.held.entry(key).or_default() |= Self::TASK;
    }

    pub fn release_task(&mut self, key: &KeyCode) {
        self.release_bits(key, Self::TASK);
    }

    /// Whether anything holds this mapping: every device, whatever the mapping is bound to.
    pub fn held(&self, action: Action) -> bool {
        action.key().is_some_and(|key| self.raw(&key))
    }
    /// Whether a key that is no mapping's default is held (Right Shift, the arrows, Alt, the system
    /// key), or the key a caller already holds as a key: most code wants [`HeldKeys::held`].
    pub fn raw(&self, key: &KeyCode) -> bool {
        self.held.contains_key(key)
    }
    /// `source` holds `key`. True when nothing held it before.
    pub fn press(&mut self, key: KeyCode, source: Source) -> bool {
        let sources = self.held.entry(key).or_insert(0);
        let new = *sources == 0;
        *sources |= source.bit();
        new
    }
    /// `source` lets go of `key`. True when nothing holds it any more.
    pub fn release(&mut self, key: &KeyCode, source: Source) -> bool {
        self.release_bits(key, source.bit())
    }
    fn release_bits(&mut self, key: &KeyCode, bits: u8) -> bool {
        let Some(sources) = self.held.get_mut(key) else {
            return true;
        };
        *sources &= !bits;
        if *sources == 0 {
            self.held.remove(key);
            true
        } else {
            false
        }
    }
    pub fn held_by(&self, key: &KeyCode, source: Source) -> bool {
        let bits = source.bit()
            | if source == Source::Agent {
                Self::TASK
            } else {
                0
            };
        self.held
            .get(key)
            .is_some_and(|sources| sources & bits != 0)
    }
    /// `source` lets go of everything: the keys nothing holds any more.
    pub fn release_source(&mut self, source: Source) -> Vec<KeyCode> {
        let keys: Vec<KeyCode> = self
            .held
            .iter()
            .filter(|(_, sources)| *sources & source.bit() != 0)
            .map(|(key, _)| *key)
            .collect();
        keys.into_iter()
            .filter(|key| self.release(key, source))
            .collect()
    }
    /// Held, by the keyboard unless a device already holds it: for callers
    /// that don't say where the press came from.
    pub fn insert(&mut self, key: KeyCode) -> bool {
        if self.raw(&key) {
            return false;
        }
        self.press(key, Source::Keyboard)
    }
    /// Let go of `key` whoever holds it.
    pub fn remove(&mut self, key: &KeyCode) -> bool {
        self.held.remove(key).is_some()
    }
    pub fn clear(&mut self) {
        self.held.clear();
    }
    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }
    pub fn len(&self) -> usize {
        self.held.len()
    }
    pub fn iter(&self) -> impl Iterator<Item = &KeyCode> {
        self.held.keys()
    }
}

impl IntoIterator for HeldKeys {
    type Item = KeyCode;
    type IntoIter = std::collections::hash_map::IntoKeys<KeyCode, u8>;
    fn into_iter(self) -> Self::IntoIter {
        self.held.into_keys()
    }
}

impl<'a> IntoIterator for &'a HeldKeys {
    type Item = &'a KeyCode;
    type IntoIter = std::collections::hash_map::Keys<'a, KeyCode, u8>;
    fn into_iter(self) -> Self::IntoIter {
        self.held.keys()
    }
}

impl FromIterator<KeyCode> for HeldKeys {
    fn from_iter<I: IntoIterator<Item = KeyCode>>(keys: I) -> Self {
        let mut held = HeldKeys::default();
        for key in keys {
            held.insert(key);
        }
        held
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_stays_held_while_any_device_holds_it() {
        let mut keys = HeldKeys::default();
        assert!(keys.press(KeyCode::Space, Source::Pad));
        assert!(!keys.press(KeyCode::Space, Source::Keyboard));
        assert!(keys.press(KeyCode::KeyW, Source::Keyboard));
        assert_eq!(keys.release_source(Source::Keyboard), vec![KeyCode::KeyW]);
        assert!(keys.held(Action::Jump) && !keys.held(Action::Forward));
        assert!(keys.held_by(&KeyCode::Space, Source::Pad));
        assert!(!keys.held_by(&KeyCode::Space, Source::Keyboard));
        assert!(keys.release(&KeyCode::Space, Source::Pad));
        assert!(keys.is_empty());
    }

    #[test]
    fn ending_a_move_preserves_explicit_holds_on_the_same_and_other_keys() {
        let mut keys = HeldKeys::default();
        keys.press_task(KeyCode::KeyW);
        assert!(keys.held_by(&KeyCode::KeyW, Source::Agent));
        keys.press(KeyCode::KeyD, Source::Agent);
        keys.press(KeyCode::KeyW, Source::Agent);
        keys.release_task(&KeyCode::KeyW);
        keys.release_task(&KeyCode::KeyD);
        assert!(keys.held(Action::Forward) && keys.raw(&KeyCode::KeyD));
        keys.press_task(KeyCode::KeyW);
        assert!(!keys.release(&KeyCode::KeyW, Source::Agent));
        keys.release_task(&KeyCode::KeyW);
        assert!(!keys.held(Action::Forward));
    }

    #[test]
    fn a_script_holds_a_key_by_itself() {
        let mut keys = HeldKeys::default();
        keys.press(KeyCode::KeyW, Source::Agent);
        keys.press(KeyCode::KeyW, Source::Keyboard);
        assert!(!keys.release(&KeyCode::KeyW, Source::Keyboard));
        assert!(keys.held(Action::Forward));
        assert!(keys.release_source(Source::Pad).is_empty());
        assert_eq!(keys.release_source(Source::Agent), vec![KeyCode::KeyW]);
        assert!(!keys.held(Action::Forward));
    }

    #[test]
    fn untagged_inserts_and_removes_act_as_before() {
        let mut keys = HeldKeys::default();
        keys.press(KeyCode::ShiftLeft, Source::Pad);
        assert!(!keys.insert(KeyCode::ShiftLeft), "already held");
        assert!(!keys.held_by(&KeyCode::ShiftLeft, Source::Keyboard));
        assert!(
            keys.remove(&KeyCode::ShiftLeft),
            "remove lets go for everyone"
        );
        assert!(!keys.held(Action::Sneak));
        assert!(keys.release(&KeyCode::KeyA, Source::Keyboard), "never held");
    }
}
