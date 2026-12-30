//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;
/// The client host's methods of the `client_options` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait ClientOptionsClientHost {
    /// Side: client.
    /// A snapshot of the current input preferences.
    #[access(ClientSetup)]
    fn input_options(&self) -> ClientInputOptions;
    /// Side: client.
    /// A snapshot of the current graphics preferences.
    #[access(ClientSetup)]
    fn graphics_options(&self) -> ClientGraphicsOptions;
    /// Side: client.
    /// A snapshot of the current GUI and accessibility preferences. Its
    /// `gui_scale` is only the option, where 0 means automatic; read
    /// [`Self::gui_scale`] for the scale the window applies.
    #[access(ClientSetup)]
    fn gui_options(&self) -> ClientGuiOptions;
    /// Side: client.
    /// The GUI scale in effect (`Window.getGuiScale`), at least 1; none on a
    /// server or when no window exists. Vanilla's `Window.calculateScale`
    /// resolves it from the GUI Scale option and the window size: the option is
    /// a maximum (0 = automatic, not a guarantee), and with the Unicode font
    /// forced an odd result is raised by one. This read returns the scale the
    /// window applies, never a separate recomputation. Divide
    /// [`Self::window_size`] by this scale, rounding up, for the GUI-scaled
    /// width and height (`Window.getGuiScaledWidth/Height`).
    #[access(ClientSetup)]
    fn gui_scale(&self) -> Option<u32>;
    /// Side: client.
    /// The window's framebuffer size in physical pixels (`Window.getWidth` /
    /// `getHeight`), independent of GUI scale; none on a server or when no
    /// window exists. Readable at any time and matches the physical size
    /// reported by `window_resize`.
    #[access(ClientSetup)]
    fn window_size(&self) -> Option<[u32; 2]>;
    /// Camera tilt strength when hurt (`Options.damageTiltStrength`), from 0
    /// (off) to 1 (full vanilla tilt). Read through this call rather than
    /// [`Self::gui_options`], whose wire layout never changes for a new option.
    #[access(ClientSetup)]
    fn damage_tilt_strength(&self) -> f64;
    /// The Clouds option (`Options.cloudStatus`): 0 off, 1 fast, 2 fancy.
    /// API @API:cloud_options@.
    #[access(ClientSetup)]
    fn cloud_status(&self) -> i32;
    /// Sets the Clouds option as the Options screen would, numbered as
    /// [`Self::cloud_status`] reads it, and saves it. `false`, changing nothing, for any
    /// other number. API @API:cloud_options@.
    #[access(ClientSetup)]
    fn set_cloud_status(&mut self, status: i32) -> bool;
    /// The Texture Filtering option (`Options.textureFiltering`): 0 none, 1 RGSS,
    /// 2 anisotropic. API @API:cloud_options@.
    #[access(ClientSetup)]
    fn texture_filtering(&self) -> i32;
    /// Sets the Texture Filtering option as the Options screen would, numbered as
    /// [`Self::texture_filtering`] reads it, and saves it. `false`, changing nothing, for
    /// any other number. API @API:cloud_options@.
    #[access(ClientSetup)]
    fn set_texture_filtering(&mut self, filtering: i32) -> bool;
    /// `Options.darkMojangStudiosBackground`: the dark loading screen theme
    /// (when false, the stock branded overlay and loading screens stay bright).
    /// Read it from `level_loading_style` to match the option at render time.
    #[access(ClientSetup)]
    fn dark_mojang_studios_background(&self) -> bool;
    /// Side: client.
    /// Whether the Toggle Attack option is on (`Options.toggleAttack`): `key.attack` then latches
    /// on each press instead of being held. Read it before releasing a mapping you pressed with
    /// `set_mapping_down`, which does not release a toggling key. Read through this call because
    /// [`ClientInputOptions`]' wire layout never changes for a new option.
    #[access(ClientSetup)]
    fn toggle_attack(&self) -> bool;
    /// Side: client.
    /// Whether the Toggle Use option is on (`Options.toggleUse`): `key.use` then latches on each
    /// press instead of being held. See [`Self::toggle_attack`].
    #[access(ClientSetup)]
    fn toggle_use(&self) -> bool;
    /// Side: client.
    /// A snapshot of the current chat preferences.
    #[access(ClientSetup)]
    fn chat_options(&self) -> ClientChatOptions;
    /// Side: client.
    /// A snapshot of the current audio preferences.
    #[access(ClientSetup)]
    fn audio_options(&self) -> ClientAudioOptions;
    /// Side: client.
    /// The player's resource packs (`PackRepository.getAvailablePacks` and `getSelectedPacks`):
    /// first the ones that are on, from the lowest priority to the highest, then the others by
    /// id. Reads the pack folder and every pack's metadata each time, so call it when a screen
    /// opens, not every frame. Inside `add_pack_finders` the packs that mods add are left out.
    #[access(ClientSetup)]
    fn resource_packs(&mut self) -> Vec<ResourcePackInfo>;
    /// Side: client.
    /// Applies one validated vanilla option change, as the Options screen would:
    /// range and choice checks, the same live side effects (GUI scale, render
    /// distance, fullscreen, VSync, audio), and the normal `options.txt` save.
    /// Only the named option changes; every other option keeps its value. A
    /// refused value leaves the option unchanged and returns [`ClientOptionError`].
    #[access(ClientSetup)]
    fn set_client_option(
        &mut self,
        option: ClientOption,
        value: ClientOptionValue,
    ) -> Result<(), ClientOptionError>;
    /// Side: client.
    /// The live glyph for a vanilla gameplay mapping id such as `key.jump` or `key.attack`.
    /// Uses the last input method and that device's current binding. Returns `None` for unknown or
    /// unbound actions, including actions without a button binding in controller mode.
    #[access(ClientSetup)]
    #[default_on_unavailable]
    fn input_glyph(&self, action: &str) -> Option<InputGlyph>;
    /// Side: client.
    /// The live keyboard/mouse glyph for `mod_id`'s registered mapping `id`, modifiers included.
    /// Returns `None` for unknown or unbound mappings and in controller mode (registered key
    /// mappings have no controller binding).
    #[access(ClientSetup)]
    #[default_on_unavailable]
    fn mod_input_glyph(&self, mod_id: &str, id: &str) -> Option<InputGlyph>;
    /// Side: client.
    /// The glyph for an explicit vanilla physical key or mouse name (`key.keyboard.r`,
    /// `key.mouse.left`, etc.), independent of which device was used last. Unknown names are `None`.
    #[access(ClientSetup)]
    #[default_on_unavailable]
    fn key_input_glyph(&self, key: &str) -> Option<InputGlyph>;
    /// Side: client.
    /// The glyph for a physical button on this player's controller, using the selected artwork
    /// family. Does not map Nintendo letters to gameplay roles. Returns `None` if no controller
    /// is available or controllers are disabled.
    #[access(ClientSetup)]
    #[default_on_unavailable]
    fn controller_input_glyph(&self, button: ControllerButton) -> Option<InputGlyph>;
    /// Side: client.
    /// Whether fullbright is on as the player sees it: Horizon's extra that draws the
    /// world at full light, unless the server this window plays on holds it off
    /// (`settings.fullbright_held`: another's server, #3823/#14335). In single player, as a
    /// LAN host and in a replay it is the extra's own switch.
    #[access(ClientSetup)]
    fn fullbright(&self) -> bool;
    /// Side: client.
    /// Turns fullbright on or off, saved with the rest of the settings as the Video
    /// settings' switch does; the next frame draws it. `false`, changing nothing, where
    /// [`Self::fullbright`] is held off by the server.
    #[access(ClientSetup)]
    fn set_fullbright(&mut self, on: bool) -> bool;
    /// Side: client.
    /// Whether a shader pack is active in the current world (`IrisApi.isShaderPackInUse()`).
    /// Returns `false` on the title screen (when no world is active) or when no shader pack is
    /// loaded.
    #[access(ClientSetup)]
    fn shader_pack_active(&self) -> bool;
}
