use super::*;

#[path = "packets/actions.rs"]
mod actions;
#[path = "packets/hands.rs"]
mod hands;
#[path = "packets/menus.rs"]
mod menus;
#[path = "packets/settings.rs"]
mod settings;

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
        let blocks_placed = self.blocks_placed;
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
            // BlockItem.place can run in either packet. A lever or a door
            // also changes a block, but only a placement counts.
            if self.blocks_placed != blocks_placed {
                for event in host.hub.anticheat_block_place(conn) {
                    self.lan_log_event(event);
                }
            }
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
        self.dispatch_guest_packet(conn, gi, packet);
    }

    fn dispatch_guest_packet(&mut self, conn: u32, gi: usize, packet: S) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let spectator = host.hub.guests[gi].spectator();
        let permission = host.hub.guests[gi].permission;
        let won_game = matches!(&packet, S::ClientCommand(c) if c.action == 0)
            && host.hub.guest(conn).is_some_and(|g| g.won_game);
        match packet {
            S::PlayerAction(a) => self.handle_guest_player_action(conn, gi, &a, spectator),
            S::SetCarriedItem(p) => self.handle_guest_carried_item(conn, gi, p),
            S::Punch(_) => self.handle_guest_punch(conn, gi),
            S::UseItemOn(p) => self.handle_guest_use_item_on(conn, gi, &p),
            S::UseItem(p) => self.handle_guest_use_item(conn, gi, p),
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
            S::SetCreativeModeSlot(p) if p.slot < 0 => {
                self.handle_guest_creative_drop(conn, gi, &p);
            }
            S::SetCreativeModeSlot(p) => self.handle_guest_creative_slot(conn, gi, &p),
            S::PlayerCommand(p) => self.handle_guest_player_command(conn, gi, p),
            S::ResourcePack(r) => self.handle_guest_pack_status(conn, gi, r),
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
            S::SelectBundleItem(p) => self.handle_guest_bundle_selection(conn, gi, p, spectator),
            S::ContainerClick(p) => self.handle_guest_container_click(conn, gi, &p),
            S::ContainerClose(p) => self.handle_guest_container_close(conn, gi, p.container),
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
            S::CustomClickAction(p) => self.handle_guest_custom_click(gi, &p),
            S::ChangeDifficulty(p) if permission >= 2 => self.handle_guest_difficulty(p),
            S::LockDifficulty(p) if permission >= 2 => self.handle_guest_difficulty_lock(p.locked),
            S::ClientCommand(p) if p.action == 2 && permission >= 2 => {
                self.send_guest_game_rules(conn);
            }
            S::SetGameRule(p) if permission >= 2 => self.handle_guest_game_rules(gi, p),
            // handleTeleportToEntityPacket: a spectator goes to the player,
            // in whichever level they are.
            S::TeleportToEntity(p) if spectator => self.guest_spectate_teleport(gi, p.uuid),
            S::SpectatorAction(p) => self.guest_spectator_action(gi, p.target),
            S::ChangeGameMode(p) => self.handle_guest_game_mode(conn, gi, p, permission >= 2),
            // handleEntityTagQuery: a game master's F3+I on an entity of their
            // level gets its Entity.saveWithoutId.
            S::EntityTagQuery(p) if permission >= 2 => {
                if let Some(tag) = self.level_entity_tag(p.entity) {
                    self.send_guest_tag_query(conn, p.transaction, tag);
                }
            }
            // handleBlockEntityTagQuery: BlockEntity.saveWithoutMetadata, or
            // null where there is no block entity.
            S::BlockEntityTagQuery(p) if permission >= 2 => {
                let tag = self
                    .block_entity_tag(p.pos)
                    .unwrap_or(horizon_core::nbt::Tag::End);
                self.send_guest_tag_query(conn, p.transaction, tag);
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
            S::PickItemFromBlock(p) => self.handle_guest_pick_block(conn, p),
            S::PickItemFromEntity(p) => self.handle_guest_pick_entity(conn, p),
            _ => {}
        }
    }

    fn handle_guest_player_command(&mut self, conn: u32, gi: usize, p: play::PlayerCommand) {
        match p.action {
            // ServerboundPlayerCommandPacket OPEN_INVENTORY: the ridden
            // mount's inventory (`HasCustomInventoryScreen`).
            5 => {
                self.as_guest(conn, |g| {
                    // HasCustomInventoryScreen: a tamed mount's horse
                    // inventory, or a chest boat's chest.
                    if !g.open_ridden_mount_menu() {
                        g.open_ridden_chest_boat();
                    }
                });
            }
            6 => self.lan_start_gliding(conn),
            // STOP_SLEEPING: `stopSleepInBed(false, true)`.
            0 => self.wake_guest(gi, false, true),
            // START_RIDING_JUMP: the mount's handleStartJump.
            3 => {
                self.lan_start_riding_jump(conn, p.data);
            }
            // STOP_RIDING_JUMP: AbstractHorse and Camel handleStopJump do
            // nothing, and a nautilus' dash is not stopped this way.
            4 => {}
            // START_SPRINTING and STOP_SPRINTING: the hub has set the sprint
            // and sends the packet on when it changed it.
            1 | 2 => {
                let Some(host) = self.lan.as_ref() else {
                    return;
                };
                let guest = &host.hub.guests[gi];
                let (uuid, name) = (guest.uuid, guest.name.clone());
                self.as_guest(conn, |g| {
                    g.native_player_sprint(uuid, &name, p.action == 1);
                });
            }
            _ => {}
        }
    }

    // ServerboundResourcePackPacket in play: `resource_pack_status_v2` hears the answer
    // even after death; `resource_pack_status` only while the player lives, as it always
    // did (a declined server.properties required pack is handled on the connection).
    fn handle_guest_pack_status(
        &mut self,
        conn: u32,
        gi: usize,
        r: horizon_protocol::packets::configuration::ResourcePackResponse,
    ) {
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

    fn send_guest_tag_query(&mut self, conn: u32, transaction: i32, tag: horizon_core::nbt::Tag) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub
            .send_to(conn, &C::TagQuery(play::TagQuery { transaction, tag }));
    }

    // handlePickItemFromBlock: a block within the block reach plus 1, its
    // data only with infinite materials.
    fn handle_guest_pick_block(&mut self, conn: u32, p: play::PickItemFromBlock) {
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
    fn handle_guest_pick_entity(&mut self, conn: u32, p: play::PickItemFromEntity) {
        self.guest_pick_item(conn, true, [0; 3], p.id, |g| {
            g.within_entity_range(p.id)
                .then(|| g.pick_result_of(p.id))
                .flatten()
        });
        self.guest_pick_avatar_profile(conn, p.id, p.include_data);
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
