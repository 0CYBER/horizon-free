//! Server menus for native mods (docs/modding/src/how-to/native-mods.md, "Server menus"): a vanilla chest menu (`generic_9x1` to `generic_9x6`) a mod opens
//! for a player and fills with items to look at. No click moves anything:
//! each reaches the mod (`native_menu_clicked`), as does the menu's closing
//! (`native_menu_closed`), and the client shows the menu as the server sends
//! it again. A stock client shows it; nothing on the player's side. A trade
//! built on these menus moves the items between the players' `ENTITY_ITEMS`
//! handlers in one transaction, so nothing moves before both sides are settled.
use super::{Game, lan::LanHost};
use horizon_client::{
    items::ItemStack,
    lan::{containers::MenuIcons, data::component_nbt, menu::NativeMenuEvent},
    text::Text,
};
use mod_api::__private::game::*;
use mod_api::{MenuRef, MenuReplace};

/// Final contents of a native menu during its close callback. No live slot handles.
pub(super) struct ClosingMenu {
    uuid: u128,
    window: i32,
    items: Vec<Option<ItemStack>>,
}

/// The inventory slot (0..9 the hotbar, 9..36 the rest) a click on `slot`
/// of a native menu of `size` slots landed on, when it is the player's
/// inventory below the menu (`ChestMenu`: the menu's slots, then the
/// inventory's 27, then the hotbar's 9).
pub(crate) fn native_menu_inventory_slot(size: usize, slot: i32) -> Option<usize> {
    let n = usize::try_from(slot).ok()?.checked_sub(size)?;
    match n {
        0..27 => Some(n + 9),
        27..36 => Some(n - 27),
        _ => None,
    }
}

/// Adds every stack of `gets` to the 36 slots of `inventory`, onto matching
/// stacks first, then into empty slots, hotbar first; false when one doesn't
/// fit whole. `max` is an item's stack size.
pub(super) fn fit(
    inventory: &mut [Option<ItemStack>],
    gets: &[ItemStack],
    max: &impl Fn(&ItemStack) -> u32,
) -> bool {
    for stack in gets {
        let mut left = stack.count;
        let max = max(stack).max(1);
        if stack.has_provenance() {
            if !crate::game::place_whole_in_empty(inventory, max, stack) {
                return false;
            }
            continue;
        }
        for slot in inventory.iter_mut().take(36).flatten() {
            if left > 0 && slot.same_item_same_components(stack) && slot.count < max {
                let n = (max - slot.count).min(left);
                slot.count += n;
                left -= n;
            }
        }
        for slot in inventory.iter_mut().take(36) {
            if left > 0 && slot.is_none() {
                let n = max.min(left);
                *slot = Some(ItemStack {
                    count: n,
                    ..stack.clone()
                });
                left -= n;
            }
        }
        if left > 0 {
            return false;
        }
    }
    true
}

/// Server menus for mods, including menus opened inside the player's turn.
#[allow(dead_code)]
impl Game<'_> {
    pub(super) fn native_conn(&self, uuid: u128) -> Option<u32> {
        let host = self.lan.as_ref()?;
        let g = host.hub.guests.iter().find(|g| {
            g.placed && !g.disconnect_pending && g.receives_packets() && g.uuid == uuid
        })?;
        Some(g.conn)
    }
    /// Opens a chest menu of `rows` rows (1 to 6) titled `title` for the
    /// player, showing `items` (by slot, padded with empty ones), in place of
    /// the menu they had open: its window id, a new one each time. The old
    /// menu closes as a close does, its cursor stack going back to the
    /// inventory, and `replace` says whether the client is first sent a close.
    pub(super) fn open_menu(
        &mut self,
        uuid: u128,
        rows: u8,
        title: Text,
        mut items: Vec<Option<ItemStack>>,
        replace: MenuReplace,
    ) -> Option<i32> {
        let conn = self.native_conn(uuid)?;
        if self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.provenance_on())
        {
            for stack in items.iter_mut().flatten() {
                stack.edit_provenance(&mut |id| *id = horizon_core::provenance::StackId::NONE);
            }
        }
        let icons = self.menu_icons(items);
        self.open_player_window(conn, replace, |host| {
            host.hub
                .open_native_menu(conn, rows, component_nbt(&title.component()), icons)
        })
    }

    /// A mod's icons as the menu keeps them: a count above the item's limit is only shown,
    /// and the stack stays at the limit, so nothing can take more.
    fn menu_icons(&self, mut items: Vec<Option<ItemStack>>) -> MenuIcons {
        let counts = items
            .iter_mut()
            .map(|stack| {
                let stack = stack.as_mut()?;
                let max = self.stack_max_size(stack);
                (stack.count > max).then(|| std::mem::replace(&mut stack.count, max))
            })
            .collect();
        MenuIcons { items, counts }
    }

    /// `ServerPlayer.openMenu` only replaces a non-inventory window. Otherwise the
    /// cursor belongs in the new menu's initial contents, not back in the inventory.
    fn close_for_open(&mut self, conn: u32, replace: MenuReplace) {
        if self.guest_window_open(conn) {
            match replace {
                MenuReplace::CloseFirst => self.guest_close_menus_and_tell(conn),
                MenuReplace::InPlace => self.guest_close_all(conn),
            }
        }
    }

    /// Mods that back their slots immediately need the window id inside the turn.
    /// Lend the live slots to the hub for its initial contents and sent-slot baseline
    /// only, never across a game callback.
    pub(super) fn open_player_window(
        &mut self,
        conn: u32,
        replace: MenuReplace,
        open: impl FnOnce(&mut LanHost) -> Option<i32>,
    ) -> Option<i32> {
        let acting = self.lan_acting == Some(conn);
        if !acting && self.lan_guest_swaps.contains(&conn) {
            return None;
        }
        self.close_for_open(conn, replace);
        let window = self.open_with_own_items(conn, open)?;
        self.player_menu_opening(conn);
        Some(window)
    }

    /// Runs `open`, which sends a menu's first contents, over the player's own items.
    pub(in crate::game) fn open_with_own_items(
        &mut self,
        conn: u32,
        open: impl FnOnce(&mut LanHost) -> Option<i32>,
    ) -> Option<i32> {
        let index = self.guest_index(conn)?;
        self.with_own_items(index, open)?
    }

    /// Runs `f` with the items of the guest at `index` (inventory, armor, off hand and cursor)
    /// in their record. In their own turn those are in the game's fields, and the record keeps
    /// the outer player's. `f` has only the host, so no game callback runs while they are lent.
    pub(in crate::game) fn with_own_items<R>(
        &mut self,
        index: usize,
        f: impl FnOnce(&mut LanHost) -> R,
    ) -> Option<R> {
        let host = self.lan.as_mut()?;
        if self.lan_acting != Some(host.hub.guests.get(index)?.conn) {
            return Some(f(host));
        }
        let mut swap = |guest: &mut horizon_client::lan::guest::Guest| {
            std::mem::swap(&mut self.inventory, &mut guest.inventory);
            std::mem::swap(&mut self.armor, &mut guest.armor);
            std::mem::swap(&mut self.offhand, &mut guest.offhand);
            std::mem::swap(&mut self.carried, &mut guest.carried);
        };
        host.hub.guests.update_nameless(index, &mut swap);
        let result = f(host);
        host.hub.guests.update_nameless(index, swap);
        Some(result)
    }
    /// [`Self::open_menu`] for a hopper's menu (`minecraft:hopper`, 5 slots).
    pub(super) fn open_hopper_menu(
        &mut self,
        uuid: u128,
        title: Text,
        items: Vec<Option<ItemStack>>,
        replace: MenuReplace,
    ) -> Option<i32> {
        self.open_menu_of(uuid, "minecraft:hopper", 5, title, items, replace)
    }
    /// [`Self::open_menu`] for a dispenser's or dropper's menu (`minecraft:generic_3x3`, 9
    /// slots).
    pub(super) fn open_dispenser_menu(
        &mut self,
        uuid: u128,
        title: Text,
        items: Vec<Option<ItemStack>>,
        replace: MenuReplace,
    ) -> Option<i32> {
        self.open_menu_of(uuid, "minecraft:generic_3x3", 9, title, items, replace)
    }
    fn open_menu_of(
        &mut self,
        uuid: u128,
        menu: &str,
        size: usize,
        title: Text,
        mut items: Vec<Option<ItemStack>>,
        replace: MenuReplace,
    ) -> Option<i32> {
        let conn = self.native_conn(uuid)?;
        if self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.provenance_on())
        {
            for stack in items.iter_mut().flatten() {
                stack.edit_provenance(&mut |id| *id = horizon_core::provenance::StackId::NONE);
            }
        }
        let icons = self.menu_icons(items);
        self.open_player_window(conn, replace, |host| {
            host.hub
                .open_native_menu_of(conn, menu, size, component_nbt(&title.component()), icons)
        })
    }
    /// `ServerPlayer.openMenu(provider, extraDataWriter)` for a content mod menu type and no
    /// block: the type's container slots show empty and their clicks reach the mods, as
    /// `open_menu`'s do; `extra` and `pos` go first in its `horizon:menu_extra` payload, and
    /// `replace` is the provider's choice of the client's close, as for `open_menu`.
    pub(super) fn player_open_mod_menu(
        &mut self,
        player: mod_api::PlayerRef,
        menu: mod_api::MenuKey,
        title: Text,
        extra: Vec<u8>,
        pos: Option<[i32; 3]>,
        replace: MenuReplace,
    ) -> Result<Option<i32>, mod_api::OpenMenuError> {
        use mod_api::OpenMenuError;
        let id = self.menu_key_id(menu);
        let kind =
            horizon_client::containers::mod_menu_type(&id).ok_or(OpenMenuError::NotModMenu)?;
        if kind.player_equipment {
            return Err(OpenMenuError::PlayerEquipmentWithoutBlock);
        }
        if extra.len() > horizon_protocol::menu_extra::MAX_DATA {
            return Err(OpenMenuError::TooLarge);
        }
        // A live handle of a connected player; a fake player has no connection.
        self.online_player_record(player)
            .ok_or(OpenMenuError::PlayerUnavailable)?;
        let conn = self
            .native_conn(player.uuid())
            .ok_or(OpenMenuError::PlayerUnavailable)?;
        let guest = self.lan.as_ref().and_then(|host| host.hub.guest(conn));
        let brand = guest.map_or("", |g| g.brand.as_str());
        if !horizon_client::containers::menu_reaches(brand, &id)
            // An older Horizon client reads no menu opened without a block: its
            // legacy menu-extra layout has no way to carry "no position".
            || guest.is_some_and(|g| g.sender.menu_extra_rev == 0)
        {
            return Err(OpenMenuError::PlayerUnavailable);
        }
        // The mods may stop the menu, as for a block's.
        if !self.guest_may_open(conn, &id, pos, false) {
            return Ok(None);
        }
        let hidden = Self::registered_menu_hidden_slots(&id, kind.slots);
        Ok(self.open_player_window(conn, replace, |host| {
            let window = host.hub.open_menu_window(
                conn,
                &id,
                Some(kind),
                component_nbt(&title.component()),
                pos.map(|[x, y, z]| (x, y, z)),
                horizon_client::lan::menu::Slots::Native,
                vec![None; kind.slots],
                Some(extra),
            );
            if window.is_some() && !hidden.is_empty() {
                host.hub.hide_menu_slots(conn, hidden);
            }
            window
        }))
    }
    pub(super) fn closing_slots(&self, uuid: u128, window: i32) -> Option<&[Option<ItemStack>]> {
        let closed = self.native_lifecycle.closing_menu.as_ref()?;
        (closed.uuid == uuid && closed.window == window).then_some(&closed.items)
    }

    /// Read the final contents of this callback's menu, even if the player has left.
    pub(super) fn closed_menu_contents(
        &self,
        uuid: u128,
        window: i32,
    ) -> Option<Vec<Option<ItemStack>>> {
        Some(self.closing_slots(uuid, window)?.to_vec())
    }

    /// The native menu the player has open as window `window`, for its slots;
    /// None for another window, a menu the game opened, or a player not here.
    pub(super) fn menu(&self, uuid: u128, window: i32) -> Option<MenuRef> {
        let conn = self.native_conn(uuid)?;
        self.lan
            .as_ref()?
            .hub
            .guest(conn)?
            .menu
            .as_ref()
            .filter(|m| {
                m.window == window && m.slots == horizon_client::lan::menu::Slots::Native
            })?;
        self.player_container_menu(self.player(uuid)?)
            .filter(|menu| menu.fields().window == window)
    }
    /// Replaces what the player's open native menu `window` shows, without reopening it
    /// (`AbstractContainerMenu.sendAllDataToRemote`): the whole contents in one packet.
    pub(super) fn menu_set_items(
        &mut self,
        uuid: u128,
        window: i32,
        items: Vec<Option<ItemStack>>,
    ) -> Result<(), mod_api::MenuItemsRefusal> {
        use mod_api::MenuItemsRefusal;
        if self.remote.is_some() {
            return Err(MenuItemsRefusal::Client);
        }
        if self.closing_slots(uuid, window).is_some() {
            return Err(MenuItemsRefusal::NotOpen);
        }
        let conn = self.native_conn(uuid).ok_or(MenuItemsRefusal::NoPlayer)?;
        let mut icons = self.menu_icons(items);
        let host = self.lan.as_mut().ok_or(MenuItemsRefusal::NoPlayer)?;
        if host.hub.provenance_on() {
            for stack in icons.items.iter_mut().flatten() {
                stack.edit_provenance(&mut |id| *id = horizon_core::provenance::StackId::NONE);
            }
        }
        if host.hub.set_native_menu_items(conn, window, icons) {
            Ok(())
        } else {
            Err(MenuItemsRefusal::NotOpen)
        }
    }
    /// Closes the player's native menu (a `native_menu_closed` follows).
    pub(super) fn close_menu(&mut self, uuid: u128) {
        if let Some(conn) = self.native_conn(uuid)
            && let Some(menu) = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn)?.menu.as_ref())
            && menu.slots == horizon_client::lan::menu::Slots::Native
            && self.closing_slots(uuid, menu.window).is_none()
        {
            self.guest_close_menus_and_tell(conn);
        }
    }
}

/// A menu a player has open, as the mods last heard it
/// (`native_player_container_open`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HeardMenu {
    /// The menu type's name; a mount's inventory has none in vanilla.
    menu: String,
    /// The block the menu is of.
    pos: Option<[i32; 3]>,
}

/// What a mount's inventory is called, as vanilla's `HorseInventoryMenu` has
/// no menu type.
const MOUNT_MENU: &str = "horizon:mount_inventory";

/// The menu `conn` has open, whichever way the game keeps it: a block's
/// container, a trade, a crafting table, a workstation, a lectern or a
/// mount's inventory. Not the player's own inventory menu.
pub(in crate::game) fn open_menu_of(
    host: &LanHost,
    conn: u32,
) -> Option<(i32, &str, Option<[i32; 3]>)> {
    let g = host.hub.guest(conn)?;
    let play = host.play.get(&conn);
    let menus = host.menus.get(&conn);
    if let Some(m) = &g.menu {
        let menu = host.hub.registry_name("minecraft:menu", m.kind)?;
        // A vehicle's menu is keyed by a stand-in, not a block.
        let pos = m
            .pos
            .filter(|p| p.1 != horizon_client::lan::menu::VEHICLE_KEY_Y)
            .map(|p| [p.0, p.1, p.2]);
        return Some((m.window, menu, pos));
    }
    let play = play?;
    let (window, menu, pos) = if let Some(gm) = &play.merchant {
        (gm.window, "minecraft:merchant", None)
    } else if let Some((window, _, _, pos)) = menus.and_then(|m| m.crafting.table.as_ref()) {
        (*window, "minecraft:crafting", Some(*pos))
    } else if let Some(st) = menus.and_then(|m| m.station.as_ref()) {
        (
            st.window,
            super::lan_stations::menu_of(st.kind)?.0,
            Some(st.pos),
        )
    } else if let Some(l) = &play.lectern {
        (
            l.window,
            "minecraft:lectern",
            Some([l.key.0, l.key.1, l.key.2]),
        )
    } else if let Some(m) = &play.mount_window {
        (m.window, MOUNT_MENU, None)
    } else {
        return None;
    };
    Some((window, menu, pos))
}

/// Where the game calls the menu hook points.
impl Game<'_> {
    /// `ServerPlayer.openMenu` / `openHorseInventory`: called only after
    /// constructing the menu, queuing its open packet and sending full contents.
    /// Remember it before dispatch so a hook can close it synchronously.
    pub(super) fn player_menu_opening(&mut self, conn: u32) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some((_, menu, pos)) = open_menu_of(host, conn) else {
            return;
        };
        let menu = HeardMenu {
            menu: menu.to_owned(),
            pos,
        };
        host.menus.entry(conn).or_default().menu_heard = Some(menu.clone());
        self.player_menu_opened(conn, menu);
    }

    /// `conn`'s menu closes with the guest in the level in place
    /// (`ServerPlayer.doCloseContainer`): the mods hear it, if they heard it
    /// open.
    pub(super) fn player_menu_closing(&mut self, conn: u32) {
        let heard = self
            .lan
            .as_mut()
            .and_then(|host| host.menus.get_mut(&conn))
            .and_then(|p| p.menu_heard.take());
        if let Some(old) = heard {
            self.player_menu_closed(conn, old);
        }
    }

    fn player_menu_opened(&mut self, conn: u32, menu: HeardMenu) {
        let Some((uuid, name)) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.uuid, g.name.clone()))
        else {
            return;
        };
        let dimension = self.dim.id();
        self.player_hook(conn, move |g| {
            g.native_player_container_open(uuid, &name, dimension, &menu.menu, menu.pos);
        });
    }

    fn player_menu_closed(&mut self, conn: u32, menu: HeardMenu) {
        let Some((uuid, name)) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.uuid, g.name.clone()))
        else {
            return;
        };
        let dimension = self.dim.id();
        self.player_hook(conn, move |g| {
            g.native_player_container_close(uuid, &name, dimension, &menu.menu, menu.pos);
        });
    }

    /// Runs a player hook with the guest's state in place, or as it is when
    /// the guest has no body to swap in.
    fn player_hook(&mut self, conn: u32, f: impl FnOnce(&mut Self)) {
        let mut f = Some(f);
        if self.lan_acting != Some(conn) {
            self.as_guest(conn, |g| {
                if let Some(f) = f.take() {
                    f(g);
                }
            });
        }
        if let Some(f) = f {
            f(self);
        }
    }

    /// The clicks on and closings of native menus the hub collected, each
    /// told to the mods with the hub in `self.lan`, no player's state
    /// swapped in. A look at a menu's places asked for by such a look is
    /// the next run's, so every run ends.
    pub(super) fn run_native_menu_events(&mut self) {
        let mut later = Vec::new();
        loop {
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            if host.hub.native_menu_events.is_empty() {
                host.hub.native_menu_events = later;
                return;
            }
            match host.hub.native_menu_events.remove(0) {
                NativeMenuEvent::Click {
                    uuid,
                    window,
                    slot,
                    button,
                    mode,
                } => {
                    // A click a mod's backed slots answer (arismoko/horizon#3385); any other goes to the mods.
                    if !self.place_menu_click(uuid, window, slot, button, mode) {
                        self.native_menu_clicked(uuid, window, slot, button, mode);
                    }
                }
                NativeMenuEvent::Closed {
                    uuid,
                    window,
                    items,
                } => {
                    // A new menu with the same number owns its own backing.
                    let reused = host
                        .hub
                        .packet_recipient(uuid)
                        .and_then(|guest| guest.menu.as_ref())
                        .is_some_and(|live| live.window == window);
                    if !reused {
                        self.menu_places_closed(uuid, window);
                    }
                    let previous = self.native_lifecycle.closing_menu.replace(ClosingMenu {
                        uuid,
                        window,
                        items,
                    });
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        self.native_menu_closed(uuid, window);
                    }));
                    self.native_lifecycle.closing_menu = previous;
                    if let Err(panic) = result {
                        std::panic::resume_unwind(panic);
                    }
                }
                // A write to a backed menu's storage (arismoko/horizon#3385): its slots looked at again.
                NativeMenuEvent::PlacesChanged { uuid, window } => {
                    let before = host.hub.native_menu_events.len();
                    self.menu_places_changed(uuid, window);
                    if let Some(host) = self.lan.as_mut() {
                        let events = &mut host.hub.native_menu_events;
                        let asked = events.split_off(before.min(events.len()));
                        for event in asked {
                            match event {
                                NativeMenuEvent::PlacesChanged { .. } => later.push(event),
                                _ => events.push(event),
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "native_menus/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "native_menus/typed_menu_tests.rs"]
mod typed_menu_tests;
