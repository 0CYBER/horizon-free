//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;
/// The server host's methods of the `menus` area, implemented by the game and reached through [`ServerHost`].
#[horizon_mod_api_macros::host_area]
pub trait MenusServerHost {
    /// Side: server.
    /// Opens a chest menu of `rows` rows (1 to 6) titled `title` for the
    /// player, showing `items` (by slot, padded with empty ones), in place of
    /// the menu they had open: its window id, a new one each time
    /// (`ServerPlayer.openMenu`). The old menu closes as a close does, its
    /// cursor stack going back to the player's inventory; `replace` says
    /// whether the client is first sent a close for it
    /// (`MenuProvider.shouldTriggerClientSideContainerClosingOnOpen`).
    /// `MenuReplace::InPlace` changes the title and rows without the client
    /// centring the mouse again. Packets for the old window are ignored. The
    /// items of an open menu change through its slots (`menu`), not by
    /// opening it again. An icon's count may be up to 9999. Above the item's
    /// stack limit it is only the number drawn over the slot: the menu holds a
    /// stack at the limit, so `menu` reads and transactions see no more than
    /// that. The item, its components and its damage face the ordinary checks.
    #[access(WorldOnly)]
    #[display_counts]
    fn open_menu(
        &mut self,
        uuid: u128,
        rows: u8,
        title: Text,
        items: Vec<Option<ItemStack>>,
        replace: MenuReplace,
    ) -> Result<Option<i32>, StackWriteError>;
    /// Side: server.
    /// `open_menu` for a hopper's menu (`minecraft:hopper`: five slots in a row, titled
    /// `title`), which Paper's `InventoryType.HOPPER` opens. `items` are by slot, padded with
    /// empty ones and cut at five; everything else, the window id, `replace`, the clicks that go
    /// to `menu_clicked` and the writes through `menu`, is as for `open_menu`.
    #[access(WorldOnly)]
    #[display_counts]
    fn open_hopper_menu(
        &mut self,
        uuid: u128,
        title: Text,
        items: Vec<Option<ItemStack>>,
        replace: MenuReplace,
    ) -> Result<Option<i32>, StackWriteError>;
    /// Side: server.
    /// `open_menu` for a dispenser's or dropper's menu (`minecraft:generic_3x3`: nine slots in a
    /// square), which Paper's `InventoryType.DISPENSER` and `DROPPER` open. `items` are by slot,
    /// padded with empty ones and cut at nine; everything else is as for `open_menu`.
    #[access(WorldOnly)]
    #[display_counts]
    fn open_dispenser_menu(
        &mut self,
        uuid: u128,
        title: Text,
        items: Vec<Option<ItemStack>>,
        replace: MenuReplace,
    ) -> Result<Option<i32>, StackWriteError>;
    /// The menu `open_menu` opened that the player has open as window
    /// `window` (the window id `open_menu`, `menu_clicked` and `menu_closed`
    /// give). Its slots are written as `ItemPlace::MenuSlot` in a
    /// transaction, and the client is sent each changed slot with the next
    /// tick's container sync (`AbstractContainerMenu.broadcastChanges`), as
    /// for any open menu. None for another window, a menu the game opened, or
    /// a player who isn't here.
    #[access(WorldOnly)]
    fn menu(&self, uuid: u128, window: i32) -> Option<MenuRef>;
    /// Side: server.
    /// Read the final slots of the native menu this `menu_closed` callback names.
    /// Use its `uuid` and `window` even if the player has already left. Outside that
    /// callback or for another pair the result is `None`. Only the menu's own slots
    /// are included, in order, with `None` for empty ones. The player's inventory,
    /// cursor and counts drawn over icons are excluded. This is a read-only snapshot.
    /// Reading it again never moves a stack or looks up a replacement menu.
    #[access(WorldOnly)]
    fn closed_menu_contents(&self, uuid: u128, window: i32) -> Option<Vec<Option<ItemStack>>>;
    /// Side: server.
    /// Closes the player's native menu (a `menu_closed` follows).
    #[access(WorldOnly)]
    fn close_menu(&mut self, uuid: u128);
    /// Side: server.
    /// Replaces everything the player's open `open_menu` menu `window` shows with `items` (by
    /// slot, padded with empty ones, extra ones dropped, as `open_menu` takes them) and sends
    /// it at once as one `ClientboundContainerSetContentPacket`
    /// (`AbstractContainerMenu.sendAllDataToRemote`), without reopening the menu: the title,
    /// the cursor and the screen stay. Writing slots through `menu` sends each changed slot with
    /// the next tick's sync instead; this is the whole-contents form, for a page turned or a
    /// list rebuilt. Each refusal sends nothing and changes nothing, and is named by
    /// `MenuItemsRefusal`: `Client`, `NoPlayer` (no placed player of that UUID), `NotOpen`
    /// (`window` is not their open `open_menu` menu) and `Stack` (a stack the game's item
    /// conversion refuses). A count above the item's limit is drawn and not held, as for
    /// `open_menu`.
    #[access(WorldOnly)]
    #[display_counts]
    fn menu_set_items(
        &mut self,
        uuid: u128,
        window: i32,
        items: Vec<Option<ItemStack>>,
    ) -> Result<(), MenuItemsRefusal>;
}
/// The client host's methods of the `menus` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait MenusClientHost {
    /// Side: client.
    /// The local player in a logged-in client world.
    #[access(ClientSetup)]
    fn local_player(&self) -> Option<PlayerRef>;
    /// Side: client.
    /// The live menu shown by the current container screen (including the normal player
    /// inventory), or `None` without a supported open container screen. The creative
    /// screen is excluded, both stock and replaced: its tab slots cannot be addressed
    /// by normal menu clicks. For creative, read the catalog through the player's
    /// container menu handle (`local_player` then `container_menu`).
    #[access(WorldOnly)]
    fn screen_menu(&self) -> Option<MenuRef>;
}
/// The handles' reads of the `menus` area, implemented by the game and reached through [`Backend`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait MenusBackend {
    /// Side: server.
    /// Container id (0 for the player's inventory menu).
    #[access(WorldOnly)]
    fn menu_container_id(&self, menu: MenuRef) -> Option<i32>;
    /// Side: both.
    /// Synchronized state id (`AbstractContainerMenu.getStateId`): on a client, the state of
    /// the last `ContainerSetContent` or `ContainerSetSlot` the server sent for this menu's
    /// window (a sync for the inventory menu while another menu is open does not change the
    /// open menu's value); on a server, the open menu's counter or the inventory menu's for
    /// window 0. None for a stale, foreign or closed menu handle.
    #[access(WorldOnly)]
    fn menu_state_id(&self, menu: MenuRef) -> Option<i32>;
    /// Side: both.
    /// Registry menu type; the inventory and mount menus have no MenuType in vanilla.
    /// The outer None means an unavailable menu.
    #[access(WorldOnly)]
    fn menu_kind(&self, menu: MenuRef) -> Option<Option<String>>;
    /// Side: both.
    /// Number of slots in AbstractContainerMenu.slots.
    #[access(WorldOnly)]
    fn menu_slot_count(&self, menu: MenuRef) -> Option<usize>;
    /// Side: both.
    /// Full stack at a menu index. Outer None means unavailable or out of
    /// range; Some(None) means an empty slot. `slot` is the slot's position in the menu's slot
    /// list, vanilla's `Slot.index`, the number container click packets carry; vanilla has no other
    /// player-visible slot number. `menu_slot_backing` gives the index inside the backing container.
    #[access(WorldOnly)]
    fn menu_slot(&self, menu: MenuRef, slot: usize) -> Option<Option<ItemStack>>;
    /// Side: both.
    /// Carried (cursor) stack; outer None means unavailable.
    #[access(WorldOnly)]
    fn menu_carried(&self, menu: MenuRef) -> Option<Option<ItemStack>>;
    /// Side: both.
    /// The storage menu slot `slot` shows (`Slot.container` and `getContainerSlot`): the
    /// player's inventory by `ENTITY_ITEMS` index (`InventoryMenu`'s armour slots 5..9 go head
    /// to feet), a block entity's or an entity's slot, the ender chest's, the crafting grid's
    /// or a mod's chest menu's. On a client it answers: the inventory menu in full, and for
    /// other container menus only the player's slots (container slots are `None` because
    /// their backing identity is not known client side).
    #[access(WorldOnly)]
    fn menu_slot_backing(&self, menu: MenuRef, slot: usize) -> Option<MenuSlotBacking>;
    /// Side: both.
    /// Total capacity for `stack` in menu slot `slot` (`Slot.mayPlace` and
    /// `Slot.getMaxStackSize`), including the item's own stack cap. This is not
    /// remaining space. `Some(0)` means insertion is refused, not necessarily
    /// that the slot is a result. `None` means unavailable or out of range; on
    /// the client this is a prediction for the open container screen.
    #[access(WorldOnly)]
    fn menu_slot_holds(&self, menu: MenuRef, slot: usize, stack: &ItemStack) -> Option<u32>;
    /// Side: both.
    /// Whether menu slot `slot` gives up what it holds (`Slot.mayPickup`): bound armour stays
    /// on outside creative. `None` means unavailable or out of range; on the client this is a
    /// prediction for the open container screen.
    #[access(WorldOnly)]
    fn menu_slot_gives(&self, menu: MenuRef, slot: usize) -> Option<bool>;
}
/// The handles' client reads of the `menus` area, implemented by the game and reached through [`ClientBackend`].
// hidden: a handle's backend, reached through `ClientBackend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait MenusClientBackend {
    /// Side: client.
    /// The open inventory or creative screen's slot boxes in menu slot order
    /// (`AbstractContainerScreen.leftPos`/`topPos` plus each `Slot.x`/`Slot.y`, 16x16). A box
    /// is `[x, y, width, height]` in GUI pixels, with `None` for a hidden slot.
    /// On the creative screen, answers for `InventoryMenu`'s 46 slots at the selected tab's
    /// positions (inventory tab: armour `5..=8`, main `9..=35`, hotbar `36..=44`, offhand `45`,
    /// with crafting `0..=4` as `None`; item and search tabs: hotbar `36..=44` only).
    /// Returns `None` for a stale menu, another screen, or an inventory covered
    /// by the recipe book. The boxes follow the actual layout, including GUI
    /// scale and the recipe book's horizontal offset.
    #[access(WorldOnly)]
    fn menu_slot_boxes(&self, menu: MenuRef) -> Option<Vec<Option<[f32; 4]>>>;
    /// Side: client.
    /// The open creative screen's 9x5 catalog cells in row-major order (left to
    /// right, then top to bottom), as `(box, stack)` pairs.
    ///
    /// Each box is `[x, y, width, height]` in GUI pixels (`leftPos + 9 + col*18`,
    /// `topPos + 18 + row*18`, 16x16), under the same conventions as
    /// [`MenuRef::slot_boxes`]. Each stack is the entry at `first_row * 9 + cell`
    /// of the selected tab's scrolled list (components included), or `None` for
    /// an empty cell or one past the end of the list.
    ///
    /// Returns `Some(vec![])` on the creative inventory tab, which shows no
    /// catalog grid. Also answers when a mod screen replaces the creative screen.
    /// Returns `None` for a stale or foreign menu, any screen other than creative
    /// or a mod screen replacing it, or when no window is open.
    #[access(WorldOnly)]
    fn menu_creative_catalog(&self, menu: MenuRef) -> Option<Vec<([f32; 4], Option<ItemStack>)>>;
    /// Side: client.
    /// Slot roles from the client layout and content menu declaration, in menu order.
    /// The length equals `slot_count`. Unknown roles are `Other`; these describe
    /// neither server backing nor rules for accepting items. Returns `None` outside
    /// a world, without an open menu, for stale/foreign menus or missing content types.
    /// Game types with no known slot count return `None`; workstations without
    /// classified layouts give all `Other` when their count is known. Creative returns the underlying inventory menu, not tab wrappers:
    /// read the screen type to distinguish them. Answers under a mod screen replacing
    /// the inventory or creative screen. Stable until the menu changes.
    /// Built per call with one Vec allocation and a table lookup; cache for the menu.
    #[access(WorldOnly)]
    fn menu_slot_kinds(&self, menu: MenuRef) -> Option<Vec<MenuSlotKind>>;
    /// Side: client.
    /// The menu index under the current GUI pointer, using the screen's own hit test
    /// (`AbstractContainerScreen.getHoveredSlot`). Hidden slots, creative tabs,
    /// a menu covered by the recipe book, and stale or foreign menus return `None`.
    /// Works whether the slot holds a stack or not.
    #[access(WorldOnly)]
    fn menu_hovered_slot(&self, menu: MenuRef) -> Option<usize>;
    /// Side: client.
    /// Registry name of the inventory screen's menu, or `inventory` for the player.
    /// Excludes creative, mount and station screens and stale handles.
    #[access(WorldOnly)]
    fn menu_inventory_type(&self, menu: MenuRef) -> Option<String>;
    /// Side: client.
    /// Creative catalog position of the stack, including its components.
    #[access(WorldOnly)]
    fn menu_creative_order(&self, menu: MenuRef, stack: &ItemStack) -> Option<usize>;
    /// Side: client.
    /// Effective stack limit, including component overrides and stack hooks.
    #[access(WorldOnly)]
    fn menu_stack_limit(&self, menu: MenuRef, stack: &ItemStack) -> Option<u32>;
    /// Side: client.
    /// How many slots the client's active container quick-craft drag (`inv_drag`) currently
    /// spans, or `Some(0)` when no quick-craft drag is active. Returns `None` outside a
    /// live client container menu, on the creative screen, or for a stale menu.
    #[access(WorldOnly)]
    fn menu_quick_craft_slot_count(&self, menu: MenuRef) -> Option<usize>;
    /// Side: client.
    /// The local player's open merchant menu's offers, copied in display order
    /// (`MerchantMenu.getOffers`): the latest `ClientboundMerchantOffersPacket` the server
    /// sent for it (`MerchantMenu.setOffers`), what the merchant screen shows. Includes both
    /// payments, the result with its components, and the synchronized stock and price data;
    /// an offer the server sent out of stock has its uses at its maximum. Use
    /// [`MerchantOffer::cost_a_count`] for the adjusted first payment. Reading does not
    /// select or take a trade or send a packet.
    ///
    /// `Ok(None)` means the menu is stale, foreign, closed, or not a merchant menu.
    /// An open merchant menu without offers returns `Ok(Some(Vec::new()))`.
    /// Returns [`LevelReadError::Unavailable`] when the phase or backend cannot supply the
    /// read, or an offer cannot be converted to an API value.
    #[access(WorldOnly)]
    fn menu_merchant_offers(
        &self,
        menu: MenuRef,
    ) -> Result<Option<Vec<MerchantOffer>>, LevelReadError>;
    /// Side: client.
    /// The selected offer index of the local player's open merchant menu
    /// (`MerchantContainer`'s selection hint, set when the player picks a
    /// trade on the merchant screen): an index into the offers
    /// [`MenuRef::merchant_offers`] returns, in the same display order.
    /// Reading does not select or take a trade or send a packet.
    ///
    /// `Ok(None)` means the menu is stale, foreign, closed, or not a merchant
    /// menu. A fresh menu starts at 0; later reads return the raw hint even
    /// when refreshed offers are empty or shrunk, so check the index against
    /// the offers before using it. Returns
    /// [`LevelReadError::Unavailable`] when the phase or backend cannot
    /// supply the read.
    #[access(WorldOnly)]
    fn menu_merchant_selected_trade(&self, menu: MenuRef) -> Result<Option<usize>, LevelReadError>;
}
/// The handles' client writes of the `menus` area, implemented by the game and reached through [`ClientBackendMut`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait MenusClientBackendMut {
    /// Side: client.
    /// Submit clicks on the local player's live menu through normal prediction
    /// and `ContainerClick`. Slots use the same menu order as `slot`; `None`
    /// is outside (-999). All clicks are validated before any prediction or send.
    /// A drag expands to one complete quick-craft gesture.
    /// Refuses stale menus, invalid slots/hotbar indices, spectators, non-client hosts,
    /// the creative inventory screen (stock or replaced by a mod screen), and empty
    /// batches without changing items. Creative replacement clicks are refused because
    /// creative rules (catalog pick, destroy slot, clone, throw cost) cannot be honoured
    /// through the normal `ContainerClick` path.
    /// True means submitted, not accepted by the server: its corrections win.
    #[access(WorldOnly)]
    fn menu_click(&mut self, menu: MenuRef, clicks: &[MenuClick]) -> bool;
    /// Side: client.
    /// Close the local player's open container screen as Escape does
    /// (`AbstractContainerScreen.onClose`, `LocalPlayer.closeContainer`): the
    /// server is told (`ContainerClose`) and the screen goes. Refuses stale
    /// menus, non-client hosts and a menu whose screen is not open, such as
    /// the inventory menu while playing. A server closes a menu with `close_container`.
    /// True means the container close was committed/sent; the screen transition itself
    /// can still be kept by a `screen_opening` `Cancel`.
    #[access(WorldOnly)]
    fn menu_close(&mut self, menu: MenuRef) -> bool;
    /// Side: client.
    /// Middle-click slot `slot` of the local player's live menu, in every game mode but spectator,
    /// as a screen that sends the click does: a `ContainerClick` of the clone type with button 2.
    /// Vanilla's own screens send it in creative only, but server menus read it as a third button.
    /// [`MenuClick::Clone`] stays creative-only. The client predicts what vanilla's menu would do:
    /// in creative with nothing carried, a full stack of the slot's item is carried; otherwise no
    /// stack changes. `slot` is in the menu order of `MenuRef::slot`. The server's corrections win.
    /// Sends nothing when it refuses.
    #[access(WorldOnly)]
    fn menu_middle_click(&mut self, menu: MenuRef, slot: usize)
    -> Result<(), MenuMiddleClickError>;
    /// Side: client.
    /// Press button `button` of the local player's open menu as a click on
    /// one of its buttons does (`MultiPlayerGameMode.handleInventoryButtonClick`,
    /// `ContainerButtonClick`): the server's menu decides what it does
    /// (`clickMenuButton`, and `menu_button` for a mod's menu). For a client
    /// mod's own input on a menu's screen where `screen_click` doesn't come,
    /// such as a key or the wheel; no sound, that is the screen's. Refuses
    /// stale menus, non-client hosts and the inventory menu, which no server
    /// opened. True means sent, not that the menu took it.
    #[access(WorldOnly)]
    fn menu_click_button(&mut self, menu: MenuRef, button: i32) -> bool;
    /// Side: client.
    /// Predict the landing slots for one item (a complete stack for results) using
    /// the current menu's quick-move rules. Empty if it cannot all fit.
    #[access(WorldOnly)]
    fn menu_quick_move_landing(&mut self, menu: MenuRef, slot: usize) -> Option<Vec<usize>>;
    /// Side: client.
    /// Cancel the client's in-progress container quick-craft drag (`inv_drag`) and clear
    /// pending screen clicks without emitting a container click. Returns `true`
    /// when a quick-craft drag was active and cancelled; `false` otherwise or for a stale
    /// or non-client menu.
    #[access(WorldOnly)]
    fn menu_cancel_quick_craft(&mut self, menu: MenuRef) -> bool;

    /// Discard the carried (cursor) stack of the local player's open creative
    /// inventory screen, as clicking its destroy slot does
    /// (`CreativeModeInventoryScreen.slotClicked`): clears the locally owned
    /// carried stack and resets drag/click state without telling the server.
    /// Answers when a mod screen replaces the creative inventory screen as well.
    /// Returns `Some(true)` when a non-empty carried stack was destroyed,
    /// `Some(false)` when the creative cursor was already empty, and `None`
    /// for stale, non-client, or non-creative menus (including server-owned
    /// cursors on survival inventory and container menus).
    #[access(WorldOnly)]
    fn menu_destroy_carried(&mut self, menu: MenuRef) -> Option<bool>;
}
/// The handles' server writes of the `menus` area, implemented by the game and reached through [`Backend`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait MenusBackendMut {
    /// Side: server.
    /// Close a player's open menu as `ServerPlayer.closeContainer` does, running the normal
    /// lifecycle once: the container's lid, a vehicle's or a trade's stand-in, the crafting,
    /// station and mount menus, the carried stack back to the inventory,
    /// `player_container_close`, then the client's window closed (`ContainerClose`). Refuses
    /// stale menus, clients, a player whose state is swapped in for a turn, and the player's own
    /// inventory menu, which is never closed. A client closes its own screen with `close`.
    #[access(WorldOnly)]
    fn menu_close_container(&mut self, menu: MenuRef) -> bool;
    /// Side: server.
    /// Destroy the carried (cursor) stack of a player's open menu, as clicking a trash slot
    /// does: the stack is deleted, not dropped or returned to the inventory, and the
    /// client is sent the menu and the empty cursor again. Unlike the creative-only
    /// `destroy_carried` (a client write to the creative screen's own cursor), this is the
    /// server's authoritative write and works in survival: the player's own inventory menu and
    /// the container menus the game can address (those `menu_carried` reads). Returns
    /// `Some(true)` when a non-empty stack was destroyed, `Some(false)` when the cursor was
    /// already empty, and `None` for a client, a stale menu, or a player whose menu the game
    /// cannot address. A client mod asks its server half (a payload it sends) to call it.
    #[access(WorldOnly)]
    fn menu_discard_carried(&mut self, menu: MenuRef) -> Option<bool>;
}
