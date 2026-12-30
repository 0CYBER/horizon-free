//! Player actions, including digging, dropping and swapping hands.
use super::*;
use horizon_core::provenance::Cause;

impl Game<'_> {
    pub(super) fn handle_guest_player_action(
        &mut self,
        conn: u32,
        gi: usize,
        a: &play::PlayerAction,
        spectator: bool,
    ) {
        match a.action {
            0 => self.handle_guest_dig_start(conn, gi, a, spectator),
            1 => self.handle_guest_dig_direction(conn, gi, a),
            2 | 3 => self.handle_guest_dig_end(conn, gi, a),
            4 | 5 => self.handle_guest_drop(conn, gi, a.action, spectator),
            // RELEASE_USE_ITEM: ServerPlayer.releaseUsingItem.
            6 => {
                // What the anticheat makes of a Riptide trident let go, before the server's
                // copy decides for itself.
                self.guest_riptide_released(conn);
                self.as_guest(conn, |g| {
                    g.release_using_item();
                });
            }
            // CANCEL_USE_ITEM: ServerPlayer.cancelUsingItem, which is
            // stopUsingItem alone (no releaseUsing, no spectator gate).
            // A riptide charge raised for the use ends with it, unlaunched.
            7 => self.handle_guest_use_cancel(conn, gi),
            // SWAP_ITEM_WITH_OFFHAND: the hands swap and the item in use stops
            // (ServerGamePacketListenerImpl.handlePlayerAction), not for spectators.
            8 if !spectator => self.handle_guest_hand_swap(conn, gi),
            // STAB: `PiercingWeapon.attack` of a left click with a spear.
            9 if !spectator => self.guest_jab(conn),
            _ => {}
        }
    }

    // START and CHANGE_DESTROY_DIRECTION acknowledge even an unreachable target.
    fn guest_dig_target_allowed(&mut self, conn: u32, gi: usize, a: &play::PlayerAction) -> bool {
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        host.hub.ack(conn, a.sequence);
        let context = &host.hub.loop_context;
        if !host
            .hub
            .guests
            .update(gi, |g| g.may_reach_block(context, a.pos))
        {
            return false;
        }
        // Past the reach check, above the build limit
        // `handleBlockBreakAction` fails, sending the block back:
        // no dig starts (before the spectator and restricted
        // returns below).
        if a.pos[1] > self.world.shape.max_y() - 1 {
            host.hub.send_block_correction(conn, &self.world, a.pos);
            return false;
        }
        true
    }

    fn handle_guest_dig_start(
        &mut self,
        conn: u32,
        gi: usize,
        a: &play::PlayerAction,
        spectator: bool,
    ) {
        if !self.guest_dig_target_allowed(conn, gi, a) || spectator {
            return;
        }
        // ServerPlayerGameMode.handleBlockBreakAction: no dig starts
        // under spawn protection (the ack puts the block back).
        if self.under_spawn_protection(gi, a.pos) {
            self.spawn_protection_message(conn, a.pos);
            return;
        }
        // mayInteract: a block outside the world border can't be
        // dug (the ack puts it back on the client).
        if !self
            .border
            .contains(f64::from(a.pos[0]), f64::from(a.pos[2]))
        {
            return;
        }
        let face = crate::game::hit::direction(i32::from(a.direction));
        // Native mods, once the dig may start: a canceled click
        // attacks, digs and breaks nothing (the ack puts the
        // block back on the client).
        let canceled = self.as_guest(conn, |g| {
            let state = g.world.block(a.pos[0], a.pos[1], a.pos[2]);
            let mut canceled = false;
            g.native_left_click_block(a.pos, face, state, &mut canceled);
            canceled
        });
        if canceled == Some(true) {
            if let Some(host) = self.lan.as_mut() {
                host.hub.send_block_correction(conn, &self.world, a.pos);
            }
            return;
        }
        // ServerPlayerGameMode.handleBlockBreakAction: a creative START
        // destroys the block at once (destroyAndAck "creative destroy"),
        // so a UseItemOn sent behind it in the same tick (both buttons
        // at once, arismoko/horizon#3006) replaces the air it left. A survival START
        // attacks the block at once, so a tap released in the same tick
        // still plays a note. The dig is marked begun for tick_mining.
        let pos = a.pos;
        enum StartDig {
            Creative,
            Restricted,
            Air,
            Accepted,
        }
        let start = self.as_guest(conn, |g| {
            if g.creative {
                let _ = g.break_block(pos);
                return StartDig::Creative;
            }
            if g.block_action_restricted(pos) {
                return StartDig::Restricted;
            }
            if g.res.facts().is_air(g.world.block(pos[0], pos[1], pos[2])) {
                g.mining = Some(Mining {
                    pos,
                    progress: 0.0,
                    per_tick: 0.0,
                    ticks: 0,
                });
                return StartDig::Air;
            }
            let _ = g.attack_block(pos);
            g.mining = Some(Mining {
                pos,
                progress: 0.0,
                per_tick: 0.0,
                ticks: 0,
            });
            StartDig::Accepted
        });
        if matches!(start, Some(StartDig::Creative))
            && let Some(host) = self.lan.as_mut()
        {
            host.hub.anticheat_dig_broke_at_once(conn, pos);
        }
        if matches!(start, Some(StartDig::Accepted | StartDig::Air)) {
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            let play = host.play.entry(conn).or_default();
            play.digging = Some((pos, face));
            play.dig_start = play.game_ticks;
            play.last_progress = -1;
            // The pause between blocks is the client's destroyDelay.
            play.destroy_delay = 0;
            if matches!(start, Some(StartDig::Air)) {
                play.destroy_pos = Some(pos);
            }
        }
        // ServerPlayerGameMode.handleBlockBreakAction writes `destroyPos`
        // only for a dig that takes more than one hit: a creative START
        // and an instant one leave no block behind for a later STOP.
        if matches!(start, Some(StartDig::Accepted)) {
            if let Some(host) = self.lan.as_mut() {
                host.hub.anticheat_dig_start(conn, pos);
            }
            let one_hit = self
                .as_guest(conn, |g| {
                    let per_tick = g.destroy_progress(pos);
                    if let Some(mining) = g.mining.as_mut() {
                        mining.per_tick = per_tick;
                    }
                    per_tick >= 1.0
                })
                .unwrap_or(false);
            if !one_hit
                && let Some(host) = self.lan.as_mut()
                && let Some(play) = host.play.get_mut(&conn)
            {
                play.destroy_pos = Some(pos);
            }
            if !one_hit {
                self.guest_dig_feedback(conn);
            } else if let Some(host) = self.lan.as_mut() {
                host.hub.anticheat_dig_broke_at_once(conn, pos);
            }
        }
    }

    // ServerPlayerGameMode.handleBlockBreakAction CHANGE_DESTROY_DIRECTION:
    // past the reach check, the dig's face becomes the one the client is
    // hitting now, so tick's 2019/2020 events crack off that face.
    fn handle_guest_dig_direction(&mut self, conn: u32, gi: usize, a: &play::PlayerAction) {
        if !self.guest_dig_target_allowed(conn, gi, a) {
            return;
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let face = crate::game::hit::direction(i32::from(a.direction));
        if let Some((_, dig_face)) = host.play.get_mut(&conn).and_then(|p| p.digging.as_mut()) {
            *dig_face = face;
        }
    }

    fn handle_guest_dig_end(&mut self, conn: u32, gi: usize, a: &play::PlayerAction) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        // Past the reach check (inside `apply_dig_end_action`), an action
        // above the build limit is sent the block back and its dig is left
        // untouched: `handleBlockBreakAction`'s maxY branch.
        let above_limit = a.pos[1] > self.world.shape.max_y() - 1;
        let outcome = {
            let context = &host.hub.loop_context;
            let play = host.play.entry(conn).or_default();
            host.hub.guests.update(gi, |g| {
                apply_dig_end_action(context, g, play, a.action, a.pos, a.sequence, above_limit)
            })
        };
        match outcome {
            DigEndAction::Ignored => {}
            DigEndAction::Corrected => {
                host.hub.send_block_correction(conn, &self.world, a.pos);
            }
            DigEndAction::Stop => self.guest_stop_digging(conn, a.pos),
            DigEndAction::Abort => {
                self.guest_crack_progress(conn, a.pos, -1);
                let Some(host) = self.lan.as_ref() else {
                    return;
                };
                if mod_api::__private::listened(mod_api::HookId::BlockDamageAbort) {
                    let guest = &host.hub.guests[gi];
                    let (uuid, name) = (guest.uuid, guest.name.clone());
                    self.native_block_damage_abort(uuid, &name, a.pos);
                }
            }
        }
    }

    fn handle_guest_drop(&mut self, conn: u32, gi: usize, action: i32, spectator: bool) {
        if let Some(host) = self.lan.as_mut()
            && host.hub.provenance_host().is_some_and(|standing| {
                let guest = &host.hub.guests[gi];
                guest
                    .inventory
                    .get(guest.selected)
                    .and_then(Option::as_ref)
                    .is_some_and(|stack| standing.holds(stack))
            })
        {
            host.hub.send_inventory(gi);
            return;
        }
        if !spectator {
            self.provenance_player_action(conn, Cause::Drop, |game| {
                game.guest_drop_held(gi, conn, action == 4);
            });
        }
    }

    fn guest_stack_in_use(host: &LanHost, conn: u32, gi: usize) -> Option<ItemStack> {
        let (slot, _) = host.play.get(&conn)?.using?;
        let guest = &host.hub.guests[gi];
        if slot == crate::game::shield::OFFHAND_SLOT {
            guest.offhand.clone()
        } else {
            guest.inventory[slot].clone()
        }
    }

    fn handle_guest_use_cancel(&mut self, conn: u32, gi: usize) {
        if let Some(host) = self.lan.as_mut() {
            let _ = host.hub.update_guest(conn, |g| g.riptide_charge.take());
        }
        let used = self
            .lan
            .as_ref()
            .and_then(|host| Self::guest_stack_in_use(host, conn, gi));
        self.as_guest(conn, |g| match used {
            Some(stack) => g.stop_using_item(&stack),
            None => g.using = None,
        });
    }

    fn handle_guest_hand_swap(&mut self, conn: u32, gi: usize) {
        // The mods hear the swap first (LivingSwapItemsEvent.Hands):
        // they may stop it, and the client is sent its slots again,
        // or change what each hand gets. The
        // stacks are copied only for a listener: `heard` holds the
        // vanilla (to main hand, to off hand), the old off and main.
        let (uuid, name, heard) = {
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let g = &host.hub.guests[gi];
            let heard = mod_api::__private::listened(mod_api::HookId::PlayerSwapHands)
                .then(|| (g.offhand.clone(), g.inventory[g.selected].clone()));
            (g.uuid, g.name.clone(), heard)
        };
        // With the player's state swapped in, so that the helpers
        // reach them.
        let mut chosen = heard.clone();
        let cancel = match chosen.as_mut() {
            Some((to_main, to_off)) => self
                .as_guest(conn, |g| {
                    let mut cancel = false;
                    g.native_player_swap_hands(uuid, &name, to_main, to_off, &mut cancel);
                    cancel
                })
                .unwrap_or(false),
            None => false,
        };
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if cancel {
            host.hub.send_inventory(gi);
            return;
        }
        let changed = chosen != heard;
        let used = Self::guest_stack_in_use(host, conn, gi);
        let (offhand, main) = host.hub.guests.update(gi, |g| {
            let slot = g.selected;
            std::mem::swap(&mut g.inventory[slot], &mut g.offhand);
            if let Some((to_main, to_off)) = chosen {
                (g.inventory[slot], g.offhand) = (to_main, to_off);
            }
            // A Riptide charge goes on only with a trident still in its hand.
            if g.riptide_charge
                .is_some_and(|c| Self::charged_trident(g, &c).is_none())
            {
                g.riptide_charge = None;
            }
            (g.offhand.clone(), g.inventory[slot].clone())
        });
        // A mod's stacks differ from vanilla's swap: both slots go to the client.
        if changed {
            host.hub.send_inventory(gi);
        }
        // setItemInHand: the off hand, then the main hand, from what each held.
        let (old_off, old_main) = match &heard {
            Some((old_off, old_main)) => (old_off.as_ref(), old_main.as_ref()),
            None => (main.as_ref(), offhand.as_ref()),
        };
        host.hub.record_guest_equip(
            conn,
            horizon_client::lan::prediction::window::EquipSwapCause::SwapOffhand,
        );
        self.as_guest(conn, |g| {
            g.player_on_equip("offhand", old_off, offhand.as_ref());
            g.player_on_equip("mainhand", old_main, main.as_ref());
            match used {
                Some(stack) => g.stop_using_item(&stack),
                None => g.using = None,
            }
        });
        if mod_api::__private::listened(mod_api::HookId::PlayerSwapWithEquipmentSlot) {
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let guest = &host.hub.guests[gi];
            let (uuid, name) = (guest.uuid, guest.name.clone());
            self.native_player_swap_with_equipment_slot(uuid, &name, "offhand");
        }
    }

    // handleSetCarriedItem: a new slot stops a main-hand use.
}
