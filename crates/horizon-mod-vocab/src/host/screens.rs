//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;
/// The client host's methods of the `screens` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait ScreensClientHost {
    /// The world-preset editor currently open over Create World, or none.
    #[access(ClientSetup)]
    fn preset_editor(&self) -> Option<PresetEditor>;
    /// A copy of the open preset editor's working dimension stems.
    #[access(ClientSetup)]
    fn preset_editor_dimensions(&self) -> Option<Compound>;
    /// Replace the open editor's working dimension stems. Requires an overworld,
    /// valid dimension ids and type/generator declarations. Returns false outside
    /// the editor or for malformed data; Done commits, Cancel discards the copy.
    /// Interior screen state permits use from the read-only screen input hooks.
    #[access(ClientSetup)]
    fn set_preset_editor_dimensions(&self, dimensions: Compound) -> bool;
    /// Side: client.
    /// The block of the mod screen that is open (`screen`), as the
    /// server named it when the block opened its menu type; None when no mod
    /// screen is open. 401.
    #[access(ClientSetup)]
    fn screen_pos(&self) -> Option<[i32; 3]>;
    /// Side: client.
    /// What the block's mod wrote for the mod screen that is open
    /// (`menu_extra_data` on the server), empty when it wrote nothing;
    /// None when no mod screen is open. The same for a menu `PlayerRef::open_mod_menu`
    /// opened with its `extra`. A copy, so native and wasm read it alike. @API:menu_extra_data@.
    #[access(ClientSetup)]
    fn screen_extra_data(&self) -> Option<Vec<u8>>;
    /// What started this level load, while `screen` is its selected registered
    /// transition screen. None outside the load or for a different screen.
    #[access(ClientSetup)]
    fn dimension_transition_cause(&self, screen: &str) -> Option<DimensionTransitionCause>;
    /// Side: client.
    /// Where the open screen draws outside its `rect`, and where mods draw
    /// over it: the recipe book's panel, the creative tab rows, the active
    /// effects beside the inventory, then whatever `screen_exclusion_areas`
    /// adds. Each is `[x, y, width, height]` in GUI pixels; an empty or
    /// non-finite one is dropped. A mod that lays out its own panels
    /// (a recipe viewer) keeps them clear of these. Under a mod screen
    /// replacing the inventory or creative screen, the stock areas (recipe
    /// book panel, creative tab rows, effects) answer empty because the
    /// stock screen is not drawn; only `screen_exclusion_areas` hook areas
    /// answer, and the replacement declares its own panels through that hook.
    /// Client-side; empty with no screen up.
    #[access(ClientSetup)]
    fn screen_exclusion(&self) -> Vec<[f32; 4]>;
    /// Side: client.
    /// The id of the item in the slot under the pointer on the open container screen
    /// (`AbstractContainerScreen.getHoveredSlot().getItem()`), None over no slot or an empty one.
    #[access(ClientSetup)]
    fn screen_hovered_item(&self) -> Option<ItemKey>;
    /// Side: client.
    /// Where the open container screen puts the slot of menu index `slot` from the next
    /// frame (`Slot.x`, `Slot.y` in GUI pixels from the screen's `rect` top left, its
    /// `leftPos`/`topPos`, to the item's top left corner): where `set_screen_slot` last put
    /// it, else where the screen lays it out. None for a hidden slot, a menu index the open
    /// menu doesn't have, or with no container screen open (the creative inventory and a
    /// native mod's own screen for the menu count as none).
    #[access(ClientSetup)]
    fn screen_slot(&self, slot: usize) -> Option<[f32; 2]>;
    /// Side: client.
    /// Moves the slot of menu index `slot` (`MenuRef::slot_boxes`' order) of the open
    /// container screen to `pos`, or hides it with None, as a Java screen that lays its slots
    /// out again sets `Slot.x`/`Slot.y` or deactivates a slot. `pos` is in `screen_slot`'s
    /// terms. From the next frame the slot (its item, its empty-slot icon and the recipe
    /// book's ghost item) is drawn, hovered, highlighted, clicked, dragged
    /// over and given its tooltip there; a hidden one is none of these. A position outside
    /// the screen's image is allowed, and a click on the slot there is a click on the slot,
    /// not outside the window. The change lasts until the screen closes or another
    /// menu replaces it, and the next open starts from the screen's own layout. Nothing is
    /// sent: the menu, its slot indices and the server keep every slot, so a hidden slot
    /// keeps its item and a shift-click may still fill it, as a deactivated Java slot does.
    /// It takes `&self`, so a screen hook may call it every frame; repeating a slot's current
    /// place changes nothing and costs no layout work. Each refusal changes nothing and is
    /// named by `ScreenSlotRefusal`: `NoScreen`, `NoSuchSlot`, `HiddenAtOpen`, `BadPosition`
    /// and `Unavailable`. Hiding a slot the screen hid when it opened is already so.
    #[access(ClientSetup)]
    fn set_screen_slot(&self, slot: usize, pos: Option<[f32; 2]>) -> Result<(), ScreenSlotRefusal>;
    /// Side: client.
    /// The full item stack in the slot under the pointer on the open container or creative screen
    /// (`AbstractContainerScreen.getHoveredSlot().getItem()`), components included (enchantments,
    /// potion contents, custom name, damage). Covers the inventory/container screen, the creative
    /// inventory tab, and the creative item and search tabs' scrolled catalog slots. Returns `None`
    /// over no slot, an empty slot, the creative trash slot, or when no container or creative
    /// screen is open.
    #[access(ClientSetup)]
    fn screen_hovered_stack(&self) -> Option<ItemStack>;
    /// Side: client.
    /// Requests vanilla's menu background blur for this frame, with a per-frame guard
    /// so blur is applied at most once per frame. Returns true if blur was newly
    /// requested this frame, or false if it was already applied/requested this frame.
    /// API @API:screen_transparent_background@.
    #[access(ClientSetup)]
    fn apply_screen_blur(&self) -> bool;
    /// Side: client.
    /// The user's configured menu background blur radius (`menuBackgroundBlurriness` in options.txt,
    /// usually 0.0 to 10.0; default 5.0). 0.0 means blur is turned off. API @API:screen_transparent_background@.
    #[access(ClientSetup)]
    fn menu_blur_radius(&self) -> f32;
    /// Side: client.
    /// Opens a screen of mod `mod_id`'s own over the world or the title
    /// screen: the screen hooks fire over it as over any other, so the mod
    /// draws it in `screen_render_post` and takes its clicks, scroll, keys and
    /// typing there; the mouse is freed, and Escape closes it (back to the
    /// world, or to the title mode that opened it). Every mod's own
    /// screen has the `ScreenView.id` `mod`, so a mod's screen hooks
    /// check `mod_screen()` is its own before drawing. `mod_id` must be the
    /// calling mod's id. It doesn't pause
    /// a single-player game (as the inventory doesn't). True when it is open:
    /// false while another screen is (or another mod's), over a book, a sign
    /// editor, a dialog or a prompt, while the world loads, and anywhere but
    /// the window's own client (the server thread, a dedicated server). A
    /// gamepad's clicks, wheel and drags reach the mouse hooks as the mouse's do, B and Start ask
    /// the Escape hook first, and the on-screen keyboard types into a focused `widget_text_field`.
    /// Controller activation also reaches `screen_action_pre`.
    #[access(ClientSetup)]
    fn mod_screen_open(&mut self, mod_id: &str) -> bool;
    /// Side: client.
    /// Opens a screen of mod `mod_id`'s own over an open server menu's
    /// container screen without closing the menu: no container-close packet is
    /// sent, and the menu's window id, generation, slots and carried stack
    /// stay. Escape, `close_screen` or `mod_screen_close` returns to the
    /// covered container screen with nothing sent. A server close or another
    /// screen replacing it ends the sub-screen (and any other screen replacing
    /// it ends the menu as it ends a container screen it replaces). One level:
    /// a second call replaces the sub-screen and Escape still returns to the
    /// container screen; calling again for the same `mod_id` returns true with
    /// nothing fired. Refused (false, nothing changed) with no window, on a
    /// guest's behalf, with no player, while a world loads, with no server
    /// menu shown (the world, the player's own inventory, creative), or under
    /// an overlay (book, sign editor, dialog or prompt).
    #[access(WorldOnly)]
    fn mod_screen_open_over_menu(&mut self, mod_id: &str) -> bool;
    /// Side: client.
    /// Closes the calling mod's own screen if it is open and `mod_id` is the
    /// caller's id. Other mods' screens are unaffected.
    #[access(ClientSetup)]
    fn mod_screen_close(&mut self, mod_id: &str);
    /// Side: client.
    /// Grabs (`grab`) or frees the pointer over mod `mod_id`'s own screen,
    /// as the world grabs it: hidden and held in the window, its motion read
    /// with `mod_screen_mouse_motion` instead of turning the player (a mod
    /// screen that looks around a map or a model with the mouse). True when the
    /// pointer is grabbed after the call: false when releasing, when `mod_id`'s
    /// screen is not open, when the window cannot grab it now (it is not
    /// focused), or when the `mouse_grab_pre` hook keeps it free; that wish
    /// is kept, and the pointer is grabbed when the focus returns. Any
    /// change of screen ends the grab, and Escape or
    /// `mod_screen_close` back to the world grabs it for the world as before.
    #[access(WorldOnly)]
    fn mod_screen_grab_pointer(&mut self, mod_id: &str, grab: bool) -> bool;
    /// Side: client.
    /// The motion the grabbed pointer made over mod `mod_id`'s own screen
    /// since that screen opened, summed: `[x, y]` in the raw device units the
    /// world's mouse look turns by (right and down are positive). It doesn't
    /// change while the pointer is free; a mod reads `cursor` then. A mod
    /// keeps the last value and turns by the difference. None when `mod_id`'s
    /// screen is not open.
    #[access(ClientSetup)]
    fn mod_screen_mouse_motion(&self, mod_id: &str) -> Option<[f64; 2]>;
    /// Side: client.
    /// Closes the open screen as its Escape key does: a container screen
    /// closes as the player's container close (`ServerboundContainerClosePacket`
    /// with the menu's id, then the client menu closed), a pause menu closes
    /// to the game, and another screen runs its own close. The sign editor
    /// sends its sign update (`ServerboundSignUpdatePacket`), as Escape does.
    /// The screen hooks fire as for Escape. The death screen does not close
    /// this way. False when no screen is open (or, outside a world, when it
    /// cannot act).
    #[access(WorldOnly)]
    fn close_screen(&mut self) -> bool;
    /// Queues the primary window's normal Quit Game action after the current
    /// hook dispatch. The game follows its usual shutdown path, including
    /// saving and stopping an integrated server when one is open.
    /// Returns true when the request is queued. Returns false for a headless
    /// client, a splitscreen guest, a server, a load phase without client
    /// services, or a quit already queued or in progress.
    ///
    /// Not on wasm: process-wide quit is a native client action.
    #[access(ClientSetup)]
    #[default_on_unavailable]
    fn request_client_quit(&self) -> bool;
    /// Shows the branded loading overlay over the current screen for `desired_ms` milliseconds
    /// starting with its first frame. Its progress runs from zero to full, then the underlying
    /// screen is shown again, without loading resources or a world. Escape or the controller's
    /// Back/Start button dismisses it early.
    /// Returns false for a zero duration, an existing preview, a real load, scripted run or
    /// shutdown, or without the primary window's client (including headless and server contexts).
    ///
    /// Not on wasm: this previews the native loading-overlay style hook. The unavailable host
    /// default is false.
    #[access(ClientSetup)]
    #[default_on_unavailable]
    fn preview_loading_overlay(&self, desired_ms: u32) -> bool;
    /// Side: client.
    /// Opens the player's inventory as the inventory key does: locally, with
    /// no packet (the player menu is always open on the server). Riding a
    /// vehicle with its own inventory sends the open-inventory player command
    /// (`ServerboundPlayerCommandPacket`), as the key does. False with a
    /// screen already open, for a spectator, in a portal transition, or with
    /// no world.
    #[access(WorldOnly)]
    fn open_inventory(&mut self) -> bool;
    /// Side: client.
    /// Opens the pause menu over any screen (`setScreen(new PauseScreen(true))`;
    /// Escape opens it only over the game): the pointer is freed, and in
    /// single-player the world pauses. Replaces any other screen, including a
    /// mod's own, and closes a container and a sign or book editor as Escape
    /// does, the server told. `screen_opening` hears the change as it does Escape.
    /// True when the pause menu is open after the call; false with no local
    /// player, on the death screen and the credits, or when `screen_opening`
    /// kept the current screen.
    #[access(WorldOnly)]
    fn open_pause_screen(&mut self) -> bool;
    /// Side: client.
    /// The sign the sign editor is on, its block position and side; None when
    /// no sign editor is open or outside a world.
    #[access(ClientSetup)]
    fn sign_editor(&self) -> Option<SignEditView>;
    /// Copies the active book or sign overlay's client-visible contents.
    /// None when no such editor is active or a modal prompt covers it.
    #[access(ClientSetup)]
    fn editor_overlay(&self) -> Option<EditorOverlayView>;
    /// Side: client.
    /// Replaces the four lines of the open sign editor, top to bottom, as a
    /// player clearing each line and typing the new one would: each character
    /// is typed in turn, one that signs do not take (a control character, `§`)
    /// is skipped, and so is one that would make the line wider than the sign
    /// allows, while a later, narrower one may still fit. The line with the
    /// cursor stays the same, with the cursor at its end and nothing selected.
    /// Nothing is sent until the editor closes, which sends the lines as usual.
    /// The `screen_char_typed_pre` hook does not fire for these characters.
    /// False, with nothing changed, when no sign editor is open, when something
    /// covers it (a modal prompt, a book, a loading screen or its preview), or
    /// when a line is longer than 384 UTF-16 units, the most the server takes.
    #[access(WorldOnly)]
    fn set_sign_editor_lines(&mut self, lines: [String; 4]) -> bool;
    /// Side: client.
    /// The mod whose own screen is open, if one is (Escape, or another screen
    /// replacing it, closes it).
    #[access(ClientSetup)]
    fn mod_screen(&self) -> Option<&str>;
    /// Side: client.
    /// Name of the active Options page (`"key_binds"`, `"controls"`, `"main"`, etc.)
    /// when `Screen::Options` is open, or `None` when another screen is active.
    #[access(ClientSetup)]
    fn options_page(&self) -> Option<String>;
    /// Side: client.
    /// Opens mod `mod_id`'s own settings page (`Options > Mods > <mod> > Config`)
    /// as the only page of Options over the world; Escape or Done closes it and
    /// returns to the world. A mod may open only its own page. False, opening
    /// nothing, when the mod has no registered settings or any screen other
    /// than the world or Options is up.
    #[access(WorldOnly)]
    fn open_mod_settings(&mut self, mod_id: &str) -> bool;
    /// Side: client.
    /// The open menu's title (the block's name, or the one it was given),
    /// as plain text.
    #[access(ClientSetup)]
    fn screen_title(&self) -> Option<String>;
    /// Side: client.
    /// The last window focus state reported by the window system.
    #[access(ClientSetup)]
    fn window_focused(&self) -> bool;
    /// Side: client.
    /// Whether the resource reload overlay is currently showing: true from a
    /// resource pack reload's start (the player's own selection or a server's
    /// packs) until the overlay is gone (`Minecraft.getOverlay() != null` for a
    /// `LoadingOverlay`). While the overlay covers the window, the world is not
    /// rendered behind it; a mod that cancels the overlay in `reload_overlay`
    /// hides it, so this then reads `false` while the reload is still in
    /// flight. Other overlays (the preview overlay and the startup
    /// overlay) are not a resource reload, so this returns `false` while they
    /// show.
    #[access(ClientSetup)]
    fn reload_overlay_visible(&self) -> bool;
    /// Side: client.
    /// The visible screen's identifier, as used by its render and input hooks.
    #[access(ClientSetup)]
    fn observed_screen_id(&self) -> Option<ScreenId>;
    /// The topmost open screen, including dialogs and prompts, without needing a rendered view.
    /// `None` during normal play or when no screen represented by the screen hooks is open.
    /// A covering screen does not report an underlying screen's menu.
    ///
    /// Available in read-only client hooks, including `Hooks::item_tooltip`. The enchanting
    /// table reports `id == "inventory"` and `menu.as_deref() == Some("minecraft:enchantment")`
    /// on native and wasm alike.
    #[access(ClientSetup)]
    fn current_screen(&self) -> Option<ScreenIdentity>;
    /// The identity of the stock screen a mod's own screen replaced, or the
    /// container screen a mod's own screen covers: the screen that was up when
    /// `screen_opening` answered `ModScreen` or `mod_screen_open_over_menu`
    /// opened over a server menu. It also reports the covered title mode's
    /// id (`title`, `world_select`, ...) while a mod screen covers the title.
    /// `None` while a mod screen opened over the
    /// world is up, and once the mod screen closes, another screen replaces it,
    /// the covered server menu closes, or the player disconnects. The `menu`
    /// field tracks the live menu type where it can be derived.
    #[access(ClientSetup)]
    fn replaced_screen(&self) -> Option<ScreenIdentity>;
    /// Side: client.
    /// Whether a specific key or mouse button is currently held down.
    /// `key` is the vanilla physical key or mouse button name (`key.keyboard.left.shift`,
    /// `key.mouse.left`, `key.mouse.4`, for example).
    /// Unknown names are not down. Modifier combinations use `ClientHost::modifiers`.
    #[access(ClientSetup)]
    fn is_key_down(&self, key: &str) -> bool;
    /// Side: client.
    /// Takes a screenshot as the screenshot key (F2) does (`Screenshot.grab`): the
    /// next frame is read back at the size F2 saves (the game's resolution times the
    /// screenshot quality), the `screenshot` hook runs on it as for F2, so every mod's
    /// screenshot listener sees it, and it is written to the player's `screenshots`
    /// folder under vanilla's file name, with F2's chat line. `Ok` means queued: the
    /// files are written, or the hook cancels them, after the next frame. Unlike F2's,
    /// its files never replace one: each is written to a temporary file and published
    /// only under a name no file has (a name the hook picked that exists keeps the
    /// existing file and reports failure), a failed write leaves no partial file, and
    /// a name the hook picked may create at most one new folder (a deeper one reports
    /// failure). One screenshot runs at a time, and all mods together may write 4 GiB
    /// of screenshots per game session, each counted at its uncompressed size after the
    /// hook (4 bytes a pixel, 6 more for an HDR copy) and at least 1 MiB: about 500 at
    /// 1920 by 1080, and never more than 4096. A capture that would pass the budget is
    /// not written and reports failure. Refused with nothing
    /// queued, by name, as [`ScreenshotError`] lists: one still in progress, the
    /// session's budget used up, no screenshots folder, or no window here. Native and
    /// wasm alike.
    #[access(ClientSetup)]
    fn request_screenshot(&mut self) -> Result<(), ScreenshotError>;
    /// Side: client.
    /// The already selected splash text on the main title screen. None on other
    /// screens, when Hide Splash Texts is enabled, or if no splash was selected.
    /// Still available in the title's render hooks if Pre cancels stock drawing.
    #[access(ClientSetup)]
    #[default_on_unavailable]
    fn title_splash(&self) -> Option<String>;
    /// Side: client.
    /// Holds (`true`) or releases (`false`) new toasts for the calling mod.
    /// While any enabled mod holds toasts, newly queued toasts wait in their
    /// queues without taking a slot, while toasts already on screen finish as
    /// usual. Once the last holding mod releases (or is disabled or unloaded),
    /// queued toasts take free slots in order. Each mod owns its own hold
    /// independently. Returns `false` outside a mod call, for an unknown or
    /// disabled mod, or on a logical server without changing state.
    #[access(ClientSetup)]
    #[default_on_unavailable]
    fn set_toasts_held(&self, held: bool) -> bool;
    /// Side: client.
    /// Shows vanilla's link confirmation screen (`ConfirmLinkScreen`, untrusted) for `url`
    /// over the current screen, so the player can choose to open it in the system browser,
    /// copy it to the clipboard, or cancel and return to the screen underneath. Only `http`
    /// and `https` URLs with a non-empty host and no whitespace or control characters are
    /// accepted; the confirmation screen is always shown before anything opens.
    ///
    /// Returns `true` when the prompt is queued, and `false` without changing anything for
    /// a non-`http`/`https` or malformed URL, while another link confirmation prompt is
    /// already open or queued, on a server, for a splitscreen guest, or in headless mode.
    /// Native and wasm alike.
    #[access(ClientSetup)]
    #[default_on_unavailable]
    fn open_url(&self, url: &str) -> bool;
    /// Side: client.
    /// Opens one of the allowed folders in the desktop's file manager (`Blaze3D.openPath`),
    /// creating the folder first if it does not exist: the calling mod's own `config/<mod id>/`
    /// folder (`ClientFolder::Config`), its own `horizon-mod-data/<mod id>/` folder
    /// (`ClientFolder::Data`), or the player's `screenshots/` folder
    /// (`ClientFolder::Screenshots`).
    ///
    /// Returns `true` when the desktop opener accepts the folder, and `false` without opening
    /// anything on a server, for a splitscreen guest, in headless mode, outside a mod call
    /// (for `Config` and `Data`), or if creating or opening the folder fails. Native and wasm
    /// alike.
    #[access(ClientSetup)]
    #[default_on_unavailable]
    fn open_folder(&self, folder: ClientFolder) -> bool;
}
