use super::*;
use crate::game::{
    commands::Target,
    minecarts::{CART_KEY_Y, CartKind},
};

/// The provider being opened, not an index into a list that a hook can edit.
#[derive(Clone, Copy, PartialEq, Eq)]
struct VehicleMenu {
    id: u32,
    join: horizon_client::join_seq::JoinSeq,
    cart: Option<CartKind>,
}

impl VehicleMenu {
    fn find(game: &Game<'_>, id: u32) -> Option<Self> {
        let (join, cart) = match game.level_entity(id as i32)? {
            Target::Cart(_) => {
                let c = game
                    .carts
                    .iter()
                    .find(|c| c.id == id && c.kind.slots() > 0)?;
                (c.join, Some(c.kind))
            }
            Target::Boat(_) => {
                let b = game.boats.iter().find(|b| b.id == id && b.chest)?;
                (b.join, None)
            }
            _ => return None,
        };
        Some(Self { id, join, cart })
    }

    fn key(self) -> (i32, i32, i32) {
        (i32::MAX - 15, CART_KEY_Y, self.id as i32)
    }

    fn index(self, game: &Game<'_>) -> Option<usize> {
        match self.cart {
            Some(kind) if !game.target_removed(&Target::Cart(self.id)) => game
                .carts
                .iter()
                .position(|c| c.id == self.id && c.join == self.join && c.kind == kind),
            None if !game.target_removed(&Target::Boat(self.id)) => game
                .boats
                .iter()
                .position(|b| b.id == self.id && b.join == self.join && b.chest),
            _ => None,
        }
    }

    fn menu(self) -> &'static str {
        // Chest boats and chest carts both use ChestMenu.threeRows.
        let kind = self.cart.unwrap_or(CartKind::Chest);
        horizon_client::containers::vehicle_menu(kind.id())
            .unwrap()
            .0
    }

    fn pending(self, game: &Game<'_>, index: usize) -> bool {
        match self.cart {
            Some(_) => game.carts[index].loot.is_some(),
            None => game.boat_loot_pending(self.id),
        }
    }
}

impl Game<'_> {
    fn menu_hooks_allow(
        &mut self,
        uuid: u128,
        name: &str,
        kind: &str,
        pos: Option<[i32; 3]>,
        is_ender: bool,
    ) -> bool {
        let mut cancel = false;
        self.native_container_opened(uuid, name, kind, pos, &mut cancel);
        if !cancel {
            let menu_owner = is_ender.then_some(name);
            self.native_container_opening(uuid, name, kind, pos, menu_owner, &mut cancel);
        }
        !cancel
    }
    /// Whether the mods let the guest open the menu `kind`. Both opening hooks
    /// run with the guest's state swapped in, before the previous menu closes.
    pub(in crate::game) fn guest_may_open(
        &mut self,
        conn: u32,
        kind: &str,
        pos: Option<[i32; 3]>,
        is_ender: bool,
    ) -> bool {
        let Some(guest) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
            return true;
        };
        if !guest.participates_in_player_simulation() {
            return false;
        }
        let (uuid, name) = (guest.uuid, guest.name.clone());
        self.as_guest_here(conn, |game| {
            game.menu_hooks_allow(uuid, &name, kind, pos, is_ender)
        })
        .unwrap_or(true)
    }

    /// Hand a container the guest opened over (ServerPlayer.openMenu);
    /// false when it is not one a guest can open.
    pub(in crate::game) fn lan_open_container(&mut self, conn: u32, pos: (i32, i32, i32)) -> bool {
        if pos.1 == crate::game::minecarts::CART_KEY_Y {
            return self.lan_open_vehicle_container(conn, pos);
        }
        // A veto spends the click; a refused or stale provider does not.
        matches!(
            self.open_block_menu(conn, pos),
            MenuOpen::Opened | MenuOpen::Cancelled
        )
    }

    /// `ServerPlayer.openMenu`: a use and a direct handle both need a
    /// successful menu before the guest can start opening the block.
    pub(in crate::game) fn open_block_menu(&mut self, conn: u32, pos: (i32, i32, i32)) -> MenuOpen {
        let Some(guest) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
            return MenuOpen::Refused;
        };
        self.open_block_menu_with_opener(conn, pos, guest.spectator())
    }

    /// `ChestBlockEntity.startOpen`: spectators may inspect the inventory
    /// but never acquire an opener. Both use and handle opens arrive uncounted.
    pub(super) fn open_block_menu_with_opener(
        &mut self,
        conn: u32,
        pos: (i32, i32, i32),
        spectator: bool,
    ) -> MenuOpen {
        // A mod container nothing was put in yet keeps no slots: they are grown to its menu's,
        // as for the host's own open, or the menu would show the player's inventory in them.
        self.open_mod_menu(pos);
        let generation = self.world.block_entities.generation(&pos);
        let name = &self
            .res
            .facts()
            .get(self.world.block(pos.0, pos.1, pos.2))
            .name;
        let block = name.to_string();
        let (menu, slots) = if &**name == "minecraft:ender_chest" {
            // EnderChestBlock.useWithoutItem: the player's own inventory.
            ("minecraft:generic_9x3", Slots::Ender)
        } else if let Some(BlockEntity::Furnace(f)) = self.world.block_entities.get(&pos) {
            // AbstractFurnaceBlock.openContainer: FurnaceMenu, BlastFurnaceMenu, SmokerMenu.
            let menu = match f.kind.recipe_type() {
                "minecraft:blasting" => "minecraft:blast_furnace",
                "minecraft:smoking" => "minecraft:smoker",
                _ => "minecraft:furnace",
            };
            (menu, Slots::Block(pos))
        } else if let Some(BlockEntity::Crafter(_)) = self.world.block_entities.get(&pos) {
            // CrafterBlock.useWithoutItem: CrafterMenu over the block entity.
            ("minecraft:crafter_3x3", Slots::Block(pos))
        } else if let Some(BlockEntity::Brewing(_)) = self.world.block_entities.get(&pos) {
            // BrewingStandBlock.useWithoutItem: BrewingStandMenu.
            ("minecraft:brewing_stand", Slots::Block(pos))
        } else if let Some((other, right)) = self.chest_partner(pos) {
            // ChestBlock.combine: the right half's slots come first.
            let halves = if right {
                Slots::Double(pos, other)
            } else {
                Slots::Double(other, pos)
            };
            ("minecraft:generic_9x6", halves)
        } else if let Some(menu) = self.mod_menu_at(pos) {
            (menu, Slots::Block(pos))
        } else {
            let Some(BlockEntity::Chest(items)) = self.world.block_entities.get(&pos) else {
                return MenuOpen::Refused;
            };
            let menu = match items.len() {
                27 => "minecraft:generic_9x3",
                9 => "minecraft:generic_3x3",
                5 => "minecraft:hopper",
                _ => return MenuOpen::Refused,
            };
            (menu, Slots::Block(pos))
        };
        // The menu provider's getDisplayName: a container's custom name
        // (BaseContainerBlockEntity.getName) or its default name.
        let custom = |k: (i32, i32, i32)| self.block_name_plain(k);
        let title = match slots {
            Slots::Ender => horizon_protocol::text::translatable("container.enderchest", &[]),
            Slots::Double(first, second) => horizon_client::containers::double_chest_name(
                custom(first).as_deref(),
                custom(second).as_deref(),
            ),
            Slots::Block(k) => {
                // A mod block's container is named after its block
                // (`Block.getDescriptionId`).
                let key = match horizon_client::containers::default_name_key(name) {
                    Some(key) => key.to_owned(),
                    None if self.mod_menu_at(k).is_some() => {
                        format!("block.{}", name.replace(':', "."))
                    }
                    None => return MenuOpen::Refused,
                };
                horizon_client::containers::display_name(custom(k).as_deref(), &key)
            }
            // Opened by a mod (`open_menu`), never here.
            Slots::Native => return MenuOpen::Refused,
        };
        let Some(guest) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
            return MenuOpen::Refused;
        };
        let Some(items) = slots.read(&self.world, guest) else {
            return MenuOpen::Refused;
        };
        // The block entity's createMenu: a shulker box opens a ShulkerBoxMenu
        // (not a 9x3 ChestMenu), whose slots refuse shulker boxes.
        let menu = match slots {
            // `ChestBlockEntity.createMenu`: over a jukebox, the jukebox's own (`JukeboxMenu`).
            Slots::Block(_) if self.chest_on_jukebox(pos) => {
                horizon_client::containers::JUKEBOX_MENU
            }
            Slots::Block(_) => horizon_client::containers::block_menu_type(name).unwrap_or(menu),
            _ => menu,
        };
        // BaseContainerBlockEntity.createMenu (and a double chest's own menu
        // provider, which asks both halves) refuses a locked container with
        // `sendChestLockedNotifications`: the action bar names it and everyone
        // near hears the locked chest; no menu opens.
        // In the guest's own turn (a mod opening the menu from their click) what they hold is
        // in the game's fields, not in their record.
        let hand = if self.lan_acting == Some(conn) {
            self.stack_in(self.selected).cloned()
        } else {
            guest.inventory.get(guest.selected).cloned().flatten()
        };
        let (uuid, name) = (guest.uuid, guest.name.clone());
        let halves = match &slots {
            Slots::Double(first, second) => [Some(*first), Some(*second)],
            Slots::Block(k) => [Some(*k), None],
            _ => [None, None],
        };
        let has_pending = |world: &horizon_client::world::World, k: (i32, i32, i32)| {
            let stored = world.block_entities.stored(k);
            world
                .chunks
                .get(&(stored.0 >> 4, stored.2 >> 4))
                .and_then(|c| c.saved.as_ref())
                .is_some_and(|s| s.pending_loot.contains_key(&stored))
        };
        let mut locked = false;
        for key in halves.iter().flatten().copied() {
            let mut check = self.container_locked_for(key, spectator, hand.as_ref());
            self.native_block_lock_check(uuid, &name, [key.0, key.1, key.2], &mut check);
            locked |= check;
        }
        if locked {
            let Some(host) = self.lan.as_mut() else {
                return MenuOpen::Refused;
            };
            host.hub.send_to(
                conn,
                &C::SystemChat(play::SystemChat {
                    content: horizon_client::containers::locked_message(&title),
                    overlay: true,
                }),
            );
            // `ChestBlock`: the double chest sounds between its halves, from
            // the first one's centre plus half a block toward the other.
            let at = match &slots {
                Slots::Double(first, second) => [
                    f64::from(first.0) + 0.5 + f64::from((second.0 - first.0).signum()) / 2.0,
                    f64::from(first.1) + 0.5,
                    f64::from(first.2) + 0.5 + f64::from((second.2 - first.2).signum()) / 2.0,
                ],
                Slots::Block(k) => [
                    f64::from(k.0) + 0.5,
                    f64::from(k.1) + 0.5,
                    f64::from(k.2) + 0.5,
                ],
                _ => [0.0; 3],
            };
            let name = "minecraft:block.chest.locked";
            self.send_level_sound(LevelSound::new(name, at, 1.0, 1.0), None);
            return MenuOpen::Refused;
        }
        // A mod menu type only for a client that has it: as
        // `ServerPlayer.openMenu` with no menu, nothing opens.
        let Some(host) = self.lan.as_ref() else {
            return MenuOpen::Refused;
        };
        let brand = host.hub.guest(conn).map_or("", |g| g.brand.as_str());
        if !horizon_client::containers::menu_reaches(brand, menu) {
            return MenuOpen::Refused;
        }
        // The mods may stop the menu; the click is spent.
        if !self.guest_may_open(
            conn,
            menu,
            Some([pos.0, pos.1, pos.2]),
            matches!(slots, Slots::Ender),
        ) {
            return MenuOpen::Cancelled;
        }
        let mut cancel = false;
        self.native_inventory_block_start(uuid, &name, [pos.0, pos.1, pos.2], &mut cancel);
        if cancel {
            return MenuOpen::Refused;
        }
        // Unpack any waiting loot table now that the open is admitted, inside the guest's
        // turn so they are THIS_ENTITY, their luck counts, and their advancement fires.
        let mut items = items;
        if halves
            .iter()
            .flatten()
            .any(|&k| has_pending(&self.world, k))
        {
            if spectator {
                let Some(host) = self.lan.as_mut() else {
                    return MenuOpen::Refused;
                };
                let message =
                    horizon_client::text::Text::translate("container.spectatorCantOpen", &[])
                        .with_color(horizon_client::text::RED);
                host.hub.send_to(
                    conn,
                    &C::SystemChat(play::SystemChat {
                        content: horizon_client::lan::data::component_nbt(&message.component()),
                        overlay: true,
                    }),
                );
                return MenuOpen::Refused;
            }
            let roll = |game: &mut Self| {
                let player = game.native_acting_player();
                for key in halves.iter().flatten().copied() {
                    game.unpack_loot(crate::game::container_loot::LootTarget::Block(key), player);
                }
            };
            if self.lan_acting_uuid == Some(uuid) {
                roll(self);
            } else if self.as_guest(conn, roll).is_none() {
                return MenuOpen::Refused;
            }
            if halves
                .iter()
                .flatten()
                .any(|&k| has_pending(&self.world, k))
            {
                return MenuOpen::Refused;
            }
            let Some(host) = self.lan.as_ref() else {
                return MenuOpen::Refused;
            };
            let Some(refreshed) = host
                .hub
                .guest(conn)
                .and_then(|g| slots.read(&self.world, g))
            else {
                return MenuOpen::Refused;
            };
            items = refreshed;
        }
        // ServerPlayer.openMenu closes the menu that was open.
        let previous_window = self.lan.as_ref().and_then(|host| {
            super::super::native_menus::open_menu_of(host, conn).map(|(window, ..)| window)
        });
        self.guest_close_all(conn);
        let hidden = self.native_hidden_slots(pos, items.len());
        // A mod block's menu type, resolved here, where the open is known to
        // be a mod block's: a stock or vehicle menu passes `None` even when
        // its `menu` kind collides with a registered mod menu type, so its
        // `stillValid` answer and data slots stay the stock ones. Only a
        // type naming the very menu opened is stored: a content block on a
        // stock container template (`block_menu_type` above, e.g. a shulker
        // box) opens the stock wire menu while `mod_menu_at` names its
        // custom type, and the stored type must not disagree with the
        // screen sent to the client.
        let mod_type = match slots {
            Slots::Block(k) => self
                .mod_menu_at(k)
                .filter(|&id| id == menu)
                .and_then(|m| horizon_client::containers::mod_menu_type(m)),
            _ => None,
        };
        // A mod menu type's block tells the client where it is, with what its
        // mod writes (`openMenu` with an extra-data writer); a stock menu
        // sends nothing more. A native mod container opening one of the
        // vanilla menus (`MOD_MENUS`) has no content mod menu type either,
        // but its screen still needs the extra data naming its block.
        let extra = match slots {
            Slots::Block(k) if self.mod_menu_at(k).is_some() => {
                let mut data = None;
                self.native_menu_extra_data(uuid, menu, &block, [k.0, k.1, k.2], &mut data);
                let mut data = data.unwrap_or_default();
                if data.len() > horizon_protocol::menu_extra::MAX_DATA {
                    log::warn!(
                        "Horizon: {block}'s menu extra data ({} bytes) is past {} bytes; sent without it",
                        data.len(),
                        horizon_protocol::menu_extra::MAX_DATA
                    );
                    data.clear();
                }
                Some(data)
            }
            _ => None,
        };
        let stale = self.world.block_entities.generation(&pos) != generation;
        let opened = !stale
            && self
                .open_with_own_items(conn, |host| {
                    host.hub
                        .open_container(conn, menu, mod_type, title, pos, slots, items, extra)
                })
                .is_some();
        let Some(host) = self.lan.as_mut() else {
            return MenuOpen::Refused;
        };
        if !opened {
            if let Some(container) = previous_window
                && super::super::native_menus::open_menu_of(host, conn).is_none()
            {
                host.hub
                    .send_to(conn, &C::ContainerClose(play::ContainerClose { container }));
            }
            return if stale {
                MenuOpen::Stale
            } else {
                MenuOpen::Refused
            };
        }
        host.hub.set_menu_block_entity_generation(conn, generation);
        let instance = host.hub.guest(conn).unwrap().menu_generation;
        if !hidden.is_empty() {
            host.hub.hide_menu_slots(conn, hidden);
        }
        if !spectator {
            host.menus.entry(conn).or_default().opener = Some((instance, generation));
            let is_mod_block = matches!(slots, Slots::Block(_)) && self.mod_menu_at(pos).is_some();
            if self.container_openers_changed(pos, true) {
                if is_mod_block {
                    self.container_edge_sound(pos, true);
                } else {
                    self.container_edge(pos, true, Some(conn));
                }
            }
            if is_mod_block {
                self.mod_container_guest_opener_changed(conn, pos, true);
            }
        }

        // A game-event hook may have closed this menu or installed and
        // announced another one, even one with the same recycled window id.
        let current = |game: &Self| {
            game.lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .is_some_and(|g| g.menu_generation == instance && g.menu.is_some())
        };
        if matches!(slots, Slots::Ender)
            && current(self)
            && self.world.block_entities.generation(&pos) == generation
        {
            self.native_ender_chest_opened(uuid, [pos.0, pos.1, pos.2]);
        }
        if current(self) {
            if self.world.block_entities.generation(&pos) == generation {
                self.player_menu_opening(conn);
            } else {
                self.guest_close_menus_and_tell(conn);
            }
        }
        MenuOpen::Opened
    }

    /// `ContainerEntity.interactWithContainerVehicle`: the one admission
    /// point for a cart, a chest boat and the ridden boat's inventory key.
    /// A guest hands only the approved key to `leave_guest`. In particular
    /// no refused use has slots to write back or a viewer to undo.
    pub(in crate::game) fn open_vehicle_container(&mut self, id: u32) {
        let Some(vehicle) = VehicleMenu::find(self, id) else {
            return;
        };
        if self.lan_acting_fake || self.spectator_cannot_open_vehicle(vehicle) {
            return;
        }
        let menu = vehicle.menu();
        if let Some(conn) = self.lan_acting {
            let Some(generation) = self.vehicle_viewer(conn) else {
                return;
            };
            if self.guest_may_open(conn, menu, None, false)
                && self.vehicle_viewer(conn) == Some(generation)
                && vehicle.index(self).is_some()
                && !self.spectator_cannot_open_vehicle(vehicle)
            {
                self.container = Some(vehicle.key());
            }
        } else {
            if mod_api::__private::listened(mod_api::HookId::ContainerOpened)
                || mod_api::__private::listened(mod_api::HookId::ContainerOpening)
            {
                let uuid = self.native_acting_id();
                let name = self.acting_player_name().to_owned();
                if !self.menu_hooks_allow(uuid, &name, menu, None, false) {
                    return;
                }
            }
            if vehicle.index(self).is_some() && !self.spectator_cannot_open_vehicle(vehicle) {
                self.create_vehicle_menu(vehicle);
            }
        }
    }

    /// A callback may disconnect the requester or install its own window.
    fn vehicle_viewer(&self, conn: u32) -> Option<(u64, Option<i32>)> {
        let host = self.lan.as_ref()?;
        let guest = host.hub.guest(conn)?;
        let alive = if self.lan_acting == Some(conn) {
            self.player
                .as_ref()
                .is_some_and(|p| !p.health.dead_or_dying())
        } else {
            guest.health > 0.0
        };
        (alive && !guest.disconnect_pending && !guest.dead && host.hub.here(guest))
            .then_some((guest.menu_generation, guest.menu.as_ref().map(|m| m.window)))
    }

    /// Refuse a spectator only while loot is pending, before hooks or slot sharing.
    fn spectator_cannot_open_vehicle(&mut self, vehicle: VehicleMenu) -> bool {
        if !self.spectator() {
            return false;
        }
        let pending = vehicle
            .index(self)
            .is_some_and(|i| vehicle.pending(self, i));
        if pending {
            self.send_overlay_message(
                horizon_client::text::Text::translate("container.spectatorCantOpen", &[])
                    .with_color(horizon_client::text::RED),
            );
        }
        pending
    }

    /// `ServerPlayer.openMenu`: after the approved use returns the guest's
    /// previous menu owners to the hub, close that menu before `createMenu`.
    pub(super) fn lan_open_vehicle_container(&mut self, conn: u32, pos: (i32, i32, i32)) -> bool {
        let Some(vehicle) = VehicleMenu::find(self, pos.2 as u32) else {
            return false;
        };
        if self.vehicle_viewer(conn).is_none() {
            return false;
        }
        if self.guest_window_open(conn) {
            self.guest_close_menus_and_tell(conn);
            if self.vehicle_viewer(conn).is_none() || self.guest_window_open(conn) {
                return false;
            }
        }
        self.as_guest_here(conn, |game| game.create_vehicle_menu(vehicle))
            .unwrap_or(false)
    }

    /// `AbstractMinecartContainer.createMenu` and `AbstractChestBoat.createMenu`:
    /// recheck spectator access and unpack pending loot in the opener's turn
    /// before sharing slots. Return the live index and whether we own the
    /// new placeholder, so a failed open cannot remove another viewer's slots.
    fn prepare_vehicle_slots(&mut self, vehicle: VehicleMenu) -> Option<(usize, bool)> {
        let mut i = vehicle.index(self)?;
        if vehicle.pending(self, i) {
            if self.spectator_cannot_open_vehicle(vehicle) {
                return None;
            }
            match vehicle.cart {
                Some(_) => self.unpack_cart_loot(i),
                None => self.unpack_boat_loot(i, true),
            }
            i = vehicle.index(self)?;
            // An advancement listener can open a station or crafting table.
            // Those windows live outside Guest.menu and also own the screen.
            if let Some(conn) = self.lan_acting
                && (self.vehicle_viewer(conn).is_none() || self.guest_window_open(conn))
            {
                return None;
            }
        }
        let key = vehicle.key();
        // `startOpen` shares live edits; never reset another viewer's slots.
        let new = !self.world.block_entities.contains_key(&key);
        if new {
            let items = match vehicle.cart {
                Some(_) => self.carts[i].items.clone(),
                None => self.boats[i].items.clone(),
            };
            self.world
                .block_entities
                .insert(key, BlockEntity::Chest(items));
        }
        Some((i, new))
    }

    /// Create the admitted window before firing the chest interaction effects.
    fn create_vehicle_menu(&mut self, vehicle: VehicleMenu) -> bool {
        let key = vehicle.key();
        if let Some(conn) = self.lan_acting {
            let Some((i, new)) = self.prepare_vehicle_slots(vehicle) else {
                return false;
            };
            let boat;
            let entity_type = match vehicle.cart {
                Some(kind) => kind.id(),
                None => {
                    boat = self.boats[i].entity_type();
                    &boat
                }
            };
            let title = horizon_protocol::text::translatable(
                &horizon_client::containers::vehicle_menu_name(entity_type),
                &[],
            );
            let slots = Slots::Block(key);
            let items = self
                .world
                .block_entities
                .get(&key)
                .unwrap()
                .slots()
                .to_vec();
            let window = self.open_with_own_items(conn, |host| {
                host.hub
                    .open_container(conn, vehicle.menu(), None, title, key, slots, items, None)
            });
            if window.is_none() {
                if new {
                    self.world.block_entities.remove(&key);
                }
                return false;
            }
            let generation = self.vehicle_viewer(conn);
            self.player_menu_opening(conn);
            // An open listener can replace the menu or discard its provider.
            if self.vehicle_viewer(conn) != generation {
                return true;
            }
        } else {
            if !self.set_screen_with_menu(Screen::Inventory, |game| {
                if game.container.is_some() {
                    game.close_container();
                }
                if game.prepare_vehicle_slots(vehicle).is_none() {
                    return false;
                }
                game.container = Some(key);
                true
            }) {
                return false;
            }
            self.capture(false);
            self.right = false;
        }
        let Some(i) = vehicle.index(self) else {
            if let Some(conn) = self.lan_acting {
                self.guest_close_menus_and_tell(conn);
            } else if self.container == Some(key) {
                self.close_container();
            }
            return false;
        };
        // `MinecartChest.interact` / `AbstractChestBoat.interact` run these
        // after openMenu. Neither a hopper nor a spectator calls them.
        if !self.spectator() && vehicle.cart != Some(CartKind::Hopper) {
            let at = match vehicle.cart {
                Some(_) => self.carts[i].position,
                None => self.boats[i].position,
            };
            let ctx = self.player_context(None);
            self.post_game_event("minecraft:container_open", [at.x, at.y, at.z], ctx);
            self.anger_piglins(true);
        }
        true
    }

    /// The guest's open container is closing (`AbstractContainerMenu.removed`):
    /// it no longer counts among the openers of the lid, and the lid's close
    /// sound is played for everyone around (`ChestBlockEntity.onClose`, a
    /// `playSound` with no player), the guest included, once the last opener
    /// has left.
    pub(in crate::game) fn guest_container_closed(&mut self, conn: u32) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let closed = if let Some((instance, generation)) =
            host.menus.get_mut(&conn).and_then(|m| m.opener.take())
            && let Some(guest) = host.hub.guest(conn)
            && guest.menu_generation == instance
            && !guest.spectator()
            && let Some(menu) = guest.menu.as_ref()
            && let Some(pos) = menu.pos
            && self.world.block_entities.generation(&pos) == generation
        {
            Some((pos, matches!(menu.slots, Slots::Block(_))))
        } else {
            None
        };
        if let Some((pos, is_block_slot)) = closed {
            let last = self.container_openers_changed(pos, false);
            if is_block_slot
                && (self.mod_menu_at(pos).is_some()
                    || self
                        .mod_container_viewers
                        .contains_key(&(self.dim.id(), pos)))
            {
                if last {
                    self.container_edge_sound(pos, false);
                }
                self.mod_container_guest_opener_changed(conn, pos, false);
            } else if last {
                self.container_edge(pos, false, Some(conn));
            }
        }
    }

    /// Closes whatever menu the guest has open, the way each `ContainerClose`
    /// does (`ServerPlayer.doCloseContainer`, `AbstractContainerMenu.removed`):
    /// the container's lid, a vehicle's stand-in (its items go back to the
    /// vehicle), the trade (written back to the villager), the crafting table,
    /// station and mount menus, and the cursor stack back to the inventory (for a
    /// dead guest, the stacks and inputs drop instead: `lan_place_back`).
    /// Nothing is sent to the client: this is for a guest who is leaving or
    /// whose server is closing. The guest must be in `host.hub.guests` and the
    /// level they are in must be the one in place.
    pub(in crate::game) fn guest_close_all(&mut self, conn: u32) {
        self.guest_remove_menus(conn, MenuRemoval::Live);
    }

    pub(in crate::game) fn guest_disconnected(&mut self, conn: u32) {
        self.guest_remove_menus(conn, MenuRemoval::Disconnected);
        // A hit, alert or target switch can rebind a mob between its last
        // player view and logout. Remember the final binding before the
        // connection disappears, whichever tick path produced it.
        if let Some((uuid, _)) = self.guest_identity(conn)
            && let Some(host) = &self.lan
        {
            for mob in &mut self.mobs {
                if host.mob_players.get(&mob.id) == Some(&conn) {
                    mob.ai.guest_identity = Some((conn, uuid));
                }
            }
        }
    }

    pub(super) fn guest_remove_menus(&mut self, conn: u32, removal: MenuRemoval) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        let open_menu = host.hub.guests[gi]
            .menu
            .as_ref()
            .map(|m| (m.window, m.slots));
        if removal == MenuRemoval::Disconnected {
            self.guest_drop_carried(gi);
        }
        if let Some((window, slots)) = open_menu {
            self.guest_container_closed(conn);
            if let Slots::Block(key) = slots
                && key.1 == crate::game::minecarts::CART_KEY_Y
            {
                self.close_guest_vehicle_menu(conn, key);
            }
            if let Some(host) = self.lan.as_mut() {
                host.hub.container_closed(conn, window);
            }
        }
        self.lan_merchant_closed(conn, None);
        self.lan_crafting_removed(conn, None, removal);
        if removal == MenuRemoval::Disconnected {
            self.lan_crafting_removed(conn, Some(0), removal);
        }
        if removal == MenuRemoval::Disconnected {
            // Leaving: the inputs go back without the mods' say (`station_closing`).
            if let Some(menus) = self.lan.as_mut().and_then(|host| host.menus.get_mut(&conn)) {
                menus.portable = None;
            }
        }
        self.lan_station_closed(conn, None);
        self.lan_mount_closed(conn, None);
        if removal == MenuRemoval::Live {
            self.guest_carried_back(gi);
        }
        // `PlayerContainerEvent.Close`, after the menu's `removed`.
        self.player_menu_closing(conn);
    }

    /// `ContainerEntity`'s `Container.stopOpen` when a vehicle menu closes
    /// (`AbstractChestBoat.stopOpen` / `MinecartChest.stopOpen`): the menu's
    /// slots go back to the vehicle, the shared placeholder leaves
    /// `world.block_entities`, and CONTAINER_CLOSE fires at the vehicle with
    /// the closing player as the source. A hopper minecart keeps
    /// `Container.stopOpen`'s no-op. Called by the close packet and by the
    /// `ServerPlayer.tick` reach/destroyed close.
    pub(super) fn close_guest_vehicle_menu(&mut self, conn: u32, key: (i32, i32, i32)) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let other_viewers =
            Self::vehicle_has_other_viewers(self.container, &host.hub.guests, Some(conn), key);
        self.store_cart_items(key);
        if !other_viewers {
            self.world.block_entities.remove(&key);
        }
        let at = if let Some(b) = self.boats.iter().find(|b| b.id as i32 == key.2) {
            Some([b.position.x, b.position.y, b.position.z])
        } else if let Some(c) = self.carts.iter().find(|c| c.id as i32 == key.2) {
            (c.kind == crate::game::minecarts::CartKind::Chest).then_some([
                c.position.x,
                c.position.y,
                c.position.z,
            ])
        } else {
            None
        };
        if let Some(at) = at {
            let spect = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .is_some_and(|g| g.spectator());
            let ctx = horizon_client::sculk::Context {
                source: Some(horizon_client::mobs::Who::Player.into()),
                spectator: spect,
                targetable: !spect,
                living: true,
                player: true,
                ..Default::default()
            };
            self.post_game_event("minecraft:container_close", at, ctx);
        }
    }

    /// `ServerPlayer.tick`'s `stillValid`: a guest's block container closes
    /// once its block is removed or out of reach. Death removes every kind
    /// of open menu through the same cleanup and synchronous close boundary,
    /// the tick after it (vanilla closes it as the body is removed, 20 ticks on),
    /// and what the menu held drops where the guest died.
    pub(super) fn lan_containers_tick(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let far: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g) && !self.player_tick_canceled(g.conn))
            .filter(|g| {
                (g.dead && super::super::native_menus::open_menu_of(host, g.conn).is_some())
                    || !self.container_menu_valid(g)
            })
            .map(|g| g.conn)
            .collect();
        for conn in far {
            self.guest_close_menus_and_tell(conn);
        }
    }

    /// `stillValid` of the guest's open container: its blocks are still there
    /// and in reach, or its vehicle exists and is in reach. True with none open.
    pub(super) fn container_menu_valid(&self, g: &horizon_client::lan::guest::Guest) -> bool {
        let Some(host) = self.lan.as_ref() else {
            return true;
        };
        g.menu.as_ref().is_none_or(|m| {
            m.slots.valid(&self.world)
                && m.still_valid(&host.hub.loop_context, &self.world, g)
                && !self.ender_chest_missing(m)
                && !m.pos.is_some_and(|k| {
                    k.1 == crate::game::minecarts::CART_KEY_Y
                        && !self.chest_vehicle_still_valid(k.2, g)
                })
        })
    }

    /// A physical ender chest menu opened with no recorded block-entity
    /// generation falls back to checking that the block is still an ender chest.
    fn ender_chest_missing(&self, m: &horizon_client::lan::menu::Menu) -> bool {
        if m.slots != Slots::Ender || m.block_entity_generation.is_some() {
            return false;
        }
        let Some(k) = m.pos.filter(|k| k.1 != crate::game::minecarts::CART_KEY_Y) else {
            return false;
        };
        &*self.res.facts().get(self.world.block(k.0, k.1, k.2)).name != "minecraft:ender_chest"
    }

    /// `AbstractContainerMenu.stillValid` of whatever menu the guest has open
    /// (a container or vehicle, a trade, the crafting table, a station, a
    /// lectern, a mount's inventory). True when none is open.
    pub(super) fn guest_menu_still_valid(&self, conn: u32) -> bool {
        let Some(host) = self.lan.as_ref() else {
            return true;
        };
        let Some(g) = host.hub.guest(conn) else {
            return true;
        };
        if !self.container_menu_valid(g) {
            return false;
        }
        let Some(p) = host.play.get(&conn) else {
            return true;
        };
        let menus = host.menus.get(&conn);
        menus
            .and_then(|m| m.crafting.table.as_ref())
            .is_none_or(|t| {
                self.portable_station_valid(g, t.0)
                    .unwrap_or_else(|| self.lan_table_valid(g, t.3))
            })
            && menus.and_then(|m| m.station.as_ref()).is_none_or(|s| {
                self.portable_station_valid(g, s.window)
                    .unwrap_or_else(|| self.lan_station_valid(g, s))
            })
            && p.lectern
                .as_ref()
                .is_none_or(|l| self.lan_lectern_valid(g, l.key))
            && p.merchant
                .as_ref()
                .and_then(|m| m.merchant.mob)
                .is_none_or(|id| self.lan_merchant_valid(g, id))
            && p.mount_window
                .as_ref()
                .is_none_or(|m| self.lan_mount_window_valid(g, m))
    }

    /// The check before a menu click: a menu that is no longer valid closes
    /// (returning what it held, as `ContainerClose` does) and the client's
    /// window with it, so the click lands on nothing
    /// (`ServerGamePacketListenerImpl.handleContainerClick` and the others
    /// ask `stillValid` first).
    pub(in crate::game) fn guest_validate_menu(&mut self, conn: u32) {
        if self.guest_menu_still_valid(conn) {
            return;
        }
        self.guest_close_menus_and_tell(conn);
    }

    /// `ServerPlayer.closeContainer`: the client is told to close each window first, and
    /// then every menu the guest has open closes through `guest_close_all` (the lid,
    /// stand-ins, the cursor stack back to the inventory, `PlayerContainerEvent.Close`), once.
    pub(in crate::game) fn guest_close_menus_and_tell(&mut self, conn: u32) {
        let windows = self.guest_open_windows(conn);
        if let Some(host) = self.lan.as_mut() {
            for container in windows {
                host.hub
                    .send_to(conn, &C::ContainerClose(play::ContainerClose { container }));
            }
        }
        self.guest_close_all(conn);
    }

    /// The windows other than the inventory the guest has open (`open_windows`
    /// over the host's state): what `guest_close_menus_and_tell` closes and what
    /// `guest_window_open` and `guest_window_is_current` compare a packet with.
    pub(in crate::game) fn guest_open_windows(&self, conn: u32) -> Vec<i32> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        let container = host
            .hub
            .guest(conn)
            .and_then(|g| g.menu.as_ref().map(|m| m.window));
        open_windows(container, host.menus.get(&conn), host.play.get(&conn))
    }

    /// Whether the guest's current menu (`Player.containerMenu`) is another window
    /// than its inventory. A packet naming window 0 meanwhile does not name the
    /// current menu, and vanilla's handlers ignore it.
    pub(in crate::game) fn guest_window_open(&self, conn: u32) -> bool {
        !self.guest_open_windows(conn).is_empty()
    }

    /// Whether `container` names the guest's current menu: one of the windows
    /// `guest_open_windows` finds, or 0 (the inventory) while none is open. Vanilla's
    /// menu handlers compare `containerId` with `player.containerMenu` and ignore any
    /// other id.
    pub(in crate::game) fn guest_window_is_current(&self, conn: u32, container: i32) -> bool {
        let windows = self.guest_open_windows(conn);
        if container == 0 {
            windows.is_empty()
        } else {
            windows.contains(&container)
        }
    }

    /// `ContainerEntity.isChestVehicleStillValid`: the chest minecart or chest
    /// boat is still there and within the guest's entity interaction range
    /// plus 4 of its box.
    pub(super) fn chest_vehicle_still_valid(
        &self,
        id: i32,
        g: &horizon_client::lan::guest::Guest,
    ) -> bool {
        let bounds = self
            .carts
            .iter()
            .find(|c| c.id as i32 == id)
            .map(|c| c.bounds())
            .or_else(|| {
                self.boats
                    .iter()
                    .find(|b| b.id as i32 == id)
                    .map(|b| b.bounds())
            });
        bounds.is_some_and(|b| guest_within_entity_range(g, &b, 4.0))
    }
}

/// The windows other than the inventory a guest has open, by window id: the hub's
/// container, vehicle or mod menu (`Guest::menu`, as `container`), a crafting table,
/// a station (portable ones included), a lectern, a trade and a mount's inventory.
/// The one list every "has the guest a window open" question reads, so closing a
/// window and refusing a click behind one can't disagree. A table or station counts
/// with no `GuestPlay` entry: their owners live in `GuestMenus`.
pub(super) fn open_windows(
    container: Option<i32>,
    menus: Option<&super::super::lan_menus::GuestMenus>,
    play: Option<&GuestPlay>,
) -> Vec<i32> {
    let mut windows: Vec<i32> = container.into_iter().collect();
    windows.extend(menus.and_then(|m| m.crafting.table.as_ref()).map(|t| t.0));
    windows.extend(menus.and_then(|m| m.station.as_ref()).map(|s| s.window));
    if let Some(p) = play {
        windows.extend(p.lectern.as_ref().map(|l| l.window));
        windows.extend(p.merchant.as_ref().map(|m| m.window));
        windows.extend(p.mount_window.as_ref().map(|m| m.window));
    }
    windows
}

#[cfg(test)]
#[path = "tests/open_windows_tests.rs"]
mod open_windows_tests;
