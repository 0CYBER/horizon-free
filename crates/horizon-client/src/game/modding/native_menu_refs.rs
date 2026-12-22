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

    fn local_client_menu(&self) -> Option<MenuRef> {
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
mod tests {
    use super::super::api_values::TryIntoApi;
    use super::super::{lan::LanSettings, native_entity_refs::tests::with_game};
    use super::*;
    use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::{
        Arc,
        atomic::{AtomicI32, AtomicUsize},
    };

    #[test]
    #[ignore = "daily"]
    fn inventory_boxes_follow_menu_indices_and_the_input_layout() {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            game.screen = super::super::Screen::Inventory;
            let batch = super::super::HudBatch::new([800, 600], game.settings.gui_scale_inputs());
            let boxes = game.inventory_menu_slot_boxes("inventory", &batch).unwrap();
            assert_eq!(boxes.len(), 46);
            for (index, expected_slot) in [(0, 200), (9, 9), (36, 0), (45, 564)] {
                let [x, y, w, h] = boxes[index].unwrap();
                assert_eq!(
                    game.slot_at(&batch, x + w / 2.0, y + h / 2.0),
                    Some(expected_slot)
                );
            }
            assert!(
                game.inventory_menu_slot_boxes("unsupported", &batch)
                    .is_none()
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn creative_boxes_follow_the_selected_tab() {
        use super::super::{
            Creative, HudBatch, Screen, native_entity_refs::tests::with_client_game,
        };

        with_client_game(|game| {
            game.settings.gui_scale = 1;
            let batch = HudBatch::new([800, 600], game.settings.gui_scale_inputs());
            let (ox, oy) = batch.centered_origin(Creative::WIDTH, Creative::HEIGHT);
            game.screen = Screen::Creative;

            let inv_tab = game
                .creative_screen
                .tabs
                .iter()
                .position(|tab| tab.inventory)
                .unwrap();
            game.creative_screen.selected = inv_tab;
            let boxes = game.inventory_menu_slot_boxes("inventory", &batch).unwrap();
            assert_eq!(boxes.len(), 46);
            for slot in 0..=4 {
                assert_eq!(boxes[slot], None, "crafting slot {slot} must be hidden");
            }
            for slot in 5..=8 {
                let p = slot - 5;
                let expected = [
                    ox + 54.0 + (p / 2) as f32 * 54.0,
                    oy + 6.0 + (p % 2) as f32 * 27.0,
                    16.0,
                    16.0,
                ];
                assert_eq!(boxes[slot], Some(expected));
                assert_eq!(
                    game.slot_at(&batch, expected[0] + 8.0, expected[1] + 8.0),
                    Some(560 + p)
                );
            }
            for slot in 9..=35 {
                let expected = [
                    ox + 9.0 + ((slot - 9) % 9) as f32 * 18.0,
                    oy + 54.0 + ((slot - 9) / 9) as f32 * 18.0,
                    16.0,
                    16.0,
                ];
                assert_eq!(boxes[slot], Some(expected));
                assert_eq!(
                    game.slot_at(&batch, expected[0] + 8.0, expected[1] + 8.0),
                    Some(slot)
                );
            }
            for slot in 36..=44 {
                let col = slot - 36;
                let expected = [ox + 9.0 + col as f32 * 18.0, oy + 112.0, 16.0, 16.0];
                assert_eq!(boxes[slot], Some(expected));
                assert_eq!(
                    game.slot_at(&batch, expected[0] + 8.0, expected[1] + 8.0),
                    Some(col)
                );
            }
            let offhand = [ox + 35.0, oy + 20.0, 16.0, 16.0];
            assert_eq!(boxes[45], Some(offhand));
            assert_eq!(
                game.slot_at(&batch, offhand[0] + 8.0, offhand[1] + 8.0),
                Some(564)
            );

            let item_tab = game
                .creative_screen
                .tabs
                .iter()
                .position(|tab| !tab.inventory && !tab.search)
                .unwrap();
            let search_tab = game
                .creative_screen
                .tabs
                .iter()
                .position(|tab| tab.search)
                .unwrap();
            for tab in [item_tab, search_tab] {
                game.creative_screen.selected = tab;
                let boxes = game.inventory_menu_slot_boxes("inventory", &batch).unwrap();
                assert_eq!(boxes.len(), 46);
                for slot in (0..=35).chain(std::iter::once(45)) {
                    assert_eq!(boxes[slot], None, "tab {tab} slot {slot} must be hidden");
                }
                for slot in 36..=44 {
                    let col = slot - 36;
                    let expected = [ox + 9.0 + col as f32 * 18.0, oy + 112.0, 16.0, 16.0];
                    assert_eq!(boxes[slot], Some(expected));
                    assert_eq!(
                        game.slot_at(&batch, expected[0] + 8.0, expected[1] + 8.0),
                        Some(col)
                    );
                }
            }

            // Inventory screen layout stays unchanged.
            game.screen = Screen::Inventory;
            let inv_boxes = game.inventory_menu_slot_boxes("inventory", &batch).unwrap();
            assert_eq!(inv_boxes.len(), 46);
            assert!(inv_boxes.iter().all(Option::is_some));
            let [x, y, w, h] = inv_boxes[0].unwrap();
            assert_eq!(game.slot_at(&batch, x + w / 2.0, y + h / 2.0), Some(200));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn hovered_stack_keeps_components_across_inventory_and_creative_tabs() {
        use super::super::{
            Creative, HudBatch, Screen, native_entity_refs::tests::with_client_game,
        };
        use horizon_core::nbt::Tag;
        use std::collections::BTreeMap;

        with_client_game(|game| {
            game.settings.gui_scale = 1;
            let batch = HudBatch::new([800, 600], game.settings.gui_scale_inputs());
            let (ox, oy) = batch.centered_origin(Creative::WIDTH, Creative::HEIGHT);

            let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
            sword.damage = 17;
            sword.data_mut().set_other(
                "minecraft:enchantments",
                Some(Tag::Compound(BTreeMap::from([(
                    "minecraft:sharpness".into(),
                    Tag::Int(5),
                )]))),
            );
            sword.data_mut().set_other(
                "minecraft:custom_name",
                Some(Tag::String("Excalibur".into())),
            );

            let mut potion = ItemStack::new("minecraft:potion", 1);
            potion.data_mut().set_other(
                "minecraft:potion_contents",
                Some(Tag::Compound(BTreeMap::from([(
                    "potion".into(),
                    Tag::String("minecraft:healing".into()),
                )]))),
            );

            let mut helmet = ItemStack::new("minecraft:diamond_helmet", 1);
            helmet.damage = 9;
            helmet.data_mut().set_other(
                "minecraft:enchantments",
                Some(Tag::Compound(BTreeMap::from([(
                    "minecraft:protection".into(),
                    Tag::Int(4),
                )]))),
            );

            let expected_sword = sword.try_into_api().unwrap();
            let expected_potion = potion.try_into_api().unwrap();
            let expected_helmet = helmet.try_into_api().unwrap();

            game.inventory[9] = Some(sword.clone());
            game.inventory[0] = Some(potion.clone());
            game.armor[0] = Some(helmet.clone());

            let hovered_api = |game: &Game<'_>| {
                game.screen_hovered_stack_in_batch(&batch)
                    .map(|stack| stack.try_into_api().unwrap())
            };

            // Inventory screen: full stack with components, None over empty slot.
            game.screen = Screen::Inventory;
            let inv_boxes = game.inventory_menu_slot_boxes("inventory", &batch).unwrap();
            let [x, y, _, _] = inv_boxes[9].unwrap();
            game.cursor = (x + 8.0, y + 8.0).into();
            assert_eq!(hovered_api(game), Some(expected_sword.clone()));
            let [x, y, _, _] = inv_boxes[10].unwrap();
            game.cursor = (x + 8.0, y + 8.0).into();
            assert_eq!(hovered_api(game), None);

            // Creative screen: inventory tab (main, armor, and trash slot).
            game.screen = Screen::Creative;
            let inv_tab = game
                .creative_screen
                .tabs
                .iter()
                .position(|tab| tab.inventory)
                .unwrap();
            game.creative_screen.selected = inv_tab;
            let creative_boxes = game.inventory_menu_slot_boxes("inventory", &batch).unwrap();
            let [x, y, _, _] = creative_boxes[9].unwrap();
            game.cursor = (x + 8.0, y + 8.0).into();
            assert_eq!(hovered_api(game), Some(expected_sword.clone()));
            let [x, y, _, _] = creative_boxes[5].unwrap();
            game.cursor = (x + 8.0, y + 8.0).into();
            assert_eq!(hovered_api(game), Some(expected_helmet));
            let (tx, ty) = Creative::TRASH_POSITION;
            game.cursor = (ox + tx + 8.0, oy + ty + 8.0).into();
            assert_eq!(hovered_api(game), None);

            // Creative screen: item tab catalog picker (unscrolled, scrolled, empty cell, hotbar).
            let item_tab = game
                .creative_screen
                .tabs
                .iter()
                .position(|tab| !tab.inventory && !tab.search)
                .unwrap();
            let mut empty_cell = ItemStack::new("minecraft:stone", 1);
            empty_cell.count = 0;
            let mut catalog = vec![ItemStack::new("minecraft:stone", 1); 63];
            catalog[0] = sword;
            catalog[9] = potion;
            catalog[18] = empty_cell;
            game.creative_screen.tabs[item_tab].items = catalog;
            game.creative_screen.selected = item_tab;
            game.creative_screen.scroll = 0.0;
            game.creative_screen.forget_items();

            game.cursor = (ox + 9.0 + 8.0, oy + 18.0 + 8.0).into();
            assert_eq!(hovered_api(game), Some(expected_sword));
            let hotbar_boxes = game.inventory_menu_slot_boxes("inventory", &batch).unwrap();
            let [hx, hy, _, _] = hotbar_boxes[36].unwrap();
            game.cursor = (hx + 8.0, hy + 8.0).into();
            assert_eq!(hovered_api(game), Some(expected_potion.clone()));

            // Scroll down by 1 row (7 rows total -> 2 scrollable rows -> scroll 0.5 selects row 1).
            game.creative_screen.scroll = 0.5;
            assert_eq!(game.creative_screen.first_row(&game.pack.names), 1);
            game.cursor = (ox + 9.0 + 8.0, oy + 18.0 + 8.0).into();
            assert_eq!(hovered_api(game), Some(expected_potion.clone()));
            // Display row 1 col 0 is now index 18 (empty cell).
            game.cursor = (ox + 9.0 + 8.0, oy + 18.0 + 18.0 + 8.0).into();
            assert_eq!(hovered_api(game), None);

            // Search tab hotbar still resolves hovered stack.
            let search_tab = game
                .creative_screen
                .tabs
                .iter()
                .position(|tab| tab.search)
                .unwrap();
            game.creative_screen.selected = search_tab;
            game.cursor = (hx + 8.0, hy + 8.0).into();
            assert_eq!(hovered_api(game), Some(expected_potion));

            // Playing screen reports no hovered stack.
            game.screen = Screen::Playing;
            assert_eq!(hovered_api(game), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn container_screen_reports_live_hover_and_capacity_in_menu_order() {
        use super::super::{HudBatch, Screen, native_entity_refs::tests::with_client_game};
        use horizon_client::motion::PlayerMotion;
        use horizon_core::{geometry::Vec3, nbt::Tag};
        use horizon_protocol::packets::play::{self, Clientbound};

        with_client_game(|game| {
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "ContainerScreenTest").unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            remote.profile = 42;
            let chest_id = remote
                .builtin
                .get("minecraft:menu")
                .unwrap()
                .id("minecraft:generic_9x3")
                .unwrap();
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            assert_eq!(game.screen_menu(), None);
            game.screen = Screen::Inventory;
            game.settings.gui_scale = 1;
            let wide = HudBatch::new([800, 600], game.settings.gui_scale_inputs());
            let narrow = HudBatch::new([320, 260], game.settings.gui_scale_inputs());
            let inventory = game.screen_menu().unwrap();
            let [x, y, _, _] =
                game.inventory_menu_slot_boxes("inventory", &wide).unwrap()[0].unwrap();
            // The screen expands its hit box past the visible slot rectangle.
            game.cursor = (x - 0.5, y + 8.0).into();
            assert_eq!(game.inventory_menu_hovered_slot(inventory, &wide), Some(0));
            game.level.recipe_book.open[0] = true;
            assert_eq!(game.inventory_menu_hovered_slot(inventory, &wide), None);
            game.cursor.position.0 += f64::from(game.recipe_book_shift(wide.width));
            assert_eq!(game.inventory_menu_hovered_slot(inventory, &wide), Some(0));
            let (ox, oy) = game.inventory_origin(&narrow);
            let (sx, sy) = game.slot_position(200);
            game.cursor = (ox + sx + 8.0, oy + sy + 8.0).into();
            assert_eq!(game.inventory_menu_hovered_slot(inventory, &narrow), None);

            let mut stone = ItemStack::new("minecraft:stone", 1);
            stone
                .data_mut()
                .set_other("minecraft:max_stack_size", Some(Tag::Int(16)));
            assert_eq!(game.menu_slot_holds(inventory, 9, &stone), Some(16));
            assert_eq!(game.menu_slot_holds(inventory, 0, &stone), Some(0));
            assert_eq!(game.menu_slot_holds(inventory, 5, &stone), Some(0));
            let helmet = ItemStack::new("minecraft:iron_helmet", 1);
            assert_eq!(game.menu_slot_holds(inventory, 5, &helmet), Some(1));

            game.screen = Screen::Creative;
            assert_eq!(game.screen_menu(), None);
            assert_eq!(game.inventory_menu_hovered_slot(inventory, &wide), None);
            game.handle_packet(Clientbound::OpenScreen(play::OpenScreen {
                container: 7,
                menu: chest_id,
                title: Tag::String("Chest".into()),
            }))
            .unwrap();
            let chest = game.screen_menu().unwrap();
            let [x, y, _, _] = game
                .inventory_menu_slot_boxes("minecraft:generic_9x3", &wide)
                .unwrap()[0]
                .unwrap();
            game.cursor = (x + 8.0, y + 8.0).into();
            assert_eq!(game.inventory_menu_hovered_slot(chest, &wide), Some(0));
            assert_eq!(game.menu_slot_holds(chest, 0, &stone), Some(16));
            assert_eq!(game.inventory_menu_hovered_slot(inventory, &wide), None);
            assert_eq!(game.menu_slot_holds(inventory, 0, &stone), None);
        });
    }

    #[test]
    fn cancelling_left_drag_allows_immediate_right_click_outside() {
        use horizon_client::container_screen::{Button, Clicks, Release, Target};
        let mut clicks = Clicks::default();
        clicks.press(&Target::Slot(9), Button::Left, false, false, false);
        let mut drag = Some((0, vec![9]));
        assert!(cancel_inventory_drag(&mut drag, &mut clicks));
        assert!(drag.is_none());
        let outside = Target::<usize>::Outside;
        clicks.press(&outside, Button::Right, false, false, false);
        assert_eq!(
            clicks.release(&outside, Button::Right, false, false, false, false),
            Release::Click(Input::Pickup)
        );
    }

    #[test]
    #[ignore = "daily"]
    fn quick_craft_slot_count_and_cancel_cover_takeover_split_and_next_click() {
        use super::super::{Screen, native_entity_refs::tests::with_client_game};
        use horizon_client::motion::PlayerMotion;
        use horizon_core::geometry::Vec3;
        with_client_game(|game| {
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "QuickCraftTest").unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            remote.profile = 42;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            game.screen = Screen::Inventory;
            let menu = game.screen_menu().unwrap();
            assert_eq!(game.menu_quick_craft_slot_count(menu), Some(0));
            assert!(!game.menu_cancel_quick_craft(menu));

            // Single-slot drag: mod sees count 1 and can cancel cleanly.
            use horizon_client::container_screen::{Button, Release, Target};
            game.inv_clicks
                .press(&Target::Slot(9), Button::Left, false, false, false);
            game.inv_drag = Some((0, vec![9]));
            assert_eq!(game.menu_quick_craft_slot_count(menu), Some(1));
            assert!(game.menu_cancel_quick_craft(menu));
            assert_eq!(game.menu_quick_craft_slot_count(menu), Some(0));
            assert!(!game.menu_cancel_quick_craft(menu));

            let outside = Target::<usize>::Outside;
            game.inv_clicks
                .press(&outside, Button::Right, false, false, false);
            assert_eq!(
                game.inv_clicks
                    .release(&outside, Button::Right, false, false, false, false),
                Release::Click(Input::Pickup)
            );

            // Multi-slot split drag: mod sees count > 1 and leaves it alone.
            game.inv_drag = Some((0, vec![9, 10]));
            assert_eq!(game.menu_quick_craft_slot_count(menu), Some(2));

            // Creative screen rejects both read and cancel.
            game.screen = Screen::Creative;
            assert_eq!(game.menu_quick_craft_slot_count(menu), None);
            assert!(!game.menu_cancel_quick_craft(menu));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn inventory_replacement_menu_reads_and_clicks_are_item_safe() {
        use super::super::{Screen, native_entity_refs::tests::with_client_game};
        use horizon_client::motion::PlayerMotion;
        use horizon_core::geometry::Vec3;
        use horizon_protocol::connection::Pipe;
        use mod_api::__private::game::{Fields, menu_ref};
        use mod_api::MenuSlotKind;

        with_client_game(|game| {
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "ReplacementMenuTest").unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            remote.profile = 42;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());

            game.screen = Screen::Mod;
            game.native_replaced_screen =
                Some(super::super::ReplacedScreen::Stock(Screen::Inventory));
            game.native_mod_screen = Some("screens".into());
            game.inventory[9] = Some(ItemStack::new("minecraft:stone", 10));
            game.inventory[0] = Some(ItemStack::new("minecraft:dirt", 5));

            let menu = game.screen_menu().unwrap();
            let kinds = game.menu_slot_kinds(menu).unwrap();
            assert_eq!(kinds.len(), 46);
            assert_eq!(kinds[0], MenuSlotKind::Result);
            assert_eq!(kinds[9], MenuSlotKind::Player(9));
            assert_eq!(kinds[36], MenuSlotKind::Player(0));

            assert_eq!(
                game.menu_slot_backing(menu, 0),
                Some(MenuSlotBacking::CraftResult)
            );
            assert_eq!(
                game.menu_slot_backing(menu, 1),
                Some(MenuSlotBacking::CraftGrid(0))
            );
            assert_eq!(
                game.menu_slot_backing(menu, 5),
                Some(MenuSlotBacking::Player(39))
            );
            assert_eq!(
                game.menu_slot_backing(menu, 9),
                Some(MenuSlotBacking::Player(9))
            );
            assert_eq!(
                game.menu_slot_backing(menu, 36),
                Some(MenuSlotBacking::Player(0))
            );
            assert_eq!(
                game.menu_slot_backing(menu, 45),
                Some(MenuSlotBacking::Player(40))
            );
            assert_eq!(game.menu_slot_backing(menu, 46), None);

            assert_eq!(
                game.menu_slot_holds(menu, 9, &ItemStack::new("minecraft:stone", 1)),
                Some(64)
            );
            assert_eq!(game.menu_slot_gives(menu, 9), Some(true));
            assert_eq!(game.menu_carried(menu), Some(None));

            assert!(game.menu_click(
                menu,
                &[MenuClick::Pickup {
                    slot: Some(9),
                    button: MouseButton::Left,
                }]
            ));
            let carried = game.carried.as_ref().unwrap();
            assert_eq!(&*carried.item, "minecraft:stone");
            assert_eq!(carried.count, 10);
            assert!(game.inventory[9].is_none());

            assert!(game.menu_click(
                menu,
                &[MenuClick::Pickup {
                    slot: Some(10),
                    button: MouseButton::Left,
                }]
            ));
            assert!(game.carried.is_none());
            let placed = game.inventory[10].as_ref().unwrap();
            assert_eq!(&*placed.item, "minecraft:stone");
            assert_eq!(placed.count, 10);

            assert!(game.menu_click(menu, &[MenuClick::QuickMove { slot: 36 }]));
            assert!(game.inventory[0].is_none());
            let dirt: u32 = game
                .inventory
                .iter()
                .flatten()
                .filter(|stack| &*stack.item == "minecraft:dirt")
                .map(|stack| stack.count)
                .sum();
            assert_eq!(dirt, 5);

            assert!(game.menu_click(
                menu,
                &[MenuClick::Pickup {
                    slot: Some(10),
                    button: MouseButton::Left,
                }]
            ));
            assert!(game.menu_click(
                menu,
                &[MenuClick::Drag {
                    kind: DragKind::Split,
                    slots: vec![11, 12],
                }]
            ));
            let stone: u32 = game
                .inventory
                .iter()
                .flatten()
                .filter(|stack| &*stack.item == "minecraft:stone")
                .map(|stack| stack.count)
                .sum::<u32>()
                + game
                    .carried
                    .as_ref()
                    .filter(|stack| &*stack.item == "minecraft:stone")
                    .map_or(0, |stack| stack.count);
            assert_eq!(stone, 10);

            let player = game.local_player().unwrap();
            let fields = menu.fields();
            let stale = menu_ref(player, fields.window, fields.generation + 1);
            let stub = ItemStack::new("minecraft:stone", 1);
            let carried_before = game.carried.as_ref().map(|stack| {
                assert_eq!(&*stack.item, &*stub.item);
                stack.count
            });
            let slot_before = game.inventory[11].as_ref().map(|stack| stack.count);
            assert!(!game.menu_click(
                stale,
                &[MenuClick::Pickup {
                    slot: Some(11),
                    button: MouseButton::Left,
                }]
            ));
            assert_eq!(
                game.carried.as_ref().map(|stack| stack.count),
                carried_before
            );
            assert_eq!(
                game.inventory[11].as_ref().map(|stack| stack.count),
                slot_before
            );

            if game.carried.is_none() {
                assert!(game.menu_click(
                    menu,
                    &[MenuClick::Pickup {
                        slot: Some(11),
                        button: MouseButton::Left,
                    }]
                ));
            }
            assert!(game.carried.is_some());
            assert!(game.menu_close(menu));
            assert_eq!(game.screen, Screen::Playing);
            assert!(game.carried.is_none());
            assert!(game.native_replaced_screen.is_none());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn creative_replacement_catalog_reads_but_clicks_are_refused() {
        use super::super::{HudBatch, Screen, native_entity_refs::tests::with_client_game};
        use horizon_client::motion::PlayerMotion;
        use horizon_core::geometry::Vec3;
        use horizon_protocol::connection::Pipe;

        with_client_game(|game| {
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "CreativeReplacementTest")
                .unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            remote.profile = 42;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());

            game.creative = true;
            game.screen = Screen::Mod;
            game.native_replaced_screen =
                Some(super::super::ReplacedScreen::Stock(Screen::Creative));
            game.native_mod_screen = Some("screens".into());

            let player = game.local_player().unwrap();
            let menu = game.player_container_menu(player).unwrap();
            assert!(game.screen_menu().is_none());

            let batch = HudBatch::new([800, 600], game.settings.gui_scale_inputs());
            assert!(game.creative_catalog_cells(menu, &batch).is_some());
            game.native_replaced_screen =
                Some(super::super::ReplacedScreen::Stock(Screen::Inventory));
            assert!(game.creative_catalog_cells(menu, &batch).is_none());
            game.native_replaced_screen =
                Some(super::super::ReplacedScreen::Stock(Screen::Creative));

            assert_eq!(
                game.menu_slot_kinds(menu).map(|kinds| kinds.len()),
                Some(46)
            );

            game.inventory[0] = Some(ItemStack::new("minecraft:stone", 3));
            assert!(!game.menu_click(
                menu,
                &[MenuClick::Pickup {
                    slot: Some(36),
                    button: MouseButton::Left,
                }]
            ));
            let kept = game.inventory[0].as_ref().unwrap();
            assert_eq!(&*kept.item, "minecraft:stone");
            assert_eq!(kept.count, 3);
            assert!(game.carried.is_none());

            game.carried = Some(ItemStack::new("minecraft:stone", 2));
            assert_eq!(game.menu_destroy_carried(menu), Some(true));
            assert!(game.carried.is_none());
            assert_eq!(game.menu_destroy_carried(menu), Some(false));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn client_menu_kind_reads_inventory_container_and_rejects_stale() {
        use super::super::{Screen, native_entity_refs::tests::with_client_game};
        use horizon_client::motion::PlayerMotion;
        use horizon_core::{geometry::Vec3, nbt::Tag};
        use horizon_protocol::packets::play::{self, Clientbound};

        with_client_game(|game| {
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "ClientMenuKindTest").unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            remote.profile = 42;
            let chest_id = remote
                .builtin
                .get("minecraft:menu")
                .unwrap()
                .id("minecraft:generic_9x3")
                .unwrap();
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            game.screen = Screen::Inventory;

            let inventory = game.screen_menu().unwrap();
            assert_eq!(inventory.kind(game), Some(None));

            game.handle_packet(Clientbound::OpenScreen(play::OpenScreen {
                container: 7,
                menu: chest_id,
                title: Tag::String("Chest".into()),
            }))
            .unwrap();
            let chest = game.screen_menu().unwrap();
            assert_eq!(chest.kind(game), Some(Some("minecraft:generic_9x3".into())));
            assert_eq!(inventory.kind(game), None);

            // A mount inventory names no MenuType: its client layout key
            // (`horizon:mount<columns>`) is not a registry menu id.
            game.remote
                .as_mut()
                .unwrap()
                .menu
                .set(Some((9, "horizon:mount3".to_owned())));
            let mount = game.screen_menu().unwrap();
            assert_eq!(mount.kind(game), Some(None));
            assert_eq!(chest.kind(game), None);

            // An empty menu type name has no registry id yet.
            game.remote
                .as_mut()
                .unwrap()
                .menu
                .set(Some((8, String::new())));
            let player = game.local_player().unwrap();
            let unnamed = mod_api::__private::game::menu_ref(
                player,
                8,
                game.remote.as_ref().unwrap().menu.generation,
            );
            assert_eq!(unnamed.kind(game), None);
            assert_eq!(chest.kind(game), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn client_menu_slot_gives_follows_bound_armour_and_stale_menus() {
        use super::super::{Screen, native_entity_refs::tests::with_client_game};
        use horizon_client::motion::PlayerMotion;
        use horizon_core::{geometry::Vec3, nbt::Tag};
        use horizon_protocol::packets::play::{self, Clientbound};
        use mod_api::ClientHost;

        with_client_game(|game| {
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "SlotGivesTest").unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            remote.profile = 42;
            let chest_id = remote
                .builtin
                .get("minecraft:menu")
                .unwrap()
                .id("minecraft:generic_9x3")
                .unwrap();
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            game.screen = Screen::Inventory;
            let inventory = game.screen_menu().unwrap();

            let mut bound_helmet = ItemStack::new("minecraft:iron_helmet", 1);
            bound_helmet
                .data_mut()
                .enchantments
                .push(("minecraft:binding_curse".into(), 1));
            game.armor[0] = Some(bound_helmet);

            // Survival: bound armour stays on; plain slots give up what they hold.
            game.creative = false;
            assert_eq!(game.menu_slot_gives(inventory, 5), Some(false));
            assert_eq!(game.menu_slot_gives(inventory, 9), Some(true));
            {
                let host: &dyn ClientHost = game;
                assert_eq!(inventory.slot_gives(host, 5), Some(false));
                assert_eq!(inventory.slot_gives(host, 9), Some(true));
            }

            // Creative: bound armour may be picked up.
            game.creative = true;
            assert_eq!(game.menu_slot_gives(inventory, 5), Some(true));
            {
                let host: &dyn ClientHost = game;
                assert_eq!(inventory.slot_gives(host, 5), Some(true));
            }

            // Opening another screen makes the previous inventory handle stale.
            game.handle_packet(Clientbound::OpenScreen(play::OpenScreen {
                container: 7,
                menu: chest_id,
                title: Tag::String("Chest".into()),
            }))
            .unwrap();
            let chest = game.screen_menu().unwrap();
            assert_eq!(game.menu_slot_gives(chest, 0), Some(true));
            assert_eq!(game.menu_slot_gives(inventory, 5), None);
            {
                let host: &dyn ClientHost = game;
                assert_eq!(inventory.slot_gives(host, 5), None);
            }
        });
    }

    #[test]
    fn client_click_actions_encode_vanilla_ops() {
        let actions = [
            MenuClick::Pickup {
                slot: Some(36),
                button: MouseButton::Left,
            },
            MenuClick::Pickup {
                slot: None,
                button: MouseButton::Right,
            },
            MenuClick::QuickMove { slot: 9 },
            MenuClick::Swap {
                slot: 9,
                with: SwapWith::Hotbar(8),
            },
            MenuClick::Swap {
                slot: 9,
                with: SwapWith::Offhand,
            },
            MenuClick::Clone { slot: 9 },
            MenuClick::Throw {
                slot: 9,
                whole_stack: false,
            },
            MenuClick::Throw {
                slot: 9,
                whole_stack: true,
            },
            MenuClick::PickupAll { slot: 9 },
        ];
        assert_eq!(
            client_click_ops("inventory", &actions, true),
            Some(vec![
                (Some(0), 0, Input::Pickup),
                (None, 1, Input::Pickup),
                (Some(9), 0, Input::QuickMove),
                (Some(9), 8, Input::Swap),
                (Some(9), 40, Input::Swap),
                (Some(9), 2, Input::Clone),
                (Some(9), 0, Input::Throw),
                (Some(9), 1, Input::Throw),
                (Some(9), 0, Input::PickupAll),
            ])
        );
        for (kind, mode, creative) in [
            (DragKind::Split, 0, false),
            (DragKind::One, 4, false),
            (DragKind::Clone, 8, true),
        ] {
            assert_eq!(
                client_click_ops(
                    "inventory",
                    &[
                        MenuClick::Drag {
                            kind,
                            slots: vec![36, 9]
                        },
                        MenuClick::QuickMove { slot: 9 },
                    ],
                    creative
                ),
                Some(vec![
                    (None, mode, Input::QuickCraft),
                    (Some(0), mode + 1, Input::QuickCraft),
                    (Some(9), mode + 1, Input::QuickCraft),
                    (None, mode + 2, Input::QuickCraft),
                    (Some(9), 0, Input::QuickMove),
                ])
            );
        }
    }

    #[test]
    fn client_click_actions_refuse_invalid_batches_before_prediction() {
        assert!(client_click_ops("inventory", &[], false).is_none());
        for invalid in [
            MenuClick::QuickMove { slot: 46 },
            MenuClick::QuickMove { slot: usize::MAX },
            MenuClick::Swap {
                slot: 9,
                with: SwapWith::Hotbar(9),
            },
            MenuClick::Swap {
                slot: 9,
                with: SwapWith::Hotbar(u8::MAX),
            },
            MenuClick::Clone { slot: 9 },
            MenuClick::Drag {
                kind: DragKind::Clone,
                slots: vec![9],
            },
            MenuClick::Drag {
                kind: DragKind::Split,
                slots: vec![9, usize::MAX],
            },
        ] {
            assert!(
                client_click_ops(
                    "inventory",
                    &[MenuClick::QuickMove { slot: 9 }, invalid,],
                    false
                )
                .is_none()
            );
        }
        assert!(
            client_click_ops("unsupported", &[MenuClick::QuickMove { slot: 0 }], true).is_none()
        );
    }

    fn guest() -> Guest {
        let (tx, _) = std::sync::mpsc::channel();
        let mut g = Guest::new(
            Joined {
                conn: 1,
                uuid: 123,
                name: "guest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            1,
            [0.0; 3],
            10,
        );
        g.placed = true;
        g
    }

    #[test]
    #[ignore = "daily"]
    fn a_server_closes_a_guests_menu_and_sets_their_selected_slot() {
        with_game(|game| {
            let config = HubConfig {
                default_game_mode: 0,
                guest_commands: false,
                force_game_mode: false,
                hardcore: false,
                view_distance: 4,
                simulation_distance: 4,
                dimension: "minecraft:overworld".into(),
                allow_flight: true,
                seed: 0,
                max_players: 10,
                integrated: true,
                levels: game.level_shapes,
                level_seeds: game.levels.runtime.seeds(),
            };
            let mut net = NetConfig::lan(0, "test".into(), 10);
            net.listen = false;
            game.lan_host(
                LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                },
                net,
                config,
            )
            .unwrap();
            game.lan.as_mut().unwrap().hub.guests.push(guest());
            let player = game.player(123).unwrap();

            // The selected slot: a slot past the hotbar is refused, a real one is held.
            assert_eq!(player.selected_slot(game), Some(0));
            assert!(!player.set_selected_slot(game, 9));
            assert!(player.set_selected_slot(game, 4));
            assert!(
                player.set_selected_slot(game, 4),
                "the same slot is no error"
            );
            assert_eq!(player.selected_slot(game), Some(4));
            assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].selected, 4);

            // A menu: closing it returns the carried stack and leaves no menu behind.
            let stone = ItemStack::new("minecraft:stone", 4);
            let host = game.lan.as_mut().unwrap();
            {
                let value = Some(stone.clone());
                host.hub.guests.update(0, |guest| guest.carried = value);
            }
            host.hub
                .open_native_menu(
                    1,
                    1,
                    horizon_core::nbt::Tag::String("test".into()),
                    vec![Some(stone.clone())],
                )
                .unwrap();
            let menu = game.player_container_menu(player).unwrap();
            let expected_state = game.lan.as_ref().unwrap().hub.guests[0]
                .menu
                .as_ref()
                .unwrap()
                .state;
            assert_eq!(menu.state_id(game), Some(expected_state));
            assert_ne!(menu.container_id(game), Some(0));
            assert!(menu.close_container(game));
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            assert!(guest.menu.is_none(), "the menu is gone");
            assert!(guest.carried.is_none(), "the cursor stack went back");
            assert_eq!(
                guest
                    .inventory
                    .iter()
                    .flatten()
                    .map(|s| s.count)
                    .sum::<u32>(),
                4,
                "to the inventory, none lost or doubled"
            );
            let inv_state = guest.menu_state;
            assert_eq!(menu.state_id(game), None, "a closed menu reads None");
            assert!(!menu.close_container(game), "a stale menu is refused");
            // The player's own inventory menu is never closed.
            let inventory = game.player_container_menu(player).unwrap();
            assert_eq!(inventory.container_id(game), Some(0));
            assert_eq!(inventory.state_id(game), Some(inv_state));
            assert!(!inventory.close_container(game));
        });
    }

    /// `menu_discard_carried` is the server's `destroy_carried`: it deletes a guest's cursor stack in
    /// survival, in their inventory menu and in an open container, and a client is refused.
    #[test]
    #[ignore = "daily"]
    fn a_server_discards_a_guests_carried_stack() {
        with_game(|game| {
            let config = HubConfig {
                default_game_mode: 0,
                guest_commands: false,
                force_game_mode: false,
                hardcore: false,
                view_distance: 4,
                simulation_distance: 4,
                dimension: "minecraft:overworld".into(),
                allow_flight: true,
                seed: 0,
                max_players: 10,
                integrated: true,
                levels: game.level_shapes,
                level_seeds: game.levels.runtime.seeds(),
            };
            let mut net = NetConfig::lan(0, "test".into(), 10);
            net.listen = false;
            game.lan_host(
                LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                },
                net,
                config,
            )
            .unwrap();
            game.lan.as_mut().unwrap().hub.guests.push(guest());
            let player = game.player(123).unwrap();
            let stone = ItemStack::new("minecraft:stone", 4);
            let host = game.lan.as_mut().unwrap();
            let value = Some(stone.clone());
            host.hub.guests.update(0, |guest| guest.carried = value);
            let inventory = game.player_container_menu(player).unwrap();
            assert_eq!(
                inventory.discard_carried(game),
                Some(true),
                "the cursor stack is destroyed"
            );
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            assert!(guest.carried.is_none());
            assert!(
                guest.inventory.iter().flatten().next().is_none(),
                "destroyed, not returned to the inventory"
            );
            assert_eq!(
                inventory.discard_carried(game),
                Some(false),
                "an empty cursor"
            );

            // An open container's menu, window != 0.
            let host = game.lan.as_mut().unwrap();
            let value = Some(stone.clone());
            host.hub.guests.update(0, |guest| guest.carried = value);
            host.hub
                .open_native_menu(
                    1,
                    1,
                    horizon_core::nbt::Tag::String("test".into()),
                    vec![None],
                )
                .unwrap();
            let menu = game.player_container_menu(player).unwrap();
            assert_ne!(menu.container_id(game), Some(0));
            assert_eq!(menu.discard_carried(game), Some(true));
            assert!(game.lan.as_ref().unwrap().hub.guests[0].carried.is_none());

            // A container whose block entity is gone cannot be resent: the menu closes, so the
            // client does not keep showing the stack the server deleted.
            let host = game.lan.as_mut().unwrap();
            let value = Some(stone.clone());
            host.hub.guests.update(0, |guest| guest.carried = value);
            host.hub.open_container(
                1,
                "minecraft:generic_9x3",
                None,
                horizon_core::nbt::Tag::String("gone".into()),
                (0, 70, 0),
                horizon_client::lan::menu::Slots::Block((0, 70, 0)),
                vec![None; 27],
                None,
            );
            let menu = game.player_container_menu(player).unwrap();
            assert_ne!(menu.container_id(game), Some(0));
            assert_eq!(menu.discard_carried(game), Some(true));
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            assert!(guest.carried.is_none());
            assert!(guest.menu.is_none(), "an unreadable menu is closed");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_stack_is_thrown_from_the_eyes_as_player_drop_does() {
        use horizon_client::motion::PlayerMotion;
        use horizon_core::geometry::Vec3;

        with_game(|game| {
            // A body to throw from: `with_game` makes none.
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            let stone = ItemStack::new("minecraft:stone", 3);
            let before = game.dropped.len();
            let id = game.drop_stack_from_eyes(stone.clone(), true).unwrap();
            assert_eq!(game.dropped.len(), before + 1);
            let thrown = game.dropped.last().unwrap();
            assert_eq!((thrown.id, &thrown.stack), (id, &stone));
            assert!(thrown.thrower.is_some(), "the drop key names the thrower");
            game.drop_stack_from_eyes(stone.clone(), false).unwrap();
            assert!(game.dropped.last().unwrap().thrower.is_none());
            assert_eq!(
                game.drop_stack_from_eyes(ItemStack::new("minecraft:stone", 0), true),
                None,
                "an empty stack is no drop"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn menus_read_storage_and_invalidate_on_replacement_wrap_and_reconnect() {
        with_game(|game| {
            let config = HubConfig {
                default_game_mode: 0,
                guest_commands: false,
                force_game_mode: false,
                hardcore: false,
                view_distance: 4,
                simulation_distance: 4,
                dimension: "minecraft:overworld".into(),
                allow_flight: true,
                seed: 0,
                max_players: 10,
                integrated: true,
                levels: game.level_shapes,
                level_seeds: game.levels.runtime.seeds(),
            };
            let mut net = NetConfig::lan(0, "test".into(), 10);
            net.listen = false;
            game.lan_host(
                LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                },
                net,
                config,
            )
            .unwrap();
            game.lan.as_mut().unwrap().hub.guests.push(guest());
            let player = game.player(123).unwrap();
            let inventory = game.player_container_menu(player).unwrap();
            assert_eq!(inventory.container_id(game), Some(0));
            assert_eq!(inventory.kind(game), Some(None));
            assert_eq!(inventory.slot_count(game), Some(46));
            assert_eq!(inventory.slot(game, 0), Some(None));
            assert_eq!(
                game.menu_slot_backing(inventory, 36),
                Some(MenuSlotBacking::Player(0))
            );
            assert_eq!(
                game.menu_slot_backing(inventory, 45),
                Some(MenuSlotBacking::Player(40))
            );
            assert_eq!(inventory.slot(game, 46), None);
            let stone = ItemStack::new("minecraft:stone", 4);
            let host = game.lan.as_mut().unwrap();
            {
                let value = Some(stone.clone());
                host.hub.guests.update(0, |g| g.inventory[9] = value);
            }
            {
                let value = Some(stone.clone());
                host.hub.guests.update(0, |guest| guest.carried = value);
            }
            let title = horizon_core::nbt::Tag::String("test".into());
            let window = host
                .hub
                .open_native_menu(1, 1, title.clone(), vec![Some(stone.clone())])
                .unwrap();
            assert_eq!(inventory.slot_count(game), None);
            let menu = game.player_container_menu(player).unwrap();
            assert_eq!(menu.container_id(game), Some(window));
            assert_eq!(menu.kind(game), Some(Some("minecraft:generic_9x1".into())));
            assert_eq!(menu.slot_count(game), Some(45));
            assert_eq!(
                menu.slot(game, 0),
                Some(Some(stone.try_into_api().unwrap()))
            );
            assert_eq!(menu.slot(game, 1), Some(None));
            assert_eq!(
                menu.slot(game, 9),
                Some(Some(stone.try_into_api().unwrap()))
            );
            assert_eq!(
                menu.carried(game),
                Some(Some(stone.try_into_api().unwrap()))
            );
            assert_eq!(
                game.menu_slot_backing(menu, 0),
                Some(MenuSlotBacking::Native(0))
            );
            assert_eq!(
                game.menu_slot_backing(menu, 9),
                Some(MenuSlotBacking::Player(9))
            );
            assert_eq!(
                game.menu_slot_backing(menu, 36),
                Some(MenuSlotBacking::Player(0))
            );
            assert_eq!(game.menu_slot_backing(menu, 45), None);
            let host = game.lan.as_mut().unwrap();
            for _ in 0..100 {
                host.hub
                    .open_native_menu(1, 1, title.clone(), vec![])
                    .unwrap();
            }
            assert_eq!(host.hub.guests[0].menu.as_ref().unwrap().window, window);
            assert_eq!(menu.slot_count(game), None);
            let newer = game.player_container_menu(player).unwrap();
            let host = game.lan.as_mut().unwrap();
            host.hub.close_container(1);
            assert_eq!(newer.slot_count(game), None);
            let inventory = game.player_container_menu(player).unwrap();
            let host = game.lan.as_mut().unwrap();
            *host.menus.entry(1).or_default().crafting.table = Some((
                7,
                0,
                Box::new(horizon_client::menu::Menu::new(
                    horizon_client::menu::Kind::Crafting,
                )),
                [0; 3],
            ));
            assert_eq!(game.player_container_menu(player), None);
            assert_eq!(inventory.slot_count(game), None);
            let host = game.lan.as_mut().unwrap();
            host.play.clear();
            host.menus.clear();
            host.hub.guests.replace(0, guest());
            assert_eq!(inventory.slot_count(game), None);

            use horizon_client::{containers::BlockEntity, lan::menu::Slots};
            let a = (1, 2, 3);
            let b = (2, 2, 3);
            let stone = ItemStack::new("minecraft:stone", 3);
            game.world
                .block_entities
                .insert(a, BlockEntity::Chest(vec![None; 2]));
            game.world
                .block_entities
                .insert(b, BlockEntity::Chest(vec![Some(stone.clone()); 3]));
            game.lan.as_mut().unwrap().hub.open_container(
                1,
                "minecraft:generic_9x1",
                None,
                title.clone(),
                a,
                Slots::Double(a, b),
                vec![None; 5],
                None,
            );
            let menu = game.player_container_menu(player).unwrap();
            assert_eq!(
                game.menu_slot_backing(menu, 2),
                Some(MenuSlotBacking::BlockEntity {
                    level: game.level("minecraft:overworld").unwrap(),
                    pos: [b.0, b.1, b.2],
                    slot: 0
                })
            );
            assert_eq!(
                menu.slot(game, 2),
                Some(Some(stone.try_into_api().unwrap()))
            );
            let vehicle = (i32::MAX - 15, VEHICLE_KEY_Y, 42);
            game.world
                .block_entities
                .insert(vehicle, BlockEntity::Chest(vec![Some(stone.clone())]));
            game.lan.as_mut().unwrap().hub.open_container(
                1,
                "minecraft:generic_9x1",
                None,
                title,
                vehicle,
                Slots::Block(vehicle),
                vec![None],
                None,
            );
            let menu = game.player_container_menu(player).unwrap();
            assert_eq!(
                game.menu_slot_backing(menu, 0),
                Some(MenuSlotBacking::Entity {
                    entity: EntityRef::new(game.level("minecraft:overworld").unwrap().epoch(), 42),
                    slot: 0
                })
            );
            assert_eq!(
                menu.slot(game, 0),
                Some(Some(stone.try_into_api().unwrap()))
            );

            // Identical coordinates in different dimensions must not alias.
            let gold = ItemStack::new("minecraft:gold_ingot", 2);
            let emerald = ItemStack::new("minecraft:emerald", 3);
            game.world
                .block_entities
                .insert(a, BlockEntity::Chest(vec![Some(gold.clone())]));
            let title = horizon_core::nbt::Tag::String("dimension".into());
            game.lan.as_mut().unwrap().hub.open_container(
                1,
                "minecraft:generic_9x1",
                None,
                title.clone(),
                a,
                Slots::Block(a),
                vec![Some(gold.clone())],
                None,
            );
            let overworld_menu = game.player_container_menu(player).unwrap();
            let overworld = game.level("minecraft:overworld").unwrap();
            assert!(
                game.enter_command_level(super::super::Dim::Nether)
                    .is_some()
            );
            game.world
                .block_entities
                .insert(a, BlockEntity::Chest(vec![Some(emerald.clone())]));
            let mut nether_guest = guest();
            nether_guest.conn = 2;
            nether_guest.uuid = 456;
            nether_guest.entity_id = 2;
            nether_guest.dimension = "minecraft:the_nether".into();
            game.lan.as_mut().unwrap().hub.guests.push(nether_guest);
            game.lan.as_mut().unwrap().hub.open_container(
                2,
                "minecraft:generic_9x1",
                None,
                title,
                a,
                Slots::Block(a),
                vec![Some(emerald.clone())],
                None,
            );
            let other_player = game.player(456).unwrap();
            let nether_menu = game.player_container_menu(other_player).unwrap();
            let nether = game.level("minecraft:the_nether").unwrap();
            assert_eq!(
                overworld_menu.slot(game, 0),
                Some(Some(gold.try_into_api().unwrap()))
            );
            assert_eq!(
                game.menu_slot_backing(overworld_menu, 0),
                Some(MenuSlotBacking::BlockEntity {
                    level: overworld,
                    pos: [a.0, a.1, a.2],
                    slot: 0
                })
            );
            assert!(
                game.enter_command_level(super::super::Dim::Overworld)
                    .is_some()
            );
            assert_eq!(
                nether_menu.slot(game, 0),
                Some(Some(emerald.try_into_api().unwrap()))
            );
            assert_eq!(
                game.menu_slot_backing(nether_menu, 0),
                Some(MenuSlotBacking::BlockEntity {
                    level: nether,
                    pos: [a.0, a.1, a.2],
                    slot: 0
                })
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn creative_catalog_shows_the_scrolled_list() {
        use super::super::{HudBatch, Screen, native_entity_refs::tests::with_client_game};
        use horizon_client::creative::Creative;
        use horizon_client::motion::PlayerMotion;
        use horizon_core::{geometry::Vec3, nbt::Tag};

        with_client_game(|game| {
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "CreativeCatalogTest").unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            remote.profile = 42;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            game.settings.gui_scale = 1;
            game.screen = Screen::Creative;

            let mut item_tab_snbt = Vec::with_capacity(60);
            for i in 0..60 {
                let snbt = if i == 0 {
                    "{count:1,id:\"minecraft:diamond_sword\",components:{\"minecraft:custom_name\":\"CatalogBlade\"}}"
                } else {
                    "{count:1,id:\"minecraft:dirt\"}"
                };
                item_tab_snbt.push(serde_json::Value::String(snbt.into()));
            }
            game.creative_screen = Creative::from_json(&serde_json::json!({
                "tabs": [
                    {
                        "id": "minecraft:building_blocks",
                        "type": "CATEGORY",
                        "title": "Building Blocks",
                        "row": "TOP",
                        "column": 0,
                        "icon": "{count:1,id:\"minecraft:bricks\"}",
                        "visible": true,
                        "items": item_tab_snbt,
                    },
                    {
                        "id": "minecraft:search",
                        "type": "SEARCH",
                        "title": "Search Items",
                        "row": "TOP",
                        "column": 5,
                        "icon": "{count:1,id:\"minecraft:compass\"}",
                        "visible": true,
                        "items": [
                            "{count:1,id:\"minecraft:diamond_sword\",components:{\"minecraft:custom_name\":\"CatalogBlade\"}}",
                            "{count:1,id:\"minecraft:dirt\"}",
                        ],
                        "lines": [["Diamond Sword"], ["Dirt"]],
                    },
                    {
                        "id": "minecraft:inventory",
                        "type": "INVENTORY",
                        "title": "Survival Inventory",
                        "row": "BOTTOM",
                        "column": 6,
                        "icon": "{count:1,id:\"minecraft:chest\"}",
                        "visible": true,
                        "items": [],
                    }
                ]
            }))
            .unwrap().into();
            game.creative_screen.tabs[0].items[1] = ItemStack::new("minecraft:air", 0);
            game.creative_screen.forget_items();
            game.creative_screen.select(0);

            let menu = game.local_client_menu().unwrap();
            // No window / renderer -> None through the public ClientHost read.
            assert_eq!(menu.creative_catalog(game), None);

            let batch = HudBatch::new([320, 240], game.settings.gui_scale_inputs());
            let (ox, oy) = super::Game::creative_origin(&batch);
            assert_eq!((ox, oy), (62.0, 52.0));

            // Unscrolled item tab: all 45 boxes + scrolled stacks with components preserved.
            let cells = game.creative_catalog_cells(menu, &batch).unwrap();
            assert_eq!(cells.len(), 45);
            for (i, (rect, stack)) in cells.iter().enumerate() {
                let expected_rect = [
                    62.0 + 9.0 + (i % 9) as f32 * 18.0,
                    52.0 + 18.0 + (i / 9) as f32 * 18.0,
                    16.0,
                    16.0,
                ];
                assert_eq!(*rect, expected_rect);
                assert_eq!(
                    game.slot_at(&batch, rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0),
                    Some(Creative::DISPLAY + i)
                );
                match i {
                    0 => {
                        let s = stack.as_ref().unwrap();
                        assert_eq!(&*s.item, "minecraft:diamond_sword");
                        assert_eq!(s.count, 1);
                        assert_eq!(
                            s.data().and_then(|d| d.other("minecraft:custom_name")),
                            Some(&Tag::String("CatalogBlade".into()))
                        );
                    }
                    1 => assert!(stack.is_none()),
                    _ => {
                        let s = stack.as_ref().unwrap();
                        assert_eq!(&*s.item, "minecraft:dirt");
                        assert_eq!(s.count, 1);
                    }
                }
            }
            // Verify full API conversion succeeds (including [f32; 4] and component-bearing stack).
            let api_cells = TryIntoApi::try_into_api(&cells).unwrap();
            assert_eq!(api_cells.len(), 45);
            assert!(api_cells[0].1.is_some());
            assert!(api_cells[1].1.is_none());

            // Scrolled to bottom: 60 items = 7 rows -> first_row = 2 (index 18), cells 42..45 are None.
            game.creative_screen.scroll = 1.0;
            let scrolled = game.creative_catalog_cells(menu, &batch).unwrap();
            assert_eq!(scrolled.len(), 45);
            for i in 0..42 {
                assert_eq!(
                    scrolled[i].1.as_ref().map(|s| &*s.item),
                    Some("minecraft:dirt")
                );
            }
            for i in 42..45 {
                assert!(scrolled[i].1.is_none());
            }

            // Stale handle (wrong generation) -> None.
            let stale = mod_api::__private::game::menu_ref(
                menu.fields().player,
                menu.fields().window,
                menu.fields().generation + 1,
            );
            assert_eq!(game.creative_catalog_cells(stale, &batch), None);

            // Inventory tab -> Some(vec![]).
            game.creative_screen.select(2);
            assert_eq!(game.creative_catalog_cells(menu, &batch), Some(Vec::new()));

            // Non-creative screen -> None.
            game.screen = Screen::Inventory;
            assert_eq!(game.creative_catalog_cells(menu, &batch), None);

            // Search tab: matches only the diamond sword in cell 0, empty past list end.
            game.screen = Screen::Creative;
            game.creative_screen.select(1);
            game.creative_screen.search.value = "sword".into();
            game.creative_screen.forget_items();
            let search_cells = game.creative_catalog_cells(menu, &batch).unwrap();
            assert_eq!(search_cells.len(), 45);
            assert_eq!(
                search_cells[0].1.as_ref().map(|s| &*s.item),
                Some("minecraft:diamond_sword")
            );
            for cell in &search_cells[1..] {
                assert!(cell.1.is_none());
            }
            // Hover the filtered result and the cell where dirt was before filtering.
            let [x, y, _, _] = search_cells[0].0;
            game.cursor = (x + 8.0, y + 8.0).into();
            assert_eq!(game.screen_hovered_stack_in_batch(&batch), cells[0].1);
            let [x, y, _, _] = search_cells[1].0;
            game.cursor = (x + 8.0, y + 8.0).into();
            assert_eq!(game.screen_hovered_stack_in_batch(&batch), None);
        });
    }
}
