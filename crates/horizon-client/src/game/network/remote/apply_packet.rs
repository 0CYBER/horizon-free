//! `apply_packet`: one play packet from the server, applied to the window's game.

use super::*;

mod chat;
mod combat;
mod entities;
mod inventory;
mod metadata;
mod transition;
mod world;

/// The players a server can make the client keep; a whole network's list is a few thousand.
pub(super) const MOST_PLAYERS: usize = 8192;
/// The cooldown groups a server can make the client keep: it names them, and each tick reads them all.
pub(super) const MOST_REMOTE_COOLDOWNS: usize = 4096;

/// Leaves out what no display name or skin needs.
fn drop_long_properties(entries: &mut [horizon_protocol::packets::play::PlayerInfo]) {
    for e in entries {
        e.properties
            .retain(|p| p.value.len() + p.signature.as_ref().map_or(0, String::len) <= 32 << 10);
    }
}

impl Game<'_> {
    pub(super) fn apply_packet_body(&mut self, packet: C) -> Result<()> {
        self.observe_client_packet(&packet);
        // An entity's row starts and ends where the packet puts in or drops the entity itself: a
        // mod told that one leaves (`client_entity_leave`) still reads the old row.
        if !matches!(packet, C::AddEntity(_) | C::RemoveEntities(_))
            && let Some(r) = self.remote.as_mut()
        {
            r.entity_mirror.apply(&packet);
        }
        match packet {
            // ClientCommonPacketListenerImpl.handlePing runs on the game
            // thread, after all preceding packets (especially teleports).
            C::Ping(p) => self.send(S::Pong(p)),
            // The server's next generation of mod registries: all of it or the connection.
            C::CustomPayload(p) if p.channel == horizon_client::datapack_net::CHANNEL => {
                horizon_client::datapack_net::accept_chunk(&p.data)?;
            }
            // The server's synced data maps after a `/reload`.
            C::CustomPayload(p) if p.channel == horizon_client::data_maps_net::CHANNEL => {
                if let Some(remote) = &mut self.remote
                    && let Some(bytes) = remote.data_map_transfer.push(&p.data)?
                {
                    self.install_remote_data_maps(&bytes)?;
                }
            }
            C::CustomPayload(p)
                if p.channel == horizon_client::lan::commands::selector_sync::CHANNEL =>
            {
                self.receive_selector_tokens(&p.data)?;
            }
            // Another level's world: its open, its packets and its close (`viewed_worlds`).
            C::CustomPayload(p) if p.channel == horizon_protocol::viewed_levels::CHANNEL => {
                self.viewed_levels_payload(&p.data)?;
            }
            // Private custom recipe-book settings and placement protocol.
            C::CustomPayload(p)
                if p.channel == horizon_client::recipe_book::settings_sync::CHANNEL =>
            {
                self.remote_book_settings(&p.data);
            }
            // The synced attachments of a holder the server shows the window.
            C::CustomPayload(p) if p.channel == horizon_protocol::attachment_sync::CHANNEL => {
                self.remote_attachment_sync(&p.data);
            }
            // The local player's exhaustion, which vanilla's health packet omits.
            C::CustomPayload(p) if p.channel == horizon_protocol::exhaustion_sync::CHANNEL => {
                match horizon_protocol::exhaustion_sync::decode(&p.data) {
                    Ok(exhaustion) => {
                        if let Some(r) = self.remote.as_mut() {
                            r.exhaustion = Some(exhaustion);
                        }
                        if let Some(player) = self.player.as_mut() {
                            player.health.food.exhaustion = exhaustion;
                        }
                    }
                    Err(e) => log::debug!("Horizon: a bad exhaustion sync: {e}"),
                }
            }
            // The exact head yaw of entities, where the vanilla rotation packets carry
            // a byte: applied as `RotateHead` applies its byte, but without the loss.
            C::CustomPayload(p) if p.channel == horizon_protocol::head_rotation_sync::CHANNEL => {
                match horizon_protocol::head_rotation_sync::decode(&p.data) {
                    Ok(message) => {
                        if let Some(r) = self.remote.as_mut() {
                            for head in message.heads {
                                r.head_lerps.insert(head.id, (head.yaw, 3));
                            }
                        }
                    }
                    Err(e) => log::debug!("Horizon: a bad head rotation sync: {e}"),
                }
            }
            // A mod-declared general entity paired by the server.
            C::CustomPayload(p) if p.channel == horizon_protocol::general_entity::CHANNEL => {
                self.remote_general_entity(&p.data);
            }
            C::CustomPayload(p) if p.channel == horizon_protocol::player_displacement::CHANNEL => {
                self.remote_player_displacement(&p.data)?;
            }
            // A mod menu type's block and its mod's bytes, just before the
            // menu's `OpenScreen`.
            C::CustomPayload(p) if p.channel == horizon_protocol::menu_extra::CHANNEL => {
                self.receive_menu_extra(&p.data);
            }
            C::CustomPayload(p) if horizon_client::lan::recipes::viewer_channel(&p.channel) => {
                self.remote_recipe_viewer(&p.channel, &p.data);
            }
            // An anvil cost the data-slot short cannot hold, after that short.
            C::CustomPayload(p) if p.channel == horizon_protocol::anvil_cost::CHANNEL => {
                self.remote_anvil_wide_cost(&p.data);
            }
            // A mod menu's changed data slots whole, before their shorts.
            C::CustomPayload(p) if p.channel == horizon_protocol::menu_data::CHANNEL => {
                self.receive_menu_data(&p.data);
            }
            // The server's recipes its native mods asked to send.
            C::CustomPayload(p) if p.channel == horizon_client::lan::recipes::CONTENT_CHANNEL => {
                self.remote_recipe_content(&p.data);
            }
            // The passages of the chunks the server shows the window.
            C::CustomPayload(p) if p.channel == horizon_protocol::passage_sync::CHANNEL => {
                self.remote_passage_sync(&p.data);
            }
            // Per-map mod data synced alongside map updates.
            C::CustomPayload(p) if p.channel == horizon_protocol::map_custom_data::CHANNEL => {
                self.remote_map_custom_data(&p.data);
            }
            // PingDebugMonitor.onPongReceived.
            C::PongResponse(p) => {
                let delay = self.debug_millis() - p.time;
                self.debug_charts.ping.log(delay);
            }
            // handleDebugSample: DebugScreenOverlay.logRemoteSample.
            C::DebugSample(p) => self.debug_charts.log_remote_sample(&p.sample, p.kind),
            // handleDebugEvent: ClientDebugSubscriber.pushEvent.
            C::DebugEvent(p) => {
                self.debug_subscriber
                    .push_event(self.world.game_time, &p.event);
            }
            // handleDebugBlockValue: ClientDebugSubscriber.updateBlock.
            C::DebugBlockValue(p) => {
                self.debug_subscriber
                    .update_block(self.world.game_time, p.pos, &p.update);
            }
            // handleDebugChunkValue: ClientDebugSubscriber.updateChunk.
            C::DebugChunkValue(p) => {
                self.debug_subscriber
                    .update_chunk(self.world.game_time, p.pos, &p.update);
            }
            // handleDebugEntityValue: the update lands only for an entity
            // the level holds (level.getEntity(id) != null there).
            C::DebugEntityValue(p) => {
                let present = p.entity_id == self.own_entity_id()
                    || self.remote.as_ref().is_some_and(|r| {
                        r.entities.contains_key(&p.entity_id)
                            || r.level_players.contains_key(&p.entity_id)
                    });
                if present {
                    self.debug_subscriber.update_entity(
                        self.world.game_time,
                        p.entity_id,
                        &p.update,
                    );
                }
            }
            C::Login(p) => self.apply_login_packet(p)?,
            C::Respawn(p) => self.apply_respawn_packet(p),
            C::PlayerPosition(p) => self.remote_teleport(&p)?,
            C::PlayerRotation(p) => self.remote_rotation(&p),
            C::PlayerLookAt(p) => self.remote_look_at(&p),
            // ClientCommonPacketListenerImpl.handlePostEffects.
            C::PostEffects(p) => self.post_effects = p.effects,
            C::SetCamera(p) => self.remote_set_camera(p.camera_id),
            C::LevelChunkWithLight(p) => self.remote_chunk(&p, None),
            C::LightUpdate(p) => self.remote_light_update(&p),
            C::ChunksBiomes(p) => self.remote_chunks_biomes(&p),
            // `poll_remote` forgets a run of them at once.
            C::ForgetLevelChunk(p) => {
                self.forget_packet_columns(&mut [(p.pos[0], p.pos[1])].into_iter().collect());
                // handleForgetLevelChunk: ClientDebugSubscriber.dropChunk.
                self.debug_subscriber.drop_chunk(p.pos);
            }
            // ClientPacketListener.handleChunkBatchStart.
            C::ChunkBatchStart(_) => {
                if let Some(r) = self.remote.as_mut() {
                    r.chunk_batch.on_batch_start();
                }
            }
            // ClientPacketListener.handleChunkBatchFinished: fold the batch
            // in and answer with the calculator's desired rate.
            C::ChunkBatchFinished(p) => {
                let chunks_per_tick = self
                    .remote
                    .as_mut()
                    .map_or(64.0, |r| r.chunk_batch.on_batch_finished(p.size));
                self.send(S::ChunkBatchReceived(play::ChunkBatchReceived {
                    chunks_per_tick,
                }));
            }
            C::BlockUpdate(p) => self.server_block(p.pos, p.state),
            C::AddTransientBlock(p) => self.add_transient_block(p.pos, p.state),
            // ClientPacketListener.handleBlockDestruction: another player's crack.
            C::BlockDestruction(p) => {
                self.destroy_block_progress(p.id, p.pos, i32::from(p.progress));
                self.client_break_progress(p.id, p.pos, i32::from(p.progress));
            }
            C::SectionBlocksUpdate(p) => {
                for (pos, state) in super::super::remote_chunks::section_blocks(&p) {
                    self.server_block(pos, state);
                }
            }
            C::BlockChangedAck(p) => self.end_predictions(p.sequence),
            // Level.blockEvent on the client level: the block's triggerEvent
            // runs on the client's copy of whatever is at pos (a piston's
            // moveBlocks builds the moving block entities it animates, a note
            // block plays); what it doesn't handle reaches the client copy of
            // the block entity (chest lids, shulker boxes).
            C::BlockEvent(p) => self.apply_block_event_packet(&p)?,
            // ClientLevel.levelEvent: LevelEventHandler, as this client's own
            // level plays them (particles and sounds: a spawner's burst, bone
            // meal, waxing, a block broken by someone else).
            // ClientPacketListener.handleLevelEvent: a global one is heard
            // from anywhere (ClientLevel.globalLevelEvent).
            C::LevelEvent(p) if p.global => self.global_level_event_sound(p.kind, p.pos),
            C::LevelEvent(p) => {
                if self.splash_sound(p.kind, p.pos) {
                    self.level_event_at(p.kind, p.pos, p.data);
                }
            }
            C::LevelParticles(p) => self.remote_level_particles(&p),
            C::Explode(p) => self.remote_explode(&p),
            C::Sound(p) => {
                if let Some(name) = self.remote_sound_name(&p.sound)
                    && !self.pvp_mutes_sound(&name)
                {
                    let at = [
                        f64::from(p.x) / 8.0,
                        f64::from(p.y) / 8.0,
                        f64::from(p.z) / 8.0,
                    ];
                    let mut sound = LevelSound::new(&name, at, p.volume, p.pitch);
                    if let Ok(source) = usize::try_from(p.source)
                        && let Some(source) = mod_api::SoundSource::ALL.get(source)
                    {
                        sound.source = *source;
                    }
                    self.play_client_level_sound(sound, p.seed);
                }
            }
            C::SoundEntity(p) => {
                if let Some(name) = self.remote_sound_name(&p.sound)
                    && !self.pvp_mutes_sound(&name)
                {
                    let mut sound = LevelSound::new(&name, [0.0; 3], p.volume, p.pitch);
                    sound.emitter = Some(p.id as u32);
                    if let Ok(source) = usize::try_from(p.source)
                        && let Some(source) = mod_api::SoundSource::ALL.get(source)
                    {
                        sound.source = *source;
                    }
                    self.play_client_level_sound(sound, p.seed);
                }
            }
            C::StopSound(p) => self
                .audio
                .stop_sounds(p.sound.as_deref(), p.source.map(|s| s as usize)),
            C::AddEntity(p) => self.apply_add_entity_packet(&p),
            C::RemoveEntities(p) => self.apply_remove_entities_packet(&p),
            C::MoveEntityPos(play::MoveEntityPos(m))
            | C::MoveEntityPosRot(play::MoveEntityPosRot(m))
            | C::MoveEntityRot(play::MoveEntityRot(m)) => self.apply_move_entity_packet(&m),
            C::EntityPositionSync(p) => self.apply_entity_position_sync_packet(p),
            C::TeleportEntity(p) if self.remote_teleport_vehicle(&p) => {
                self.entity_section_moved_id(p.id as u32);
            }
            C::TeleportEntity(p) => self.apply_teleport_entity_packet(&p),
            C::SetPassengers(p) => self.remote_set_passengers(p.vehicle, &p.passengers),
            // ClientPacketListener.handleEntityLinkPacket: who holds a mob's
            // lead (this player, another player, a mob or a fence knot), for
            // the rope.
            C::SetEntityLink(p) => self.apply_set_entity_link_packet(&p),
            C::MoveVehicle(p) => self.remote_move_vehicle_and_file(p.position, p.yaw, p.pitch),
            C::MoveMinecartAlongTrack(p) => self.remote_move_minecart(p),
            // ClientPacketListener.handleRotateMob: lerpHeadTo(yHeadRot, 3).
            C::RotateHead(p) => {
                if let Some(r) = self.remote.as_mut() {
                    let yaw = horizon_protocol::buf::unpack_degrees(p.head_yaw);
                    r.head_lerps.insert(p.id, (yaw, 3));
                }
            }
            C::SetEntityData(p) => self.apply_set_entity_data_packet(&p),
            // ClientPacketListener.handleSetEquipment: what a mob or another
            // player holds and wears (EquipmentSlot ordinals).
            C::SetEquipment(p) => self.apply_set_equipment_packet(p),
            C::TakeItemEntity(p) => self.apply_take_item_entity_packet(&p),
            // ClientPacketListener.handleSetEntityMotion: knockback on this player.
            C::SetEntityMotion(p) if self.remote.as_ref().is_some_and(|r| r.entity_id == p.id) => {
                if let Some(pl) = self.player.as_mut() {
                    pl.velocity = Vec3::new(p.velocity[0], p.velocity[1], p.velocity[2]);
                }
            }
            // The same packet for another entity: Entity.lerpMotion.
            C::SetEntityMotion(p) => self.remote_motion(p.id, p.velocity),
            // ClientPacketListener.handleAddEntityMotion: the impulse added to this player's motion.
            C::AddEntityMotion(p) if self.remote.as_ref().is_some_and(|r| r.entity_id == p.id) => {
                if let Some(pl) = self.player.as_mut() {
                    pl.velocity = Vec3::new(
                        pl.velocity.x + p.impulse[0],
                        pl.velocity.y + p.impulse[1],
                        pl.velocity.z + p.impulse[2],
                    );
                }
            }
            // And to another entity's.
            C::AddEntityMotion(p) => self.remote_add_motion(p.id, p.impulse),
            // ClientPacketListener.handleProjectilePowerPacket: the power a
            // hurting projectile accelerates by, sent bundled with its motion.
            C::ProjectilePower(p) => {
                super::super::remote_projectiles::remote_projectile_power(
                    &mut self.creatures.projectiles,
                    p.id,
                    p.power,
                );
            }
            // ClientPacketListener.handleDamageEvent: LivingEntity.handleDamageEvent
            // jolts the walk animation and restarts the hurt flash, and the
            // hurt player's own client plays its hurt sound (`Player.getHurtSound`:
            // the damage type's effects) at `getSoundVolume` and
            // `(random.nextFloat() - random.nextFloat()) * 0.2F + 1.0F` from
            // the entity's own random, not `getVoicePitch`. The server's sound
            // packet reaches every other player around, never this one (#4149),
            // and that copy is played at `getVoicePitch`, 1.0.
            // This player's own hurt tilt and flash come from the server too
            // (sent to the player itself): its own moves never hurt it.
            C::DamageEvent(p) => self.apply_damage_event_packet(&p),
            C::HurtAnimation(p) => self.apply_hurt_animation_packet(&p),
            C::EntityEvent(p) => self.apply_entity_event_packet(&p),
            C::Animate(p) => self.remote_animate(p.id, p.action),
            // ClientPacketListener.handleSwingAnimation: the entity swings
            // (LivingEntity.swing, which a swing in its first half ignores).
            C::SwingAnimation(p) => {
                let hand = if p.hand == 1 { Hand::Off } else { Hand::Main };
                let animation = horizon_client::first_person::SwingAnimation {
                    kind: p.kind.clamp(0, 255) as u8,
                    duration: p.duration,
                };
                if self.remote.as_ref().is_some_and(|r| r.entity_id == p.id) {
                    self.swing_hand(hand, animation);
                } else if let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32) {
                    m.swing_hand_modified(hand == Hand::Off, animation);
                }
            }
            // The player's own instances: its maximum health (the hearts the
            // HUD draws and the health it may hold), reach, speed and so on.
            // Then the received health again, which the old maximum clamped.
            C::UpdateAttributes(p) if self.remote.as_ref().is_some_and(|r| r.entity_id == p.id) => {
                let nameplate = self.remote_nameplate_values(&p.values);
                let max_health = self.remote_attribute_value("minecraft:max_health", &p.values);
                if let Some(r) = self.remote.as_mut() {
                    r.own_synced.max_health |= max_health.is_some();
                }
                self.apply_own_attributes(p.values);
                if let Some(m) = self.player_model.as_mut() {
                    if let Some(value) = nameplate.name_tag {
                        m.set_name_tag_distance(value);
                    }
                    if let Some(value) = nameplate.below_name {
                        m.set_below_name_distance(value);
                    }
                }
                self.apply_remote_health();
            }
            C::UpdateAttributes(p) => self.remote_mob_attributes(p.id, &p.values),
            C::UpdateMobEffect(p) => self.remote_effect(&p),
            C::RemoveMobEffect(p) => self.remote_remove_effect(&p),
            C::ChangeDifficulty(p) => {
                self.ui.difficulty = p.difficulty.clamp(0, 3) as u8;
                self.level.difficulty_locked = p.locked;
                self.remote_world_options_difficulty(self.ui.difficulty, p.locked);
            }
            C::GameRuleValues(p) => self.remote_world_options_rules(p.entries),
            // ClientPacketListener.handleSetHealth: LocalPlayer.hurtTo.
            C::SetHealth(p) => self.apply_set_health_packet(&p),
            // ClientPacketListener.handlePlayerCombatEnter /
            // handlePlayerCombatEnd: empty handlers.
            C::PlayerCombatEnter(_) | C::PlayerCombatEnd(_) => {}
            C::PlayerCombatKill(p) => self.apply_player_combat_kill_packet(p)?,
            C::TrackedWaypoint(p) => self.handle_waypoint(&p),
            C::SetExperience(p) => {
                self.experience = Experience {
                    level: p.level,
                    progress: p.progress,
                    total: p.total,
                    score: self.experience.score,
                }
            }
            // ClientPacketListener.handleSetTime / ClientClockManager.handleUpdates:
            // advance all clocks to the packet's game time before applying its
            // (possibly partial) updates. Tracks may also use non-default clocks.
            C::SetTime(p) => {
                self.world.game_time = p.game_time;
                self.remote_clock_tick();
                if let Some(r) = self.remote.as_mut() {
                    for clock in p.clocks {
                        if r.registries
                            .name("minecraft:world_clock", clock.clock)
                            .is_some()
                        {
                            r.clocks.insert(clock.clock, clock);
                        }
                    }
                    self.world.day_time = r.clock_time(r.default_clock);
                }
            }
            C::GameEvent(p) => self.apply_game_event_packet(&p),
            C::PlayerAbilities(p) => {
                self.creative = p.flags & 8 != 0;
                if let Some(r) = self.remote.as_mut() {
                    r.abilities = Some(p);
                }
                self.apply_remote_abilities();
            }
            // ClientPacketListener.handleSetHeldSlot: a hotbar slot only, and the
            // carried index stays, so the next tick answers with SetCarriedItem.
            C::SetHeldSlot(p) => {
                if (0..9).contains(&p.slot) {
                    self.selected = p.slot as usize;
                }
            }
            C::ContainerSetContent(p) => self.apply_container_set_content_packet(p),
            C::ContainerSetSlot(p) => self.apply_container_set_slot_packet(p),
            C::SetCursorItem(p) => {
                let stack = self.to_stack(&p.item);
                self.tutorial_get_item(stack.as_ref());
                self.carried = stack;
            }
            C::SetPlayerInventory(p) => self.apply_set_player_inventory_packet(p),
            C::ContainerSetData(p) if self.open_menu_name(p.container) == "minecraft:lectern" => {
                self.remote_lectern_page(i32::from(p.value));
            }
            C::ContainerSetData(p) if self.remote_station_open(p.container) => {
                self.remote_station_data(usize::try_from(p.id).unwrap_or(usize::MAX), p.value);
            }
            C::ContainerSetData(p)
                if self.open_menu_name(p.container) == horizon_client::containers::JUKEBOX_MENU =>
            {
                if p.id == 0
                    && let Some(r) = self.remote.as_mut()
                {
                    r.menu.playlist_position = i32::from(p.value);
                }
            }
            C::ContainerSetData(p) if self.native_screen_data(p.container, p.id, p.value) => {}
            C::ContainerSetData(p) => self.apply_container_set_data_packet(&p),
            C::OpenScreen(p) => self.remote_open_screen(p),
            C::MountScreenOpen(p) => self.remote_open_mount(p),
            C::UpdateRecipes(p) => self.remote_recipe_properties(p),

            C::RecipeBookAdd(p) => self.remote_recipe_book_add(p),
            C::RecipeBookRemove(p) => self.remote_recipe_book_remove(p),
            C::RecipeBookSettings(p) => self.remote_recipe_book_settings(p),
            C::PlaceGhostRecipe(p) => self.remote_ghost_recipe(p),
            C::MerchantOffers(p) => self.remote_merchant_offers(p),
            // ClientPacketListener.handleContainerClose: the window id is not checked.
            C::ContainerClose(_) => self.remote_client_side_close_container(),
            C::TagQuery(p) => self.answer_tag_query(p.transaction, p.tag),
            C::Unknown(id, data)
                if id == horizon_protocol::ids::play::clientbound::COMMAND_SUGGESTIONS =>
            {
                self.handle_command_suggestions(&data);
            }
            C::CustomChatCompletions(p) => {
                // ClientPacketListener.handleCustomChatCompletions.
                if let Some(r) = self.remote.as_mut() {
                    horizon_client::command::modify_custom_completions(
                        &mut r.custom_completions,
                        horizon_client::command::CustomCompletionAction::from_id(p.action),
                        &p.entries,
                    );
                    self.ui.registries.custom_completions = r.custom_completions.clone();
                }
            }
            C::UpdateTags(p) => self.remote_update_tags(&p),
            C::Commands(p) => {
                let tree = horizon_client::command::network::from_packet(
                    &p,
                    horizon_client::command::vanilla::dispatcher(),
                );
                // The chat's tree follows the server's now; a mod's commands
                // go into it again (`chat_tree_for`).
                let chat_tree = self.chat_tree_for(Some(&tree));
                if let Some(r) = self.remote.as_mut() {
                    r.chat_tree = chat_tree;
                    r.chat_tree_received = true;
                }
            }
            C::Cooldown(p) => {
                // ClientPacketListener.handleItemCooldown: the server starts
                // (or confirms) a group's cooldown; 0 ends it.
                let group: Arc<str> = Arc::from(p.group.as_str());
                if p.duration == 0 {
                    self.cooldowns.remove(&group);
                } else if self.cooldowns.len() < MOST_REMOTE_COOLDOWNS
                    || self.cooldowns.is_on_cooldown(&group)
                {
                    self.cooldowns.add(group, p.duration);
                }
            }
            // ClientPacketListener.handleGameTestHighlightPos.
            C::GameTestHighlightPos(p) => self.highlight_test_pos(p.absolute, p.relative),
            // ClientPacketListener.handleTestInstanceBlockStatus.
            C::TestInstanceBlockStatus(p) => {
                self.block_editor_status(remote_text(&p.status), p.size);
            }
            C::SystemChat(p) => self.apply_system_chat_packet(p),
            C::PlayerChat(p) => self.apply_player_chat_packet(p)?,
            C::DisguisedChat(p) => self.apply_disguised_chat_packet(p),
            C::DeleteChat(p) => self.handle_delete_chat(&p.signature)?,
            C::PlayerInfoUpdate(p) => self.apply_player_info_update_packet(p),
            C::PlayerInfoRemove(p) => self.apply_player_info_remove_packet(p),
            C::TabList(p) => {
                // handleTabListCustomisation: empty text clears it.
                let text = |t: &Tag| {
                    let json = horizon_client::scoreboard::tag_to_json(t);
                    let text = horizon_client::scoreboard::comp_text(&json);
                    text.spans
                        .iter()
                        .any(|span| !span.text.is_empty())
                        .then_some(text)
                };
                self.tab_list.header = text(&p.header);
                self.tab_list.footer = text(&p.footer);
            }
            C::InitializeBorder(p) => {
                let b = &mut self.border;
                b.set_center([p.center_x, p.center_z]);
                if p.lerp_time > 0 {
                    b.lerp_between(p.old_size, p.new_size, p.lerp_time);
                } else {
                    b.set_size(p.new_size);
                }
                b.set_absolute_max_size(p.absolute_max_size);
                b.warning_distance = p.warning_blocks;
                b.warning_time = p.warning_time;
            }
            C::SetBorderCenter(p) => self.border.set_center([p.x, p.z]),
            C::SetBorderLerpSize(p) => {
                self.border
                    .lerp_between(p.old_size, p.new_size, p.lerp_time)
            }
            C::SetBorderSize(p) => self.border.set_size(p.size),
            C::SetBorderWarningDelay(p) => self.border.warning_time = p.delay,
            C::SetBorderWarningDistance(p) => self.border.warning_distance = p.blocks,
            C::SetObjective(p) => self.remote_objective(p)?,
            C::SetDisplayObjective(p) => {
                // DisplaySlot ids: list, sidebar, below_name, then the team sidebars.
                let slot = match p.slot {
                    0 => "list".to_owned(),
                    2 => "below_name".to_owned(),
                    n @ 3..=18 => format!(
                        "sidebar.team.{}",
                        horizon_client::text::COLORS[(n - 3) as usize].1
                    ),
                    _ => "sidebar".to_owned(),
                };
                self.score.receive_display_objective(slot, p.objective);
            }
            C::SetScore(p) => {
                let board = &mut self.score.board;
                if board.objective(&p.objective).is_some() {
                    let s = board.score_mut(&p.owner, &p.objective);
                    s.value = p.score;
                    s.display = p
                        .display
                        .as_ref()
                        .map(horizon_client::scoreboard::tag_to_json);
                    s.number_format = p.number_format.as_ref().map(number_format);
                }
            }
            C::ResetScore(p) => match &p.objective {
                Some(o) => self.score.board.reset_one(&p.owner, o),
                None => self.score.board.reset_all(&p.owner),
            },
            C::SetPlayerTeam(p) => self.remote_team(p)?,
            C::SetSimulationDistance(p) => {
                if let Some(r) = self.remote.as_mut() {
                    r.simulation_distance = p.distance;
                }
            }
            C::SetChunkCacheRadius(p) => self.set_remote_chunk_cache_radius_body(p.distance),
            C::SetChunkCacheCenter(p) => {
                if let Some(r) = self.remote.as_mut() {
                    // ClientChunkCache.updateViewCenter: moving the view centre only
                    // shifts Storage's range window without dropping cached columns.
                    r.chunk_center = (p.x, p.z);
                    self.sync_client_chunk_window();
                }
            }
            C::BlockEntityData(p) => self.remote_block_entity_packet(p),
            C::OpenSignEditor(p) => self.remote_open_sign_editor(p),
            C::OpenBook(p) => self.remote_open_book(p.hand),
            // handleSetSpawn: ClientLevel.setRespawnData, which spawn compasses point at.
            C::SetDefaultSpawnPosition(p) => self.apply_set_default_spawn_position_packet(p),
            C::ServerData(p) => {
                if let Some(r) = self.remote.as_mut()
                    && let Some(enforced) = r.session.legacy_secure_chat_enforcement()
                    && r.enforces_secure_chat != enforced
                {
                    r.enforces_secure_chat = enforced;
                    r.chat_validators.clear();
                }
                self.remote_server_data(p.icon.as_deref());
            }
            C::MapItemData(p) => self.remote_map_item_data(&p),
            // handleTickingState / handleTickingStep: the level's TickRateManager.
            C::TickingState(p) => {
                self.clock.set_rate(p.rate);
                self.clock.set_frozen(p.frozen);
            }
            C::TickingStep(p) => self.clock.set_frozen_ticks_to_run(p.steps),
            C::UpdateAdvancements(p) => self.remote_advancements(p),
            // handleAwardStats: StatsCounter.setValue for each.
            C::AwardStats(p) => self.apply_award_stats_packet(p),
            // ClientPacketListener.setActionBarText, setTitleText,
            // setSubtitleText, setTitlesAnimation and handleTitlesClear.
            C::BossEvent(p) => self.apply_boss_event(&p),
            C::SetActionBarText(p) => self.titles.set_overlay(remote_text(&p.text), false),
            C::SetTitleText(p) => self.titles.set_title(remote_text(&p.text)),
            C::SetSubtitleText(p) => self.titles.set_subtitle(remote_text(&p.text)),
            C::SetTitlesAnimation(p) => self.titles.set_times(p.fade_in, p.stay, p.fade_out),
            // ClientCommonPacketListenerImpl.handleShowDialog / handleClearDialog.
            C::ShowDialog(p) => self.show_play_dialog(&p.dialog),
            C::ClearDialog(_) => self.clear_dialog(),
            // ClientPacketListener.handleLowDiskSpaceWarning.
            C::LowDiskSpaceWarning(_) => horizon_client::chunk_io::report_low_disk_space(),
            C::ClearTitles(p) => {
                self.titles.clear();
                if p.value {
                    self.titles.reset_times();
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// The spawn to keep from a packet received in `level`. This level's border and
/// terrain say nothing about another level's, so a spawn there stays as sent; the
/// server sends it again when the player enters its level.
fn received_spawn(
    border: &horizon_core::geometry::border::BorderGeometry,
    level: &str,
    spawn: &play::GlobalPos,
    motion_blocking: impl Fn(i32, i32) -> i32,
) -> [i32; 3] {
    if spawn.dimension != level {
        return spawn.pos;
    }
    border_adjusted_spawn(border, spawn.pos, motion_blocking)
}

/// `Level.getWorldBorderAdjustedRespawnData` for a block position: inside the border it
/// stands; outside, it becomes the border-centre column --
/// `BlockPos.containing(centerX, 0, centerZ)`, each centre floored -- at its
/// MOTION_BLOCKING height (`motion_blocking` is `Level.getHeight` there: the loaded
/// column's heightmap height, or the dimension minimum Y where that column is not loaded).
fn border_adjusted_spawn(
    border: &horizon_core::geometry::border::BorderGeometry,
    pos: [i32; 3],
    motion_blocking: impl Fn(i32, i32) -> i32,
) -> [i32; 3] {
    if border.is_within_bounds(f64::from(pos[0]), f64::from(pos[2]), 0.0) {
        return pos;
    }
    let center = border.center();
    let x = center[0].floor() as i32;
    let z = center[1].floor() as i32;
    [x, motion_blocking(x, z), z]
}

#[cfg(test)]
mod tests {
    use super::{border_adjusted_spawn, received_spawn};
    use horizon_client::worldborder::WorldBorder;

    /// A small border here moves this level's spawn, never another level's.
    #[test]
    fn a_spawn_in_another_level_ignores_this_levels_border() {
        let mut border = WorldBorder::default();
        border.set_center([0.5, 0.5]);
        border.set_size(20.0);
        let kept = |dimension: &str| {
            let spawn = horizon_protocol::packets::play::GlobalPos {
                dimension: dimension.into(),
                pos: [500, 70, -900],
            };
            received_spawn(border.geometry(), "minecraft:overworld", &spawn, |_, _| 64)
        };
        assert_eq!(kept("minecraft:the_nether"), [500, 70, -900]);
        assert_eq!(kept("minecraft:overworld"), [0, 64, 0]);
    }

    /// `ClientLevel.setRespawnData`: a default spawn inside the border is stored as sent;
    /// outside it, the border-centre column at its MOTION_BLOCKING height -- the loaded
    /// centre's height, or the dimension minimum Y (-64) where that column is not loaded.
    /// The centre (-10.5, 20.9) floors to (-11, 20), not the truncated (-10, 20).
    #[test]
    fn a_default_spawn_outside_the_border_moves_to_the_centre() {
        let mut border = WorldBorder::default();
        border.set_center([-10.5, 20.9]);
        border.set_size(100.0);
        let border = border.geometry();

        assert_eq!(
            border_adjusted_spawn(border, [0, 64, 0], |_, _| panic!("inside: no lookup")),
            [0, 64, 0]
        );
        assert_eq!(
            border_adjusted_spawn(border, [39, 64, 0], |_, _| panic!("inside: no lookup")),
            [39, 64, 0]
        );
        assert_eq!(
            border_adjusted_spawn(border, [1000, 64, 1000], |x, z| {
                assert_eq!((x, z), (-11, 20));
                77
            }),
            [-11, 77, 20]
        );
        assert_eq!(
            border_adjusted_spawn(border, [40, 64, 0], |_, _| -64),
            [-11, -64, 20]
        );
    }
}
