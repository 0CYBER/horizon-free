//! Text entry: typed text and the editing keys, into whichever field has
//! focus. The engine side of the on-screen keyboard (spec #14205); the
//! keyboard and the input method reach the same per-screen sinks.

use super::{Game, Screen};
use winit::keyboard::KeyCode;

/// One thing typed at the focused field, in engine terms: no device and
/// no on-screen keyboard named, so an input source can send it later.
pub(super) enum TextEntry<'a> {
    Text(&'a str),
    Backspace,
    Enter,
    /// Chat suggestions: Tab, Up, Down (`CommandSuggestions.keyPressed`).
    Complete,
    Previous,
    Next,
}

impl Game<'_> {
    /// What a text-entry key does: the same as a key of the on-screen keyboard in the field
    /// that has focus. Derives `(key, text)` from `entry` exactly as `pad_osk_output` does:
    /// `Text` gives text, `Backspace` and `Enter` give their `KeyCode`, `Complete/Previous/Next`
    /// keep the chat-only gate (Screen::Chat, no prompt, no editor overlay, then chat_key_code
    /// with Tab, ArrowUp, ArrowDown).
    /// Returns false when the entry was suggestion navigation, a prompt
    /// covered the field, or an editor overlay consumed the key via
    /// `screen_key_pressed`: the caller then leaves the keyboard as it is.
    /// True only permits the pad caller to evaluate its keyboard-closing
    /// rule; it does not mean a sink handled the entry. A mod field's Enter
    /// reaches true whether or not `screen_key_pressed` consumes it, and a
    /// station Enter reaches true without calling the station sink. The
    /// caller sends entry only while a field has focus; nothing here opens
    /// or closes a keyboard.
    /// Built-in fields get their text through `screen_text_typed`, which offers
    /// each printable character to `ScreenEvent.CharacterTyped.Pre` first,
    /// mirroring `ime_commit`; an editor overlay and mod fields keep their own
    /// hook paths (`editor_text_pre` and `screen_chars_typed`).
    pub(super) fn text_entry(&mut self, entry: TextEntry<'_>) -> bool {
        use TextEntry::*;
        match entry {
            Text(t) if self.active_editor_overlay().is_none() && !self.pad_mod_field_focused() => {
                // A cancelled character must not wedge the keyboard open:
                // with nothing left to type this still returns true.
                let Some(left) = self.screen_text_typed(t) else {
                    return true;
                };
                self.text_entry_inner(TextEntry::Text(&left))
            }
            other => self.text_entry_inner(other),
        }
    }

    fn text_entry_inner(&mut self, entry: TextEntry<'_>) -> bool {
        use TextEntry::*;
        let (key, text) = match entry {
            Text(t) => (None, Some(t)),
            Backspace => (Some(KeyCode::Backspace), None),
            Enter => (Some(KeyCode::Enter), None),
            // Chat's suggestions (CommandSuggestions.keyPressed): Tab, Up and Down.
            Complete | Previous | Next => {
                if self.screen == Screen::Chat
                    && !self.prompt_open()
                    && self.active_editor_overlay().is_none()
                {
                    let key = match entry {
                        Complete => KeyCode::Tab,
                        Previous => KeyCode::ArrowUp,
                        _ => KeyCode::ArrowDown,
                    };
                    self.chat_key_code(key, None);
                }
                return false;
            }
        };
        let backspace = key == Some(KeyCode::Backspace);
        if self.dialog_open() {
            // Over whatever else is open. Enter only ends the typing, but for a new line.
            let result = match text {
                Some(t) => {
                    self.dialog_type(t);
                    Ok(())
                }
                None if backspace || self.dialog_typing_lines() => {
                    self.dialog_key(key.expect("a key"), None, None)
                }
                None => Ok(()),
            };
            if let Err(e) = result {
                log::warn!("Horizon: on-screen keyboard: {e}");
            }
        } else if self.prompt_open() {
            // The keyboard can still be up for one poll after a prompt covers its field.
            return false;
        } else if let Some(editor) = self.active_editor_overlay() {
            if key.is_some_and(|key| self.screen_key_pressed(key, false)) {
                return false;
            }
            let text = text.and_then(|text| self.editor_text_pre(text));
            if key.is_some() || text.is_some() {
                self.editor_input(editor, key, text.as_deref());
            }
        } else if self.pad_mod_field_focused() {
            // A mod's own screen hears its typing through the hooks, as the keyboard's.
            match text {
                Some(t) => self.screen_chars_typed(Some(t)),
                None => {
                    self.screen_key_pressed(key.expect("a key"), false);
                }
            }
        } else if self.screen == Screen::Chat && self.title.is_none() {
            match text {
                Some(t) => self.chat_type(t),
                None => self.chat_key_code(key.expect("a key"), None),
            }
        } else if self.screen == Screen::Creative && self.creative_screen.tab().search {
            if backspace {
                self.creative_search_backspace(false);
            } else if key != Some(KeyCode::Enter) {
                self.creative_search_edit(text);
            }
        } else if self.mod_browser_typing() {
            if key != Some(KeyCode::Enter) {
                self.mod_browser_text(text, backspace);
            }
        } else if self.recipe_search_focused() {
            if key != Some(KeyCode::Enter) {
                self.recipe_text(text, backspace);
            }
        } else if self.station_typing() {
            if key != Some(KeyCode::Enter) {
                self.station_text(text, backspace);
            }
        } else if self.screen == Screen::WorldOptions {
            if key != Some(KeyCode::Enter) {
                self.world_options_text(text);
            }
        } else if self.screen == Screen::CommandBlock {
            // Enter is its Done, as on the keyboard.
            match text {
                Some(t) => self.command_block_type(t),
                None => self.command_block_key_code(key.expect("a key"), None, None),
            }
        } else if self.screen == Screen::BlockEditor {
            match text {
                Some(t) => self.block_editor_type(t),
                None => self.block_editor_key_code(key.expect("a key"), None, None),
            }
        } else if self.screen == Screen::Social {
            match text {
                Some(t) => self.social_type(t),
                None if backspace => self.social_backspace(),
                None => {}
            }
        } else if self.screen == Screen::DebugOptions {
            match text {
                Some(t) => self.debug_options_type(t),
                None if backspace => self.debug_options_backspace(),
                None => {}
            }
        } else if self.screen == Screen::Options {
            let result = match text {
                Some(t) => {
                    self.options_type_text(t);
                    Ok(())
                }
                None => self.options_key(key.expect("a key"), None),
            };
            if let Err(e) = result {
                log::warn!("Horizon: on-screen keyboard: {e}");
            }
        } else if self.title_input_active() {
            match key {
                Some(KeyCode::Enter) => {
                    if let Some(t) = self.title.as_mut() {
                        t.confirm_edit();
                    }
                }
                Some(KeyCode::Backspace) => self.title_edit(None, true),
                _ => self.title_edit(text, false),
            }
        }
        true
    }
}
