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
    lan::{data::component_nbt, menu::NativeMenuEvent},
    text::Text,
};
use mod_api::__private::game::*;
use mod_api::{MenuRef, MenuReplace};

/// The inventory slot (0..9 the hotbar, 9..36 the rest) a click on `slot`
/// of a native menu of `size` slots landed on, when it is the player's
/// inventory below the menu (`ChestMenu`: the menu's slots, then the
/// inventory's 27, then the hotbar's 9).
#[allow(dead_code)]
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
        let g = host
            .hub
            .guests
            .iter()
            .find(|g| g.placed && !g.disconnect_pending && g.receives_packets() && g.uuid == uuid)?;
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
        self.open_player_window(conn, replace, |host| {
            host.hub
                .open_native_menu(conn, rows, component_nbt(&title.component()), items)
        })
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
        let host = self.lan.as_mut()?;
        let window = if acting {
            let index = host.hub.guests.connection_index(conn)?;
            let mut swap = |guest: &mut horizon_client::lan::guest::Guest| {
                std::mem::swap(&mut self.inventory, &mut guest.inventory);
                std::mem::swap(&mut self.carried, &mut guest.carried);
            };
            host.hub.guests.update_nameless(index, &mut swap);
            let result = open(host);
            host.hub.guests.update_nameless(index, swap);
            result?
        } else {
            open(host)?
        };
        self.player_menu_opening(conn);
        Some(window)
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
        self.open_player_window(conn, replace, |host| {
            host.hub
                .open_native_menu_of(conn, menu, size, component_nbt(&title.component()), items)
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
        mut items: Vec<Option<ItemStack>>,
    ) -> Result<(), mod_api::MenuItemsRefusal> {
        use mod_api::MenuItemsRefusal;
        if self.remote.is_some() {
            return Err(MenuItemsRefusal::Client);
        }
        let conn = self.native_conn(uuid).ok_or(MenuItemsRefusal::NoPlayer)?;
        let host = self.lan.as_mut().ok_or(MenuItemsRefusal::NoPlayer)?;
        if host.hub.provenance_on() {
            for stack in items.iter_mut().flatten() {
                stack.edit_provenance(&mut |id| *id = horizon_core::provenance::StackId::NONE);
            }
        }
        if host.hub.set_native_menu_items(conn, window, items) {
            Ok(())
        } else {
            Err(MenuItemsRefusal::NotOpen)
        }
    }
    /// Closes the player's native menu (a `native_menu_closed` follows).
    pub(super) fn close_menu(&mut self, uuid: u128) {
        if let Some(conn) = self.native_conn(uuid)
            && let Some(host) = self.lan.as_mut()
            && host
                .hub
                .guest(conn)
                .and_then(|g| g.menu.as_ref())
                .is_some_and(|m| m.slots == horizon_client::lan::menu::Slots::Native)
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
    /// swapped in.
    pub(super) fn run_native_menu_events(&mut self) {
        loop {
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            if host.hub.native_menu_events.is_empty() {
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
                NativeMenuEvent::Closed { uuid, window } => {
                    self.menu_places_closed(uuid, window);
                    self.native_menu_closed(uuid, window);
                }
                // A write to a backed menu's storage (arismoko/horizon#3385): its slots looked at again.
                NativeMenuEvent::PlacesChanged { uuid, window } => {
                    self.menu_places_changed(uuid, window)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::api_values::TryIntoApi;
    use super::super::native_entity_refs::tests::with_game;
    use super::super::native_item_places::tests::{guest, open_to_lan};
    use super::*;
    use horizon_client::lan::{Out, PlayerSender};
    use horizon_protocol::{
        buf::Reader,
        packets::play::{self, Clientbound as C, Serverbound as S},
    };
    use mod_api::{HostTransaction, ItemPlace, ItemResource, ServerHost};
    use std::sync::{Arc, mpsc};

    /// Guest 1 (UUID 123) on a world open to LAN, and what their client is sent.
    fn watched_guest(game: &mut Game<'_>) -> mpsc::Receiver<Out> {
        open_to_lan(game);
        let (tx, rx) = mpsc::channel();
        let mut player = guest(1);
        player.sender = PlayerSender::new(tx, Arc::default());
        game.lan.as_mut().unwrap().hub.guests.push(player);
        rx
    }

    /// The packets sent since the last call.
    fn sent(rx: &mpsc::Receiver<Out>) -> Vec<C> {
        rx.try_iter()
            .flat_map(|out| match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                _ => Vec::new(),
            })
            .map(|body| {
                let mut reader = Reader::new(&body);
                let id = reader.varint().unwrap();
                C::decode(id, reader.rest()).unwrap()
            })
            .collect()
    }

    fn open(game: &mut Game<'_>, rows: u8, title: &str, replace: MenuReplace) -> i32 {
        let host: &mut dyn ServerHost = game;
        host.open_menu(
            123,
            rows,
            mod_api::Text::literal(title),
            Vec::new(),
            replace,
        )
        .unwrap()
        .unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn container_hooks_follow_actual_open_boundaries_without_a_tick() {
        use mod_api::{Hooks, ModEntry, Mods, PlayerContainerCloseEvent, PlayerContainerOpenEvent};
        use std::sync::Mutex;
        if super::super::native_entity_refs::tests::run_fresh_cases(
            "game::native_menus::tests::container_hooks_follow_actual_open_boundaries_without_a_tick",
            "HORIZON_CONTAINER_BOUNDARY_CASE",
            &["same_tick", "replace", "mount", "guest"],
        ) {
            return;
        }
        struct Watch {
            events: Arc<Mutex<Vec<(bool, String)>>>,
            packets: Arc<Mutex<Option<mpsc::Receiver<Out>>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for Watch {
            fn player_container_open(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut PlayerContainerOpenEvent<'_>,
            ) {
                // Both packets must precede the callback, not just the open's return.
                let packets = self.packets.lock().unwrap();
                let packets = sent(packets.as_ref().unwrap());
                let open = packets
                    .iter()
                    .find_map(|packet| match packet {
                        C::OpenScreen(p) => Some(p.container),
                        C::MountScreenOpen(p) => Some(p.container),
                        _ => None,
                    })
                    .unwrap();
                assert!(packets.iter().any(|packet| {
                    matches!(packet, C::ContainerSetContent(p) if p.container == open)
                }));
                self.events
                    .lock()
                    .unwrap()
                    .push((true, event.menu.to_string()));
            }
            fn player_container_close(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut PlayerContainerCloseEvent<'_>,
            ) {
                self.events
                    .lock()
                    .unwrap()
                    .push((false, event.menu.to_string()));
            }
        }
        let events = Arc::new(Mutex::new(Vec::new()));
        let packets = Arc::new(Mutex::new(None));
        let mods: Mods = vec![ModEntry::new(
            "watch",
            Box::new(Watch {
                events: events.clone(),
                packets: packets.clone(),
            }),
        )]
        .into();
        mod_platform::__private::install(mods.clone());
        crate::game::api_values::install_parts(&mods).unwrap();
        with_game(|game| {
            *packets.lock().unwrap() = Some(watched_guest(game));
            let case = std::env::var("HORIZON_CONTAINER_BOUNDARY_CASE").unwrap();
            // Own inventory and unsuccessful construction have no open boundary.
            game.lan_guest_packet(1, S::ContainerClose(play::ContainerClose { container: 0 }));
            game.lan_open_mount(1, u32::MAX);
            assert!(!game.lan_open_container(1, (0, 64, 0)));
            assert!(events.lock().unwrap().is_empty());
            if case == "mount" {
                game.mobs.push(horizon_client::mobs::Mob::new(
                    31,
                    game.res.mob_types().get("minecraft:horse").unwrap().clone(),
                    horizon_core::geometry::Vec3::new(0.0, 0.0, 0.0),
                    0.0,
                ));
                game.lan_open_mount(1, 31);
                assert_eq!(
                    open_menu_of(game.lan.as_ref().unwrap(), 1),
                    Some((1, "horizon:mount_inventory", None))
                );
                game.lan_guest_packet(1, S::ContainerClose(play::ContainerClose { container: 1 }));
                assert_eq!(
                    *events.lock().unwrap(),
                    vec![
                        (true, "horizon:mount_inventory".into()),
                        (false, "horizon:mount_inventory".into()),
                    ]
                );
                return;
            }
            let first = if case == "guest" {
                let mut window = None;
                game.as_guest(1, |game| {
                    window = Some(open(game, 1, "first", MenuReplace::CloseFirst));
                });
                window.unwrap()
            } else {
                open(game, 1, "first", MenuReplace::CloseFirst)
            };
            assert_eq!(first, 1);
            assert_eq!(
                open_menu_of(game.lan.as_ref().unwrap(), 1),
                Some((1, "minecraft:generic_9x1", None))
            );
            assert_eq!(
                *events.lock().unwrap(),
                vec![(true, "minecraft:generic_9x1".into())]
            );
            if case == "replace" {
                assert_eq!(open(game, 2, "second", MenuReplace::InPlace), 2);
                // A stale close must not notify the replacement.
                game.lan_guest_packet(1, S::ContainerClose(play::ContainerClose { container: 1 }));
                assert_eq!(
                    *events.lock().unwrap(),
                    vec![
                        (true, "minecraft:generic_9x1".into()),
                        (false, "minecraft:generic_9x1".into()),
                        (true, "minecraft:generic_9x2".into()),
                    ]
                );
                game.close_menu(123);
                assert_eq!(
                    *events.lock().unwrap(),
                    vec![
                        (true, "minecraft:generic_9x1".into()),
                        (false, "minecraft:generic_9x1".into()),
                        (true, "minecraft:generic_9x2".into()),
                        (false, "minecraft:generic_9x2".into()),
                    ]
                );
            } else {
                game.lan_guest_packet(
                    1,
                    S::ContainerClose(play::ContainerClose { container: first }),
                );
                assert_eq!(
                    *events.lock().unwrap(),
                    vec![
                        (true, "minecraft:generic_9x1".into()),
                        (false, "minecraft:generic_9x1".into()),
                    ]
                );
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_slot_written_outside_a_click_is_one_set_slot_at_the_next_sync() {
        with_game(|game| {
            let rx = watched_guest(game);
            let window = open(game, 1, "shop", MenuReplace::CloseFirst);
            assert_eq!(window, 1);
            let host: &mut dyn ServerHost = game;
            assert_eq!(host.menu(123, 2), None, "another window");
            assert_eq!(host.menu(124, 1), None, "another player");
            let menu = host.menu(123, 1).unwrap();
            assert_eq!(menu.container_id(host), Some(1));
            sent(&rx);

            let diamond = ItemStack::new("minecraft:diamond", 1)
                .try_into_api()
                .unwrap();
            let slot = ItemPlace::MenuSlot { menu, slot: 4 };
            let written = host.transaction(|host, tx| {
                Ok::<_, ()>(slot.insert(host, tx, &ItemResource::of(&diamond), 3))
            });
            assert_eq!(written, Ok(3));
            assert!(sent(&rx).is_empty(), "nothing before the tick's sync");

            game.lan.as_mut().unwrap().hub.sync_containers(&game.world);
            let packets = sent(&rx);
            assert_eq!(packets.len(), 1, "{packets:?}");
            let C::ContainerSetSlot(set) = &packets[0] else {
                panic!("{packets:?}");
            };
            // The open's content took state 1; this is the next.
            assert_eq!((set.container, set.state, set.slot), (1, 2, 4));
            assert_eq!(set.item.as_ref().map(|item| item.count), Some(3));
            game.lan.as_mut().unwrap().hub.sync_containers(&game.world);
            assert!(sent(&rx).is_empty(), "sent once");

            // Closed, the menu answers nothing.
            game.close_menu(123);
            let host: &mut dyn ServerHost = game;
            assert_eq!(host.menu(123, 1), None);
        });
    }

    /// `menu_set_items` sends the whole contents of the open menu in one packet for its window,
    /// padded to its slots and cut at them, and the screen, the title and the cursor stay.
    #[test]
    #[ignore = "daily"]
    fn a_menus_items_are_replaced_in_one_packet_without_reopening() {
        with_game(|game| {
            let rx = watched_guest(game);
            let window = open(game, 1, "shop", MenuReplace::CloseFirst);
            let stone = ItemStack::new("minecraft:stone", 3);
            let cursor = ItemStack::new("minecraft:dirt", 2);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.carried = Some(cursor.clone()));
            sent(&rx);
            let api = |stack: &ItemStack| stack.clone().try_into_api().unwrap();
            let host: &mut dyn ServerHost = game;
            // Two stacks, then enough empty slots to be cut at the menu's nine.
            let mut items = vec![None, Some(api(&stone))];
            items.resize(12, None);
            items[11] = Some(api(&stone));
            assert_eq!(host.menu_set_items(123, window, items), Ok(()));
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            assert_eq!(guest.native_menu.len(), 9, "cut at the menu's slots");
            assert_eq!(guest.native_menu[1], Some(stone.clone()));
            assert_eq!(
                guest.native_menu[8], None,
                "the tenth to twelfth are dropped"
            );
            assert_eq!(guest.carried, Some(cursor), "the cursor stays");
            let packets = sent(&rx);
            assert_eq!(packets.len(), 1, "one packet: {packets:?}");
            let C::ContainerSetContent(content) = &packets[0] else {
                panic!("{packets:?}");
            };
            assert_eq!(content.container, window);
            assert_eq!(content.items.len(), 9 + 36, "the menu, then the inventory");
            assert_eq!(content.items[1].as_ref().map(|item| item.count), Some(3));
            assert!(
                content.items[0].is_none(),
                "padded and empty slots are empty"
            );
            assert!(content.carried.is_some(), "the cursor is sent with it");
            let host: &mut dyn ServerHost = game;
            assert!(host.menu(123, window).is_some(), "still the open menu");
        });
    }

    /// Each refusal has its own name and sends and changes nothing: another window or none
    /// open, no such player, a stack the game refuses, and a client.
    #[test]
    #[ignore = "daily"]
    fn each_menu_items_refusal_has_its_own_name_and_sends_nothing() {
        use mod_api::{MenuItemsRefusal, StackWriteError};
        with_game(|game| {
            let rx = watched_guest(game);
            let api = |stack: ItemStack| stack.try_into_api().unwrap();
            let one = vec![Some(api(ItemStack::new("minecraft:stone", 1)))];
            let host: &mut dyn ServerHost = game;
            assert_eq!(
                host.menu_set_items(123, 1, one.clone()),
                Err(MenuItemsRefusal::NotOpen),
                "no menu open"
            );
            let window = open(game, 1, "shop", MenuReplace::CloseFirst);
            sent(&rx);
            let before = game.lan.as_ref().unwrap().hub.guests[0].native_menu.clone();
            let host: &mut dyn ServerHost = game;
            assert_eq!(
                host.menu_set_items(123, window + 1, one.clone()),
                Err(MenuItemsRefusal::NotOpen),
                "another window"
            );
            assert_eq!(
                host.menu_set_items(999, window, one.clone()),
                Err(MenuItemsRefusal::NoPlayer)
            );
            let mut too_many = api(ItemStack::new("minecraft:stone", 1));
            too_many.set_count(65).unwrap();
            assert_eq!(
                host.menu_set_items(123, window, vec![Some(too_many)]),
                Err(MenuItemsRefusal::Stack(StackWriteError::CountExceeded {
                    maximum: 64
                }))
            );
            assert!(sent(&rx).is_empty(), "nothing was sent");
            assert_eq!(
                game.lan.as_ref().unwrap().hub.guests[0].native_menu,
                before,
                "nothing was changed"
            );
            game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "MenuItemsRefusalTest").unwrap();
            let host: &mut dyn ServerHost = game;
            assert_eq!(
                host.menu_set_items(123, window, one),
                Err(MenuItemsRefusal::Client)
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_menu_opened_in_place_sends_no_close_returns_the_cursor_and_ignores_the_old_window() {
        with_game(|game| {
            let rx = watched_guest(game);
            let closes = |packets: &[C]| -> Vec<i32> {
                packets
                    .iter()
                    .filter_map(|p| match p {
                        C::ContainerClose(close) => Some(close.container),
                        _ => None,
                    })
                    .collect()
            };
            let opens = |packets: &[C]| -> Vec<(i32, horizon_core::nbt::Tag)> {
                packets
                    .iter()
                    .filter_map(|p| match p {
                        C::OpenScreen(open) => Some((open.container, open.title.clone())),
                        _ => None,
                    })
                    .collect()
            };
            // From the inventory nothing is open, so nothing closes.
            assert_eq!(open(game, 1, "one", MenuReplace::CloseFirst), 1);
            let packets = sent(&rx);
            assert_eq!(closes(&packets), Vec::<i32>::new());
            assert_eq!(opens(&packets).len(), 1);

            let stone = ItemStack::new("minecraft:stone", 4);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.carried = Some(stone.clone()));
            game.lan.as_mut().unwrap().hub.native_menu_events.clear();
            assert_eq!(open(game, 2, "two", MenuReplace::InPlace), 2);
            let packets = sent(&rx);
            assert_eq!(
                closes(&packets),
                Vec::<i32>::new(),
                "no close: the mouse stays"
            );
            assert_eq!(
                opens(&packets),
                vec![(2, component_nbt(&Text::literal("two").component()))]
            );
            let g = &game.lan.as_ref().unwrap().hub.guests[0];
            assert_eq!(g.carried, None, "the cursor stack went back");
            assert_eq!(
                g.inventory.iter().flatten().cloned().collect::<Vec<_>>(),
                vec![stone]
            );
            assert_eq!(g.menu.as_ref().map(|m| (m.window, m.size)), Some((2, 18)));
            assert_eq!(
                game.lan.as_ref().unwrap().hub.native_menu_events,
                vec![NativeMenuEvent::Closed {
                    uuid: 123,
                    window: 1
                }],
                "the old menu closed on the server"
            );

            // The old window's click and close land on nothing.
            game.lan.as_mut().unwrap().hub.native_menu_events.clear();
            game.lan_guest_packet(
                1,
                S::ContainerClick(play::ContainerClick {
                    container: 1,
                    state: 1,
                    slot: 0,
                    button: 0,
                    input: 0,
                    changed: Vec::new(),
                    carried: None,
                }),
            );
            game.lan_guest_packet(1, S::ContainerClose(play::ContainerClose { container: 1 }));
            assert_eq!(
                game.lan.as_ref().unwrap().hub.native_menu_events,
                Vec::new()
            );
            let host: &mut dyn ServerHost = game;
            assert_eq!(host.menu(123, 1), None);
            assert!(host.menu(123, 2).is_some(), "the new menu stays open");

            // The default sends the close first.
            sent(&rx);
            assert_eq!(open(game, 3, "three", MenuReplace::CloseFirst), 3);
            let packets = sent(&rx);
            assert_eq!(closes(&packets), vec![2]);
            assert_eq!(opens(&packets).len(), 1);
            let close_at = packets
                .iter()
                .position(|p| matches!(p, C::ContainerClose(_)))
                .unwrap();
            let open_at = packets
                .iter()
                .position(|p| matches!(p, C::OpenScreen(_)))
                .unwrap();
            assert!(close_at < open_at);
        });
    }

    /// The content mod menu type the mod-menu tests open: a prepared registry slot
    /// (`minecraft:generic_9x1`) for a synthetic definition, in the fresh process each case
    /// runs in, which keeps the one-shot menu table out of other fixtures.
    const MOD_MENU: &str = "minecraft:generic_9x1";

    fn register_mod_menu() {
        assert!(horizon_client::containers::register_mod_menu_types([(
            MOD_MENU.into(),
            9,
            0,
            Vec::new(),
            Vec::new(),
            None,
            None,
        )]));
    }

    /// [`watched_guest`] on a Horizon client that reads a menu opened with no block, and the
    /// key of [`MOD_MENU`].
    fn mod_menu_guest(game: &mut Game<'_>) -> (mpsc::Receiver<Out>, mod_api::MenuKey) {
        let rx = watched_guest(game);
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.brand = "horizon".into();
            g.sender.menu_extra_rev = 1;
        });
        let key = mod_api::__private::menu_keys()
            .into_iter()
            .find(|key| mod_api::__private::menu_key_id(*key).as_deref() == Some(MOD_MENU))
            .unwrap();
        (rx, key)
    }

    #[test]
    #[ignore = "daily"]
    fn portable_ender_chest_refusals_leave_the_previous_window_alone() {
        struct Veto;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Veto {
            fn container_opened(
                &self,
                _: &mut dyn ServerHost,
                _: &mut mod_api::ContainerOpenedEvent<'_>,
            ) -> mod_api::Flow {
                mod_api::Flow::Cancel
            }
        }
        with_game(|game| {
            let rx = watched_guest(game);
            game.lan.as_mut().unwrap().hub.guests.push(guest(2));
            let player = game.player(123).unwrap();
            let other = game.player(124).unwrap();
            let old = open(game, 1, "old", MenuReplace::CloseFirst);
            sent(&rx);
            game.as_guest(1, |game| {
                game.as_guest(2, |game| assert!(!player.open_ender_chest(game)))
                    .unwrap();
            })
            .unwrap();
            let stale = mod_api::__private::game::player_ref(other.entity(), player.uuid());
            assert!(!stale.open_ender_chest(game));
            mod_platform::testing::with_mods(
                vec![mod_api::ModEntry::new("veto", Box::new(Veto))].into(),
                || assert!(!player.open_ender_chest(game)),
            );
            assert_eq!(game.guest_open_windows(1), [old]);
            assert!(!game.guest_window_open(2));
            assert!(
                !sent(&rx)
                    .iter()
                    .any(|p| matches!(p, C::ContainerClose(_) | C::OpenScreen(_)))
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn portable_ender_chest_checks_health_before_and_after_the_open_hook() {
        struct DrainOnOpen(mod_api::LivingRef);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for DrainOnOpen {
            fn container_opened(
                &self,
                host: &mut dyn ServerHost,
                _: &mut mod_api::ContainerOpenedEvent<'_>,
            ) -> mod_api::Flow {
                assert!(self.0.set_health(host, 0.0));
                mod_api::Flow::Continue
            }
        }
        struct DrainOnClose(mod_api::LivingRef);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for DrainOnClose {
            fn player_container_close(
                &self,
                host: &mut dyn ServerHost,
                _: &mut mod_api::PlayerContainerCloseEvent<'_>,
            ) {
                assert!(self.0.set_health(host, 0.0));
            }
        }
        with_game(|game| {
            let rx = watched_guest(game);
            let player = game.player(123).unwrap();
            let living = game.living(player.entity()).unwrap();
            let old = open(game, 1, "old", MenuReplace::CloseFirst);
            sent(&rx);

            let drain = mod_api::ModEntry::new("drain", Box::new(DrainOnOpen(living)));
            mod_platform::testing::with_mods(vec![drain].into(), || {
                assert!(!player.open_ender_chest(game));
            });
            assert_eq!(living.health(game), Some(0.0));
            assert!(!game.lan.as_ref().unwrap().hub.guest(1).unwrap().dead);
            assert!(!player.open_ender_chest(game));

            // Revival is visible before the guest record catches up. The rest of
            // the item use can still take that health away before the turn ends.
            game.as_guest(1, |game| {
                assert!(living.set_health(game, 1.0));
                assert!(player.open_ender_chest(game));
                assert!(living.set_health(game, 0.0));
            })
            .unwrap();
            assert_eq!(game.guest_open_windows(1), [old]);
            assert!(
                !sent(&rx)
                    .iter()
                    .any(|p| matches!(p, C::ContainerClose(_) | C::OpenScreen(_)))
            );

            game.as_guest(1, |game| {
                assert!(living.set_health(game, 1.0));
                assert!(player.open_ender_chest(game));
            })
            .unwrap();
            assert!(sent(&rx).iter().any(|p| matches!(p, C::OpenScreen(_))));

            let drain = mod_api::ModEntry::new("drain", Box::new(DrainOnClose(living)));
            mod_platform::testing::with_mods(vec![drain].into(), || {
                game.as_guest(1, |game| assert!(player.open_ender_chest(game)))
                    .unwrap();
            });
            assert_eq!(living.health(game), Some(0.0));
            assert!(!game.guest_window_open(1));
            assert!(!sent(&rx).iter().any(|p| matches!(p, C::OpenScreen(_))));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn portable_ender_chest_uses_the_item_users_live_slots() {
        use mod_api::{HostSide, InteractionResult, ItemPart, Registrar, RegistrationContext};

        if super::super::native_entity_refs::tests::run_fresh_cases(
            "game::native_menus::tests::portable_ender_chest_uses_the_item_users_live_slots",
            "HORIZON_PORTABLE_ENDER_CHILD",
            &["use"],
        ) {
            return;
        }
        struct Portable;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Portable {
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                let key = r.item_key("minecraft:stick");
                r.item_part(key, Portable);
            }
        }
        #[mod_api::horizon_part]
        impl ItemPart for Portable {
            fn use_item(
                &self,
                host: HostSide<'_>,
                event: &mut mod_api::UseItemEvent<'_>,
            ) -> Option<InteractionResult> {
                let HostSide::Server(host) = host else {
                    return Some(InteractionResult::Consume);
                };
                let player = host.player(event.player)?;
                assert!(player.open_ender_chest(host));
                // The use still has a result to put in the inventory after asking to open.
                let stone = host
                    .item_from_snbt(r#"{id:"minecraft:stone",count:5}"#)
                    .unwrap();
                player.set_inventory_slot(host, 9, Some(stone)).unwrap();
                Some(InteractionResult::SuccessServer)
            }
        }
        let mods: mod_api::Mods =
            vec![mod_api::ModEntry::new("portable", Box::new(Portable))].into();
        mod_platform::__private::install(mods.clone());
        crate::game::api_values::install_parts(&mods).unwrap();
        with_game(|game| {
            let rx = watched_guest(game);
            let player = game.player(123).unwrap();
            let stick = ItemStack::new("minecraft:stick", 1);
            let apples = ItemStack::new("minecraft:apple", 2);
            let diamonds = ItemStack::new("minecraft:diamond", 7);
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.selected = 3;
                g.inventory[3] = Some(stick.clone());
                g.ender_items[26] = Some(diamonds.clone());
                g.carried = Some(apples.clone());
            });
            game.lan_guest_packet(
                1,
                S::UseItem(play::UseItem {
                    hand: 0,
                    sequence: 1,
                    yaw: 0.0,
                    pitch: -90.0,
                }),
            );
            let host = game.lan.as_ref().unwrap();
            let menu = host.hub.guest(1).unwrap().menu.as_ref().unwrap();
            let window = menu.window;
            assert_eq!(
                open_menu_of(host, 1),
                Some((window, "minecraft:generic_9x3", None))
            );
            let packets = sent(&rx);
            let first = packets
                .iter()
                .find_map(|p| match p {
                    C::ContainerSetContent(p) if p.container == window => Some(p),
                    _ => None,
                })
                .unwrap();
            assert_eq!(first.items.len(), 63);
            assert_eq!(first.items[26].as_ref().map(|s| s.count), Some(7));
            assert_eq!(first.items[27].as_ref().map(|s| s.count), Some(5));
            assert_eq!(first.items[54 + 3].as_ref().map(|s| s.count), Some(1));
            assert_eq!(first.carried.as_ref().map(|s| s.count), Some(2));

            game.lan_guest_packet(
                1,
                S::ContainerClick(play::ContainerClick {
                    container: window,
                    state: first.state,
                    slot: 26,
                    button: 0,
                    input: 0,
                    changed: Vec::new(),
                    carried: None,
                }),
            );
            let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
            assert_eq!(guest.ender_items[26], Some(apples));
            assert_eq!(guest.carried, Some(diamonds.clone()));
            assert_eq!(guest.inventory[3], Some(stick));
            assert!(player.open_ender_chest(game));
            let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
            let next = guest.menu.as_ref().unwrap().window;
            assert_ne!(next, window);
            assert!(guest.carried.is_none());
            assert!(guest.inventory.iter().flatten().any(|s| *s == diamonds));
            assert!(
                sent(&rx)
                    .iter()
                    .any(|p| matches!(p, C::ContainerClose(c) if c.container == window))
            );
            game.lan_guest_packet(
                1,
                S::ContainerClose(play::ContainerClose { container: next }),
            );
            assert!(!game.guest_window_open(1));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn the_first_mod_menu_packet_uses_the_openers_turn() {
        if super::super::native_entity_refs::tests::run_fresh_cases(
            "game::native_menus::tests::the_first_mod_menu_packet_uses_the_openers_turn",
            "HORIZON_ITEM_OPEN_CHILD",
            &["mod", "chest"],
        ) {
            return;
        }
        register_mod_menu();
        with_game(|game| {
            let (rx, key) = mod_menu_guest(game);
            game.carried = Some(ItemStack::new("minecraft:coal", 12));
            let window = game
                .as_guest(1, |game| {
                    game.inventory[9] = Some(ItemStack::new("minecraft:stone", 7));
                    game.inventory[3] = Some(ItemStack::new("minecraft:shulker_box", 1));
                    game.carried = Some(ItemStack::new("minecraft:apple", 2));
                    if std::env::var("HORIZON_ITEM_OPEN_CHILD").unwrap() == "mod" {
                        let player = game.player(123).unwrap();
                        player
                            .open_mod_menu(
                                game,
                                key,
                                mod_api::Text::literal("pack"),
                                Vec::new(),
                                None,
                                MenuReplace::CloseFirst,
                            )
                            .unwrap()
                            .unwrap()
                    } else {
                        open(game, 1, "pack", MenuReplace::CloseFirst)
                    }
                })
                .unwrap();
            let packets = sent(&rx);
            let first = packets
                .iter()
                .find_map(|packet| match packet {
                    C::ContainerSetContent(p) if p.container == window => Some(p),
                    _ => None,
                })
                .unwrap();
            assert_eq!(first.items[9].as_ref().map(|s| s.count), Some(7));
            assert_eq!(first.items[9 + 27 + 3].as_ref().map(|s| s.count), Some(1));
            assert_eq!(first.carried.as_ref().map(|s| s.count), Some(2));
            assert_eq!(game.carried.as_ref().map(|s| s.count), Some(12));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_mod_menu_opened_in_place_sends_no_close_and_still_closes_the_old_menu() {
        use mod_api::{PlayerContainerCloseEvent, PlayerContainerOpenEvent};
        use std::sync::Mutex;
        const CASE: &str = "HORIZON_MOD_MENU_REPLACE_CHILD";
        if super::super::native_entity_refs::tests::run_fresh_cases(
            "game::native_menus::tests::a_mod_menu_opened_in_place_sends_no_close_and_still_closes_the_old_menu",
            CASE,
            &["close_first", "in_place"],
        ) {
            return;
        }
        // What the mods heard, in order.
        static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());
        struct Listen;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Listen {
            fn player_container_open(
                &self,
                _: &mut dyn ServerHost,
                event: &mut PlayerContainerOpenEvent<'_>,
            ) {
                HEARD.lock().unwrap().push(format!("open {}", event.menu));
            }
            fn player_container_close(
                &self,
                _: &mut dyn ServerHost,
                event: &mut PlayerContainerCloseEvent<'_>,
            ) {
                HEARD.lock().unwrap().push(format!("close {}", event.menu));
            }
        }
        let heard = || std::mem::take(&mut *HEARD.lock().unwrap());
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("listen", Box::new(Listen))].into();
        mod_platform::__private::install(mods.clone());
        crate::game::api_values::install_parts(&mods).unwrap();
        let replace = match std::env::var(CASE).unwrap().as_str() {
            "close_first" => MenuReplace::CloseFirst,
            _ => MenuReplace::InPlace,
        };
        register_mod_menu();
        with_game(|game| {
            let (rx, key) = mod_menu_guest(game);
            // Where the game keeps what the mods last heard the player open.
            game.lan.as_mut().unwrap().play.entry(1).or_default();
            let player = game.player(123).unwrap();
            assert_eq!(open(game, 3, "old", MenuReplace::CloseFirst), 1);
            assert_eq!(heard(), ["open minecraft:generic_9x3"]);
            sent(&rx);
            let stone = ItemStack::new("minecraft:stone", 4);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.carried = Some(stone.clone()));

            let window = game
                .player_open_mod_menu(player, key, Text::literal("new"), vec![7], None, replace)
                .unwrap()
                .unwrap();
            assert_eq!(window, 2);
            // The old menu's close, heard once, before anything of the new one.
            assert_eq!(
                heard(),
                [
                    "close minecraft:generic_9x3".to_owned(),
                    format!("open {MOD_MENU}")
                ]
            );
            let packets: Vec<String> = sent(&rx)
                .iter()
                .map(|p| match p {
                    C::ContainerClose(close) => format!("close {}", close.container),
                    C::CustomPayload(payload) => format!("payload {}", payload.channel),
                    C::OpenScreen(open) => format!("open {}", open.container),
                    C::ContainerSetContent(content) => format!(
                        "content {} state {} slots {}",
                        content.container,
                        content.state,
                        content.items.len()
                    ),
                    other => format!("{other:?}"),
                })
                .collect();
            // The client's close of the old window for `CloseFirst` only (queued before the
            // removal, as `closeContainer` does), the inventory with the cursor stack back in
            // it, then the new menu's extra data, screen and contents.
            let mut expected = vec![
                "content 0 state 1 slots 46",
                "payload horizon:menu_extra",
                "open 2",
                "content 2 state 1 slots 45",
            ];
            if replace == MenuReplace::CloseFirst {
                expected.insert(0, "close 1");
            }
            assert_eq!(packets, expected);
            let g = &game.lan.as_ref().unwrap().hub.guests[0];
            assert_eq!(g.carried, None, "the cursor stack went back");
            assert_eq!(
                g.inventory.iter().flatten().cloned().collect::<Vec<_>>(),
                vec![stone]
            );
            assert_eq!(g.menu.as_ref().map(|m| (m.window, m.size)), Some((2, 9)));
            assert_eq!(
                game.lan.as_ref().unwrap().hub.native_menu_events,
                vec![NativeMenuEvent::Closed {
                    uuid: 123,
                    window: 1
                }],
                "the old menu closed on the server"
            );

            // Both notifications were delivered inline, without a second close.
            assert!(heard().is_empty());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mod_menu_backend_payload_and_refusals() {
        if super::super::native_entity_refs::tests::run_fresh_cases(
            "game::native_menus::tests::mod_menu_backend_payload_and_refusals",
            "HORIZON_MOD_MENU_BACKEND_CHILD",
            &["backend"],
        ) {
            return;
        }
        register_mod_menu();
        with_game(|game| {
            let (rx, key) = mod_menu_guest(game);
            let player = game.player(123).unwrap();
            let old = open(game, 1, "old", MenuReplace::CloseFirst);
            sent(&rx);
            let bytes = vec![0, 255, 17];
            let window = game
                .player_open_mod_menu(
                    player,
                    key,
                    Text::literal("new"),
                    bytes.clone(),
                    None,
                    MenuReplace::CloseFirst,
                )
                .unwrap()
                .unwrap();
            assert_eq!(window, old + 1);
            let packets = sent(&rx);
            let payload_at = packets
                .iter()
                .position(|p| {
                    matches!(p,
                        C::CustomPayload(p) if p.channel == horizon_protocol::menu_extra::CHANNEL
                    )
                })
                .unwrap();
            let open_at = packets
                .iter()
                .position(|p| {
                    matches!(p,
                        C::OpenScreen(p) if p.container == window
                    )
                })
                .unwrap();
            assert!(payload_at < open_at, "extra data must precede its window");
            let C::CustomPayload(payload) = &packets[payload_at] else {
                unreachable!()
            };
            assert_eq!(
                horizon_protocol::menu_extra::decode(&payload.data).unwrap(),
                horizon_protocol::menu_extra::Message {
                    window,
                    pos: None,
                    data: bytes
                }
            );
            assert_eq!(
                game.lan.as_ref().unwrap().hub.guests[0]
                    .menu
                    .as_ref()
                    .map(|m| (m.window, m.pos)),
                Some((window, None))
            );

            for (revision, extra, expected) in [
                (1, vec![0; 33 * 1024], mod_api::OpenMenuError::TooLarge),
                (0, vec![1], mod_api::OpenMenuError::PlayerUnavailable),
            ] {
                game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                    g.sender.menu_extra_rev = revision;
                });
                game.lan.as_mut().unwrap().hub.native_menu_events.clear();
                assert_eq!(
                    game.player_open_mod_menu(
                        player,
                        key,
                        Text::literal("refused"),
                        extra,
                        None,
                        MenuReplace::InPlace,
                    ),
                    Err(expected)
                );
                assert_eq!(
                    game.lan.as_ref().unwrap().hub.guests[0]
                        .menu
                        .as_ref()
                        .map(|m| m.window),
                    Some(window),
                    "refusal preserves the current menu"
                );
                assert!(game.lan.as_ref().unwrap().hub.native_menu_events.is_empty());
                assert!(sent(&rx).is_empty(), "refusal sends neither close nor open");
            }
        });
    }

    #[test]
    fn menu_clicks_map_to_the_inventory_below() {
        // A 6-row chest: 54 slots, then the inventory's 27, then the hotbar.
        assert_eq!(native_menu_inventory_slot(54, 3), None);
        assert_eq!(native_menu_inventory_slot(54, 54), Some(9));
        assert_eq!(native_menu_inventory_slot(54, 80), Some(35));
        assert_eq!(native_menu_inventory_slot(54, 81), Some(0));
        assert_eq!(native_menu_inventory_slot(54, 89), Some(8));
        assert_eq!(native_menu_inventory_slot(54, 90), None);
        assert_eq!(native_menu_inventory_slot(54, -999), None);
        assert_eq!(native_menu_inventory_slot(9, 9), Some(9));
    }
}

#[cfg(test)]
mod typed_menu_tests {
    use super::super::native_guest_turn_tests::with_guests;
    use horizon_client::{items::ItemStack, lan::menu::Slots};
    use mod_api::MenuReplace;

    /// A hopper's menu has five slots and a dispenser's nine, each padded or cut to its size, as a
    /// native menu the mods answer: its type's name, size and items are exactly these.
    #[test]
    #[ignore = "daily"]
    fn a_hopper_and_a_dispenser_menu_have_their_own_slot_counts() {
        with_guests(|game| {
            let title = || horizon_client::text::Text::literal("t");
            let stone = || Some(ItemStack::new("minecraft:stone", 2));
            let w = game
                .open_hopper_menu(12, title(), vec![stone(); 7], MenuReplace::CloseFirst)
                .unwrap();
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            let menu = guest.menu.as_ref().unwrap();
            assert_eq!(
                (menu.window, &*menu.registry_id, menu.size, menu.slots),
                (w, "minecraft:hopper", 5, Slots::Native)
            );
            assert_eq!(guest.native_menu, vec![stone(); 5]);
            game.open_dispenser_menu(12, title(), vec![stone()], MenuReplace::CloseFirst)
                .unwrap();
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            let menu = guest.menu.as_ref().unwrap();
            assert_eq!(
                (&*menu.registry_id, menu.size),
                ("minecraft:generic_3x3", 9)
            );
            let mut nine = vec![None; 9];
            nine[0] = stone();
            assert_eq!(guest.native_menu, nine);
            assert_eq!(
                game.open_hopper_menu(99, title(), Vec::new(), MenuReplace::CloseFirst),
                None
            );
        });
    }
}
