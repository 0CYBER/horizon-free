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
            let maps = game.level_maps();
            let crafted = std::cell::Cell::new(0);
            let rules = ItemRules(
                world_items!(game),
                &world_stations!(game).enchantments,
                Some(&*game),
                &maps,
                &crafted,
            );
            let Some(mut prepared) = host.hub.prepare_click(conn, p, &game.world) else {
                return (Vec::new(), None, None, 0);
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
            let made = maps.finish();
            let thrown = host.hub.finish_click(prepared, p, &mut game.world, outcome);
            if let Some(observed) = &observed {
                observed.mark_reidentified_chunks(&mut game.world);
            }
            game.register_made_maps(made);
            (
                thrown,
                heard.map(|heard| (heard, takes)),
                observed,
                crafted.get(),
            )
        })
        .map(|(thrown, heard, observed, crafted)| {
            if crafted > 0 {
                self.as_guest(conn, |g| {
                    g.award_stat("crafted", "minecraft:filled_map", crafted as i32)
                });
            }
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
#[path = "hub_click/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "hub_click/quarantine_tests.rs"]
mod quarantine_tests;

#[cfg(test)]
#[path = "hub_click/provenance_tests.rs"]
mod provenance_tests;
