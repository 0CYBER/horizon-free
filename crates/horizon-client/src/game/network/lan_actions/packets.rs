use super::*;
use horizon_core::provenance::Cause;

impl Game<'_> {
    /// DedicatedServer.isUnderSpawnProtection: no operators, an operator or a
    /// radius of 0 or less is never under it; else a block within the radius
    /// of the world spawn (square, in the Overworld) is.
    pub(in crate::game) fn under_spawn_protection(&self, gi: usize, pos: [i32; 3]) -> bool {
        let Some(host) = self.lan.as_ref() else {
            return false;
        };
        let g = &host.hub.guests[gi];
        self.spawn_protection_for(host, g.uuid)
            .is_some_and(|radius| self.spawn_protects(radius, &g.dimension, pos))
    }

    pub(in crate::game) fn spawn_protection_for(&self, host: &LanHost, uuid: u128) -> Option<i32> {
        let radius = host.hub.spawn_protection;
        (self.is_dedicated_server()
            && radius > 0
            && !host.hub.ops.is_empty()
            && !host.hub.ops.contains_key(&uuid))
        .then_some(radius)
    }

    /// The acting player's spawn square as its motion body carries it: the
    /// radius `spawn_protection_for` precomputed for this turn (dedicated
    /// server, a radius, a non-operator), kept only in the world spawn's
    /// own dimension, as `may_interact_at`'s spawn arm tests it
    /// (`spawn_protects`). Landing reads it through the motion world,
    /// which knows neither this game nor its hub.
    pub(in crate::game) fn acting_spawn_protection(
        &self,
    ) -> Option<horizon_client::motion::SpawnProtection> {
        self.spawn_protection_area(self.lan_acting_spawn_protection)
    }

    /// [`Self::acting_spawn_protection`] for a radius known before the
    /// turn installs it (a guest turn's entry, where the hub is borrowed).
    pub(in crate::game) fn spawn_protection_area(
        &self,
        radius: Option<i32>,
    ) -> Option<horizon_client::motion::SpawnProtection> {
        let radius = radius?;
        let spawn = self.level.world_spawn?;
        (self.dim.id() == self.level.spawn_dimension())
            .then_some(horizon_client::motion::SpawnProtection { spawn, radius })
    }

    pub(in crate::game) fn spawn_protects(
        &self,
        radius: i32,
        dimension: &str,
        pos: [i32; 3],
    ) -> bool {
        let Some(spawn) = self.level.world_spawn else {
            return false;
        };
        let dx = pos[0].abs_diff(spawn[0]);
        let dz = pos[2].abs_diff(spawn[2]);
        dimension == self.level.spawn_dimension() && dx.max(dz) <= radius as u32
    }

    /// ServerPlayer.sendSpawnProtectionMessage.
    pub(super) fn spawn_protection_message(&self, conn: u32, pos: [i32; 3]) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let message = horizon_client::text::Text::translate(
            "build.spawn_protection",
            &[horizon_client::text::Text::literal(format!(
                "{}, {}, {}",
                pos[0], pos[1], pos[2]
            ))],
        )
        .with_color(horizon_client::text::RED);
        host.hub.send_to(
            conn,
            &C::SystemChat(play::SystemChat {
                content: horizon_client::lan::data::component_nbt(&message.component()),
                overlay: true,
            }),
        );
    }

    /// `ServerGamePacketListenerImpl.wasBlockPlacementAttempt`: a block item,
    /// or a bucket with something in it, that is not cooling down.
    pub(super) fn was_block_placement_attempt(&mut self, hand: Hand) -> bool {
        let Some(stack) = self.with_hand(hand, |g| g.held().cloned()) else {
            return false;
        };
        let Some(info) = self.items().get(&stack.item).cloned() else {
            return false;
        };
        (info.block.is_some() || horizon_client::items::bucket_contents(&stack.item).is_some())
            && !self
                .cooldowns
                .is_on_cooldown(&horizon_client::cooldowns::group(
                    &stack,
                    info.use_cooldown.as_ref(),
                ))
    }

    /// `ServerPlayer.sendBuildLimitMessage`: the red overlay with the limit.
    pub(super) fn build_limit_message(&self, conn: u32, too_high: bool, limit: i32) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let message = horizon_client::text::Text::translate(
            if too_high {
                "build.tooHigh"
            } else {
                "build.tooLow"
            },
            &[horizon_client::text::Text::literal(limit.to_string())],
        )
        .with_color(horizon_client::text::RED);
        host.hub.send_to(
            conn,
            &C::SystemChat(play::SystemChat {
                content: horizon_client::lan::data::component_nbt(&message.component()),
                overlay: true,
            }),
        );
    }

    /// `ServerPlayer.sendBuildLimitMessage(true, limit)` for this game's own
    /// acting player: the HUD overlay locally, a guest packet for a guest
    /// (`send_overlay_message` picks), as vanilla's integrated connection
    /// carries the server player's message to its client.
    pub(in crate::game) fn build_limit_overlay(&mut self, limit: i32) {
        let message = horizon_client::text::Text::translate(
            "build.tooHigh",
            &[horizon_client::text::Text::literal(limit.to_string())],
        )
        .with_color(horizon_client::text::RED);
        self.send_overlay_message(message);
    }

    /// A guest's client started or stopped flying (the hub applied it): the
    /// mods hear it with the guest's state swapped in, and when one cancels,
    /// the guest keeps what they had and is sent their abilities again, as
    /// vanilla answers what it refuses.
    pub(in crate::game) fn lan_flight_toggled(&mut self, conn: u32, flying: bool) {
        let Some((uuid, name)) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.uuid, g.name.clone()))
        else {
            return;
        };
        let mut cancel = false;
        // With the guest's state swapped in, so that the helpers reach them.
        self.as_guest(conn, |g| {
            g.native_player_toggle_flight(uuid, &name, flying, &mut cancel);
        });
        if !cancel {
            return;
        }
        if let Some(host) = self.lan.as_mut() {
            let _ = host.hub.update_guest(conn, |g| {
                g.abilities.flying = !flying;
                g.send(&g.abilities_packet());
            });
        }
    }

    /// A packet from a guest that the hub does not handle itself.
    pub(in crate::game) fn lan_guest_packet(&mut self, conn: u32, packet: S) {
        let used = match &packet {
            S::UseItemOn(p) => Some(p.sequence),
            S::UseItem(p) => Some(p.sequence),
            _ => None,
        };
        self.handle_guest_packet(conn, packet);
        // However it was handled, dropped or refused, the prediction waits for it no longer.
        if let Some(sequence) = used
            && let Some(host) = self.lan.as_mut()
        {
            let _ = host.hub.update_guest(conn, |g| {
                if let Some(record) = g.record.as_deref_mut() {
                    record.dismiss(sequence);
                }
            });
        }
    }

    fn handle_guest_packet(&mut self, conn: u32, packet: S) {
        // A crossing the hub's move check passed; a dead player's is refused, not dropped.
        if let S::CustomPayload(p) = &packet
            && p.channel == horizon_protocol::passage_sync::CROSS_CHANNEL
        {
            return self.guest_passage_cross(conn, &p.data);
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        // ServerPlayer.die sets waitingForRespawn, which stops only the handlers behind
        // hasClientLoaded (handleMovePlayer, handlePlayerAction, handleUseItemOn,
        // handleUseItem, handleAttack, handleInteract, handlePlayerCommand,
        // handleMoveVehicle, handleSpectatorAction): those a dead player sends are
        // dropped here, as the hub already drops them before they are queued. Every
        // other handler runs as for a living player: the death screen still respawns
        // and chats (handleClientCommand, handleChatCommand look at no health),
        // resource-pack answers are connection status
        // (ServerCommonPacketListenerImpl.handleResourcePackResponse accepts them
        // regardless), and handleSignUpdate, handleSetCarriedItem and
        // handlePlaceRecipe ask nothing of the player's health either.
        // handleContainerClick alone answers a dead player (isDeadOrDying) by
        // sending the menu again, with no click.
        if host.hub.guests[gi].dead {
            match dead_guest_packet(&packet) {
                DeadGuestPacket::Run => {}
                DeadGuestPacket::Drop => return,
                DeadGuestPacket::ResendMenu => {
                    if let S::ContainerClick(p) = &packet {
                        self.dead_guest_menu_resent(conn, gi, p.container);
                    }
                    return;
                }
            }
        }
        if matches!(
            packet,
            S::ContainerClick(_)
                | S::ContainerButtonClick(_)
                | S::ContainerSlotStateChanged(_)
                | S::RenameItem(_)
                | S::SetBeacon(_)
                | S::SelectTrade(_)
                | S::SelectBundleItem(_)
                | S::PlaceRecipe(_)
        ) {
            // Vanilla compares the window id with the current menu before
            // `stillValid`: a window-0 click or placement sent behind another
            // window is ignored, even when that window is the stale one the
            // validation below closes (after which window 0 would look
            // current). Capture that before validating, and drop the packet.
            let behind = (matches!(&packet, S::ContainerClick(p) if p.container == 0)
                || matches!(&packet, S::PlaceRecipe(p) if p.container == 0))
                && self.guest_window_open(conn);
            self.guest_validate_menu(conn);
            if behind {
                return;
            }
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let spectator = host.hub.guests[gi].spectator();
        let permission = host.hub.guests[gi].permission;
        let won_game = matches!(packet, S::ClientCommand(ref c) if c.action == 0)
            && host.hub.guest(conn).is_some_and(|g| g.won_game);
        match packet {
            S::PlayerAction(a) => match a.action {
                0 => {
                    let Some(host) = self.lan.as_mut() else {
                        return;
                    };
                    host.hub.ack(conn, a.sequence);
                    let context = &host.hub.loop_context;
                    if !host
                        .hub
                        .guests
                        .update(gi, |g| g.may_reach_block(context, a.pos))
                    {
                        return;
                    }
                    // Past the reach check, above the build limit
                    // `handleBlockBreakAction` fails, sending the block back:
                    // no dig starts (before the spectator and restricted
                    // returns below).
                    if a.pos[1] > self.world.shape.max_y() - 1 {
                        host.hub.send_block_correction(conn, &self.world, a.pos);
                        return;
                    }
                    if spectator {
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
                1 => {
                    // ServerPlayerGameMode.handleBlockBreakAction CHANGE_DESTROY_DIRECTION:
                    // past the reach check, the dig's face becomes the one the client is
                    // hitting now, so tick's 2019/2020 events crack off that face.
                    let Some(host) = self.lan.as_mut() else {
                        return;
                    };
                    host.hub.ack(conn, a.sequence);
                    let context = &host.hub.loop_context;
                    if !host
                        .hub
                        .guests
                        .update(gi, |g| g.may_reach_block(context, a.pos))
                    {
                        return;
                    }
                    if a.pos[1] > self.world.shape.max_y() - 1 {
                        host.hub.send_block_correction(conn, &self.world, a.pos);
                        return;
                    }
                    let face = crate::game::hit::direction(i32::from(a.direction));
                    if let Some((_, dig_face)) =
                        host.play.get_mut(&conn).and_then(|p| p.digging.as_mut())
                    {
                        *dig_face = face;
                    }
                }
                2 | 3 => {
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
                            apply_dig_end_action(
                                context,
                                g,
                                play,
                                a.action,
                                a.pos,
                                a.sequence,
                                above_limit,
                            )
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
                4 | 5 => {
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
                            game.guest_drop_held(gi, conn, a.action == 4);
                        });
                    }
                }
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
                7 => {
                    if let Some(host) = self.lan.as_mut() {
                        let _ = host.hub.update_guest(conn, |g| g.riptide_charge.take());
                    }
                    let used = self.lan.as_ref().and_then(|host| {
                        host.play
                            .get(&conn)
                            .and_then(|play| play.using)
                            .and_then(|(slot, _)| {
                                let guest = &host.hub.guests[gi];
                                if slot == crate::game::shield::OFFHAND_SLOT {
                                    guest.offhand.clone()
                                } else {
                                    guest.inventory[slot].clone()
                                }
                            })
                    });
                    self.as_guest(conn, |g| match used {
                        Some(stack) => g.stop_using_item(&stack),
                        None => g.using = None,
                    });
                }
                // SWAP_ITEM_WITH_OFFHAND: the hands swap and the item in use stops
                // (ServerGamePacketListenerImpl.handlePlayerAction), not for spectators.
                8 if !spectator => {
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
                                g.native_player_swap_hands(
                                    uuid,
                                    &name,
                                    to_main,
                                    to_off,
                                    &mut cancel,
                                );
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
                    let used =
                        host.play
                            .get(&conn)
                            .and_then(|play| play.using)
                            .and_then(|(slot, _)| {
                                let guest = &host.hub.guests[gi];
                                if slot == crate::game::shield::OFFHAND_SLOT {
                                    guest.offhand.clone()
                                } else {
                                    guest.inventory[slot].clone()
                                }
                            });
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
                // STAB: `PiercingWeapon.attack` of a left click with a spear.
                9 if !spectator => self.guest_jab(conn),
                _ => {}
            },
            // handleSetCarriedItem: a new slot stops a main-hand use.
            S::SetCarriedItem(p) => {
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
            S::Punch(_) => {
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
            S::UseItemOn(p) => {
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.hub.ack(conn, p.sequence);
                // Judged by the teleport state when the packet was read, not after the acceptance behind it.
                host.hub
                    .guests
                    .update(gi, |g| g.use_on_waiting = g.use_on_waits.pop_front());
                let hit = Hit::from_use_item_on(&p);
                let hand = if p.hand == 1 { Hand::Off } else { Hand::Main };
                let blocks_placed = self.blocks_placed;
                // An item put in a decorated pot: the ledger sees the hand and the pot.
                let observation = self.provenance_pot_before(conn, hit.pos);
                let using = self.guest_using(conn);
                let _ = self.guest_use_item_on(conn, gi, hit, hand);
                // A use this packet started (food that plants, a brush), for the prediction.
                self.guest_block_use_judged(conn, p.sequence, hand, using);
                // A placement alone: a lever or a door the use turned changes a block too.
                if self.blocks_placed != blocks_placed {
                    let ac_events = self
                        .lan
                        .as_mut()
                        .map(|host| host.hub.anticheat_block_place(conn))
                        .unwrap_or_default();
                    for ev in ac_events {
                        self.lan_log_event(ev);
                    }
                }
                if let Some(host) = self.lan.as_mut() {
                    host.hub.guests.update(gi, |g| g.use_on_waiting = None);
                }
                if let Some(observation) = observation {
                    self.provenance_player_after(observation, Cause::Place, None);
                }
            }
            S::UseItem(p) => {
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.hub.ack(conn, p.sequence);
                let hand = if p.hand == 1 { Hand::Off } else { Hand::Main };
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
                    let item =
                        held.map_or_else(|| "minecraft:air".to_owned(), |s| s.item.to_string());
                    (g.uuid, g.name.clone(), item)
                };
                let hand_name = if hand == Hand::Off {
                    "offhand"
                } else {
                    "mainhand"
                };
                // Inside the guest's turn, so a listener's `acting_player()` is the guest.
                let _ = self.as_guest_at(gi, conn, |game| {
                    game.native_player_air_right_click(
                        mod_api::__private::PlayerAirRightClickCall {
                            player,
                            name: &name,
                            hand: hand_name,
                            item: &item,
                        },
                    );
                });
                let _ = self.guest_use_item(conn, gi, hand, Some((p.yaw, p.pitch)));
                // What the use slows, for the prediction's replay of the tick it came in.
                self.guest_use_judged(conn, p.sequence);
            }
            // ServerGamePacketListenerImpl.handleAttack swings no arm: the client's Punch follows.
            S::Attack(p) => {
                let prior = self.click_animations.take();
                let _ = self.guest_attack(conn, gi, p.id);
                self.click_animations = prior;
            }
            S::Interact(p) => {
                let hand = if p.hand == 1 { Hand::Off } else { Hand::Main };
                let _ = self.guest_interact(conn, gi, p.id, hand, p.location);
            }
            S::MoveVehicle(p) => self.guest_move_vehicle(conn, &p),
            S::PaddleBoat(p) => self.guest_paddle_boat(conn, [p.left, p.right]),
            // handleSetCreativeModeSlot's drop: a slot below 0 is a stack thrown out of the
            // creative screen (`handleCreativeModeItemDrop`), dropped from the player's hand.
            S::SetCreativeModeSlot(p) if p.slot < 0 => {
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
            S::SetCreativeModeSlot(p) => {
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
            // ServerboundPlayerCommandPacket OPEN_INVENTORY: the ridden
            // mount's inventory (`HasCustomInventoryScreen`).
            S::PlayerCommand(p) if p.action == 5 => {
                self.as_guest(conn, |g| {
                    // HasCustomInventoryScreen: a tamed mount's horse
                    // inventory, or a chest boat's chest.
                    if !g.open_ridden_mount_menu() {
                        g.open_ridden_chest_boat();
                    }
                });
            }
            S::PlayerCommand(p) if p.action == 6 => self.lan_start_gliding(conn),
            // STOP_SLEEPING: `stopSleepInBed(false, true)`.
            S::PlayerCommand(p) if p.action == 0 => self.wake_guest(gi, false, true),
            // START_RIDING_JUMP: the mount's handleStartJump.
            S::PlayerCommand(p) if p.action == 3 => {
                self.lan_start_riding_jump(conn, p.data);
            }
            // STOP_RIDING_JUMP: AbstractHorse and Camel handleStopJump do
            // nothing, and a nautilus' dash is not stopped this way.
            S::PlayerCommand(p) if p.action == 4 => {}
            // ServerboundResourcePackPacket in play: `resource_pack_status_v2` hears the answer
            // even after death; `resource_pack_status` only while the player lives, as it always
            // did (a declined server.properties required pack is handled on the connection).
            S::ResourcePack(r) => {
                let Some(host) = self.lan.as_ref() else {
                    return;
                };
                let guest = &host.hub.guests[gi];
                let (uuid, name, dead) = (guest.uuid, guest.name.clone(), guest.dead);
                self.as_guest(conn, |g| {
                    g.native_resource_pack_status_v2(uuid, &name, r.id, r.action);
                    if !dead {
                        g.native_resource_pack_status(uuid, &name, r.action);
                    }
                });
            }
            // START_SPRINTING and STOP_SPRINTING: the hub has set the sprint
            // and sends the packet on when it changed it.
            S::PlayerCommand(p) if matches!(p.action, 1 | 2) => {
                let Some(host) = self.lan.as_ref() else {
                    return;
                };
                let guest = &host.hub.guests[gi];
                let (uuid, name) = (guest.uuid, guest.name.clone());
                self.as_guest(conn, |g| {
                    g.native_player_sprint(uuid, &name, p.action == 1);
                });
            }
            S::ContainerButtonClick(p) => {
                self.lan_station_button(conn, p.container, p.button);
            }
            S::RenameItem(p) => self.lan_station_rename(conn, &p.name),
            S::SignUpdate(p) => self.lan_sign_update(conn, p),
            S::SetCommandBlock(p) => self.lan_set_command_block(conn, p),
            S::SetCommandMinecart(p) => self.lan_set_command_minecart(conn, p),
            S::SetStructureBlock(p) => self.lan_set_structure_block(conn, p),
            S::TestInstanceBlockAction(p) => self.lan_test_instance_action(conn, p),
            S::SetTestBlock(p) => self.lan_set_test_block(conn, p),
            S::SetJigsawBlock(p) => self.lan_set_jigsaw_block(conn, p),
            S::JigsawGenerate(p) => self.lan_jigsaw_generate(conn, p),
            S::EditBook(p) => self.lan_edit_book(conn, p),
            S::ContainerSlotStateChanged(p) => {
                self.lan_crafter_slot_state(conn, p.container, p.slot, p.enabled);
            }
            S::SetBeacon(p) => self.lan_station_beacon(conn, p.primary, p.secondary),
            S::SelectTrade(p) => self.lan_select_trade(conn, p.item),
            S::ContainerClose(p)
                if self.lan_merchant_closed(conn, Some(p.container))
                    || self.lan_crafting_closed(conn, Some(p.container))
                    || self.lan_station_closed(conn, Some(p.container))
                    || self.lan_mount_closed(conn, Some(p.container)) =>
            {
                self.guest_carried_back(gi);
            }
            S::SelectBundleItem(p) => {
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
            S::ContainerClick(p) => {
                // The mods' veto precedes every implementation of the click.
                if self.lan_container_click_vetoed(conn, &p) {
                    return;
                }
                if self.quarantine_click(conn, gi, &p) {
                    return;
                }
                if let Some(host) = self.lan.as_mut() {
                    let ac_events = host.hub.anticheat_container_click(conn, &p);
                    for ev in ac_events {
                        self.lan_log_event(ev);
                    }
                }
                if self.lan_mod_quick_move(conn, &p)
                    || self.lan_merchant_click(conn, &p)
                    || self.lan_inventory_click(conn, &p)
                    || self.lan_crafting_click(conn, &p)
                    || self.lan_machine_click(conn, &p)
                    || self.lan_station_click(conn, &p)
                    || self.lan_lectern_click(conn, &p)
                    || self.lan_mount_click(conn, &p)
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
                let (drops, observed) = self.lan_hub_click(conn, &p);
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
                        observed.record(&mut host.hub, &p, &spawned);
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
            S::ContainerClose(p) => {
                // A vehicle's menu closed: its slots go back to the vehicle
                // (`ContainerEntity`), and a chest boat's `stopOpen` fires
                // CONTAINER_CLOSE with the player as the source.
                let Some(host) = self.lan.as_ref() else {
                    return;
                };
                let vehicle = host.hub.guests[gi]
                    .menu
                    .as_ref()
                    .filter(|m| m.window == p.container)
                    .and_then(|m| match m.slots {
                        Slots::Block(key) if key.1 == crate::game::minecarts::CART_KEY_Y => {
                            Some(key)
                        }
                        _ => None,
                    });
                let closing = host.hub.guests[gi]
                    .menu
                    .as_ref()
                    .is_some_and(|m| m.window == p.container);
                if closing {
                    self.guest_container_closed(conn);
                }
                if let Some(key) = vehicle {
                    self.close_guest_vehicle_menu(conn, key);
                }
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.hub.container_closed(conn, p.container);
                self.guest_carried_back(gi);
                if closing {
                    self.player_menu_closing(conn);
                }
            }
            S::ChatCommand(c) => self.guest_chat_command(conn, &c.command),
            S::CustomPayload(p) if p.channel == horizon_protocol::menu_extra::CHANNEL => {
                self.inventory_extra_slot_pickup(conn, &p.data);
            }
            S::CustomPayload(p) if p.channel == horizon_protocol::quiet::CHANNEL => {
                self.guest_quiet_commands(conn, &p.data)
            }
            S::CustomPayload(p)
                if p.channel == horizon_client::recipe_book::settings_sync::CHANNEL =>
            {
                self.guest_book_settings(conn, &p.data)
            }
            S::CustomPayload(p) if p.channel == horizon_client::lan::recipes::TRANSFER_CHANNEL => {
                self.guest_recipe_transfer(conn, &p.data);
            }
            S::CustomPayload(p) if p.channel == horizon_client::lan::recipes::CHECK_CHANNEL => {
                self.guest_recipe_check(conn, &p.data);
            }
            S::CustomPayload(p) if p.channel == horizon_client::perf_net::CHANNEL => {
                self.guest_perf(conn, &p.data)
            }
            S::ChatCommandSigned(p) => self.guest_signed_command(conn, p),
            // ServerCommonPacketListenerImpl.handleCustomClickAction: the server only logs
            // the click, so a mod's cancel leaves nothing else to skip.
            S::CustomClickAction(p) => {
                let Some(host) = self.lan.as_ref() else {
                    return;
                };
                let g = &host.hub.guests[gi];
                let (uuid, entity_id, name) = (g.uuid, g.entity_id, g.name.clone());
                let mut cancel = false;
                self.native_custom_click_action(
                    uuid,
                    entity_id,
                    &name,
                    &p.id,
                    p.payload.as_ref(),
                    &mut cancel,
                );
                if !cancel {
                    log::debug!(
                        "Received custom click action {} with payload {:?}",
                        p.id,
                        p.payload
                    );
                }
            }
            S::ChangeDifficulty(p) if permission >= 2 => {
                if !self.level.difficulty_locked && (0..=3).contains(&p.difficulty) {
                    self.ui.difficulty = if self.level.hardcore {
                        3
                    } else {
                        p.difficulty as u8
                    };
                    // The level data holds the world's difficulty: it
                    // survives the reopen, so it follows the change.
                    self.level.set_difficulty(self.ui.difficulty);
                    self.sync_rules();
                    // In a region: the global tick takes it, and every other region tells its players.
                    self.global_change(crate::game::global_tick::Change::Difficulty {
                        difficulty: self.ui.difficulty,
                    });
                    // As for /difficulty, Mob.checkDespawn applies each type's Peaceful rule.
                    if self.ui.difficulty == 0 {
                        self.mobs.retain(|m| {
                            let keep = m.kind.allowed_in_peaceful();
                            if !keep {
                                self.last_hurt_by_player.remove(&m.id);
                            }
                            keep
                        });
                    }
                    let Some(host) = self.lan.as_mut() else {
                        return;
                    };
                    host.hub
                        .broadcast(&C::ChangeDifficulty(play::ChangeDifficulty {
                            difficulty: i32::from(self.ui.difficulty),
                            locked: self.level.difficulty_locked,
                        }));
                }
            }
            S::LockDifficulty(p) if permission >= 2 => {
                self.level.difficulty_locked = p.locked;
                self.global_change(crate::game::global_tick::Change::DifficultyLocked {
                    locked: p.locked,
                });
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.hub
                    .broadcast(&C::ChangeDifficulty(play::ChangeDifficulty {
                        difficulty: i32::from(self.ui.difficulty),
                        locked: self.level.difficulty_locked,
                    }));
            }
            S::ClientCommand(p) if p.action == 2 && permission >= 2 => {
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.hub.send_to(
                    conn,
                    &C::GameRuleValues(play::GameRuleValues {
                        entries: self
                            .ui
                            .rules
                            .available_rules()
                            .map(|r| play::GameRuleEntry {
                                name: r.name.clone(),
                                value: self.ui.rules.get(&r.name).unwrap_or(r.default).to_string(),
                            })
                            .collect(),
                    }),
                );
            }
            S::SetGameRule(p) if permission >= 2 => {
                for entry in p.entries {
                    if self.ui.rules.set_string(&entry.name, &entry.value) {
                        if let Some(rule) = self.ui.rules.rule(&entry.name).cloned()
                            && let Some(value) = self.ui.rules.get(&rule.name)
                        {
                            let Some(host) = self.lan.as_ref() else {
                                return;
                            };
                            let guest = &host.hub.guests[gi];
                            let (uuid, entity_id, name) =
                                (guest.uuid, guest.entity_id, guest.name.clone());
                            let actor = mod_api::GameRuleActor {
                                uuid,
                                entity_id,
                                name: &name,
                            };
                            self.game_rule_changed(&rule.name, value, Some(&actor));
                        }
                        let message = horizon_client::text::Text::tr(
                            "commands.gamerule.set",
                            &[&entry.name, &entry.value],
                        );
                        let content =
                            horizon_client::lan::data::component_nbt(&message.component());
                        let Some(host) = self.lan.as_ref() else {
                            return;
                        };
                        for g in &host.hub.guests {
                            if g.permission >= 2 {
                                g.send(&C::SystemChat(play::SystemChat {
                                    content: content.clone(),
                                    overlay: false,
                                }));
                            }
                        }
                        if !self.is_logical_server() && self.allow_commands() {
                            self.system_message(message);
                        }
                    }
                }
                self.sync_rules();
            }
            // handleTeleportToEntityPacket: a spectator goes to the player,
            // in whichever level they are.
            S::TeleportToEntity(p) if spectator => self.guest_spectate_teleport(gi, p.uuid),
            S::SpectatorAction(p) => self.guest_spectator_action(gi, p.target),
            S::ChangeGameMode(p) if permission >= 2 => {
                if let Some(mode) = usize::try_from(p.mode)
                    .ok()
                    .and_then(|index| horizon_client::command::args::GameMode::ALL.get(index))
                {
                    let lines = self.as_guest(conn, |g| {
                        g.chat_capture = Some(Vec::new());
                        g.change_game_mode(*mode);
                        g.chat_capture
                            .take()
                            .unwrap_or_default()
                            .iter()
                            .map(|t| horizon_client::lan::data::component_nbt(&t.component()))
                            .collect::<Vec<_>>()
                    });
                    for content in lines.unwrap_or_default() {
                        let Some(host) = self.lan.as_mut() else {
                            return;
                        };
                        host.hub.send_to(
                            conn,
                            &C::SystemChat(play::SystemChat {
                                content,
                                overlay: false,
                            }),
                        );
                    }
                    self.send_admin_feedback(Some(conn));
                }
            }
            S::ChangeGameMode(p) => {
                if let Some(mode) = usize::try_from(p.mode)
                    .ok()
                    .and_then(|index| horizon_client::command::args::GameMode::ALL.get(index))
                {
                    let name = horizon_client::text::Text::translate(
                        &format!("gameMode.{}", mode.name()),
                        &[],
                    );
                    let Some(host) = self.lan.as_ref() else {
                        return;
                    };
                    eprintln!(
                        "Player {} tried to change game mode to {} without required permissions",
                        host.hub.guests[gi].name,
                        name.plain()
                    );
                }
            }
            // handleEntityTagQuery: a game master's F3+I on an entity of their
            // level gets its Entity.saveWithoutId.
            S::EntityTagQuery(p) if permission >= 2 => {
                if let Some(tag) = self.level_entity_tag(p.entity) {
                    let Some(host) = self.lan.as_mut() else {
                        return;
                    };
                    host.hub.send_to(
                        conn,
                        &C::TagQuery(play::TagQuery {
                            transaction: p.transaction,
                            tag,
                        }),
                    );
                }
            }
            // handleBlockEntityTagQuery: BlockEntity.saveWithoutMetadata, or
            // null where there is no block entity.
            S::BlockEntityTagQuery(p) if permission >= 2 => {
                let tag = self
                    .block_entity_tag(p.pos)
                    .unwrap_or(horizon_core::nbt::Tag::End);
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.hub.send_to(
                    conn,
                    &C::TagQuery(play::TagQuery {
                        transaction: p.transaction,
                        tag,
                    }),
                );
            }
            S::Unknown(id, payload)
                if id == horizon_protocol::ids::play::serverbound::COMMAND_SUGGESTION =>
            {
                // ServerCommandSuggestionsProvider.request, then trySchedule.
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.play.entry(conn).or_default().suggestion = Some(payload);
                self.guest_try_suggestions(conn);
            }
            S::PlaceRecipe(p) => self.lan_place_recipe(conn, &p),
            // handleDebugSubscriptionRequest: the requested set replaces the
            // connection's; the permission gate applies when emitters read
            // it (ServerPlayer.debugSubscriptions), not here.
            S::DebugSubscriptionRequest(p) => {
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.hub.request_debug_subscriptions(conn, &p.subscriptions);
            }
            // handleClientCommand: PERFORM_RESPAWN after the poem leaves the End
            // (the next server tick sends the player on).
            S::ClientCommand(c) if c.action == 0 && won_game => {
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.play.entry(conn).or_default().respawn_requested = true;
            }
            S::ClientCommand(c) if c.action == 0 => self.guest_respawn(conn),
            // ServerStatsCounter.sendStats.
            S::ClientCommand(c) if c.action == 1 => {
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                let stats = host
                    .play
                    .get_mut(&conn)
                    .map(|p| p.stats.take_dirty())
                    .unwrap_or_default();
                host.hub.send_stats(conn, &stats);
            }
            // handlePickItemFromBlock: a block within the block reach plus 1, its
            // data only with infinite materials.
            S::PickItemFromBlock(p) => {
                self.guest_pick_item(conn, false, p.pos, 0, |g| {
                    // handlePickItemFromBlock: within reach and loaded.
                    if !g.world.loaded(p.pos[0], p.pos[2]) {
                        return None;
                    }
                    if !g.within_block_interaction_range(p.pos, 1.0) {
                        return None;
                    }
                    // The block's item, a part's in its place, then the block
                    // entity's data on whichever won (addBlockDataToItem).
                    let include_data = g.creative && p.include_data;
                    let mut stack = g.acting_clone_stack(p.pos, include_data)?;
                    if include_data {
                        g.add_block_data(p.pos, &mut stack);
                    }
                    Some(stack)
                });
            }
            // handlePickItemFromEntity.
            S::PickItemFromEntity(p) => {
                self.guest_pick_item(conn, true, [0; 3], p.id, |g| {
                    g.within_entity_range(p.id)
                        .then(|| g.pick_result_of(p.id))
                        .flatten()
                });
                self.guest_pick_avatar_profile(conn, p.id, p.include_data);
            }
            _ => {}
        }
    }

    /// `handleContainerClick` for a dead guest: when the click names the menu
    /// the guest has open (the inventory, window 0, when none is), that menu
    /// and the carried stack go to the client again (`sendAllDataToRemote`)
    /// and no click is made; a click for any other window is ignored, as
    /// vanilla ignores one whose container id is not the open menu's.
    pub(super) fn dead_guest_menu_resent(&mut self, conn: u32, gi: usize, container: i32) {
        let current = {
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let guest = &host.hub.guests[gi];
            let menus = host.menus.get(&conn);
            let play = host.play.get(&conn);
            guest
                .menu
                .as_ref()
                .map(|m| m.window)
                .or_else(|| menus.and_then(|m| m.crafting.table.as_ref()).map(|t| t.0))
                .or_else(|| menus.and_then(|m| m.station.as_ref()).map(|s| s.window))
                .or_else(|| play.and_then(|p| p.merchant.as_ref()).map(|m| m.window))
                .or_else(|| play.and_then(|p| p.lectern.as_ref()).map(|l| l.window))
                .or_else(|| play.and_then(|p| p.mount_window.as_ref()).map(|m| m.window))
                .unwrap_or(0)
        };
        if container == current {
            self.resync_quarantine_click(conn, gi, container);
        }
    }

    /// `ServerLevel.getEntity(id)`'s `Entity.saveWithoutId`: the player or
    /// other entity of the level in place with that network id.
    pub(super) fn level_entity_tag(&mut self, id: i32) -> Option<horizon_core::nbt::Tag> {
        use crate::game::commands::Target;
        let host = self.lan.as_ref()?;
        let player = host
            .hub
            .guests
            .iter()
            .find(|g| g.entity_id == id && host.hub.here(g))
            .map(|g| g.conn);
        let mut tag = match player {
            Some(player) => self
                .as_guest(player, |g| g.command_target_nbt(Target::Player))
                .flatten()?,
            None => {
                let target = self.level_entity(id)?;
                self.command_target_nbt(target)?
            }
        };
        if let horizon_core::nbt::Tag::Compound(c) = &mut tag {
            c.remove(&"id".into());
        }
        Some(tag)
    }

    /// `ServerGamePacketListenerImpl.tryPickItem` for the guest: a matching stack
    /// is selected, else a creative player gets the item; the held slot is sent
    /// back and the changed slots follow with the tick's inventory changes.
    pub(super) fn guest_pick_item(
        &mut self,
        conn: u32,
        from_entity: bool,
        pos: [i32; 3],
        entity_id: i32,
        stack: impl FnOnce(&mut Self) -> Option<ItemStack>,
    ) {
        let Some((uuid, name)) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.uuid, g.name.clone()))
        else {
            return;
        };
        let picked = self.as_guest(conn, |g| {
            let stack = stack(g)?;
            let infinite = g.creative;
            let mut cancel = false;
            g.native_player_pick_item(uuid, &name, from_entity, pos, entity_id, &mut cancel);
            if cancel {
                return None;
            }
            g.pick_into_inventory(&stack, infinite);
            Some(())
        });
        if picked.flatten().is_some()
            && let Some(host) = self.lan.as_ref()
            && let Some(g) = host.hub.guests.iter().find(|g| g.conn == conn)
        {
            host.hub.send_to(
                conn,
                &C::SetHeldSlot(play::SetHeldSlot {
                    slot: g.selected as i32,
                }),
            );
        }
    }

    /// Whether the mods let a creative player set `slot` to `stack`
    /// (`native_creative_slot`), heard with the guest's state swapped in.
    pub(super) fn guest_may_set_creative_slot(
        &mut self,
        conn: u32,
        slot: i32,
        stack: Option<&ItemStack>,
    ) -> bool {
        let Some((uuid, name)) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.uuid, g.name.clone()))
        else {
            return true;
        };
        let (item, count) = stack.map_or(("minecraft:air", 0), |s| (&*s.item, s.count as i32));
        let mut cancel = false;
        let mut hook = |game: &mut Self| {
            game.native_creative_slot(uuid, &name, slot, item, count, &mut cancel)
        };
        // The guest whose turn it is is in place already.
        if self.lan_acting == Some(conn) {
            hook(self);
        } else {
            self.as_guest(conn, hook);
        }
        !cancel
    }

    /// What the codec of ServerboundSetCreativeModeSlotPacket accepts:
    /// `ItemStack.validatedStreamCodec` encodes the stack with `ItemStack.CODEC`, whose count is
    /// 1 to 99, so more fails the packet and disconnects the player, as vanilla's decoder error
    /// does, whatever the slot or the game mode.
    /// A native mod can raise an item's stack size past 99, and the bound follows it: an ordinary
    /// item's 64 is still bounded to the wire's 99.
    ///
    /// `ServerGamePacketListenerImpl.handleSetCreativeModeSlot`: after the codec check,
    /// ignore disabled items and stacks beyond their own size for both edits and drops.
    pub(super) fn creative_stack_valid(&mut self, gi: usize, s: &ItemStack) -> bool {
        let item_max = self.stack_max_size(s);
        let max = creative_stack_limit(item_max);
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        if s.count > max {
            let g = &host.hub.guests[gi];
            let conn = g.conn;
            let reason = format!("Invalid packet: count {} is not in 1..={max}", s.count);
            eprintln!("{} sent an invalid creative stack: {reason}", g.name);
            host.hub
                .kick(conn, horizon_protocol::text::literal(&reason));
            return false;
        }
        self.item_enabled(&s.item) && s.count <= item_max
    }

    fn item_from_network(
        &mut self,
        gi: usize,
        stack: &Option<horizon_protocol::item::Stack>,
    ) -> Result<Option<ItemStack>, ()> {
        let Some(s) = stack else { return Ok(None) };
        let hub = &mut self.lan.as_mut().ok_or(())?.hub;
        let out = hub.stack_from_network(gi, s).ok_or(())?;
        Ok((out.count > 0 && &*out.item != "minecraft:air").then_some(out))
    }

    /// `LivingEntity.tickDeath`: 20 ticks after dying the player is removed,
    /// and `Player.remove`'s `inventoryMenu.removed` drops what the cursor
    /// held (`dropOrPlaceInInventory` for a removed player). Respawning
    /// sooner removes it too.
    /// `ServerGamePacketListenerImpl.handleTeleportToEntityPacket` for a
    /// player: the host's own, or a guest in the world.
    pub(super) fn guest_spectate_teleport(&mut self, gi: usize, uuid: u128) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let own = host.hub.guests[gi].conn;
        let target = host
            .hub
            .guests
            .iter()
            .find(|g| g.placed && g.conn != own && g.uuid == uuid)
            .map(|g| (g.position, g.yaw, g.pitch, Dim::from_name(g.dimension)));
        let Some((at, yaw, pitch, dim)) = target else {
            // A player another game holds (another region, another level).
            self.spectate_remote(own, uuid);
            return;
        };
        if Dim::from_name(host.hub.guests[gi].dimension) != dim {
            if !self.server_player_travel_allowed(
                own,
                dim,
                crate::game::server_travel::TravelCause::Teleport,
            ) {
                return;
            }
            self.level_teleports
                .push(crate::game::server_travel::LevelTeleport {
                    conn: own,
                    dim,
                    from: None,
                    at,
                    rotation: Some([yaw, pitch]),
                    vehicle: None,
                    hurt: None,
                });
            return;
        }
        let (uuid, name, from, dimension) = {
            let g = &host.hub.guests[gi];
            (g.uuid, g.name.clone(), g.position, g.dimension)
        };
        host.hub.guests.update(gi, |g| {
            (g.yaw, g.pitch) = (yaw, pitch);
            // A new body there: no fall distance or motion carried over, but the
            // player's attributes (ServerPlayer.teleport keeps the entity).
            g.new_body(true);
        });
        host.hub.teleport(gi, Some(at));
        self.native_player_teleport_cause(mod_api::__private::PlayerTeleportCauseCall {
            player: uuid,
            name: &name,
            from,
            to: at,
            dimension: &dimension,
            cause: "spectate",
        });
    }
}

/// Outcome of `STOP_DESTROY_BLOCK` (3) or `ABORT_DESTROY_BLOCK` (2) after acknowledging
/// the packet's sequence and checking `ServerPlayerGameMode.handleBlockBreakAction`'s reach gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DigEndAction {
    /// Out of reach (or ABORT with no active dig): acknowledged and ignored.
    Ignored,
    /// In reach but above the build limit: acknowledged, sent the block back, and the
    /// active dig is left untouched (`handleBlockBreakAction`'s maxY branch).
    Corrected,
    /// In-reach STOP: hand off to `guest_stop_digging`.
    Stop,
    /// ABORT (in reach, or out of reach with an active dig): `dig_ended()` has been called;
    /// clear the crack and fire `BlockDamageAbort`.
    Abort,
}

/// Applies `ServerPlayerGameMode.handleBlockBreakAction`'s reach gate and active-dig state
/// update for `STOP_DESTROY_BLOCK` (3) and `ABORT_DESTROY_BLOCK` (2):
/// - Both actions acknowledge `sequence` (`ackBlockChangesUpTo`).
/// - From out of reach ("too far"), STOP is acknowledged and ignored without clearing the
///   active dig (`digging`/`mining`) or its clock (`destroy_pos`/`dig_start`).
/// - ABORT clears the active dig (`dig_ended()`) even from out of reach when a dig is active,
///   leaving `destroy_pos`/`dig_start` for a later START (arismoko/horizon#4124).
/// - Past the reach gate, an action above the build limit (`above_limit`) is corrected
///   instead: the block is sent back and the active dig is left untouched. An ABORT from
///   out of reach is never corrected; it still ends the dig in progress.
fn apply_dig_end_action(
    context: &horizon_world::native_load_context::LoopContext,
    guest: &mut horizon_client::lan::guest::Guest,
    play: &mut GuestPlay,
    action: i32,
    pos: [i32; 3],
    sequence: i32,
    above_limit: bool,
) -> DigEndAction {
    if sequence >= 0 {
        guest.ack_up_to.set(guest.ack_up_to.get().max(sequence));
    }
    match action {
        3 => {
            if !guest.may_reach_block(context, pos) {
                return DigEndAction::Ignored;
            }
            if above_limit {
                return DigEndAction::Corrected;
            }
            DigEndAction::Stop
        }
        2 => {
            let digging = play.digging.is_some();
            let in_reach = guest.may_reach_block(context, pos);
            if in_reach && above_limit {
                return DigEndAction::Corrected;
            }
            if !digging && !in_reach {
                return DigEndAction::Ignored;
            }
            play.dig_ended();
            DigEndAction::Abort
        }
        _ => DigEndAction::Ignored,
    }
}

/// Vanilla's `ExtraCodecs.intRange(1, 99)`: the count `ItemStack.CODEC` carries, so the bound the
/// packet's codec enforces.
const CREATIVE_COUNT_LIMIT: u32 = 99;

/// The count that codec accepts: vanilla's `1..=99`, raised by a stack size a native mod put above
/// 99.
fn creative_stack_limit(stack_max: u32) -> u32 {
    stack_max.max(CREATIVE_COUNT_LIMIT)
}

/// What a dead player's packet gets from `lan_guest_packet`, per handler in
/// `ServerGamePacketListenerImpl` (26.3): `hasClientLoaded` is false while
/// `waitingForRespawn`, so the handlers behind it drop the packet; every other
/// handler runs as for a living player; a container click is answered with
/// the menu sent again and no click made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeadGuestPacket {
    /// The packet's handler runs as for a living player.
    Run,
    /// The handler is behind `hasClientLoaded`: the packet is dropped.
    Drop,
    /// `handleContainerClick`'s dead branch: resend the menu, make no click.
    ResendMenu,
}

fn dead_guest_packet(packet: &S) -> DeadGuestPacket {
    match packet {
        S::ContainerClick(_) => DeadGuestPacket::ResendMenu,
        // Behind hasClientLoaded: handleMovePlayer (the hub moves players
        // itself and never queues these), handlePlayerAction, handleUseItemOn,
        // handleUseItem, handleAttack, handleInteract, handlePlayerCommand,
        // handleMoveVehicle and handleSpectatorAction. CustomPayload's passage
        // channel is answered before this table; Horizon's own channels have
        // no vanilla handler and keep the old gate.
        S::MovePlayerPos(_)
        | S::MovePlayerPosRot(_)
        | S::MovePlayerRot(_)
        | S::MovePlayerStatus(_)
        | S::PlayerInput(_)
        | S::PlayerAction(_)
        | S::UseItemOn(_)
        | S::UseItem(_)
        | S::Attack(_)
        | S::Interact(_)
        | S::PlayerCommand(_)
        | S::MoveVehicle(_)
        | S::SpectatorAction(_)
        | S::CustomPayload(_) => DeadGuestPacket::Drop,
        _ => DeadGuestPacket::Run,
    }
}

#[cfg(test)]
#[path = "tests/creative_stack_bound_tests.rs"]
mod creative_stack_bound_tests;

#[cfg(test)]
#[path = "tests/dead_player_packets_tests.rs"]
mod dead_player_packets_tests;

#[cfg(test)]
#[path = "tests/stop_dig_reach_tests.rs"]
mod stop_dig_reach_tests;
