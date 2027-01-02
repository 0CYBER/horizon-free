//! Bundle selection, clicks and closing a container.
use super::*;

impl Game<'_> {
    pub(super) fn handle_guest_bundle_selection(
        &mut self,
        conn: u32,
        gi: usize,
        p: play::SelectBundleItem,
        spectator: bool,
    ) {
        // ServerGamePacketListenerImpl.handleBundleItemSelectedPacket: the slot
        // is the open menu's (arismoko/horizon#4436).
        let own = self
            .lan_crafting_table_own_slots(conn)
            .or_else(|| self.lan_station_own_slots(conn));
        let slot = usize::try_from(p.slot)
            .ok()
            .and_then(|slot| bundle_inventory_slot(slot, own));
        if !spectator && let Some(slot) = slot {
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            host.hub
                .select_bundle_item(conn, slot, p.index, &mut self.world);
            if mod_api::__private::listened(mod_api::HookId::PlayerBundleItemSelect) {
                let Some(host) = self.lan.as_ref() else {
                    return;
                };
                let guest = &host.hub.guests[gi];
                let (uuid, name) = (guest.uuid, guest.name.clone());
                self.native_player_bundle_item_select(uuid, &name, p.slot, p.index);
            }
        }
    }

    pub(super) fn handle_guest_container_click(
        &mut self,
        conn: u32,
        gi: usize,
        p: &play::ContainerClick,
    ) {
        // The mods' veto precedes every implementation of the click.
        if self.lan_container_click_vetoed(conn, p) {
            return;
        }
        if self.quarantine_click(conn, gi, p) {
            return;
        }
        if let Some(host) = self.lan.as_mut() {
            let ac_events = host.hub.anticheat_container_click(conn, p);
            for ev in ac_events {
                self.lan_log_event(ev);
            }
        }
        if self.lan_mod_quick_move(conn, p)
            || self.lan_merchant_click(conn, p)
            || self.lan_inventory_click(conn, p)
            || self.lan_crafting_click(conn, p)
            || self.lan_machine_click(conn, p)
            || self.lan_station_click(conn, p)
            || self.lan_lectern_click(conn, p)
            || self.lan_mount_click(conn, p)
        {
            if let Some(host) = self.lan.as_mut() {
                host.hub.record_guest_equip(
                    conn,
                    horizon_client::lan::prediction::window::EquipSwapCause::ContainerClick,
                );
            }
            return;
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let slots = host.hub.guests[gi]
            .menu
            .as_ref()
            .filter(|m| m.window == p.container)
            .map(|m| m.slots);
        let before = slots.and_then(|s| s.read(&self.world, &host.hub.guests[gi]));
        let (drops, observed) = self.lan_hub_click(conn, p);
        // A click that changed the container's slots: BlockEntity.setChanged,
        // so comparators read it again (a double chest's other half follows).
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        if let Some(Slots::Block(key) | Slots::Double(key, _)) = slots
            && slots.and_then(|s| s.read(&self.world, &host.hub.guests[gi])) != before
        {
            self.container_changed(key);
        }
        // A vehicle's menu edits the vehicle's own items.
        if let Some(Slots::Block(key)) = slots {
            self.store_cart_items(key);
        }
        if let Some(observed) = observed {
            let mut spawned = Vec::with_capacity(drops.len());
            self.drop_guest_items_reporting(gi, drops, true, |game, id| {
                spawned.push(id.map(|id| game.provenance_entity_uuid(id)));
            });
            if let Some(host) = self.lan.as_mut() {
                observed.record(&mut host.hub, p, &spawned);
            }
        } else {
            self.drop_guest_items_reporting(gi, drops, true, |_, _| {});
        }
        if let Some(host) = self.lan.as_mut() {
            host.hub.record_guest_equip(
                conn,
                horizon_client::lan::prediction::window::EquipSwapCause::ContainerClick,
            );
        }
    }

    pub(super) fn handle_guest_container_close(
        &mut self,
        conn: u32,
        mut gi: usize,
        container: i32,
    ) {
        // `handleContainerClick` answers a click before the next packet: the mods hear the clicks
        // that came in this tick while their menu is still open.
        if let Some(host) = self.lan.as_ref()
            && !host.hub.native_menu_events.is_empty()
        {
            self.run_native_menu_events();
            let Some(still) = self.guest_index(conn) else {
                return;
            };
            gi = still;
        }
        // Another menu took this one's place, and its cursor with it: the cursor is the new one's.
        if self.guest_window_open(conn) && !self.guest_window_is_current(conn, container) {
            return;
        }
        if self.lan_merchant_closed(conn, Some(container))
            || self.lan_crafting_closed(conn, Some(container))
            || self.lan_station_closed(conn, Some(container))
            || self.lan_mount_closed(conn, Some(container))
        {
            self.guest_carried_back(gi);
            return;
        }
        // A vehicle's menu closed: its slots go back to the vehicle
        // (`ContainerEntity`), and a chest boat's `stopOpen` fires
        // CONTAINER_CLOSE with the player as the source.
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let vehicle = host.hub.guests[gi]
            .menu
            .as_ref()
            .filter(|m| m.window == container)
            .and_then(|m| match m.slots {
                Slots::Block(key) if key.1 == crate::game::minecarts::CART_KEY_Y => Some(key),
                _ => None,
            });
        let closing = host.hub.guests[gi]
            .menu
            .as_ref()
            .is_some_and(|m| m.window == container);
        if closing {
            self.guest_container_closed(conn);
        }
        if let Some(key) = vehicle {
            self.close_guest_vehicle_menu(conn, key);
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub.container_closed(conn, container);
        self.guest_carried_back(gi);
        if closing {
            self.player_menu_closing(conn);
        }
    }
}
