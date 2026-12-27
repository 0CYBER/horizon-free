//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;
/// The client host's methods of the `client_input` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait ClientInputClientHost {
    /// Side: client.
    /// Right-clicks with these items (at most 64 ids) are mod `mod_id`'s; a later call replaces the list.
    #[access(WorldOnly)]
    fn claim_items(&mut self, mod_id: &str, ids: &[String]);
    /// Side: client.
    /// Mod `mod_id`'s events since its last poll (at most 256 wait).
    #[access(WorldOnly)]
    fn poll(&mut self, mod_id: &str) -> Vec<ModEvent>;
    /// Side: client.
    /// Where the mouse is, in GUI pixels.
    #[access(ClientSetup)]
    fn cursor(&self) -> [f32; 2];
    /// Side: client.
    /// `GLFW.glfwSetCursorPos` from a screen (Create's `ValueSettingsScreen.setCursor`): moves the
    /// pointer to `at`, in GUI pixels as `cursor` reads them, while a screen is open and the
    /// pointer is free. `cursor` reads `at` at once. The move itself comes after the running
    /// hook, before the next input or frame, as the cursor-position callback vanilla's
    /// `MouseHandler` then gets: until then the screens' `screen.mouse` is where the pointer was,
    /// then the next screen mouse events (a drag, if a button is held) and
    /// `screen_render_post`'s `screen.mouse` are at `at`. The window's pointer goes to `at` times
    /// the GUI scale in window pixels, while the window has the focus (as GLFW's), and not in an
    /// agent's run (`--offscreen`, a window no one has clicked), which moves the game's pointer
    /// only. False, with nothing moved, when no screen is open, while a mod screen grabs the
    /// pointer (`mod_screen_grab_pointer`), for a splitscreen player without the mouse, and for a
    /// coordinate that is not finite. Going back to the world before the move is made (it grabs
    /// the pointer) cancels it; a screen that replaced the screen gets it, as vanilla's free
    /// pointer stays where it is from screen to screen.
    #[access(ClientSetup)]
    fn set_pointer(&self, at: [f32; 2]) -> bool;
    /// Whether the mouse pointer is grabbed (`MouseHandler.mouseGrabbed`):
    /// held and hidden in the window, turning the player in the world or read
    /// by a grabbing mod screen, as opposed to free over a screen or after
    /// `set_mouse_grabbed(false)`.
    #[access(ClientSetup)]
    fn mouse_grabbed(&self) -> bool;
    /// Side: client.
    /// Grabs (`grabbed`) or releases the pointer in the world, as vanilla's
    /// `MouseHandler.grabMouse` and `releaseMouse` do when a screen closes or
    /// opens: hidden and held in the window, or free and visible, with the
    /// game's cursor put at the window's centre either way. Grabbing needs
    /// no screen open (a mod's own screen keeps `mod_screen_grab_pointer`),
    /// a player, and the window's focus here and now, and it asks the
    /// `mouse_grab_pre` hook first: a grab the window cannot take now or the
    /// hook keeps free is asked again when the focus returns. Releasing also
    /// ends a grabbing mod screen's grab and cancels the regrab owed on the
    /// focus's return. True when the pointer is grabbed after the call:
    /// false when releasing, when a screen is open or the title is up, for a
    /// splitscreen player without the mouse, and when the grab did not take.
    #[access(WorldOnly)]
    fn set_mouse_grabbed(&mut self, grabbed: bool) -> bool;
    /// Side: client.
    /// The saved key and modifiers for an owner-bound registration, or its declared default.
    #[access(ClientSetup)]
    fn mod_key(&self, mod_id: &str, name: &str) -> Option<(String, ClientModifiers)>;
    /// Side: client.
    /// Whether mod `mod_id`'s registered mapping `id` is held (`KeyMapping.isDown`): its key or
    /// mouse button is down and its conflict context and modifiers are active. False for an
    /// unregistered id.
    #[access(ClientSetup)]
    fn is_down(&self, mod_id: &str, id: &str) -> bool;
    /// Side: client.
    /// Takes one click off mod `mod_id`'s registered mapping `id` (`KeyMapping.consumeClick`):
    /// true when it had one. A press, each auto-repeat while its key is held, and a mouse press
    /// add one, with no screen open and its conflict context and modifiers active, from the
    /// window or the control socket alike; a screen opening drops them all. False for an
    /// unregistered id.
    #[access(ClientSetup)]
    fn consume_click(&mut self, mod_id: &str, id: &str) -> bool;
    /// Side: client.
    /// Whether a screen's key event is mod `mod_id`'s registered mapping `id` (`KeyMapping.matches`,
    /// NeoForge's `isActiveAndMatches`): pass the `key` and `modifiers` of the event, such as
    /// `screen_key_pressed_post`'s. True when the mapping is bound to `key`, its conflict context is
    /// active (`Gui` while a screen is open, `InGame` while none is, `Universal` always) and the
    /// modifiers it is bound with are held; a `Gui` mapping bound with none wants no shift, control
    /// or alt held. This is how a `Gui` mapping is read: `consume_click` and `is_down` answer only
    /// with no screen open. False for an unbound mapping and an unregistered id.
    #[access(ClientSetup)]
    fn key_mapping_matches(&self, mod_id: &str, id: &str, key: &str, modifiers: u32) -> bool;
    /// Side: client.
    /// `key_mapping_matches` for a mouse event (`KeyMapping.matchesMouse`): pass the `button`
    /// (GLFW's index: 0 left, 1 right, 2 middle) and `modifiers` of the event, such as
    /// `screen_mouse_button_pressed_pre`'s.
    #[access(ClientSetup)]
    fn key_mapping_matches_mouse(
        &self,
        mod_id: &str,
        id: &str,
        button: i32,
        modifiers: u32,
    ) -> bool;
    /// Side: client.
    /// Playing, with nothing over the world: keys and zoom apply.
    #[access(ClientSetup)]
    fn playing(&self) -> bool;
    /// Side: client.
    /// A vanilla mapping (`key.forward`, `key.jump`, `key.attack`…): whether
    /// it is held (`KeyMapping.isDown`), and its key's name as Controls shows
    /// it. `Ok(None)` for a mapping it doesn't answer for. Refuses an invalid
    /// label with [`TextFormError`], including components deeper than 512 nodes.
    #[access(ClientSetup)]
    fn mapping(&self, name: &str) -> Result<Option<KeyMapping>, TextFormError>;
    /// Side: client.
    /// Whether the key or mouse button a vanilla mapping (`key.forward`, `key.jump`,
    /// `key.attack`…) is currently bound to is physically held down. Follows the
    /// player's current binding and ignores the toggle option, conflict context,
    /// modifiers, and any [`ClientHost::set_mapping_down`] write. `Ok(None)` for a
    /// mapping [`ClientHost::mapping`] does not answer for (a mod's own mappings are
    /// read with [`ClientHost::is_down`]); `Ok(Some(false))` when bound to no key.
    /// Returns [`LevelReadError::Unavailable`] when called in a phase where client
    /// input is unavailable.
    #[access(ClientSetup)]
    fn mapping_physical_down(&self, name: &str) -> Result<Option<bool>, LevelReadError>;
    /// Side: client.
    /// Every registered key mapping across Minecraft vanilla controls, Horizon built-ins,
    /// and loaded mods, with translated labels, current/default keys, modifiers, and conflict scenes.
    #[access(ClientSetup)]
    fn all_keybinds(&self) -> Vec<RegisteredKeyBind>;
    /// Side: client.
    /// Rebinds a mapping (`owner == ""` for Vanilla/Horizon id like `"key.forward"`;
    /// non-empty `owner` for a mod's registration id), saves settings, and syncs live bindings.
    /// Returns `false` if `owner`/`id` is unknown or `key` is not a valid key/mouse name.
    #[access(ClientSetup)]
    fn set_keybind(&mut self, owner: &str, id: &str, key: &str, modifiers: u32) -> bool;
    /// Side: client.
    /// The touch layout mode the player saved; the game always loads one,
    /// defaulting when no file exists.
    #[access(ClientSetup)]
    fn touch_mode(&self) -> Option<TouchMode>;
    /// Side: client.
    /// The calling mod's touch buttons as the game merged them into the layout, with
    /// effective placements for the current mode. A button whose key is unassigned
    /// reads back as not visible; a button the merge dropped (a duplicate key, over
    /// the 32-button cap, or a token the layout does not know) is not listed.
    #[access(ClientSetup)]
    fn touch_buttons(&self, mod_id: &str) -> Vec<TouchButtonView>;
    /// Side: client.
    /// Holds the vanilla gameplay mapping `key` down or lets it go (`KeyMapping.setDown`): the
    /// held state its key gives it, without the click a press adds. `key` is a mapping of the
    /// movement, gameplay or inventory category (`key.attack`, `key.use`, `key.sprint`,
    /// `key.forward`, `key.hotbar.1`...); a toggled mapping (sneak, sprint, attack, use with their
    /// toggle option on) flips on `true`, as `ToggleKeyMapping.setDown` does. The client tick's
    /// key step acts on it with all its checks: a held use repeats every four ticks, a held attack
    /// goes on breaking the block. With a screen or overlay open a press does nothing, and opening
    /// one lets go of every mapping, as `KeyMapping.releaseAll` does. `key_mapping_pre` is not
    /// asked: it is about physical keys.
    #[access(WorldOnly)]
    fn set_mapping_down(&mut self, key: &str, down: bool) -> Result<(), MappingError>;
    /// Side: client.
    /// Adds one click to the vanilla gameplay mapping `key` (`KeyMapping.click`), as a press of
    /// its key does: the attack, use or pick a click starts on a subsequent client tick, through the
    /// checks of `startAttack` and `startUseItem` (the miss cooldown, busy hands, the item, the
    /// target under the crosshair) and the packets the player's own click sends; the hotbar slot,
    /// drop, inventory or hand swap of the inventory keys. With a screen or overlay open the click
    /// is dropped, as `KeyMapping.releaseAll` drops it. `interaction_key_mapping_triggered` fires
    /// at the action as for the player's click; `key_mapping_pre` is not asked.
    /// Queued actions drain oldest first, at most 64 entries per queue per drain, with at most
    /// 1024 pending. Excess entries wait for later drains (normally later client ticks); hotbar
    /// selection can drain more than once per tick. A full queue refuses the new entry and returns
    /// normally, logging only its first refusal for that queue's lifetime. These bounds also apply
    /// to physical input queued through the same routes.
    #[access(WorldOnly)]
    fn click_mapping(&mut self, key: &str) -> Result<(), MappingError>;
    /// Side: client.
    /// Milliseconds on the game's own clock (`Util.getMillis`), counting from the game's start:
    /// what a text field's cursor blinks by and what tells a double click from two clicks.
    /// Only differences between two readings mean anything.
    #[access(ClientSetup)]
    fn millis(&self) -> u64;
    /// Side: client.
    /// The current window modifier keys in the same GLFW encoding as input hooks.
    /// Cleared when the window loses focus; available even outside a world.
    #[access(ClientSetup)]
    fn modifiers(&self) -> ClientModifiers;
    /// Side: client.
    /// The clipboard's text (`KeyboardHandler.getClipboard`), empty when it holds none,
    /// while a native mod handles a key, mouse or typed-text event. None at any other
    /// moment (a tick, a frame, a packet), on a server, or from a Wasm mod, which has
    /// no system clipboard access even during input callbacks: a wasm build of a mod
    /// has no such method, so calling it fails to compile.
    #[cfg(not(target_arch = "wasm32"))]
    #[access(ClientSetup)]
    fn clipboard_text(&self) -> Option<String>;
    /// Side: client.
    /// Puts `text` on the clipboard (`KeyboardHandler.setClipboard`) on the same terms as
    /// [`Self::clipboard_text`]. False, with nothing copied, when unavailable (including
    /// for Wasm mods, whose build has no such method); empty text copies nothing, as vanilla's.
    #[cfg(not(target_arch = "wasm32"))]
    #[access(ClientSetup)]
    fn set_clipboard_text(&self, text: &str) -> bool;
}
