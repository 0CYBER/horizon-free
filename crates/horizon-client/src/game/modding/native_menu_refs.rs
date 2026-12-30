//! Handles to supported menus: shared reads, server storage and client clicks.
use super::{
    Game,
    lan_crafting::{load_player, machine_menu},
};
use horizon_client::{
    containers::BlockEntity,
    items::ItemStack,
    lan::{
        guest::Guest,
        menu::{SlotBacking, Slots, VEHICLE_KEY_Y},
    },
    menu::{Input, Kind, Menu},
};
use mod_api::__private::game::*;
use mod_api::{
    DragKind, EntityRef, MenuClick, MenuRef, MenuSlotBacking, MouseButton, PlayerRef, SwapWith,
};

impl Game<'_> {
    /// Submit clicks on the local player's live menu through normal prediction
    /// and `ContainerClick`. Slots use the same menu order as `slot`; `None`
    /// is outside (-999). All clicks are validated before any prediction or send.
    /// A drag expands to one complete quick-craft gesture.
    /// Refuses stale menus, invalid slots/hotbar indices, spectators, non-client hosts,
    /// the creative inventory screen and empty batches without changing items.
    /// The live local inventory menu (window 0) also clicks while playing.
    /// True means submitted, not accepted by the server: its corrections win.
    pub(super) fn menu_click(&mut self, menu: MenuRef, clicks: &[MenuClick]) -> bool {
        // The live inventory menu (window 0) stays clickable while playing,
        // as it was before screen replacement; other menus need their screen
        // (or its replacement) present.
        let open = self.menu_screen_present()
            || (self.screen == super::Screen::Playing && menu.fields().window == 0);
        if self.is_logical_server()
            || self.screen == super::Screen::Creative
            || self.spectator()
            || !open
        {
            return false;
        }
        let Some(name) = self.native_client_menu_name(menu) else {
            return false;
        };
        let Some(ops) = client_click_ops(name, clicks, self.instabuild()) else {
            return false;
        };
        self.remote_menu_ops(&ops)
    }

    /// `AbstractContainerScreen.slotClicked` with `ContainerInput.CLONE` and button 2,
    /// whatever the game mode: the menu itself decides what a clone does.
    pub(super) fn menu_middle_click(
        &mut self,
        menu: MenuRef,
        slot: usize,
    ) -> Result<(), mod_api::MenuMiddleClickError> {
        use mod_api::MenuMiddleClickError as Refused;
        if self.is_logical_server() || self.remote.is_none() {
            return Err(Refused::NotClient);
        }
        if self.screen == super::Screen::Creative
            || (self.screen == super::Screen::Mod
                && self.native_replaced_screen
                    == Some(super::ReplacedScreen::Stock(super::Screen::Creative)))
        {
            return Err(Refused::CreativeScreen);
        }
        if self.spectator() {
            return Err(Refused::Spectator);
        }
        // A menu the server closed under a mod's screen is no longer open.
        let open = self.detached_menu().is_none()
            && (self.menu_screen_present()
                || (self.screen == super::Screen::Playing && menu.fields().window == 0));
        let name = self
            .native_client_menu_name(menu)
            .filter(|_| open)
            .ok_or(Refused::NotOpen)?;
        let internal = i32::try_from(slot)
            .ok()
            .filter(|_| i16::try_from(slot).is_ok())
            .and_then(|slot| Self::inventory_screen_slot(name, slot))
            .filter(|slot| !Self::is_inventory_extra_slot(*slot))
            .ok_or(Refused::NoSuchSlot)?;
        let sent = if self.creative {
            self.remote_menu_ops(&[(Some(internal), 2, Input::Clone)])
        } else {
            self.remote_clone_unpredicted(internal)
        };
        if sent {
            Ok(())
        } else {
            Err(Refused::NoSuchSlot)
        }
    }

    /// Close the local player's open container screen as Escape does
    /// (`AbstractContainerScreen.onClose`, `LocalPlayer.closeContainer`): the
    /// server is told (`ContainerClose`) and the screen goes. Refuses stale
    /// menus, non-client hosts and a menu whose screen is not open, such as
    /// the inventory menu while playing. True means the container close was
    /// committed/sent; the screen transition itself can still be kept by a
    /// `screen_opening` `Cancel`.
    pub(super) fn menu_close(&mut self, menu: MenuRef) -> bool {
        if self.is_logical_server()
            || !self.menu_screen_present()
            || self.native_client_menu_name(menu).is_none()
        {
            return false;
        }
        self.close_container();
        // The menu is closed: a pending screen change must not close it again.
        self.native_replaced_screen = None;
        self.set_screen(super::Screen::Playing);
        // A `screen_opening` Cancel keeps the replacement up; only grab the
        // pointer when play actually resumes.
        if self.screen == super::Screen::Playing {
            self.capture(true);
        }
        true
    }

    /// `ServerPlayer.closeContainer` of a guest's menu: every menu they have open closes through
    /// the path a disconnect and a `stillValid` failure use, then their client is told. Refuses
    /// clients, stale menus, a player swapped in for a turn, and the inventory menu (window 0),
    /// which is never closed.
    pub(super) fn menu_close_container(&mut self, menu: MenuRef) -> bool {
        if !self.is_logical_server() || menu.fields().window == 0 {
            return false;
        }
        let Some(conn) = self.native_menu_guest(menu).map(|guest| guest.conn) else {
            return false;
        };
        self.guest_close_menus_and_tell(conn);
        true
    }

    /// The server's `destroy_carried`: the carried (cursor) stack of a guest's open menu is
    /// deleted, in survival and creative alike, and the guest's client is sent the menu and the
    /// empty cursor again. `Some(had)`; None for a client or a menu the game cannot address.
    pub(super) fn menu_discard_carried(&mut self, menu: MenuRef) -> Option<bool> {
        if !self.is_logical_server() {
            return None;
        }
        let conn = self.native_menu_guest(menu)?.conn;
        let window = menu.fields().window;
        let host = self.lan.as_mut()?;
        let gi = host.hub.guests.iter().position(|g| g.conn == conn)?;
        let had = host.hub.guests.update(gi, |guest| {
            guest.retained_cursor = false;
            guest.carried.take().is_some_and(|stack| stack.count > 0)
        });
        if window == 0 {
            host.hub.send_inventory(gi);
            return Some(had);
        }
        // The slots are read from the guest's own level, which an online guest may not share
        // with the host's current one.
        let dimension = host.hub.guests[gi].dimension;
        let world = if &*dimension == self.dim.id() {
            Some(&self.world)
        } else {
            self.levels.parked_world_of(&dimension)
        };
        let resent = world.is_some_and(|world| host.hub.resend_menu(conn, window, world));
        if !resent {
            // The menu cannot be read (its block entity is gone, or its level is not open): the
            // guest's cursor must not keep the stack the server deleted, so the container
            // closes and the inventory is sent again.
            self.guest_close_menus_and_tell(conn);
            if let Some(host) = self.lan.as_mut() {
                host.hub.send_inventory(gi);
            }
        }
        Some(had)
    }

    /// `AbstractContainerMenu.slotsChanged` of every crafting grid guest `player` has open, the
    /// grids unchanged, for a mod whose `crafting_recipe_choice` answer changed: the inventory's
    /// grid, an open crafting table, and a mod's crafting menu (made again by this tick's
    /// `lan_mod_crafting_tick`). Refuses clients, stale players and the acting player.
    pub(super) fn player_crafting_changed(&mut self, player: PlayerRef) -> bool {
        if !self.is_logical_server() {
            return false;
        }
        let Some(super::native_server::PlayerRead::Guest(guest)) = self.player_handle_read(player)
        else {
            return false;
        };
        let conn = guest.conn;
        self.guest_craft_result(conn);
        self.lan_table_slots_changed(conn);
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        host.hub
            .update_guest(conn, |g| {
                if let Some(m) = g
                    .menu
                    .as_mut()
                    .filter(|m| m.mod_type.is_some_and(|t| t.crafting.is_some()))
                {
                    m.craft = None;
                }
            })
            .is_some()
    }

    /// Press button `button` of the local player's open menu as a click on
    /// one of its buttons does (`MultiPlayerGameMode.handleInventoryButtonClick`,
    /// `ContainerButtonClick`): the server's menu decides what it does
    /// (`clickMenuButton`, and `menu_button` for a mod's menu). For a client
    /// mod's own input on a menu's screen where `screen_click` doesn't come,
    /// such as a key or the wheel; no sound, that is the screen's. Refuses
    /// stale menus, non-client hosts and the inventory menu, which no server
    /// opened. True means sent, not that the menu took it.
    pub(super) fn menu_click_button(&mut self, menu: MenuRef, button: i32) -> bool {
        !self.is_logical_server()
            && self.native_client_menu_name(menu).is_some()
            && self.remote_button_click(button)
    }

    fn menu_screen_present(&self) -> bool {
        self.screen == super::Screen::Inventory
            || (self.screen == super::Screen::Mod
                && self.native_replaced_screen
                    == Some(super::ReplacedScreen::Stock(super::Screen::Inventory)))
    }

    fn container_screen_visible(&self) -> bool {
        self.menu_screen_present()
            && self
                .remote
                .as_ref()
                .is_some_and(|remote| remote.has_level())
            && !self.screen_over_playing()
            && !self.remote_loading()
    }

    pub(super) fn screen_menu(&self) -> Option<MenuRef> {
        self.container_screen_visible().then_some(())?;
        self.local_client_menu()
    }

    pub(super) fn menu_hovered_slot(&self, menu: MenuRef) -> Option<usize> {
        if self.screen != super::Screen::Inventory {
            return None;
        }
        let renderer = self.renderer.as_ref()?;
        let batch = super::HudBatch::new(
            [renderer.config.width, renderer.config.height],
            self.settings.gui_scale_inputs(),
        );
        self.inventory_menu_hovered_slot(menu, &batch)
    }

    pub(super) fn menu_inventory_type(&self, menu: MenuRef) -> Option<String> {
        if self.screen != super::Screen::Inventory || self.station.is_some() || self.mount_active()
        {
            return None;
        }
        self.native_client_menu_name(menu).map(str::to_owned)
    }

    pub(super) fn menu_creative_order(&self, menu: MenuRef, stack: &ItemStack) -> Option<usize> {
        self.native_client_menu_name(menu)?;
        self.creative_screen.order_of(stack)
    }

    pub(super) fn menu_stack_limit(&self, menu: MenuRef, stack: &ItemStack) -> Option<u32> {
        self.native_client_menu_name(menu)?;
        Some(self.max_stack(stack))
    }

    pub(super) fn menu_quick_craft_slot_count(&self, menu: MenuRef) -> Option<usize> {
        if self.is_logical_server()
            || self.screen == super::Screen::Creative
            || self.native_client_menu_name(menu).is_none()
        {
            return None;
        }
        Some(self.inv_drag.as_ref().map_or(0, |(_, slots)| slots.len()))
    }

    pub(super) fn menu_quick_move_landing(
        &mut self,
        menu: MenuRef,
        slot: usize,
    ) -> Option<Vec<usize>> {
        let name = self.native_client_menu_name(menu)?;
        let source = Self::inventory_screen_slot(name, i32::try_from(slot).ok()?)?;
        let mut landing = None;
        self.menu_session(|model, env, to_menu| {
            landing = Some(model.quick_move_landing(env, to_menu(source)?));
            Some(false)
        });
        landing
    }

    pub(super) fn menu_cancel_quick_craft(&mut self, menu: MenuRef) -> bool {
        if self.is_logical_server()
            || self.screen == super::Screen::Creative
            || self.native_client_menu_name(menu).is_none()
        {
            return false;
        }
        cancel_inventory_drag(&mut self.inv_drag, &mut self.inv_clicks)
    }

    fn inventory_menu_hovered_slot(&self, menu: MenuRef, batch: &super::HudBatch) -> Option<usize> {
        self.container_screen_visible().then_some(())?;
        let name = self.native_client_menu_name(menu)?;
        let slot = self.slot_at(batch, self.cursor.input().0, self.cursor.input().1)?;
        Self::menu_slot_index(name, slot)
    }

    pub(super) fn menu_slot_boxes(&self, menu: MenuRef) -> Option<Vec<Option<[f32; 4]>>> {
        if !matches!(
            self.screen,
            super::Screen::Inventory | super::Screen::Creative
        ) || !self.screen_hooks_open()
        {
            return None;
        }
        let name = self.native_client_menu_name(menu)?;
        let renderer = self.renderer.as_ref()?;
        let batch = super::HudBatch::new(
            [renderer.config.width, renderer.config.height],
            self.settings.gui_scale_inputs(),
        );
        self.inventory_menu_slot_boxes(name, &batch)
    }

    pub(super) fn menu_creative_catalog(
        &self,
        menu: MenuRef,
    ) -> Option<Vec<([f32; 4], Option<ItemStack>)>> {
        if !self.screen_hooks_open() {
            return None;
        }
        let renderer = self.renderer.as_ref()?;
        let batch = super::HudBatch::new(
            [renderer.config.width, renderer.config.height],
            self.settings.gui_scale_inputs(),
        );
        self.creative_catalog_cells(menu, &batch)
    }

    fn creative_catalog_cells(
        &self,
        menu: MenuRef,
        batch: &super::HudBatch,
    ) -> Option<Vec<([f32; 4], Option<ItemStack>)>> {
        let creative_screen = self.screen == super::Screen::Creative
            || (self.screen == super::Screen::Mod
                && self.native_replaced_screen
                    == Some(super::ReplacedScreen::Stock(super::Screen::Creative)));
        if !creative_screen {
            return None;
        }
        self.native_client_menu_name(menu)?;
        if self.creative_screen.tab().inventory {
            return Some(Vec::new());
        }
        let (ox, oy) = Self::creative_origin(batch);
        let window = self.creative_screen.display_window(&self.pack.names);
        Some(
            horizon_client::creative::Creative::display_slots()
                .map(|(slot, (dx, dy))| {
                    ([ox + dx, oy + dy, 16.0, 16.0], window.stack(slot).cloned())
                })
                .collect(),
        )
    }

    fn inventory_menu_slot_boxes(
        &self,
        name: &str,
        batch: &super::HudBatch,
    ) -> Option<Vec<Option<[f32; 4]>>> {
        Self::inventory_screen_slot(name, 0)?;
        if self.book_covers_menu(batch.width) {
            return None;
        }
        let visible = self.slots();
        let (ox, oy) = self.inventory_origin(batch);
        Some(
            (0..)
                .map_while(|slot| Self::inventory_screen_slot(name, slot))
                .map(|slot| {
                    visible.contains(&slot).then(|| {
                        let (x, y) = self.slot_position(slot);
                        [ox + x, oy + y, 16.0, 16.0]
                    })
                })
                .collect(),
        )
    }

    pub(super) fn native_client_menu_name(&self, menu: MenuRef) -> Option<&str> {
        let remote = self.remote.as_ref().filter(|remote| remote.logged_in)?;
        let epoch = self.native_lifecycle.epoch()?;
        (menu.fields().player.fields().entity.epoch() == epoch
            && menu.fields().player.fields().entity.id()
                == super::wire_entity_id_to_u32(remote.entity_id)
            && menu.fields().player.fields().uuid == remote.profile
            && menu.fields().generation == remote.menu.generation
            && menu.fields().window == remote.menu.as_ref().map_or(0, |entry| entry.0))
        .then_some(())?;
        Some(
            remote
                .menu
                .as_ref()
                .map_or("inventory", |entry| entry.1.as_str()),
        )
    }

    /// The local player in a logged-in client world.
    pub(super) fn local_player(&self) -> Option<PlayerRef> {
        let remote = self.remote.as_ref().filter(|remote| remote.logged_in)?;
        self.player(remote.profile)
    }

    pub(in crate::game) fn local_client_menu(&self) -> Option<MenuRef> {
        let remote = self.remote.as_ref()?;
        let open = remote.menu.as_ref();
        Self::inventory_screen_slot(open.map_or("inventory", |entry| entry.1.as_str()), 0)?;
        Some(mod_api::__private::game::menu_ref(
            self.local_player()?,
            open.map_or(0, |entry| entry.0),
            remote.menu.generation,
        ))
    }

    fn native_menu_guest(&self, menu: MenuRef) -> Option<&Guest> {
        let super::native_server::PlayerRead::Guest(guest) =
            self.player_handle_read(menu.fields().player)?
        else {
            return None;
        };
        let host = self.lan.as_ref()?;
        (host.hub.holder_guest(guest.uuid, self.dim.id())?.conn == guest.conn).then_some(())?;
        (guest.menu_generation == menu.fields().generation).then_some(())?;
        // A queued close can arrive after the same window number was reused.
        // Do not lend the replacement through either menu lookup in that callback.
        if self
            .closing_slots(guest.uuid, menu.fields().window)
            .is_some()
        {
            return None;
        }
        if let Some(open) = &guest.menu {
            (open.window == menu.fields().window).then_some(guest)
        } else {
            let play = host.play.get(&guest.conn);
            let menus = host.menus.get(&guest.conn);
            if menu.fields().window != 0
                || menus.is_some_and(|m| m.crafting.table.is_some() || m.station.is_some())
                || play.is_some_and(|p| {
                    p.merchant.is_some() || p.lectern.is_some() || p.mount_window.is_some()
                })
            {
                return None;
            }
            Some(guest)
        }
    }

    /// A player's current supported menu. On a client only the local player has one;
    /// on a server, not every guest menu has backing that can be addressed here.
    pub(super) fn player_container_menu(&self, player: PlayerRef) -> Option<MenuRef> {
        if self.remote.is_some() {
            return self
                .local_client_menu()
                .filter(|menu| menu.fields().player == player);
        }
        let super::native_server::PlayerRead::Guest(guest) = self.player_handle_read(player)?
        else {
            return None;
        };
        let menu = mod_api::__private::game::menu_ref(
            player,
            guest.menu.as_ref().map_or(0, |m| m.window),
            guest.menu_generation,
        );
        self.native_menu_guest(menu)?;
        Some(menu)
    }

    /// Container id (0 for the player's inventory menu).
    pub(super) fn menu_container_id(&self, menu: MenuRef) -> Option<i32> {
        self.native_menu_guest(menu)?;
        Some(menu.fields().window)
    }

    /// Synchronized state id (`AbstractContainerMenu.getStateId`): the value the last content or
    /// slot sync for this menu carried. None for a stale, foreign or closed menu handle.
    pub(super) fn menu_state_id(&self, menu: MenuRef) -> Option<i32> {
        if let Some(remote) = self.remote.as_ref() {
            self.native_client_menu_name(menu)?;
            return Some(remote.state_id_for(menu.fields().window));
        }
        let guest = self.native_menu_guest(menu)?;
        Some(guest.menu.as_ref().map_or(guest.menu_state, |m| m.state))
    }

    /// Registry menu type; the inventory and mount menus have no MenuType in vanilla.
    /// The outer None means an unavailable menu.
    pub(super) fn menu_kind(&self, menu: MenuRef) -> Option<Option<String>> {
        if self.remote.is_some() {
            let name = self.native_client_menu_name(menu)?;
            // Mount inventories name no MenuType either: `horizon:mount<columns>`
            // is the client's layout key for them, not a registry menu id.
            let is_mount_layout = name.strip_prefix("horizon:mount").is_some_and(|columns| {
                !columns.is_empty() && columns.bytes().all(|byte| byte.is_ascii_digit())
            });
            if name == "inventory" || is_mount_layout {
                return Some(None);
            }
            return self
                .remote_menu_type()
                .filter(|kind| !kind.is_empty())
                .map(|kind| Some(kind.to_owned()));
        }
        let guest = self.native_menu_guest(menu)?;
        match &guest.menu {
            Some(m) => Some(Some(
                self.lan
                    .as_ref()?
                    .hub
                    .registry_name("minecraft:menu", m.kind)?
                    .to_owned(),
            )),
            None => Some(None),
        }
    }

    /// Number of slots in AbstractContainerMenu.slots.
    pub(super) fn menu_slot_count(&self, menu: MenuRef) -> Option<usize> {
        if self.remote.is_some() {
            let name = self.native_client_menu_name(menu)?;
            Self::inventory_screen_slot(name, 0)?;
            return Some(
                (0..)
                    .map_while(|slot| Self::inventory_screen_slot(name, slot))
                    .count(),
            );
        }
        let guest = self.native_menu_guest(menu)?;
        Some(guest.menu.as_ref().map_or(46, |m| m.slot_count()))
    }

    /// The storage menu slot `slot` shows (`Slot.container` and `getContainerSlot`): the
    /// player's inventory by `ENTITY_ITEMS` index (`InventoryMenu`'s armour slots 5..9 go head
    /// to feet), a block entity's or an entity's slot, the ender chest's, the crafting grid's
    /// or a mod's chest menu's.
    pub(super) fn menu_slot_backing(&self, menu: MenuRef, slot: usize) -> Option<MenuSlotBacking> {
        if self.remote.is_some() {
            let name = self.native_client_menu_name(menu)?;
            if name == "inventory" {
                return match slot {
                    0 => Some(MenuSlotBacking::CraftResult),
                    1..=4 => Some(MenuSlotBacking::CraftGrid(slot - 1)),
                    5..=8 => Some(MenuSlotBacking::Player(39 - (slot - 5))),
                    9..=35 => Some(MenuSlotBacking::Player(slot)),
                    36..=44 => Some(MenuSlotBacking::Player(slot - 36)),
                    45 => Some(MenuSlotBacking::Player(40)),
                    _ => None,
                };
            }
            let count = self.menu_slot_count(menu)?;
            if count > 36 && slot >= count - 36 {
                return match slot - (count - 36) {
                    n @ 0..=26 => Some(MenuSlotBacking::Player(n + 9)),
                    n @ 27..=35 => Some(MenuSlotBacking::Player(n - 27)),
                    _ => None,
                };
            }
            return None;
        }
        let guest = self.native_menu_guest(menu)?;
        let Some(open) = &guest.menu else {
            return match slot {
                0 => Some(MenuSlotBacking::CraftResult),
                1..=4 => Some(MenuSlotBacking::CraftGrid(slot - 1)),
                5..=8 => Some(MenuSlotBacking::Player(39 - (slot - 5))),
                9..=35 => Some(MenuSlotBacking::Player(slot)),
                36..=44 => Some(MenuSlotBacking::Player(slot - 36)),
                45 => Some(MenuSlotBacking::Player(40)),
                _ => None,
            };
        };
        // A block menu whose block entities no longer show its slots (a chest's, over a
        // furnace set in its place) backs none of them, the player's included, until the close
        // pass ends it (`Container.stillValid`).
        let level = self.level(&guest.dimension)?;
        let world = self.native_level_world(level)?;
        if open
            .slots
            .block_slots(world)
            .is_some_and(|n| n != open.size)
        {
            return None;
        }
        if slot >= open.size {
            return match slot - open.size {
                n @ 0..=26 => Some(MenuSlotBacking::Player(n + 9)),
                n @ 27..=35 => Some(MenuSlotBacking::Player(n - 27)),
                n @ 36..=39 if open.has_equipment() => Some(MenuSlotBacking::Player(39 - (n - 36))),
                40 if open.has_equipment() => Some(MenuSlotBacking::Player(40)),
                _ => None,
            };
        }
        if open.hidden.contains(&slot) {
            return None;
        }
        Some(match open.slots.backing(world, slot)? {
            SlotBacking::Block(pos, n) if pos.1 == VEHICLE_KEY_Y => MenuSlotBacking::Entity {
                entity: EntityRef::new(level.epoch(), pos.2 as u32),
                slot: n,
            },
            SlotBacking::Block(pos, n) => MenuSlotBacking::BlockEntity {
                level,
                pos: [pos.0, pos.1, pos.2],
                slot: n,
            },
            SlotBacking::Ender(n) => MenuSlotBacking::Ender(n),
            // Only a slot a mod backed (`player_back_mod_menu_slots`) reads as a place.
            SlotBacking::Native(n) => match self.native_menu_place(guest.conn, open.window, n) {
                Some(place) => MenuSlotBacking::Place(place),
                None => MenuSlotBacking::Native(n),
            },
        })
    }

    /// Full stack at a menu index. Outer None means unavailable or out of
    /// range; Some(None) means an empty slot.
    pub(super) fn menu_slot(&self, menu: MenuRef, slot: usize) -> Option<Option<ItemStack>> {
        if self.remote.is_some() {
            let name = self.native_client_menu_name(menu)?;
            let index = Self::inventory_screen_slot(name, i32::try_from(slot).ok()?)?;
            return Some(self.slot_view(index));
        }
        let backing = self.menu_slot_backing(menu, slot)?;
        let guest = self.native_menu_guest(menu)?;
        Some(match backing {
            MenuSlotBacking::BlockEntity { .. } | MenuSlotBacking::Entity { .. } => {
                let world = self.native_level_world(self.level(&guest.dimension)?)?;
                guest.menu.as_ref()?.slots.get(world, guest, slot)
            }
            MenuSlotBacking::Player(n @ 0..36) => guest.inventory.get(n)?.clone(),
            MenuSlotBacking::Player(n @ 36..40) => guest.armor[39 - n].clone(),
            MenuSlotBacking::Player(_) => guest.offhand.clone(),
            MenuSlotBacking::CraftGrid(n) => guest.craft_grid.get(n)?.clone(),
            MenuSlotBacking::CraftResult => guest.craft_result.clone(),
            MenuSlotBacking::Ender(n) => guest.ender_items.get(n)?.clone(),
            MenuSlotBacking::Native(n) => guest.native_menu.get(n)?.clone(),
            // The place's mirror, refreshed after each click and each tick.
            MenuSlotBacking::Place(_) => guest.native_menu.get(slot)?.clone(),
            _ => unreachable!("MenuSlotBacking: unhandled variant"),
        })
    }

    /// How many of `stack` menu slot `slot` holds (`Slot.mayPlace`, then `Slot.getMaxStackSize`):
    /// a furnace's fuel slot one bucket, an armour slot one piece that fits it, a crafting result
    /// none.
    pub(super) fn menu_slot_holds(
        &self,
        menu: MenuRef,
        slot: usize,
        stack: &ItemStack,
    ) -> Option<u32> {
        if self.remote.is_some() {
            let name = self.native_client_menu_name(menu)?;
            Self::inventory_screen_slot(name, i32::try_from(slot).ok()?)?;
            self.container_screen_visible().then_some(())?;
            return self.inventory_menu_slot_holds(name, slot, stack);
        }
        if let Some(MenuSlotBacking::Place(place)) = self.menu_slot_backing(menu, slot)
            && place.is_result()
        {
            return Some(0);
        }
        if self.menu_slot_take_only(menu, slot) {
            return Some(0);
        }
        let rules = self.native_menu_rules(menu, slot)?;
        Some(rules.slot_holds(&self.menu_env(), slot, stack))
    }

    /// Whether menu slot `slot` gives up what it holds (`Slot.mayPickup`): bound armour stays
    /// on outside creative.
    pub(super) fn menu_slot_gives(&self, menu: MenuRef, slot: usize) -> Option<bool> {
        if self.remote.is_some() {
            let name = self.native_client_menu_name(menu)?;
            Self::inventory_screen_slot(name, i32::try_from(slot).ok()?)?;
            self.container_screen_visible().then_some(())?;
            return self.inventory_menu_slot_gives(name, slot);
        }
        let rules = self.native_menu_rules(menu, slot)?;
        // The result slot of a crafting menu without a block is the mod's to fill, and a click on
        // it the mod's to answer: the game has made no craft there to compare it with.
        if self
            .native_menu_guest(menu)
            .and_then(|guest| guest.menu.as_ref())
            .filter(|open| open.slots == Slots::Native)
            .and_then(|open| open.mod_type?.crafting)
            .is_some_and(|crafting| crafting.result == slot)
        {
            return Some(true);
        }
        Some(rules.slot_gives(&self.menu_env(), slot))
    }

    /// The menu engine's model of `menu`, holding slot `slot`, for its slots' rules: the
    /// inventory menu, a furnace's, brewing stand's, crafter's or content mod's menu over its
    /// block entity, a shulker box's, or a plain container of the menu's size. None for a slot
    /// with no backing (`menu_slot_backing`), and for one the model hasn't.
    fn native_menu_rules(&self, menu: MenuRef, slot: usize) -> Option<Box<Menu>> {
        self.menu_slot_backing(menu, slot)?;
        let guest = self.native_menu_guest(menu)?;
        let (kind, disabled, menu_id) = match &guest.menu {
            None => (Kind::Inventory, None, None),
            Some(open) => {
                let world = self.native_level_world(self.level(&guest.dimension)?)?;
                let name = self
                    .lan
                    .as_ref()?
                    .hub
                    .registry_name("minecraft:menu", open.kind);
                let entity = match open.slots {
                    Slots::Block(pos) => world.block_entities.get(&pos),
                    _ => None,
                };
                let kind = match entity.and_then(|e| machine_menu(e, open.mod_type)) {
                    Some((kind, _)) => kind,
                    None if name == Some("minecraft:shulker_box") => Kind::Shulker,
                    // A mod's menu type has the slots it declares, not rows of nine.
                    None if open.mod_type.is_some_and(|t| t.slots == open.size) => {
                        Kind::Mod(open.mod_type?)
                    }
                    None if open.size == 5 => Kind::Hopper,
                    None if open.size == 9 => Kind::Dispenser,
                    None => Kind::Chest(open.size / 9),
                };
                // `CrafterSlot.mayPlace`: a disabled slot takes nothing.
                let disabled = match entity {
                    Some(BlockEntity::Crafter(c)) => Some(c.disabled),
                    _ => None,
                };
                (kind, disabled, name)
            }
        };
        let mut rules = Box::new(Menu::new(kind));
        rules.set_registry_id(menu_id);
        if let Some(open) = guest.menu.as_ref() {
            let world = self.native_level_world(self.level(&guest.dimension)?)?;
            let limits = open.slots.stack_limits(world, open.size);
            rules.set_container_limits(limits);
        }
        (slot < rules.slot_count()).then_some(())?;
        load_player(&mut rules, guest);
        for (k, off) in disabled.iter().flatten().enumerate() {
            rules.data[k] = i32::from(*off);
        }
        Some(rules)
    }

    /// The game's own storage menu slot `slot` shows, for a write: the ender chest's, the
    /// crafting grid's or a mod's chest menu's slot, kept on the guest. None for any other.
    pub(super) fn native_menu_storage(
        &mut self,
        menu: MenuRef,
        slot: usize,
    ) -> Option<&mut Option<ItemStack>> {
        let backing = self.menu_slot_backing(menu, slot)?;
        let guests = &mut self.lan.as_mut()?.hub.guests;
        let index = guests.iter().position(|g| {
            g.placed
                && g.uuid == menu.fields().player.uuid()
                && g.entity_id as u32 == menu.fields().player.entity().id()
        })?;
        match backing {
            MenuSlotBacking::Ender(n) => guests.ender_items_mut(index)?.get_mut(n),
            MenuSlotBacking::CraftGrid(n) => guests.craft_grid_mut(index)?.get_mut(n),
            MenuSlotBacking::Native(n) => guests.native_menu_mut(index)?.get_mut(n),
            _ => None,
        }
    }

    /// Carried (cursor) stack; outer None means unavailable.
    pub(super) fn menu_carried(&self, menu: MenuRef) -> Option<Option<ItemStack>> {
        if self.remote.is_some() {
            self.native_client_menu_name(menu)?;
            return Some(self.carried.clone());
        }
        Some(self.native_menu_guest(menu)?.carried.clone())
    }

    /// Discard the carried (cursor) stack of the local player's open creative
    /// inventory screen, as clicking its destroy slot does
    /// (`CreativeModeInventoryScreen.slotClicked`): clears the locally owned
    /// carried stack and resets drag/click state without telling the server.
    /// Refuses stale, non-client, and non-creative menus with `None`.
    pub(super) fn menu_destroy_carried(&mut self, menu: MenuRef) -> Option<bool> {
        let creative_screen = self.screen == super::Screen::Creative
            || (self.screen == super::Screen::Mod
                && self.native_replaced_screen
                    == Some(super::ReplacedScreen::Stock(super::Screen::Creative)));
        if self.is_logical_server()
            || !creative_screen
            || self.native_client_menu_name(menu) != Some("inventory")
        {
            return None;
        }
        let had = self.carried.take().is_some_and(|stack| stack.count > 0);
        self.inv_drag = None;
        self.inv_clicks = Default::default();
        Some(had)
    }
}
fn cancel_inventory_drag(
    drag: &mut Option<(i32, Vec<usize>)>,
    clicks: &mut horizon_client::container_screen::Clicks,
) -> bool {
    *clicks = Default::default();
    drag.take().is_some()
}

fn client_click_ops(
    menu: &str,
    clicks: &[MenuClick],
    creative: bool,
) -> Option<Vec<(Option<usize>, i32, Input)>> {
    if clicks.is_empty() {
        return None;
    }
    let mapped_slot =
        |slot| Game::inventory_screen_slot(menu, i32::from(i16::try_from(slot).ok()?));
    let mut ops = Vec::new();
    for click in clicks {
        let op = match click {
            MenuClick::Pickup { slot, button } => (
                match slot {
                    Some(slot) => Some(mapped_slot(*slot)?),
                    None => None,
                },
                match button {
                    MouseButton::Left => 0,
                    MouseButton::Right => 1,
                },
                Input::Pickup,
            ),
            MenuClick::QuickMove { slot } => (Some(mapped_slot(*slot)?), 0, Input::QuickMove),
            MenuClick::Swap { slot, with } => (
                Some(mapped_slot(*slot)?),
                match with {
                    SwapWith::Hotbar(index) if *index <= 8 => i32::from(*index),
                    SwapWith::Offhand => 40,
                    _ => return None,
                },
                Input::Swap,
            ),
            MenuClick::Clone { slot } if creative => (Some(mapped_slot(*slot)?), 2, Input::Clone),
            MenuClick::Throw { slot, whole_stack } => (
                Some(mapped_slot(*slot)?),
                i32::from(*whole_stack),
                Input::Throw,
            ),
            MenuClick::Drag { kind, slots } => {
                let mode = match kind {
                    DragKind::Split => 0,
                    DragKind::One => 4,
                    DragKind::Clone if creative => 8,
                    _ => return None,
                };
                ops.push((None, mode, Input::QuickCraft));
                for slot in slots {
                    ops.push((Some(mapped_slot(*slot)?), mode + 1, Input::QuickCraft));
                }
                ops.push((None, mode + 2, Input::QuickCraft));
                continue;
            }
            MenuClick::PickupAll { slot } => (Some(mapped_slot(*slot)?), 0, Input::PickupAll),
            _ => return None,
        };
        ops.push(op);
    }
    Some(ops)
}

#[cfg(test)]
#[path = "native_menu_refs/tests.rs"]
mod tests;
