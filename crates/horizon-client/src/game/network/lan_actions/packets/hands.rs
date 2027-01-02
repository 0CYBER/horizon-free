//! Held and creative stacks, arm swings and item use.
use super::*;
use horizon_core::provenance::Cause;

impl Game<'_> {
    pub(super) fn handle_guest_carried_item(
        &mut self,
        conn: u32,
        gi: usize,
        p: play::SetCarriedItem,
    ) {
        if !(0..9).contains(&p.slot) {
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            eprintln!(
                "{} tried to set an invalid carried item",
                host.hub.guests[gi].name
            );
            return;
        }
        let (uuid, entity_id, old_slot) = {
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let g = &host.hub.guests[gi];
            (g.uuid, g.entity_id, g.selected)
        };
        let changed = old_slot != p.slot as usize;
        if changed {
            let mut cancel = false;
            self.native_player_switch_hotbar_slot_pre(
                uuid,
                entity_id,
                old_slot as i32,
                i32::from(p.slot),
                &mut cancel,
            );
            if cancel {
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.hub.send_to(
                    conn,
                    &C::SetHeldSlot(play::SetHeldSlot {
                        slot: old_slot as i32,
                    }),
                );
                return;
            }
        }
        // handleSetCarriedItem only stops a main-hand use when the slot changes: a switch with no use to
        // stop enters no guest turn (the use is in the guest's play record while it is swapped out).
        // Entering one anyway let the turn's start put on gear changed since the last tick
        // (`enter_guest_at`'s equipment refresh, the hand still being the one its tick saw), which
        // vanilla's `detectEquipmentUpdates` does only in the player's own tick.
        let stops_use = changed
            && self.lan.as_ref().is_some_and(|host| {
                host.play.get(&conn).is_some_and(|play| {
                    play.using
                        .is_some_and(|(slot, _)| slot != crate::game::shield::OFFHAND_SLOT)
                })
            });
        if stops_use {
            self.as_guest(conn, |g| {
                if g.using
                    .is_some_and(|(slot, _)| slot != crate::game::shield::OFFHAND_SLOT)
                {
                    g.stop_active_item_use();
                }
            });
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        {
            let value = p.slot as usize;
            host.hub.guests.update(gi, |guest| {
                guest.selected = value;
                // A Riptide charge in the main hand goes on only with a trident in the
                // slot now held.
                if guest
                    .riptide_charge
                    .is_some_and(|c| Self::charged_trident(guest, &c).is_none())
                {
                    guest.riptide_charge = None;
                }
            });
        }
        if changed {
            self.native_player_switch_hotbar_slot_post(
                uuid,
                entity_id,
                old_slot as i32,
                i32::from(p.slot),
            );
        }
    }

    // ServerGamePacketListenerImpl.handlePunch: the main hand swings
    // with the held item's attack animation (mining, attacking, a
    // click on nothing), seen by the players around, and the attack
    // strength starts again.
    pub(super) fn handle_guest_punch(&mut self, conn: u32, gi: usize) {
        let (player, name) = {
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let g = &host.hub.guests[gi];
            (g.uuid, g.name.clone())
        };
        self.as_guest(conn, |g| {
            g.swing_hand(Hand::Main, g.attack_animation());
            g.reset_attack_strength();
        });
        self.native_player_attack_cooldown_reset(player, &name);
        self.native_player_arm_swing(player, &name, "mainhand");
    }

    pub(super) fn handle_guest_use_item_on(&mut self, conn: u32, gi: usize, p: &play::UseItemOn) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub.ack(conn, p.sequence);
        // Judged by the teleport state when the packet was read, not after the acceptance behind it.
        host.hub
            .guests
            .update(gi, |g| g.use_on_waiting = g.use_on_waits.pop_front());
        let hit = Hit::from_use_item_on(p);
        let hand = if p.hand == 1 { Hand::Off } else { Hand::Main };
        // The main hand comes first: its packet is a click of its own.
        if hand == Hand::Off && self.click_taken(gi) {
            if let Some(host) = self.lan.as_mut() {
                // As `guest_use_item_on`: no blocks out of the player's reach are told.
                let context = &host.hub.loop_context;
                let reaches = host
                    .hub
                    .guests
                    .update(gi, |g| g.may_reach_block(context, hit.pos));
                if reaches {
                    for pos in [hit.pos, hit.beside()] {
                        host.hub.send_block_correction(conn, &self.world, pos);
                    }
                }
                host.hub.send_inventory(gi);
            }
            return;
        }
        // An item put in a decorated pot: the ledger sees the hand and the pot.
        let observation = self.provenance_pot_before(conn, hit.pos);
        let using = self.guest_using(conn);
        self.part_took_click = false;
        let _ = self.guest_use_item_on(conn, gi, hit, hand);
        let taken = self.part_took_click.then_some(self.ticks);
        // A use this packet started (food that plants, a brush), for the prediction.
        self.guest_block_use_judged(conn, p.sequence, hand, using);
        if let Some(host) = self.lan.as_mut() {
            host.hub.guests.update(gi, |g| {
                g.use_on_waiting = None;
                g.click_taken = taken;
            });
        }
        if let Some(observation) = observation {
            self.provenance_player_after(observation, Cause::Place, None);
        }
    }

    /// Whether the click the guest at `gi` sends more of is over: a mod's block took it
    /// (`InteractionResult.consumesAction`), which vanilla's client hears from its own run of the
    /// block. Horizon's client and a vanilla one can't run a `BlockPart`'s `use_item_on` and
    /// `use_without_item`, so they go on to the held item and the off hand.
    fn click_taken(&self, gi: usize) -> bool {
        // A client without `ClientTickEnd` (before 1.21.2) sends a click within two server ticks.
        let host = self.lan.as_ref();
        let taken = host.and_then(|host| host.hub.guests[gi].click_taken);
        taken.is_some_and(|tick| self.ticks.saturating_sub(tick) <= 1)
    }

    pub(super) fn handle_guest_use_item(&mut self, conn: u32, gi: usize, p: play::UseItem) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub.ack(conn, p.sequence);
        let hand = if p.hand == 1 { Hand::Off } else { Hand::Main };
        if self.click_taken(gi) {
            if let Some(host) = self.lan.as_mut() {
                host.hub.send_inventory(gi);
                // The client may have raised a shield or begun to eat: it is told what it uses.
                host.hub.guests.update(gi, |g| g.sent_living = None);
            }
            self.guest_use_judged(conn, p.sequence, hand);
            return;
        }
        // A `UseItem` notice: the held item's id (minecraft:air only if a client sent
        // `UseItem` holding nothing; vanilla clients send none with an empty hand).
        let (player, name, item) = {
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let g = &host.hub.guests[gi];
            let held = if hand == Hand::Off {
                g.offhand.as_ref()
            } else {
                g.inventory.get(g.selected).and_then(Option::as_ref)
            };
            let item = held.map_or_else(|| "minecraft:air".to_owned(), |s| s.item.to_string());
            (g.uuid, g.name.clone(), item)
        };
        let hand_name = if hand == Hand::Off {
            "offhand"
        } else {
            "mainhand"
        };
        // Inside the guest's turn, so a listener's `acting_player()` is the guest.
        let _ = self.as_guest_at(gi, conn, |game| {
            game.native_player_air_right_click(mod_api::__private::PlayerAirRightClickCall {
                player,
                name: &name,
                hand: hand_name,
                item: &item,
            });
        });
        let _ = self.guest_use_item(conn, gi, hand, Some((p.yaw, p.pitch)));
        // What the use slows, for the prediction's replay of the tick it came in.
        self.guest_use_judged(conn, p.sequence, hand);
    }

    // handleSetCreativeModeSlot's drop: a slot below 0 is a stack thrown out of the
    // creative screen (`handleCreativeModeItemDrop`), dropped from the player's hand.

    pub(super) fn handle_guest_creative_drop(
        &mut self,
        conn: u32,
        gi: usize,
        p: &play::SetCreativeModeSlot,
    ) {
        // The codec's count range is read before the handler's own checks, so the stack is
        // validated before the creative and slot filters below.
        let Ok(Some(stack)) = self.item_from_network(gi, &p.item) else {
            return;
        };
        if !self.creative_stack_valid(gi, &stack) {
            return;
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        if !host.hub.guests[gi].creative() {
            return;
        }
        if !self.guest_may_set_creative_slot(conn, i32::from(p.slot), Some(&stack)) {
            return;
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let play = host.play.entry(conn).or_default();
        if play.creative_drops >= 1480 {
            eprintln!(
                "Player {} was dropping items too fast in creative mode, ignoring.",
                host.hub.guests[gi].name
            );
            return;
        }
        play.creative_drops += 20;
        self.provenance_player_action(conn, Cause::CreativeSlot, |game| {
            game.as_guest(conn, |g| g.player_drop(stack));
        });
    }

    pub(super) fn handle_guest_creative_slot(
        &mut self,
        conn: u32,
        gi: usize,
        p: &play::SetCreativeModeSlot,
    ) {
        // Slot 0 is the crafting result: not a slot to set.
        let Ok(item) = self.item_from_network(gi, &p.item) else {
            return;
        };
        // As above: the codec's count range comes before the creative and slot filters.
        if item
            .as_ref()
            .is_some_and(|s| !self.creative_stack_valid(gi, s))
        {
            return;
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let g = &host.hub.guests[gi];
        if !g.creative() || !(1..46).contains(&p.slot) {
            return;
        }
        if !self.guest_may_set_creative_slot(conn, i32::from(p.slot), item.as_ref()) {
            // The creative client already holds the stack it sent: treat that as
            // what it was told, so the next broadcast sends the real slot back.
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            host.hub
                .guests
                .update(gi, |g| g.menu_sent[p.slot as usize] = item);
            return;
        }
        let observation = self.provenance_player_before(conn, None);
        let slot = p.slot as usize;
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let old = host.hub.guests.update(gi, |g| {
            let old = g.menu_slot(slot);
            g.set_menu_slot(slot, item.clone());
            // InventoryMenu.setRemoteSlot: the client already has it, so broadcastChanges
            // sends nothing back that could undo a click made since.
            g.menu_sent[slot] = item.clone();
            old
        });
        // InventoryMenu's ArmorSlot and off-hand slot: setByPlayer.
        let equipment = match slot {
            5..=8 => Some(["head", "chest", "legs", "feet"][slot - 5]),
            45 => Some("offhand"),
            _ => None,
        };
        if let Some(equipment) = equipment {
            if let Some(host) = self.lan.as_mut() {
                host.hub.record_guest_equip(
                    conn,
                    horizon_client::lan::prediction::window::EquipSwapCause::CreativeSlot,
                );
            }
            self.as_guest(conn, |g| {
                g.player_on_equip(equipment, old.as_ref(), item.as_ref());
            });
        }
        if let Some(observation) = observation {
            self.provenance_player_after(observation, Cause::CreativeSlot, None);
        }
    }
}
