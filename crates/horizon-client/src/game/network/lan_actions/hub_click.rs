//! A hub container click the game owns. `Hub::container_click` used to run inside
//! `self.lan.as_mut()`, so nothing it called could reach the game: a hook fired in the middle
//! of a click had no `&Game` to be given. Here the game lifts the host out of itself for the
//! click, so the click code and the game are separate values and the game is whole while the
//! hub runs.
use super::*;
use crate::game::native_menus::open_menu_of;

impl Game<'_> {
    /// Run `f` with the LAN host taken out of `self.lan`, then put it back. `f` is given the whole
    /// game (`self.lan` is `None` while it runs) and the host. The host is restored on every
    /// path, including a panic in `f`, which is then propagated: no borrow of the host outlives
    /// the call and the game is not left without it. `None` when there is no host to lift,
    /// which includes a call made while the host is already lifted.
    pub(in crate::game) fn with_lan_lifted<R>(
        &mut self,
        f: impl FnOnce(&mut Self, &mut LanHost) -> R,
    ) -> Option<R> {
        let mut host = self.lan.take()?;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self, &mut host)));
        debug_assert!(self.lan.is_none(), "a lifted LAN host was replaced");
        self.lan = Some(host);
        match result {
            Ok(result) => Some(result),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// The mods' `container_click` for a click in the guest's inventory menu (window 0) or open
    /// block container menu: true when a mod canceled it. The click then changes nothing and the
    /// whole menu with the cursor goes back to the client (`sendAllDataToRemote`). A native mod's
    /// menu, a drag (click type 5), a spectator's or a dead player's click and every window the hub
    /// does not run are not asked.
    pub(super) fn lan_container_click_vetoed(
        &mut self,
        conn: u32,
        p: &play::ContainerClick,
    ) -> bool {
        // ClickType.QUICK_CRAFT: a drag is told at no step.
        if p.input == 5 || !mod_api::__private::listened(mod_api::HookId::ContainerClick) {
            return false;
        }
        let Some(host) = self.lan.as_ref() else {
            return false;
        };
        let Some(g) = host.hub.guest(conn) else {
            return false;
        };
        if g.spectator() || g.dead {
            return false;
        }
        let slot = i32::from(p.slot);
        let at = usize::try_from(slot).ok();
        let clicked = if p.container == 0 {
            at.and_then(|s| g.menu_sent.get(s).cloned().flatten())
        } else {
            match g.menu.as_ref().filter(|m| {
                m.window == p.container && m.slots != horizon_client::lan::menu::Slots::Native
            }) {
                Some(m) => at.and_then(|s| m.sent.get(s).cloned().flatten()),
                None => return false,
            }
        };
        let (uuid, carried) = (g.uuid, g.carried.clone());
        let mut canceled = false;
        let Ok(api_carried) = carried
            .as_ref()
            .map(crate::game::api_values::TryIntoApi::try_into_api)
            .transpose()
        else {
            return false;
        };
        let Ok(api_clicked) = clicked
            .as_ref()
            .map(crate::game::api_values::TryIntoApi::try_into_api)
            .transpose()
        else {
            return false;
        };
        self.as_guest(conn, |game| {
            game.native_container_click(mod_api::__private::ContainerClickCall {
                player: uuid,
                window: p.container,
                slot,
                button: i32::from(p.button),
                mode: p.input,
                carried: api_carried.as_ref(),
                clicked: api_clicked.as_ref(),
                canceled: &mut canceled,
            });
        });
        if !canceled {
            return false;
        }
        let Some(host) = self.lan.as_mut() else {
            return true;
        };
        if p.container == 0 {
            if let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) {
                host.hub.send_inventory(gi);
            }
        } else {
            host.hub.resend_menu(conn, p.container, &self.world);
        }
        true
    }

    /// A client click can transfer a held inventory slot, the hotbar/offhand it
    /// swaps with, or a held cursor. Use authoritative stacks, not packet hashes.
    pub(super) fn quarantine_click(
        &mut self,
        conn: u32,
        gi: usize,
        p: &play::ContainerClick,
    ) -> bool {
        let Some(host) = self.lan.as_ref() else {
            return false;
        };
        let Some(standing) = host.hub.provenance_host().filter(|host| host.held_items()) else {
            return false;
        };
        let guest = &host.hub.guests[gi];
        let external = p.container != 0;
        let play = host.play.get(&conn);
        let menus = host.menus.get(&conn);
        let own_slots = guest
            .menu
            .as_ref()
            .filter(|menu| menu.window == p.container)
            .map(|menu| menu.size)
            .or_else(|| {
                play?
                    .merchant
                    .as_ref()
                    .filter(|menu| menu.window == p.container)
                    .map(|_| 3)
            })
            .or_else(|| {
                play?
                    .lectern
                    .as_ref()
                    .filter(|menu| menu.window == p.container)
                    .map(|_| 1)
            })
            .or_else(|| {
                play?
                    .mount_window
                    .as_ref()
                    .filter(|menu| menu.window == p.container)
                    .map(|menu| menu.own_slots())
            })
            .or_else(|| {
                menus?
                    .station
                    .as_ref()
                    .filter(|menu| menu.window == p.container)
                    .map(|menu| menu.menu.slot_count() - 36)
            })
            .or_else(|| {
                menus?
                    .crafting
                    .table
                    .as_ref()
                    .filter(|(window, ..)| *window == p.container)
                    .map(|(_, _, menu, _)| menu.slot_count() - 36)
            });
        if external && own_slots.is_none() {
            return false;
        }
        // A menu that declares `player_equipment` appends the guest's armour
        // and off-hand after its 36 inventory slots; those are personal too.
        let equipment = external
            && guest
                .menu
                .as_ref()
                .filter(|menu| menu.window == p.container)
                .is_some_and(|menu| menu.has_equipment());
        let slot = usize::try_from(p.slot).ok();
        // The inventory menu's craft grid is also a destination for transfers.
        let own = slot.is_some_and(|slot| {
            if external {
                own_slots.is_some_and(|own| external_is_personal(own, equipment, slot))
            } else {
                (5..46).contains(&slot)
            }
        });
        let owned_stack =
            slot.filter(|_| own)
                .and_then(|slot| match own_slots.filter(|_| external) {
                    Some(own) => external_personal_stack(
                        &guest.inventory,
                        &guest.armor,
                        &guest.offhand,
                        own,
                        equipment,
                        slot,
                    ),
                    None => guest.menu_slot_ref(slot),
                });
        let held_slot = owned_stack.is_some_and(|stack| standing.holds(stack));
        let external_slots = if external { own_slots.unwrap_or(0) } else { 0 };
        let held_external = || {
            slot.filter(|&slot| slot < external_slots)
                .is_some_and(|slot| {
                    self.quarantine_external_slot(conn, gi, p.container, slot)
                        .is_some_and(|stack| standing.holds(&stack))
                })
        };
        let held_cursor = guest
            .carried
            .as_ref()
            .is_some_and(|stack| standing.holds(stack));
        let held_swap = || {
            let stack = match p.button {
                0..=8 => guest
                    .inventory
                    .get(p.button as usize)
                    .and_then(Option::as_ref),
                40 => guest.offhand.as_ref(),
                _ => None,
            };
            stack.is_some_and(|stack| standing.holds(stack))
        };
        // `BundleItem.overrideStackedOnOther` and `overrideOtherStackedOnMe`: the click moves
        // a stack into a bundle or one out of it instead of picking anything up.
        let held_bundle_click = || {
            let clicked = if external {
                owned_stack
            } else {
                slot.and_then(|slot| guest.menu_slot_ref(slot))
            };
            let cursor = guest.carried.as_ref();
            let right = p.button == 1;
            let bundle = |stack: &ItemStack| {
                horizon_client::bundle::Contents::of(self.items(), stack).is_some()
            };
            (held_cursor || clicked.is_some_and(|stack| standing.holds(stack)))
                && (cursor.is_some_and(bundle) && clicked.is_some() != right
                    || clicked.is_some_and(bundle) && cursor.is_some() != right)
        };
        // A right click takes half of the slot's stack, or puts one item of the cursor's
        // into an empty slot: either would split a held stack.
        let held_split = || {
            let cursor = guest.carried.as_ref();
            p.button == 1
                && own
                && match (owned_stack, cursor) {
                    (Some(stack), None) => held_slot && stack.count > 1,
                    (None, Some(cursor)) => held_cursor && cursor.count > 1,
                    _ => false,
                }
        };
        // A quick move inside the inventory fills the stacks of the same item first, where
        // a held stack would end as part of another.
        let held_merge = || {
            !external
                && held_slot
                && owned_stack.is_some_and(|held| {
                    (0..46)
                        .filter(|other| Some(*other) != slot)
                        .filter_map(|other| guest.menu_slot_ref(other))
                        .any(|other| {
                            other.same_item_same_components(held)
                                && other.count < other.max_stack_size(self.items())
                        })
                })
        };
        let blocked = match p.input {
            // Picking up from a personal slot is reversible via the cursor.
            0 => {
                held_external()
                    || held_split()
                    || held_cursor && (p.slot == -999 || slot.is_some() && !own)
                    || owned_stack
                        .zip(guest.carried.as_ref())
                        .is_some_and(|(slot, cursor)| {
                            (held_slot || held_cursor) && slot.same_item_same_components(cursor)
                        })
                    || held_bundle_click()
            }
            // Outside the window a quick move drops the cursor, as a pickup does.
            1 => {
                p.slot == -999 && held_cursor
                    || external && (held_slot || held_external())
                    || held_merge()
            }
            2 => held_external() || slot.is_some() && !own && held_swap(),
            4 => {
                held_slot
                    || held_external()
                    || p.slot == -999 && held_cursor
                    || !external
                        && !own
                        && slot.is_some_and(|slot| {
                            guest
                                .menu_slot_ref(slot)
                                .is_some_and(|stack| standing.holds(stack))
                        })
            }
            5 => {
                held_cursor
                    || p.button & 3 >= 2 && {
                        let drag = if external {
                            guest
                                .menu
                                .as_ref()
                                .filter(|m| m.window == p.container)
                                .and_then(|m| m.drag.as_ref())
                        } else {
                            guest.drag.as_ref()
                        };
                        let hosted = drag.map_or(&[][..], |(_, slots)| slots);
                        let engine = menus.map_or(&[][..], |m| m.quick_craft_slots(p.container));
                        hosted.iter().chain(engine).copied().any(|slot| {
                            if !external {
                                return guest
                                    .menu_slot_ref(slot)
                                    .is_some_and(|stack| standing.holds(stack));
                            }
                            if external_is_personal(external_slots, equipment, slot) {
                                return external_personal_stack(
                                    &guest.inventory,
                                    &guest.armor,
                                    &guest.offhand,
                                    external_slots,
                                    equipment,
                                    slot,
                                )
                                .is_some_and(|stack| standing.holds(stack));
                            }
                            self.quarantine_external_slot(conn, gi, p.container, slot)
                                .is_some_and(|stack| standing.holds(&stack))
                        })
                    }
            }
            // A double-click collects any matching stack in the active window.
            6 => guest.carried.as_ref().is_some_and(|cursor| {
                let held_match = |stack: &ItemStack| {
                    stack.same_item_same_components(cursor) && standing.holds(stack)
                };
                held_cursor
                    || if external {
                        guest.inventory.iter().flatten().any(held_match)
                            || (equipment
                                && own_slots.is_some_and(|own| {
                                    (own + 36..own + 41).any(|slot| {
                                        external_personal_stack(
                                            &guest.inventory,
                                            &guest.armor,
                                            &guest.offhand,
                                            own,
                                            equipment,
                                            slot,
                                        )
                                        .is_some_and(held_match)
                                    })
                                }))
                            || (0..external_slots).any(|slot| {
                                self.quarantine_external_slot(conn, gi, p.container, slot)
                                    .as_ref()
                                    .is_some_and(held_match)
                            })
                    } else {
                        (0..46)
                            .filter_map(|slot| guest.menu_slot_ref(slot))
                            .any(held_match)
                    }
            }),
            _ => false,
        };
        if !blocked {
            return false;
        }
        drop(standing);
        if p.input == 5
            && let Some(host) = self.lan.as_mut()
        {
            host.hub.guests.update(gi, |guest| {
                if p.container == 0 {
                    guest.drag = None;
                } else if let Some(menu) = guest.menu.as_mut().filter(|m| m.window == p.container) {
                    menu.drag = None;
                }
            });
            if let Some(menus) = host.menus.get_mut(&conn) {
                menus.reset_quick_craft(p.container);
            }
        }
        self.resync_quarantine_click(conn, gi, p.container);
        true
    }

    fn quarantine_external_slot(
        &self,
        conn: u32,
        gi: usize,
        window: i32,
        slot: usize,
    ) -> Option<ItemStack> {
        let host = self.lan.as_ref()?;
        let guest = &host.hub.guests[gi];
        if let Some(menu) = guest.menu.as_ref().filter(|m| m.window == window) {
            return (slot < menu.size)
                .then(|| host.hub.view_slot(gi, &self.world, slot))
                .flatten();
        }
        if let Some(play) = host.play.get(&conn) {
            if let Some(menu) = play.merchant.as_ref().filter(|m| m.window == window) {
                return menu.slots.get(slot)?.clone();
            }
            if let Some(menu) = play.mount_window.as_ref().filter(|m| m.window == window) {
                let index = self.mobs.iter().position(|mob| mob.id == menu.mob)?;
                let (saddle, body, cargo) = self.mount_contents(index);
                return match slot {
                    0 => saddle,
                    1 => body.flatten(),
                    slot => cargo.get(slot - 2)?.clone(),
                };
            }
            if let Some(menu) = play
                .lectern
                .as_ref()
                .filter(|m| m.window == window && slot == 0)
            {
                let BlockEntity::Lectern(lectern) = self.world.block_entities.get(&menu.key)?
                else {
                    return None;
                };
                return lectern.book.clone();
            }
        }
        let menus = host.menus.get(&conn)?;
        if let Some(menu) = menus.station.as_ref().filter(|m| m.window == window) {
            return (slot < menu.menu.slot_count() - 36)
                .then(|| menu.menu.slot(slot).cloned())
                .flatten();
        }
        let (id, _, menu, _) = menus.crafting.table.as_ref()?;
        (*id == window && slot < menu.slot_count() - 36)
            .then(|| menu.slot(slot).cloned())
            .flatten()
    }

    pub(super) fn resync_quarantine_click(&mut self, conn: u32, gi: usize, window: i32) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if window == 0 {
            host.hub.send_inventory(gi);
        } else if host.hub.guests[gi]
            .menu
            .as_ref()
            .is_some_and(|m| m.window == window)
        {
            host.hub.resend_menu(conn, window, &self.world);
        } else if host
            .play
            .get(&conn)
            .and_then(|p| p.merchant.as_ref())
            .is_some_and(|m| m.window == window)
        {
            self.lan_resync_merchant(conn);
        } else if host
            .menus
            .get(&conn)
            .and_then(|p| p.station.as_ref())
            .is_some_and(|m| m.window == window)
        {
            self.lan_send_station(conn);
        } else if host
            .menus
            .get(&conn)
            .and_then(|p| p.crafting.table.as_ref())
            .is_some_and(|m| m.0 == window)
        {
            self.lan_send_table_content(conn);
        } else if host
            .play
            .get(&conn)
            .and_then(|p| p.mount_window.as_ref())
            .is_some_and(|m| m.window == window)
        {
            self.lan_resync_mount(conn);
        } else if host
            .play
            .get(&conn)
            .and_then(|p| p.lectern.as_ref())
            .is_some_and(|m| m.window == window)
        {
            self.lan_send_lectern(conn, true);
        }
    }

    pub(in crate::game) fn quarantine_holds(&self, stack: &ItemStack) -> bool {
        self.lan
            .as_ref()
            .and_then(|host| host.hub.provenance_host())
            .is_some_and(|host| host.holds(stack))
    }

    /// `ServerGamePacketListenerImpl.handleContainerClick` for the guest `conn`: the hub's
    /// click, run with the host lifted out of the game. Returns the stacks the click threw out.
    pub(super) fn lan_hub_click(
        &mut self,
        conn: u32,
        p: &play::ContainerClick,
    ) -> (
        Vec<ItemStack>,
        Option<horizon_client::lan::containers::ObservedClick>,
    ) {
        self.with_lan_lifted(|game, host| {
            // A vehicle's slots go into the click's observation under the UUID the entity census
            // files them by (`provenance_entity_uuid`). The residency table knows no cart's or
            // boat's UUID, and slots without a location are left out of before and after, so a
            // take from them read as items gained.
            let vehicle = host
                .hub
                .guest(conn)
                .filter(|_| host.hub.provenance_on())
                .and_then(|guest| guest.menu.as_ref())
                .filter(|menu| menu.window == p.container)
                .and_then(|menu| match menu.slots {
                    horizon_client::lan::menu::Slots::Block((
                        _,
                        horizon_client::lan::menu::VEHICLE_KEY_Y,
                        id,
                    )) => u32::try_from(id).ok(),
                    _ => None,
                })
                .map(|id| (id, game.provenance_entity_uuid(id)));
            // The game is lent to the click as the mods' `menu_slot_rules` (their read-only `Host`).
            // `self.lan` is `None` meanwhile: what a hook reads of the LAN host answers as if none
            // were open.
            let rules = ItemRules(
                world_items!(game),
                &world_stations!(game).enchantments,
                Some(&*game),
            );
            let Some(mut prepared) = host.hub.prepare_click(conn, p, &game.world) else {
                return (Vec::new(), None, None);
            };
            let before = prepared.container().map(<[_]>::to_vec);
            // The game is whole here: `game` can be read or written while the hub clicks.
            let (outcome, observed) =
                host.hub
                    .run_click_observed(&mut prepared, p, &rules, &game.world, |id| {
                        vehicle.and_then(|(vehicle, uuid)| (vehicle == id).then_some(uuid))
                    });
            let takes = match (&before, prepared.container()) {
                (Some(before), Some(after)) => slot_takes(before, after),
                _ => Vec::new(),
            };
            let heard = if takes.is_empty() {
                None
            } else {
                let uuid = host.hub.guest(conn).map(|g| g.uuid);
                let menu = open_menu_of(host, conn).map(|(_, menu, pos)| (menu.to_owned(), pos));
                uuid.zip(menu)
            };
            let thrown = host.hub.finish_click(prepared, p, &mut game.world, outcome);
            if let Some(observed) = &observed {
                observed.mark_reidentified_chunks(&mut game.world);
            }
            (thrown, heard.map(|heard| (heard, takes)), observed)
        })
        .map(|(thrown, heard, observed)| {
            if let Some(((player, (menu, pos)), takes)) = heard {
                for (slot, taken, left) in takes {
                    self.native_menu_slot_take(player, &menu, pos, slot, &taken, left.as_ref());
                }
            }
            (thrown, observed)
        })
        .unwrap_or_default()
    }
}

/// Whether `slot` of an external menu is one of the guest's personal slots: the
/// 36 inventory slots after the menu's own slots, plus the appended armour and
/// off-hand slots when the menu declares them.
fn external_is_personal(own: usize, equipment: bool, slot: usize) -> bool {
    slot.checked_sub(own)
        .is_some_and(|rel| rel < 36 || (equipment && rel < 41))
}

/// The guest's stack at a personal slot of an external menu (see
/// `external_is_personal`): inventory slots rotate through `player_slot`
/// order, then armour head to feet, then the off hand.
fn external_personal_stack<'a>(
    inventory: &'a [Option<ItemStack>],
    armor: &'a [Option<ItemStack>; 4],
    offhand: &'a Option<ItemStack>,
    own: usize,
    equipment: bool,
    slot: usize,
) -> Option<&'a ItemStack> {
    match slot.checked_sub(own)? {
        rel @ 0..36 => inventory.get((rel + 9) % 36)?.as_ref(),
        rel @ 36..40 if equipment => armor[rel - 36].as_ref(),
        40 if equipment => offhand.as_ref(),
        _ => None,
    }
}

/// The stacks a click took out of a menu's own slots (`Slot.onTake`): each slot that emptied,
/// became another item, or shrank with its components unchanged, with what left it and what
/// stayed. A stack that keeps its item and changes its components in place (a bundle filled or
/// emptied in its slot) is not a take, nor is a slot that only grew or kept its stack.
fn slot_takes(
    before: &[Option<ItemStack>],
    after: &[Option<ItemStack>],
) -> Vec<(i32, ItemStack, Option<ItemStack>)> {
    let mut takes = Vec::new();
    for (slot, (was, now)) in before.iter().zip(after).enumerate() {
        let Some(was) = was else { continue };
        let taken = match now {
            Some(now) if now.item == was.item => {
                if now.count >= was.count || !now.same_item_same_components(was) {
                    continue;
                }
                let mut taken = was.clone();
                taken.count = was.count - now.count;
                taken
            }
            _ => was.clone(),
        };
        takes.push((slot as i32, taken, now.clone()));
    }
    takes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_take_is_what_left_a_slot() {
        let stone = |n| Some(ItemStack::new("minecraft:stone", n));
        let dirt = Some(ItemStack::new("minecraft:dirt", 1));
        let before = [stone(10), stone(10), stone(10), None, stone(5)];
        let after = [stone(4), None, dirt.clone(), stone(3), stone(8)];
        let takes = slot_takes(&before, &after);
        let told: Vec<_> = takes
            .iter()
            .map(|(slot, taken, left)| (*slot, taken.count, left.as_ref().map(|l| l.count)))
            .collect();
        assert_eq!(told, [(0, 6, Some(4)), (1, 10, None), (2, 10, Some(1))]);
    }

    #[test]
    fn external_personal_slots_include_equipment_only_when_declared() {
        let stack = |item: &str| Some(ItemStack::new(item, 1));
        let mut inventory = vec![None; 36];
        inventory[9] = stack("minecraft:stone");
        inventory[0] = stack("minecraft:dirt");
        let armor = [
            stack("minecraft:iron_helmet"),
            None,
            None,
            stack("minecraft:iron_boots"),
        ];
        let offhand = stack("minecraft:shield");
        let item = |own, equipment, slot| {
            external_personal_stack(&inventory, &armor, &offhand, own, equipment, slot)
                .map(|s| &*s.item)
        };
        // Two container slots: inventory follows at 2..38, equipment at 38..43.
        assert_eq!(item(2, false, 2), Some("minecraft:stone"));
        assert_eq!(item(2, false, 29), Some("minecraft:dirt"));
        assert_eq!(item(2, true, 38), Some("minecraft:iron_helmet"));
        assert_eq!(item(2, true, 39), None);
        assert_eq!(item(2, true, 41), Some("minecraft:iron_boots"));
        assert_eq!(item(2, true, 42), Some("minecraft:shield"));
        assert_eq!(item(2, false, 38), None);
        assert_eq!(item(2, false, 42), None);
        assert_eq!(item(2, true, 43), None);
        assert_eq!(item(2, true, 1), None);
        assert!(external_is_personal(2, true, 42));
        assert!(external_is_personal(2, false, 37));
        assert!(!external_is_personal(2, false, 42));
        assert!(!external_is_personal(2, true, 43));
        assert!(!external_is_personal(2, true, 1));
    }

    #[test]
    fn a_bundle_filled_in_its_slot_is_not_a_take() {
        let empty = ItemStack::new("minecraft:bundle", 1);
        let mut filled = empty.clone();
        filled.data_mut().bundle_contents = vec![ItemStack::new("minecraft:stone", 3)];
        let (before, after) = ([Some(empty.clone())], [Some(filled.clone())]);
        assert!(slot_takes(&before, &after).is_empty());
        assert!(slot_takes(&after, &before).is_empty());
    }
}

#[cfg(test)]
mod quarantine_tests {
    use super::*;
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_client::lan::playerdata;
    use horizon_core::provenance::{Actor, Loaded, Location, MintSource, Minted, Query, StackId};

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_chest_blocks_held_pickup_collect_and_drag() {
        with_guests(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            assert!(game.run_command("setblock 4 64 5 chest"));

            let dir = tempfile::tempdir().unwrap();
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
                dir.path(),
            ) else {
                panic!("expected quarantine ledger")
            };
            let key = (4, 64, 5);
            let mut held = ItemStack::new("minecraft:diamond", 4);
            held.stack_id = StackId::from_raw(sink.reserve(1).start);
            sink.minted(&Minted {
                tick: 0,
                id: held.stack_id,
                item: held.item.clone(),
                count: held.count,
                actor: Actor::Server,
                source: MintSource::Command,
                at: Location::Block {
                    dim: 0,
                    pos: [4, 64, 5],
                    slot: 3,
                },
            });
            assert!(
                sink.query_as(0, &Query::Quarantine(held.stack_id), 1, Actor::Server)
                    .lines[0]
                    .ends_with("held.")
            );
            let mut slots = vec![None; 27];
            slots[3] = Some(held.clone());
            game.world
                .block_entities
                .insert(key, BlockEntity::Chest(slots.clone()));
            let host = &mut game.lan.as_mut().unwrap().hub;
            host.set_provenance(Some(sink.clone()));
            let window = host
                .open_menu_window(
                    12,
                    "minecraft:generic_9x3",
                    None,
                    horizon_core::nbt::Tag::String("test".into()),
                    Some(key),
                    horizon_client::lan::menu::Slots::Block(key),
                    slots,
                    None,
                )
                .unwrap();
            let chest = |game: &Game<'_>| {
                let BlockEntity::Chest(items) = &game.world.block_entities[&key] else {
                    panic!("expected chest")
                };
                items[3].clone()
            };
            let cursor = |game: &Game<'_>| {
                game.lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .unwrap()
                    .carried
                    .clone()
            };
            let packet = |game: &mut Game<'_>, slot, button, input| {
                game.lan_guest_packet(
                    12,
                    play::Serverbound::ContainerClick(play::ContainerClick {
                        container: window,
                        state: 0,
                        slot,
                        button,
                        input,
                        changed: vec![],
                        carried: None,
                    }),
                );
            };
            let click = |game: &mut Game<'_>, slot, input| packet(game, slot, 0, input);
            click(game, 3, 0);
            assert!(cursor(game).is_none());
            assert_eq!(chest(game).unwrap().stack_id.raw(), held.stack_id.raw());

            game.lan.as_mut().unwrap().hub.update_guest(12, |guest| {
                guest.carried = Some(ItemStack::new("minecraft:diamond", 8));
            });
            packet(game, -999, 0, 5);
            packet(game, 3, 1, 5);
            packet(game, 4, 1, 5);
            let window_state = |game: &Game<'_>| {
                let menu = game
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .unwrap()
                    .menu
                    .as_ref()
                    .unwrap();
                (
                    menu.state,
                    menu.drag.as_ref().map(|(_, slots)| slots.clone()),
                )
            };
            let (state, destinations) = window_state(game);
            assert_eq!(destinations, Some(vec![3, 4]));
            packet(game, -999, 2, 5);
            assert_eq!(window_state(game), ((state + 1) & 0x7fff, None));
            assert_eq!(cursor(game).unwrap().count, 8);
            assert_eq!(chest(game).unwrap().stack_id.raw(), held.stack_id.raw());
            assert_eq!(chest(game).unwrap().count, 4);
            let BlockEntity::Chest(items) = &game.world.block_entities[&key] else {
                panic!("expected chest")
            };
            assert!(items[4].is_none());

            game.lan.as_mut().unwrap().hub.update_guest(12, |guest| {
                guest.carried = Some(ItemStack::new("minecraft:diamond", 1));
            });
            click(game, 0, 6);
            assert_eq!(cursor(game).unwrap().count, 1);
            assert_eq!(chest(game).unwrap().stack_id.raw(), held.stack_id.raw());
            assert!(
                sink.query_as(0, &Query::Release(held.stack_id), 2, Actor::Server)
                    .lines[0]
                    .ends_with("released.")
            );
            game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
            click(game, 0, 6);
            assert_eq!(cursor(game).unwrap().count, 5);
            assert!(chest(game).is_none());

            // The cursor can already hold the ID when standing changes.
            assert!(
                sink.query_as(0, &Query::Quarantine(held.stack_id), 3, Actor::Server)
                    .lines[0]
                    .ends_with("held.")
            );
            let host = &mut game.lan.as_mut().unwrap().hub;
            host.drain_provenance_alerts();
            host.update_guest(12, |guest| {
                guest.carried = Some(held.clone());
                guest
                    .inventory
                    .fill(Some(ItemStack::new("minecraft:stone", 64)));
                guest.inventory[0] = Some(ItemStack::new("minecraft:diamond", 60));
            });
            game.lan_guest_packet(
                12,
                play::Serverbound::ContainerClose(play::ContainerClose { container: window }),
            );
            assert!(
                game.lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .unwrap()
                    .menu
                    .is_none()
            );
            assert_eq!(cursor(game).unwrap().stack_id.raw(), held.stack_id.raw());
            assert!(game.dropped.is_empty());

            game.guest_disconnected(12);
            assert!(game.dropped.is_empty());
            let host = &mut game.lan.as_mut().unwrap().hub;
            playerdata::directory(dir.path());
            assert!(playerdata::save_disk(
                host.guest(12).unwrap(),
                dir.path(),
                true
            ));
            host.update_guest(12, |guest| {
                guest.carried = None;
                assert!(playerdata::load_disk(
                    guest,
                    dir.path(),
                    &Default::default(),
                    true
                ));
                assert_eq!(
                    guest.carried.as_ref().unwrap().stack_id.raw(),
                    held.stack_id.raw()
                );
                guest.inventory[1] = None;
            });
            game.guest_carried_back(0);
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            assert!(guest.carried.is_none());
            assert_eq!(guest.inventory[0].as_ref().unwrap().count, 60);
            assert_eq!(
                guest.inventory[1].as_ref().unwrap().stack_id.raw(),
                held.stack_id.raw()
            );
            assert!(game.dropped.is_empty());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_refuses_bundle_clicks_that_change_a_held_stack() {
        with_guests(|game| {
            game.build_registries();
            let dir = tempfile::tempdir().unwrap();
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
                dir.path(),
            ) else {
                panic!("expected quarantine ledger")
            };
            let tracked = |item: &str, slot| {
                let mut stack = ItemStack::new(item, 1);
                stack.stack_id = StackId::from_raw(sink.reserve(1).start);
                sink.minted(&Minted {
                    tick: 0,
                    id: stack.stack_id,
                    item: stack.item.clone(),
                    count: 1,
                    actor: Actor::Server,
                    source: MintSource::Command,
                    at: Location::PlayerSlot { player: 12, slot },
                });
                stack
            };
            let sword = tracked("minecraft:netherite_sword", 0);
            let totem = tracked("minecraft:totem_of_undying", 1);
            let mut bundle = ItemStack::new("minecraft:bundle", 1);
            bundle.data_mut().bundle_contents.push(sword.clone());
            for id in [sword.stack_id, totem.stack_id] {
                assert!(
                    sink.query_as(0, &Query::Quarantine(id), 1, Actor::Server)
                        .lines[0]
                        .ends_with("held.")
                );
            }
            let host = &mut game.lan.as_mut().unwrap().hub;
            host.set_provenance(Some(sink.clone()));
            host.drain_provenance_alerts();
            host.update_guest(12, |guest| {
                guest.inventory[0] = Some(bundle.clone());
                guest.inventory[1] = Some(totem.clone());
                guest.inventory[2] = Some(ItemStack::new("minecraft:bundle", 1));
            });
            let set_cursor = |game: &mut Game<'_>, stack: Option<ItemStack>| {
                let host = &mut game.lan.as_mut().unwrap().hub;
                host.update_guest(12, |guest| guest.carried = stack);
            };
            // The hotbar is the inventory window's slots 36 to 44.
            let click = |game: &mut Game<'_>, slot, button| {
                game.lan_guest_packet(
                    12,
                    play::Serverbound::ContainerClick(play::ContainerClick {
                        container: 0,
                        state: 0,
                        slot,
                        button,
                        input: 0,
                        changed: vec![],
                        carried: None,
                    }),
                );
            };
            let inside = |stack: &Option<ItemStack>| -> Vec<(String, u64)> {
                let data = stack.as_ref().and_then(|stack| stack.data());
                data.map_or(Vec::new(), |data| {
                    data.bundle_contents
                        .iter()
                        .map(|stack| (stack.item.to_string(), stack.stack_id.raw()))
                        .collect()
                })
            };
            let sword_inside = vec![(sword.item.to_string(), sword.stack_id.raw())];
            let carried = |game: &Game<'_>| {
                let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                guest.carried.clone()
            };
            let hotbar = |game: &Game<'_>, slot: usize| {
                let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                guest.inventory[slot].clone()
            };

            // A right click on the bundle takes nothing out of it.
            click(game, 36, 1);
            assert!(carried(game).is_none());
            assert_eq!(inside(&hotbar(game, 0)), sword_inside);

            // Another stack clicked onto the bundle does not go in.
            set_cursor(game, Some(ItemStack::new("minecraft:stone", 3)));
            click(game, 36, 0);
            assert_eq!(carried(game).as_ref().unwrap().count, 3);
            assert_eq!(inside(&hotbar(game, 0)), sword_inside);

            // A carried bundle does not take a held stack in.
            set_cursor(game, None);
            click(game, 38, 0);
            assert_eq!(&*carried(game).as_ref().unwrap().item, "minecraft:bundle");
            click(game, 37, 0);
            assert!(inside(&carried(game)).is_empty());
            assert_eq!(
                hotbar(game, 1).as_ref().unwrap().stack_id.raw(),
                totem.stack_id.raw()
            );
            click(game, 38, 0);
            assert!(carried(game).is_none());

            // The bundle itself still goes to the cursor, where nothing leaves it either.
            click(game, 36, 0);
            assert_eq!(inside(&carried(game)), sword_inside);
            click(game, 39, 1);
            assert_eq!(inside(&carried(game)), sword_inside);
            assert!(hotbar(game, 3).is_none());
            click(game, 36, 0);
            assert!(carried(game).is_none());
            assert_eq!(inside(&hotbar(game, 0)), sword_inside);

            // Released, the same right click takes the sword out.
            for id in [sword.stack_id, totem.stack_id] {
                assert!(
                    sink.query_as(0, &Query::Release(id), 2, Actor::Server)
                        .lines[0]
                        .ends_with("released.")
                );
            }
            game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
            click(game, 36, 1);
            assert_eq!(
                carried(game).as_ref().unwrap().stack_id.raw(),
                sword.stack_id.raw()
            );
            assert!(inside(&hotbar(game, 0)).is_empty());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_keeps_a_held_cursor_on_a_shift_click_outside() {
        with_guests(|game| {
            game.build_registries();
            let dir = tempfile::tempdir().unwrap();
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
                dir.path(),
            ) else {
                panic!("expected quarantine ledger")
            };
            let mut held = ItemStack::new("minecraft:netherite_sword", 1);
            held.stack_id = StackId::from_raw(sink.reserve(1).start);
            sink.minted(&Minted {
                tick: 0,
                id: held.stack_id,
                item: held.item.clone(),
                count: 1,
                actor: Actor::Server,
                source: MintSource::Command,
                at: Location::PlayerSlot {
                    player: 12,
                    slot: 0,
                },
            });
            assert!(
                sink.query_as(0, &Query::Quarantine(held.stack_id), 1, Actor::Server)
                    .lines[0]
                    .ends_with("held.")
            );
            let host = &mut game.lan.as_mut().unwrap().hub;
            host.set_provenance(Some(sink.clone()));
            host.drain_provenance_alerts();
            host.update_guest(12, |guest| guest.carried = Some(held.clone()));
            let shift_click_outside = |game: &mut Game<'_>, button| {
                game.lan_guest_packet(
                    12,
                    play::Serverbound::ContainerClick(play::ContainerClick {
                        container: 0,
                        state: 0,
                        slot: -999,
                        button,
                        input: 1,
                        changed: vec![],
                        carried: None,
                    }),
                );
                let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                guest.carried.as_ref().map(|stack| stack.stack_id.raw())
            };
            for button in [0, 1] {
                assert_eq!(shift_click_outside(game, button), Some(held.stack_id.raw()));
                assert!(game.dropped.is_empty());
            }

            assert!(
                sink.query_as(0, &Query::Release(held.stack_id), 2, Actor::Server)
                    .lines[0]
                    .ends_with("released.")
            );
            game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
            assert_eq!(shift_click_outside(game, 1), None);
            assert_eq!(game.dropped.len(), 1);
            assert_eq!(game.dropped[0].stack.stack_id.raw(), held.stack_id.raw());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_refuses_clicks_that_split_or_merge_a_held_stack() {
        with_guests(|game| {
            game.build_registries();
            let dir = tempfile::tempdir().unwrap();
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\ntrack='all'\nmode='quarantine'\nlog=''",
                dir.path(),
            ) else {
                panic!("expected quarantine ledger")
            };
            let mut held = ItemStack::new("minecraft:diamond", 8);
            held.stack_id = StackId::from_raw(sink.reserve(1).start);
            sink.minted(&Minted {
                tick: 0,
                id: held.stack_id,
                item: held.item.clone(),
                count: held.count,
                actor: Actor::Server,
                source: MintSource::Command,
                at: Location::PlayerSlot {
                    player: 12,
                    slot: 0,
                },
            });
            assert!(
                sink.query_as(0, &Query::Quarantine(held.stack_id), 1, Actor::Server)
                    .lines[0]
                    .ends_with("held.")
            );
            let host = &mut game.lan.as_mut().unwrap().hub;
            host.set_provenance(Some(sink.clone()));
            host.drain_provenance_alerts();
            host.update_guest(12, |guest| {
                guest.inventory[0] = Some(held.clone());
                // The first slot a quick move from the hotbar fills.
                guest.inventory[9] = Some(ItemStack::new("minecraft:diamond", 4));
            });
            let click = |game: &mut Game<'_>, slot, button, input| {
                game.lan_guest_packet(
                    12,
                    play::Serverbound::ContainerClick(play::ContainerClick {
                        container: 0,
                        state: 0,
                        slot,
                        button,
                        input,
                        changed: vec![],
                        carried: None,
                    }),
                );
            };
            // A stack's count, and its ID when it is the held one's.
            let seen = |stack: &Option<ItemStack>| {
                stack
                    .as_ref()
                    .map(|stack| (stack.count, stack.stack_id.raw() == held.stack_id.raw()))
            };
            let state = |game: &Game<'_>| {
                let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                (
                    seen(&guest.inventory[0]),
                    seen(&guest.inventory[1]),
                    seen(&guest.inventory[9]),
                    seen(&guest.carried),
                )
            };
            let whole = Some((8, true));
            let loose = Some((4, false));

            // A right click takes no half of it.
            click(game, 36, 1, 0);
            assert_eq!(state(game), (whole, None, loose, None));
            // A quick move does not pour it into the loose stack.
            click(game, 36, 0, 1);
            assert_eq!(state(game), (whole, None, loose, None));
            // On the cursor it stays whole: a right click puts no single item down.
            click(game, 36, 0, 0);
            assert_eq!(state(game), (None, None, loose, whole));
            click(game, 37, 1, 0);
            assert_eq!(state(game), (None, None, loose, whole));
            click(game, 37, 0, 0);
            assert_eq!(state(game), (None, whole, loose, None));

            assert!(
                sink.query_as(0, &Query::Release(held.stack_id), 2, Actor::Server)
                    .lines[0]
                    .ends_with("released.")
            );
            game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
            click(game, 37, 1, 0);
            let (_, slot, _, cursor) = state(game);
            assert_eq!(slot.unwrap().0 + cursor.unwrap().0, 8);
            assert_eq!(cursor.unwrap().0, 4);
        });
    }

    /// The vanilla loot tables as a world loads them, and one that always rolls a stack the
    /// ledger tracks; a ledger in `mode` with `track = 'valuables'`, as the live server's; guest
    /// 12 loaded. The ledger's folder lives as long as the returned guard.
    fn vehicle_game(
        game: &mut Game<'_>,
        mode: &str,
    ) -> (
        tempfile::TempDir,
        std::sync::Arc<dyn horizon_core::provenance::Sink>,
    ) {
        vehicle_game_tracking(game, mode, "valuables")
    }

    /// `vehicle_game` with the ledger's `track` setting.
    fn vehicle_game_tracking(
        game: &mut Game<'_>,
        mode: &str,
        track: &str,
    ) -> (
        tempfile::TempDir,
        std::sync::Arc<dyn horizon_core::provenance::Sink>,
    ) {
        game.build_registries();
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let pickaxe = serde_json::json!({"pools": [{"rolls": 1, "entries": [
            {"type": "minecraft:item", "name": "minecraft:diamond_pickaxe"}
        ]}]});
        let files = [(
            "loot_table/test:pickaxe".to_owned(),
            vec![serde_json::to_vec(&pickaxe).unwrap()],
        )];
        let loot = horizon_world::loot::LootData::load(
            &game.options.resources,
            &horizon_world::loot::PackOverlay {
                files: &files,
                ..horizon_world::loot::PackOverlay::NONE
            },
            game.res.item_defaults(),
        )
        .unwrap();
        assert!(loot.has_table("minecraft:chests/abandoned_mineshaft"));
        game.server_loot.set(Some(std::sync::Arc::new(loot)));
        let dir = tempfile::tempdir().unwrap();
        let sink = install_ledger(game, dir.path(), mode, track);
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(12, |guest| {
            guest.loaded = true;
            guest.loading = false;
            guest.load_timeout = 0;
        })
        .unwrap();
        (dir, sink)
    }

    /// Opens the ledger in `dir` and gives it to the host.
    fn install_ledger(
        game: &mut Game<'_>,
        dir: &std::path::Path,
        mode: &str,
        track: &str,
    ) -> std::sync::Arc<dyn horizon_core::provenance::Sink> {
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            &format!("[antidupe]\nenabled=true\nmode='{mode}'\ntrack='{track}'\nlog=''"),
            dir,
        ) else {
            panic!("expected a {mode} ledger")
        };
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.set_provenance(Some(sink.clone()));
        sink
    }

    fn vehicle_key(id: u32) -> (i32, i32, i32) {
        (i32::MAX - 15, crate::game::minecarts::CART_KEY_Y, id as i32)
    }

    /// Vehicles as the world leaves them: a mineshaft chest minecart with its loot not yet
    /// rolled, a chest minecart whose loot is a tracked diamond pickaxe, a hopper minecart and a
    /// chest boat. Their IDs, in that order.
    fn place_vehicles(game: &mut Game<'_>) -> [u32; 4] {
        use crate::game::{
            boats::Boat,
            minecarts::{CartKind, Minecart},
        };
        use horizon_client::save::PendingContainerLoot;
        use horizon_core::{geometry::Vec3, nbt::Tag};
        let at = Vec3::new(0.5, 64.0, 0.5);
        let stack = |item: &str, count| Some(ItemStack::new(item, count));
        let next = |game: &mut Game<'_>| {
            game.next_entity += 1;
            game.next_entity
        };
        let loot = |table: &str, seed| PendingContainerLoot {
            table: Tag::String(table.into()),
            seed: Some(Tag::Long(seed)),
        };
        let mineshaft = next(game);
        let mut cart = Minecart::new(mineshaft, CartKind::Chest, at);
        cart.loot = Some(loot("minecraft:chests/abandoned_mineshaft", 19629));
        game.carts.push(cart);
        let tracked = next(game);
        let mut cart = Minecart::new(tracked, CartKind::Chest, at);
        cart.loot = Some(loot("test:pickaxe", 1));
        game.carts.push(cart);
        let hopper = next(game);
        let mut cart = Minecart::new(hopper, CartKind::Hopper, at);
        cart.items[0] = stack("minecraft:torch", 1);
        cart.items[2] = stack("minecraft:torch", 13);
        game.carts.push(cart);
        let chest_boat = next(game);
        let mut boat = Boat::new(chest_boat, "oak".into(), at, 0.0).with_chest();
        boat.items[0] = stack("minecraft:melon_seeds", 1);
        boat.items[5] = stack("minecraft:melon_seeds", 2);
        game.boats.push(boat);
        [mineshaft, tracked, hopper, chest_boat]
    }

    /// Guest 12 uses vehicle `id`, and its turn hands the container over
    /// (`lan_open_container`): the menu's window and the first slot that holds a stack.
    fn open_vehicle(game: &mut Game<'_>, id: u32) -> (i32, i16) {
        let key = vehicle_key(id);
        let opened = game
            .as_guest(12, |g| {
                if let Some(i) = g.carts.iter().position(|c| c.id == id) {
                    g.open_cart_container(i);
                } else {
                    let i = g.boats.iter().position(|b| b.id == id).unwrap();
                    g.open_chest_boat_container(i);
                }
                g.container.take()
            })
            .unwrap();
        assert_eq!(opened, Some(key));
        assert!(
            game.lan_open_container(12, key),
            "vehicle {id} opened no menu"
        );
        let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        let window = guest.menu.as_ref().unwrap().window;
        let Some(BlockEntity::Chest(items)) = game.world.block_entities.get(&key) else {
            panic!("vehicle {id} has no open container")
        };
        let first = items
            .iter()
            .position(Option::is_some)
            .unwrap_or_else(|| panic!("vehicle {id} holds nothing"));
        (window, first as i16)
    }

    fn click_vehicle(game: &mut Game<'_>, window: i32, slot: i16, input: i32) {
        game.lan_guest_packet(
            12,
            play::Serverbound::ContainerClick(play::ContainerClick {
                container: window,
                state: 0,
                slot,
                button: 0,
                input,
                changed: vec![],
                carried: None,
            }),
        );
    }

    fn guest_carried(game: &Game<'_>) -> Option<ItemStack> {
        let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        guest.carried.clone()
    }

    /// How many of each item the open container of vehicle `id` holds.
    fn vehicle_totals(game: &Game<'_>, id: u32) -> std::collections::BTreeMap<String, u32> {
        let Some(BlockEntity::Chest(items)) = game.world.block_entities.get(&vehicle_key(id))
        else {
            panic!("vehicle {id} has no open container")
        };
        let mut totals = std::collections::BTreeMap::new();
        for stack in items.iter().flatten() {
            *totals.entry(stack.item.to_string()).or_default() += stack.count;
        }
        totals
    }

    /// Each vehicle's first stack taken, the rest of its item collected with a double click,
    /// and the menu closed. Returns how many of each item left the vehicles, and the pickaxe.
    fn empty_vehicles(game: &mut Game<'_>) -> (std::collections::BTreeMap<String, u32>, ItemStack) {
        let vehicles = place_vehicles(game);
        let mut taken = std::collections::BTreeMap::<String, u32>::new();
        let mut pickaxe = None;
        for id in vehicles {
            let (window, slot) = open_vehicle(game, id);
            let held = vehicle_totals(game, id);
            click_vehicle(game, window, slot, 0);
            let first = guest_carried(game)
                .unwrap_or_else(|| panic!("vehicle {id}: the click took nothing"));
            if id == vehicles[1] {
                assert!(first.stack_id.is_tracked(), "{first:?}");
                pickaxe = Some(first);
            }
            // The double click also collects what the guest's inventory holds of the item.
            click_vehicle(game, window, slot, 6);
            if id == vehicles[2] {
                // The hopper minecart's second torch stack leaves its slot.
                let Some(BlockEntity::Chest(items)) =
                    game.world.block_entities.get(&vehicle_key(id))
                else {
                    panic!("the hopper minecart's container closed")
                };
                assert!(items[2].is_none(), "{items:?}");
            }
            assert!(guest_carried(game).is_some());
            let left = vehicle_totals(game, id);
            for (item, count) in held {
                let gone = count - left.get(&item).copied().unwrap_or(0);
                if gone > 0 {
                    *taken.entry(item).or_default() += gone;
                }
            }
            game.guest_close_menus_and_tell(12);
        }
        (taken, pickaxe.unwrap())
    }

    fn antidupe_status(sink: &dyn horizon_core::provenance::Sink) -> Vec<String> {
        sink.query_as(0, &Query::Status, 1, Actor::Server).lines
    }

    /// A vehicle's container slots are in a click's before and after, under the UUID the entity
    /// census files them by: emptying a mineshaft chest minecart whose loot its first open rolls,
    /// a cart whose loot is a tracked stack, a hopper minecart and a chest boat moves items and
    /// raises no alert.
    #[test]
    #[ignore = "daily"]
    fn provenance_vehicle_container_clicks_gain_nothing() {
        with_guests(|game| {
            let (_dir, sink) = vehicle_game(game, "alert");
            empty_vehicles(game);
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:#?}");
            let status = antidupe_status(&*sink);
            assert!(
                status.iter().any(|l| l == "would quarantine 0"),
                "{status:?}"
            );
        });
    }

    /// The same vehicles emptied under quarantine: nothing is held or alerted, the guest keeps
    /// what it took, and the pickaxe its loot minted at the cart's block position stays in the
    /// ledger's custody under its ID, although the click sees it under the cart's UUID.
    #[test]
    #[ignore = "daily"]
    fn provenance_vehicle_container_clicks_hold_nothing_in_quarantine() {
        with_guests(|game| {
            let (_dir, sink) = vehicle_game(game, "quarantine");
            let (taken, pickaxe) = empty_vehicles(game);
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:#?}");
            let status = antidupe_status(&*sink);
            assert!(status.iter().any(|l| l == "quarantined 0"), "{status:?}");
            assert!(status[0].contains(" missing=0 "), "{status:?}");
            let hub = &game.lan.as_ref().unwrap().hub;
            assert!(!hub.provenance_host().unwrap().held_items());
            let guest = hub.guest(12).unwrap();
            assert!(guest.carried.is_none());
            let mut held = std::collections::BTreeMap::<String, u32>::new();
            for stack in guest.inventory.iter().flatten() {
                *held.entry(stack.item.to_string()).or_default() += stack.count;
            }
            assert_eq!(held, taken);
            assert!(
                guest
                    .inventory
                    .iter()
                    .flatten()
                    .any(|stack| stack.stack_id.same_id(pickaxe.stack_id)),
                "the pickaxe left with another ID: {:?}",
                guest.inventory
            );
            let trace = sink.query_as(0, &Query::Trace(pickaxe.stack_id), 1, Actor::Server);
            assert!(
                trace
                    .lines
                    .iter()
                    .any(|l| l.contains(" home=PlayerSlot(12, ")
                        && l.contains(" missing=None ")
                        && l.ends_with("mint_source=Some(LootChest)")),
                "{:#?}",
                trace.lines
            );
        });
    }

    /// A mod whose `item_stacked_on_other` copies the clicked stack onto an empty cursor and
    /// leaves the slot as it was: a click that duplicates.
    struct CopyClicked;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for CopyClicked {
        fn item_stacked_on_other(
            &self,
            _: &dyn mod_api::LoopContext,
            event: &mut mod_api::ItemStackedOnOtherEvent<'_, '_>,
        ) -> mod_api::Flow {
            if event.event.carried.get().is_some() {
                return mod_api::Flow::Continue;
            }
            let Some(stack) = event.event.clicked.item() else {
                return mod_api::Flow::Continue;
            };
            event.event.carried.set(Some(stack));
            event.event.cancellation_result = true;
            mod_api::Flow::Cancel
        }
    }

    /// With the vehicle's slots observed, a click that duplicates a stack out of a chest
    /// minecart is still seen: the cart keeps its torches, the cursor has a copy.
    #[test]
    #[ignore = "daily"]
    fn provenance_a_duplicating_vehicle_click_raises_count_inflation() {
        crate::entry::install_client_hooks();
        with_guests(|game| {
            use crate::game::minecarts::{CartKind, Minecart};
            let (_dir, sink) = vehicle_game(game, "alert");
            game.next_entity += 1;
            let id = game.next_entity;
            let mut cart = Minecart::new(
                id,
                CartKind::Chest,
                horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
            );
            cart.items[0] = Some(ItemStack::new("minecraft:torch", 5));
            game.carts.push(cart);
            let (window, slot) = open_vehicle(game, id);
            let mods = vec![mod_api::ModEntry::new(
                "copy_clicked",
                Box::new(CopyClicked),
            )];
            mod_platform::testing::with_mods(mods.into(), || {
                click_vehicle(game, window, slot, 0);
            });
            assert_eq!(guest_carried(game).map(|s| s.count), Some(5));
            let Some(BlockEntity::Chest(items)) = game.world.block_entities.get(&vehicle_key(id))
            else {
                panic!("the cart's container closed")
            };
            assert_eq!(items[0].as_ref().map(|s| s.count), Some(5));
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            let inflation: Vec<_> = alerts
                .iter()
                .filter(|a| matches!(a.kind, horizon_core::provenance::AlertKind::CountInflation))
                .map(|a| (a.item.to_string(), a.detail.clone()))
                .collect();
            let cause = format!("Click {{ menu: {window}, mode: 0 }}");
            assert!(
                matches!(
                    inflation.as_slice(),
                    [(item, detail)] if item == "minecraft:torch"
                        && detail.contains(&cause)
                        && detail.ends_with("gained 5")
                ),
                "{alerts:#?}"
            );
        });
    }

    /// A tracked stack a guest puts in a chest or hopper minecart, which a hopper under the cart
    /// takes out before an entity census sees it there, moves with the hopper's take: the hopper
    /// is its home, and a copy seen later in another chunk collides with it.
    #[test]
    #[ignore = "daily"]
    fn provenance_a_hopper_take_from_a_vehicle_moves_a_deposited_stack() {
        use crate::game::minecarts::{CartKind, Minecart};
        use horizon_client::save::PendingContainerLoot;
        use horizon_core::{
            nbt::Tag,
            provenance::{AlertKind, Pass},
        };
        for kind in [CartKind::Chest, CartKind::Hopper] {
            with_guests(|game| {
                let (_dir, sink) = vehicle_game(game, "alert");
                game.next_entity += 1;
                let id = game.next_entity;
                let mut cart =
                    Minecart::new(id, kind, horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5));
                cart.loot = Some(PendingContainerLoot {
                    table: Tag::String("test:pickaxe".into()),
                    seed: Some(Tag::Long(1)),
                });
                game.carts.push(cart);
                // The guest takes the pickaxe the cart's loot rolls and puts it in another slot.
                let (window, slot) = open_vehicle(game, id);
                click_vehicle(game, window, slot, 0);
                let pickaxe = guest_carried(game).unwrap();
                assert!(pickaxe.stack_id.is_tracked(), "{pickaxe:?}");
                click_vehicle(game, window, if slot == 0 { 1 } else { 0 }, 0);
                assert!(guest_carried(game).is_none());
                game.guest_close_menus_and_tell(12);

                let registry = game.pack.assets.registry;
                let hopper = (0, 63, 0);
                let state = registry.default_state("minecraft:hopper").unwrap();
                game.world.set(hopper.0, hopper.1, hopper.2, state).unwrap();
                (game.world.block_entities)
                    .insert(hopper, BlockEntity::for_block("minecraft:hopper").unwrap());
                game.world.game_time += 1;
                game.tick_hopper(hopper);
                let taken = game.world.block_entities[&hopper].slots()[0].clone();
                assert!(
                    taken.is_some_and(|s| s.stack_id.same_id(pickaxe.stack_id)),
                    "{kind:?}: the hopper took no pickaxe"
                );
                let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
                game.publish_provenance_census(Pass::Save, &census);
                let mut alerts = Vec::new();
                sink.alerts(&mut alerts);
                assert!(alerts.is_empty(), "{kind:?}: {alerts:#?}");

                // A copy of it in a chest in the next chunk.
                game.world.chunks.insert(
                    (1, 0),
                    std::sync::Arc::new(horizon_client::chunk::Chunk::empty(1, 0)),
                );
                let chest = (20, 64, 0);
                let state = registry.default_state("minecraft:chest").unwrap();
                game.world.set(chest.0, chest.1, chest.2, state).unwrap();
                let mut copy = BlockEntity::for_block("minecraft:chest").unwrap();
                copy.slots_mut()[0] = Some(pickaxe.clone());
                game.world.block_entities.insert(chest, copy);
                for chunk in [(1, 0), (0, 0)] {
                    let census = game.collect_chunk_provenance([chunk]).unwrap();
                    game.publish_provenance_census(Pass::Save, &census);
                }
                sink.alerts(&mut alerts);
                assert!(
                    alerts
                        .iter()
                        .any(|a| matches!(a.kind, AlertKind::LocationCollision)
                            && &*a.item == "minecraft:diamond_pickaxe"),
                    "{kind:?}: {alerts:#?}"
                );
            });
        }
    }

    /// A hopper under the vehicles, holding `items`.
    fn hopper_under(game: &mut Game<'_>, items: Vec<Option<ItemStack>>) -> (i32, i32, i32) {
        let registry = game.pack.assets.registry;
        let hopper = (0, 63, 0);
        let state = registry.default_state("minecraft:hopper").unwrap();
        game.world.set(hopper.0, hopper.1, hopper.2, state).unwrap();
        let mut entity = BlockEntity::for_block("minecraft:hopper").unwrap();
        for (slot, item) in entity.slots_mut().iter_mut().zip(items) {
            *slot = item;
        }
        game.world.block_entities.insert(hopper, entity);
        hopper
    }

    fn cart_with(game: &mut Game<'_>, items: &[(usize, ItemStack)]) -> u32 {
        use crate::game::minecarts::{CartKind, Minecart};
        game.next_entity += 1;
        let id = game.next_entity;
        let mut cart = Minecart::new(
            id,
            CartKind::Chest,
            horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
        );
        for (slot, item) in items {
            cart.items[*slot] = Some(item.clone());
        }
        game.carts.push(cart);
        id
    }

    fn trace(sink: &dyn horizon_core::provenance::Sink, id: StackId) -> Vec<String> {
        sink.query_as(0, &Query::Trace(id), 1, Actor::Server).lines
    }

    /// A hopper taking a torch out of a chest minecart leaves the cart's other stacks out of
    /// what it records: a pickaxe whose ID the ledger ended, as an rc11 ledger can hold one,
    /// raises nothing and keeps its record.
    #[test]
    #[ignore = "daily"]
    fn provenance_a_hopper_take_from_a_vehicle_records_only_the_stack_it_moves() {
        with_guests(|game| {
            use horizon_core::provenance::{Cause, Destroy, Held, Location, Origin, Transaction};
            let (_dir, sink) = vehicle_game(game, "alert");
            let mut pickaxe = ItemStack::new("minecraft:diamond_pickaxe", 1);
            pickaxe.stack_id = StackId::from_raw(sink.reserve(1).start);
            let id = cart_with(
                game,
                &[
                    (0, ItemStack::new("minecraft:torch", 2)),
                    (1, pickaxe.clone()),
                ],
            );
            let uuid = game.provenance_entity_uuid(id);
            let ended = Held {
                at: Location::Entity { uuid, slot: 1 },
                id: pickaxe.stack_id,
                item: pickaxe.item.clone(),
                count: 1,
                max: 1,
                origin: Origin::Kept,
            };
            let _ = sink.transaction(
                &Transaction::new(1, Actor::Server, Cause::Destroy(Destroy::Used))
                    .closed(true)
                    .before(std::slice::from_ref(&ended))
                    .destroyed(std::slice::from_ref(&ended)),
            );
            let before = trace(&*sink, pickaxe.stack_id);
            let hopper = hopper_under(game, Vec::new());
            game.world.game_time += 1;
            game.tick_hopper(hopper);
            let taken = game.world.block_entities[&hopper].slots()[0].clone();
            assert_eq!(
                taken.map(|s| (s.item.to_string(), s.count)),
                Some(("minecraft:torch".into(), 1))
            );
            let cart = game.carts.iter().find(|c| c.id == id).unwrap();
            assert!(
                cart.items[1]
                    .as_ref()
                    .is_some_and(|s| s.stack_id.same_id(pickaxe.stack_id))
            );
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:#?}");
            assert_eq!(trace(&*sink, pickaxe.stack_id), before);
        });
    }

    /// With every stack tracked, one diamond a hopper takes out of a chest minecart and merges
    /// into its own diamonds ends the cart stack's ID as merged: it is no longer in the cart.
    #[test]
    #[ignore = "daily"]
    fn provenance_a_hopper_merge_from_a_vehicle_ends_the_merged_id() {
        with_guests(|game| {
            use horizon_core::provenance::{Cause, Held, Location, Origin, Transaction};
            let (_dir, sink) = vehicle_game_tracking(game, "alert", "all");
            let ids = sink.reserve(2);
            let mut single = ItemStack::new("minecraft:diamond", 1);
            single.stack_id = StackId::from_raw(ids.start);
            let mut kept = ItemStack::new("minecraft:diamond", 3);
            kept.stack_id = StackId::from_raw(ids.start + 1);
            let id = cart_with(game, &[(0, single.clone())]);
            // The ledger has the single diamond in the cart's slot, as the entity census files it.
            let uuid = game.provenance_entity_uuid(id);
            let in_cart = Held {
                at: Location::Entity { uuid, slot: 0 },
                id: single.stack_id,
                item: single.item.clone(),
                count: 1,
                max: 64,
                origin: Origin::Kept,
            };
            let _ = sink.transaction(
                &Transaction::new(1, Actor::Server, Cause::Tick)
                    .after(std::slice::from_ref(&in_cart)),
            );
            assert!(
                trace(&*sink, single.stack_id)
                    .iter()
                    .any(|l| l.contains(" home=Entity("))
            );
            let hopper = hopper_under(game, vec![Some(kept.clone())]);
            // The ledger has the hopper's diamonds in their slot, from the chunk's census.
            let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
            game.publish_provenance_census(horizon_core::provenance::Pass::Load, &census);
            let dim = horizon_client::lan::provenance::dimension_id(game.dim.id());
            let in_hopper = Location::Block {
                dim,
                pos: [hopper.0, hopper.1, hopper.2],
                slot: 0,
            };
            assert!(sink.live_at(kept.stack_id, in_hopper));
            assert!(sink.live_at(single.stack_id, in_cart.at));
            game.world.game_time += 1;
            game.tick_hopper(hopper);
            let merged = game.world.block_entities[&hopper].slots()[0]
                .clone()
                .unwrap();
            assert_eq!(merged.count, 4);
            assert!(merged.stack_id.same_id(kept.stack_id));
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:#?}");
            let gone = trace(&*sink, single.stack_id);
            assert!(
                gone.iter().any(|l| l.ends_with("has no live entry.")),
                "{gone:#?}"
            );
            let into = trace(&*sink, kept.stack_id);
            assert!(into.iter().any(|l| l.contains(" count=4 ")), "{into:#?}");
            assert!(sink.live_at(kept.stack_id, in_hopper));
        });
    }

    /// An rc11 ledger after a save and a clean reopen, with a stack in a chest minecart whose ID
    /// it ended: rc11's click that put the stack in the cart left the cart's slot out of its
    /// after. A hopper's take of that stack, whole or one of it, moves it and raises nothing.
    fn a_hopper_take_of_a_stack_an_rc11_click_ended(game: &mut Game<'_>, stack: ItemStack) {
        use horizon_core::provenance::{
            Cause, Census, Flush, Held, Origin, Pass, Place, Transaction,
        };
        let (dir, sink) = vehicle_game(game, "alert");
        let mut stack = stack;
        stack.stack_id = StackId::from_raw(sink.reserve(1).start);
        let player = 12;
        let carried = Held {
            at: Location::PlayerSlot { player, slot: 0 },
            id: stack.stack_id,
            item: stack.item.clone(),
            count: stack.count,
            max: stack.max_stack_size(game.items()),
            origin: Origin::Kept,
        };
        sink.census(&Census {
            tick: 1,
            pass: Pass::Load,
            place: Place::Player(player),
            held: std::slice::from_ref(&carried),
        });
        assert!(sink.live_at(stack.stack_id, carried.at));
        // rc11's click: the stack leaves the player, and the cart's slot it went to is not in it.
        let _ = sink.transaction(
            &Transaction::new(
                2,
                Actor::Player {
                    uuid: player,
                    creative: false,
                    op: 0,
                },
                Cause::Click { menu: 1, mode: 0 },
            )
            .closed(true)
            .before(std::slice::from_ref(&carried)),
        );
        let id = cart_with(game, &[(0, stack.clone())]);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:#?}");

        // Saved and reopened clean.
        sink.flush(Flush::Shutdown);
        game.lan.as_mut().unwrap().hub.set_provenance(None);
        assert_eq!(std::sync::Arc::strong_count(&sink), 1);
        drop(sink);
        let sink = install_ledger(game, dir.path(), "alert", "valuables");
        let status = antidupe_status(&*sink);
        assert!(
            !status.iter().any(|l| l.starts_with("unconfirmed at crash")),
            "{status:#?}"
        );
        let ended = trace(&*sink, stack.stack_id);
        assert!(!ended.iter().any(|l| l.contains(" home=")), "{ended:#?}");
        let uuid = game.provenance_entity_uuid(id);
        assert!(!sink.live_at(stack.stack_id, Location::Entity { uuid, slot: 0 }));

        let hopper = hopper_under(game, Vec::new());
        game.world.game_time += 1;
        game.tick_hopper(hopper);
        let taken = game.world.block_entities[&hopper].slots()[0].clone();
        assert_eq!(
            taken.as_ref().map(|s| (s.item.to_string(), s.count)),
            Some((stack.item.to_string(), 1))
        );
        let cart = game.carts.iter().find(|c| c.id == id).unwrap();
        if stack.count == 1 {
            assert!(taken.is_some_and(|s| s.stack_id.same_id(stack.stack_id)));
            assert!(cart.items[0].is_none());
        } else {
            let left = cart.items[0].as_ref().unwrap();
            assert_eq!(left.count, stack.count - 1);
            assert!(left.stack_id.same_id(stack.stack_id));
        }
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:#?}");
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_a_hopper_take_of_a_pickaxe_an_rc11_click_ended_raises_nothing() {
        with_guests(|game| {
            a_hopper_take_of_a_stack_an_rc11_click_ended(
                game,
                ItemStack::new("minecraft:diamond_pickaxe", 1),
            )
        });
    }

    /// A pickaxe does not split: the partial take is of diamonds, a stack `valuables` tracks.
    #[test]
    #[ignore = "daily"]
    fn provenance_a_hopper_partial_take_of_diamonds_an_rc11_click_ended_raises_nothing() {
        with_guests(|game| {
            a_hopper_take_of_a_stack_an_rc11_click_ended(
                game,
                ItemStack::new("minecraft:diamond", 3),
            )
        });
    }
}

#[cfg(test)]
mod provenance_tests {
    use crate::game::native_player_death::tests::new_guest;
    use horizon_client::{
        containers::BlockEntity,
        items::ItemStack,
        lan::{
            playerdata,
            provenance::{ProvenanceHost, maybe_disk_codec},
        },
        save,
    };
    use horizon_core::provenance::{
        Actor, AlertKind, Cause, Flush, Held, Loaded, Location, Pass, Place, Sink, Transaction,
    };
    use std::{path::Path, sync::Arc};

    const PLAYER: u128 = 123;
    const CHUNK: Place = Place::Chunk {
        dim: 0,
        cx: 0,
        cz: 0,
    };
    const PLAYER_FILE: Place = Place::Player(PLAYER);
    const CHEST: Location = Location::Block {
        dim: 0,
        pos: [0, 64, 0],
        slot: 0,
    };
    const PLAYER_SLOT: Location = Location::PlayerSlot {
        player: PLAYER,
        slot: 0,
    };
    const ACTOR: Actor = Actor::Player {
        uuid: PLAYER,
        creative: false,
        op: 0,
    };

    fn ledger(root: &Path) -> (Arc<dyn Sink>, ProvenanceHost) {
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled = true\ntrack = 'all'\nlog = ''",
            root,
        ) else {
            panic!("ledger failed to open")
        };
        (sink.clone(), ProvenanceHost::new(sink))
    }

    fn maximum(stack: &ItemStack) -> u32 {
        match stack.item.as_ref() {
            "minecraft:diamond" => 64,
            _ => 1,
        }
    }

    fn held(host: &mut ProvenanceHost, at: Location, stack: &mut ItemStack) -> Vec<Held> {
        let mut view = host.hygiene_and_collect(&maximum);
        view.stack(at, stack);
        view.finish()
    }

    fn move_item(host: &ProvenanceHost, before: &[Held], after: &[Held]) {
        host.transaction(
            &Transaction::new(2, ACTOR, Cause::Click { menu: 1, mode: 1 })
                .closed(true)
                .before(before)
                .after(after),
        );
    }

    #[test]
    fn provenance_a_stale_player_file_conflicts_with_the_saved_destination() {
        let dir = tempfile::tempdir().unwrap();
        let (sink, mut host) = ledger(dir.path());
        let mut guest = new_guest(1, PLAYER);
        let mut sword = ItemStack::new("minecraft:netherite_sword", 1);
        let before = held(&mut host, PLAYER_SLOT, &mut sword);
        host.census(1, Pass::Load, PLAYER_FILE, &before);
        guest.inventory[0] = Some(sword.clone());
        assert!(playerdata::save_disk(&guest, dir.path(), true));
        let file = playerdata::path(dir.path(), PLAYER);
        let stale = std::fs::read(&file).unwrap();
        let after = held(&mut host, CHEST, &mut sword);
        move_item(&host, &before, &after);
        host.census(3, Pass::Save, CHUNK, &after);
        guest.inventory[0] = None;
        assert!(playerdata::save_disk(&guest, dir.path(), true));
        host.census(3, Pass::Save, PLAYER_FILE, &[]);
        host.census(3, Pass::Unload, PLAYER_FILE, &[]);
        sink.flush(Flush::Save);

        std::fs::write(file, stale).unwrap();
        assert!(playerdata::load_disk(
            &mut guest,
            dir.path(),
            &Default::default(),
            true
        ));
        let restored = guest.inventory[0].as_mut().unwrap();
        assert!(restored.stack_id.same_id(sword.stack_id));
        let stale = held(&mut host, PLAYER_SLOT, restored);
        host.census(4, Pass::Load, PLAYER_FILE, &stale);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(
            alerts
                .iter()
                .any(|alert| matches!(alert.kind, AlertKind::Resurrection)),
            "{alerts:?}"
        );
    }

    fn write_chest_region(path: &Path, chests: &[(i32, ItemStack)]) {
        use horizon_core::{
            nbt::{Limits, NamedTag, Tag},
            position::ChunkPos,
        };
        use horizon_world::{
            compression::Compression,
            region::{ChunkRecord, RegionFile},
        };
        let chests = maybe_disk_codec(true, || {
            chests
                .iter()
                .map(|(x, stack)| {
                    save::block_entity_encode::encode(
                        (*x, 64, 0),
                        &BlockEntity::Chest(vec![Some(stack.clone())]),
                        "minecraft:chest",
                    )
                })
                .collect()
        });
        let record = ChunkRecord::from_nbt(
            &NamedTag {
                name: "".into(),
                tag: Tag::compound([("block_entities", Tag::List(chests))]),
            },
            Compression::Zlib,
            0,
            Limits::saved(),
        )
        .unwrap();
        let mut region = RegionFile::open_writable(path, true).unwrap();
        region.write(ChunkPos::new(0, 0), &record).unwrap();
        region.sync().unwrap();
    }

    fn read_chest_region(host: &mut ProvenanceHost, path: &Path) -> Vec<Held> {
        use horizon_core::{nbt::Limits, position::ChunkPos};
        let mut region = horizon_world::region::RegionFile::open(path).unwrap();
        let root = region
            .read(ChunkPos::new(0, 0))
            .unwrap()
            .unwrap()
            .nbt(Limits::saved())
            .unwrap();
        let mut view = host.census_view(&maximum);
        let Some(horizon_core::nbt::Tag::List(chests)) = root.tag.get("block_entities") else {
            panic!("region fixture is missing its block entities");
        };
        for tag in chests {
            let ((x, y, z), mut chest) =
                maybe_disk_codec(true, || save::decode_block_entity(tag)).unwrap();
            view.slot(
                Location::Block {
                    dim: 0,
                    slot: 0,
                    pos: [x, y, z],
                },
                &mut chest.slots_mut()[0],
            );
        }
        view.finish()
    }

    #[test]
    fn provenance_two_persisted_chests_with_one_id_confirm_a_collision() {
        let dir = tempfile::tempdir().unwrap();
        let (sink, mut host) = ledger(dir.path());
        let mut sword = ItemStack::new("minecraft:netherite_sword", 1);
        let before = held(&mut host, CHEST, &mut sword);
        host.census(1, Pass::Save, CHUNK, &before);
        sink.flush(Flush::Shutdown);
        drop(host);
        drop(sink);

        let path = dir.path().join("r.0.0.mca");
        write_chest_region(&path, &[(0, sword.clone()), (1, sword.clone())]);
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
            dir.path(),
        ) else {
            panic!("expected quarantine ledger")
        };
        let mut host = ProvenanceHost::new(sink.clone());
        let both = read_chest_region(&mut host, &path);
        host.census(2, Pass::Load, CHUNK, &both);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(
            alerts
                .iter()
                .any(|alert| matches!(alert.kind, AlertKind::LocationCollision)
                    && alert.id.same_id(sword.stack_id)
                    && !alert.post_crash),
            "{alerts:?}"
        );
        let mut standing = Vec::new();
        sink.standing(&mut standing);
        assert_eq!(standing.len(), 1);
        assert!(standing[0].0.same_id(sword.stack_id) && standing[0].1);
    }

    #[test]
    fn provenance_a_stale_chunk_item_resurrects_after_a_durable_save_without_it() {
        let dir = tempfile::tempdir().unwrap();
        let (sink, mut host) = ledger(dir.path());
        let mut sword = ItemStack::new("minecraft:netherite_sword", 1);
        let before = held(&mut host, CHEST, &mut sword);
        host.census(1, Pass::Load, CHUNK, &before);
        let path = dir.path().join("r.0.0.mca");
        write_chest_region(&path, &[(0, sword.clone())]);
        let old_region = std::fs::read(&path).unwrap();
        let after = held(&mut host, PLAYER_SLOT, &mut sword);
        move_item(&host, &before, &after);
        host.census(3, Pass::Save, CHUNK, &[]);
        host.census(3, Pass::Unload, CHUNK, &[]);
        sink.flush(Flush::Save);

        write_chest_region(&path, &[]);
        std::fs::write(&path, old_region).unwrap();
        let stale = read_chest_region(&mut host, &path);
        host.census(4, Pass::Load, CHUNK, &stale);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(
            alerts
                .iter()
                .any(|alert| matches!(alert.kind, AlertKind::Resurrection)),
            "{alerts:?}"
        );
    }

    #[test]
    fn provenance_count_checks_cover_caps_and_closed_survival_totals() {
        let dir = tempfile::tempdir().unwrap();
        let (sink, mut host) = ledger(dir.path());
        let inflated = held(
            &mut host,
            CHEST,
            &mut ItemStack::new("minecraft:totem_of_undying", 2),
        );
        host.census(1, Pass::Load, CHUNK, &inflated);
        let mut diamonds = ItemStack::new("minecraft:diamond", 10);
        let before = held(&mut host, PLAYER_SLOT, &mut diamonds);
        host.census(1, Pass::Load, PLAYER_FILE, &before);
        diamonds.count = 12;
        let after = held(&mut host, PLAYER_SLOT, &mut diamonds);
        move_item(&host, &before, &after);

        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        let items: Vec<_> = alerts
            .iter()
            .filter_map(|a| matches!(a.kind, AlertKind::CountInflation).then_some(a.item.as_ref()))
            .collect();
        assert_eq!(items, ["minecraft:totem_of_undying", "minecraft:diamond"]);
    }

    #[test]
    fn provenance_adopts_legacy_slots_idempotently_in_a_previously_saved_holder() {
        let dir = tempfile::tempdir().unwrap();
        let (sink, mut host) = ledger(dir.path());
        host.census(1, Pass::Save, CHUNK, &[]);
        let mut item = ItemStack::new("minecraft:netherite_sword", 1);
        let adopted = held(&mut host, CHEST, &mut item);
        host.census(2, Pass::Load, CHUNK, &adopted);
        assert!(item.stack_id.is_tracked());
        let stable = held(&mut host, CHEST, &mut item);
        host.census(3, Pass::Load, CHUNK, &stable);
        host.census(4, Pass::Save, CHUNK, &stable);
        host.census(5, Pass::Save, CHUNK, &stable);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");
    }
    fn held_for_chunk(host: &mut ProvenanceHost) -> Vec<Held> {
        held(
            host,
            Location::Entity { uuid: 45, slot: 0 },
            &mut ItemStack::new("minecraft:diamond_sword", 1),
        )
    }

    #[test]
    fn provenance_logout_vehicle_cargo_round_trips_in_the_player_census() {
        use horizon_core::{geometry::Vec3, nbt::Tag, provenance::StackId};
        let dir = tempfile::tempdir().unwrap();
        let (sink, mut host) = ledger(dir.path());
        let mut guest = new_guest(1, PLAYER);
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        sword.stack_id = StackId::from_raw(sink.reserve(1).start);
        let boat_uuid = [1, 2, 3, 4];
        let boat = maybe_disk_codec(true, || {
            horizon_client::entity_nbt::boat_to_nbt(
                "minecraft:oak_chest_boat",
                Vec3::new(0.5, 64.0, 0.5),
                Vec3::default(),
                [0.0; 2],
                (false, 0.0),
                boat_uuid,
                None,
                Some(&[Some(sword.clone())]),
            )
        });
        guest.saved = Some(Tag::compound([(
            "RootVehicle",
            Tag::compound([
                ("Attach", Tag::IntArray(boat_uuid.to_vec())),
                ("Entity", boat),
            ]),
        )]));
        let mut view = host.census_view(&maximum);
        view.player(&mut guest, true, false);
        view.saved_vehicle(&mut guest);
        let held = view.finish();
        assert_eq!(held.len(), 1);
        assert!(held[0].id.same_id(sword.stack_id));
        assert!(playerdata::save_disk(&guest, dir.path(), true));
        host.census(1, Pass::Save, PLAYER_FILE, &held);
        host.census(1, Pass::Unload, PLAYER_FILE, &held);
        assert!(!format!("{:?}", playerdata::player_tag(&guest)).contains("horizon:stack_id"));

        let mut restored = new_guest(1, PLAYER);
        assert!(playerdata::load_disk(
            &mut restored,
            dir.path(),
            &Default::default(),
            true
        ));
        let mut view = host.census_view(&maximum);
        view.saved_vehicle(&mut restored);
        let cargo = view.finish();
        assert!(cargo[0].id.same_id(sword.stack_id));
        host.census(2, Pass::Load, PLAYER_FILE, &cargo);
        // The vehicle is now reconstructed under the entity chunk, whose
        // last snapshot predates the player's login.
        let chunk = Place::EntityChunk {
            dim: 0,
            cx: 0,
            cz: 0,
        };
        let unrelated = held_for_chunk(&mut host);
        host.census(1, Pass::Save, chunk, &unrelated);
        let mut group = unrelated;
        group.extend(cargo);
        host.census(3, Pass::Load, chunk, &group);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");
    }
}
