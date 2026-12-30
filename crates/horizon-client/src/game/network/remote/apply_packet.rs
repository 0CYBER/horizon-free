//! `apply_packet`: one play packet from the server, applied to the window's game.

use super::*;
use mod_api::{ClientEntityLeaveReason, DimensionTransitionCause};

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
            C::Login(p) => {
                // Another login takes the level it had.
                self.tell_client_level_entities_leave();
                // A client's parts, from the tags it plays with.
                if let Err(e) = self.bind_parts() {
                    log::warn!("Horizon: {e}");
                }
                // Configuration's tags, over the block ids the parts just bound.
                self.install_remote_tags();
                if let Some(bytes) = self
                    .remote
                    .as_mut()
                    .and_then(|r| r.initial_data_maps.take())
                {
                    self.install_remote_data_maps(&bytes)?;
                }
                self.refresh_render_visibility();
                self.test_highlights.clear();
                // A new level (and, on a fresh connection, a new subscriber):
                // the values go, and the requested set is re-sent on tick.
                self.debug_subscriber.clear();
                self.forget_synced_recipes();
                self.level.hardcore = p.hardcore;
                self.ui.death_time = 0;
                // handleLogin: startWaitingForNewLevel with Reason.OTHER, which
                // replaces ServerReconfigScreen.
                if let Some(r) = self.remote.as_mut() {
                    r.reconfiguring = None;
                    r.abilities = None;
                    r.last_input = 0;
                    r.was_sprinting = false;
                    r.attachments.clear();
                    r.general_entities.clear();
                    r.viewed.clear();
                    r.inventory_extra_slots.clear();
                    r.inventory_extra_geometry_rev = r.inventory_extra_geometry_rev.wrapping_add(1);
                    // A new ClientPacketListener owns a fresh clock manager.
                    r.clocks.clear();
                    r.clock_game_time = 0;
                    self.world.game_time = 0;
                    // ...and fresh chat state: its nextChatIndex is 0, so a
                    // backend switch that logs in again without reconfiguring
                    // counts its chat from 0 too.
                    r.next_chat_index = 0;
                    r.signatures = Default::default();
                    r.chat_validators.clear();
                    r.chat_sessions.clear();
                }
                // handleLogin makes a new MultiPlayerGameMode (carried index 0) and a
                // new LocalPlayer (slot 0, no effects, riding nothing: the server
                // pairs a vehicle again with ClientboundSetPassengersPacket).
                self.selected = 0;
                self.drawn_swing = Default::default();
                self.cooldowns = Default::default();
                self.shield_cooldown = 0;
                self.stats = Default::default();
                // handleLogin's new ClientLevel owns the maps; a Respawn carries them over.
                self.maps.forget_level();
                self.mining = None;
                self.potions.effects.clear();
                self.riding = None;
                if let Some(player) = self.player.as_mut() {
                    player.entity_id = p.player_id;
                }
                if let Some(r) = self.remote.as_mut() {
                    r.carried.set(Some(0));
                    r.destroying = None;
                    r.destroying_item = None;
                    r.is_destroying = false;
                    r.destroy_delay = 0;
                    r.stop_mining = false;
                    r.input = Default::default();
                    r.pending_keys.clear();
                    r.flash_on_set_health = false;
                    r.own_synced = Default::default();
                    r.exhaustion = None;
                    // handleLogin makes a new ClientLevel: its predictions count from 0.
                    r.sequence = 0;
                    // handleLogin: the new LocalPlayer starts at tickCount 0.
                    r.own_tick_count = 0;
                    r.hurt_feedback_tick = None;
                    r.own_invisible = false;
                    r.own_glowing = false;
                    r.own_on_fire = false;
                    r.own_pose = None;
                    r.online_mode = p.online_mode;
                    r.levels.clone_from(&p.levels);
                    r.enforces_secure_chat = p.enforces_secure_chat;
                    r.entity_id = p.player_id;
                    r.local_entity_silent = false;
                    // handleLogin: the new LocalPlayer is the camera.
                    r.camera = None;
                    self.spectated_camera_last.set(None);
                    r.logged_in = true;
                    r.view_distance = p.chunk_radius;
                    r.simulation_distance = p.simulation_distance;
                    r.show_death_screen = p.show_death_screen;
                    r.reduced_debug_info = p.reduced_debug_info;
                    r.do_limited_crafting = p.limited_crafting;
                }
                if let Some(player) = self.player.as_mut() {
                    player.health.food.exhaustion = 0.0;
                }
                // handleLogin: a server that doesn't enforce secure chat warns once a connection.
                self.insecure_chat
                    .logged_in(self.connection_has_server_data());
                self.add_insecure_chat_toast();
                self.bind_local_player_residency();
                self.refresh_debug_renderers();
                // LocalPlayer.setReducedDebugInfo always rebuilds, also on a second login.
                self.debug_entries.invalidate();
                self.streaming.radius = self.streaming_render_distance(Some(p.chunk_radius));

                // handleLogin: startWaitingForNewLevel(.., Reason.OTHER).
                self.enter_remote_dimension(
                    &p.spawn,
                    false,
                    horizon_client::level_loading::Reason::Other,
                );
                // No ClientInformation here: the configuration phase sent it,
                // and ClientPacketListener.broadcastClientInformation sends it
                // again only when an option changes it.
                self.remote_chat_login();
                if let Some(remote) = &mut self.remote {
                    remote
                        .level_load
                        .set_transition_cause(DimensionTransitionCause::Login);
                    let profile = remote.profile;
                    self.native_client_player_logging_in(p.player_id, profile);
                }
            }
            C::Respawn(p) => {
                if (self.remote.as_ref()).is_some_and(|r| r.level != p.spawn.dimension) {
                    self.tell_client_level_entities_leave();
                }
                self.ui.death_time = 0;
                // The new LocalPlayer copies reduced debug info through its setter.
                self.debug_entries.invalidate();
                let old_player = self.remote.as_ref().map(|r| (r.entity_id, r.profile));
                if let Some((_, uuid)) = old_player {
                    self.forget_entity_initialization(Holder::Player(uuid));
                }
                if let Some(r) = self.remote.as_ref() {
                    self.audio.remove_sound_entity(r.entity_id as u32);
                }
                // A new player, without effects (the server sends them
                // again) and with no item in use.
                self.potions.effects.clear();
                // Every synced attachment but the player's is sent again; the viewed
                // levels go or stay with the level entered (`enter_respawn_level`).
                if let Some(r) = self.remote.as_mut() {
                    r.attachments
                        .retain(|holder, _| matches!(holder, Holder::Player(_)));
                }
                self.using = None;
                self.end_mod_use();
                // handleRespawn's new LocalPlayer has an empty `ItemCooldowns`: the hotbar
                // draws no cooldown left from before, on a death or a change of level.
                self.drawn_swing = Default::default();
                self.cooldowns = Default::default();
                self.shield_cooldown = 0;
                // After a death (no KEEP_ENTITY_DATA) the new LocalPlayer
                // rides nothing: the server pairs a vehicle again with its
                // passengers. A dimension change keeps the vehicle it travels in.
                if p.keep & 2 == 0 {
                    if let Some((old_id, _)) = old_player {
                        self.detach_replaced_rider(old_id);
                    } else {
                        self.riding = None;
                    }
                    // KEEP_ENTITY_DATA copies the old player's synched data
                    // (its shared flags, its score) to the new one; without it they reset.
                    self.experience.score = 0;
                    if let Some(r) = self.remote.as_mut() {
                        r.own_invisible = false;
                        r.own_glowing = false;
                        r.own_on_fire = false;
                        r.own_pose = None;
                        r.local_entity_silent = false;
                        r.last_input = 0;
                        r.sent_movement.set(r.sent_movement.get().released());
                        r.was_sprinting = false;
                    }
                }
                // handleRespawn compares the levels' keys: a mod's level is
                // its own dimension even where `Dim` has no name for it.
                let dimension_changed = self
                    .remote
                    .as_ref()
                    .is_some_and(|r| r.level != p.spawn.dimension);
                let died = self.screen == Screen::Dead
                    || self
                        .player
                        .as_ref()
                        .is_some_and(|m| m.health.health() <= 0.0);
                let reason = horizon_client::level_loading::reason_for_respawn(
                    died,
                    &p.spawn.dimension,
                    self.dim.id(),
                );
                if dimension_changed {
                    horizon_client::spans::startup::arm("dimension.change");
                }
                // handleRespawn makes a new ClientLevel for another dimension
                // key (a proxy's server switch too): its predictions count from 0.
                if let Some(r) = self.remote.as_mut()
                    && r.level != p.spawn.dimension
                {
                    r.sequence = 0;
                }
                self.portals.respawn_attributes.respawn(p.keep & 1 != 0);
                // The level being left, for `level_loading_screen`. A replay draws no
                // loading screen, so there is none to ask about.
                let left = self
                    .remote
                    .as_ref()
                    .filter(|_| {
                        dimension_changed
                            && !self.replay.playing()
                            && mod_api::__private::listened(mod_api::HookId::LevelLoadingScreen)
                    })
                    .map(|r| r.level.clone());
                self.enter_respawn_level(&p, reason);
                // handleRespawn adds the new LocalPlayer after what the kept
                // level holds; a new level holds nothing yet.
                let before = self
                    .mobs
                    .iter()
                    .map(|m| m.id)
                    .chain(self.boats.iter().map(|b| b.id))
                    .collect();
                if let Some(r) = self.remote.as_mut() {
                    let cause = if died {
                        DimensionTransitionCause::DeathRespawn
                    } else {
                        DimensionTransitionCause::Travel
                    };
                    r.level_load.set_transition_cause(cause);
                    r.ticked_before_player = before;
                }
                // A travel into a viewed level swaps worlds with no screen to ask about.
                if let Some(left) = left
                    && self
                        .remote
                        .as_ref()
                        .is_some_and(|r| r.level_load.is_active())
                {
                    let cause = if died {
                        DimensionTransitionCause::DeathRespawn
                    } else {
                        DimensionTransitionCause::Travel
                    };
                    let mut cancel = false;
                    self.native_level_loading_screen(
                        &left,
                        &p.spawn.dimension,
                        Self::dimension_transition_reason(reason),
                        cause,
                        &mut cancel,
                    );
                    if cancel && let Some(r) = self.remote.as_mut() {
                        r.level_load.hide_screen();
                    }
                }
                if dimension_changed {
                    // LevelExtractor.setLevel: a new level drops the highlights.
                    self.test_highlights.clear();
                    let (music, _) = self.situational_music();
                    self.music.stop_playing(music.as_ref(), &mut self.audio);
                }
                self.set_screen(Screen::Playing);
                if let Some(r) = self.remote.as_mut() {
                    r.death_message = None;
                    r.health = (20.0, 20, 5.0);
                    r.exhaustion = None;
                    r.own_synced = Default::default();
                    // handleRespawn: the new LocalPlayer is the camera and starts at tickCount 0.
                    r.camera = None;
                    self.spectated_camera_last.set(None);
                    r.own_tick_count = 0;
                    r.hurt_feedback_tick = None;
                }
                if let Some(player) = self.player.as_mut() {
                    player.health.food.exhaustion = 0.0;
                }
                self.capture(true);
                if let Some((old_id, uuid)) = old_player {
                    self.native_client_player_clone(
                        old_id,
                        self.own_entity_id(),
                        uuid,
                        died,
                        dimension_changed,
                    );
                }
            }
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
                self.forget_remote_columns(&mut [(p.pos[0], p.pos[1])].into_iter().collect(), true);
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
            C::BlockEvent(p) => {
                if self.client_mod_block_event(Self::native_client_level, &p) {
                    return Ok(());
                }
                let pos = horizon_core::position::BlockPos::new(p.pos[0], p.pos[1], p.pos[2]);
                let triggered = self.with_level(|b, level, ticks| {
                    b.client_block_event(level, ticks, pos, i32::from(p.b0), i32::from(p.b1))
                });
                self.moving_pistons_stale = true;
                self.process_level_events()?;
                if !triggered {
                    let state = self.world.block(p.pos[0], p.pos[1], p.pos[2]);
                    let block = &self.res.facts().get(state).name;
                    let named = self.remote.as_ref().and_then(|r| {
                        r.builtin
                            .get("minecraft:block")?
                            .name(p.block)
                            .map(str::to_owned)
                    });
                    if named.as_deref() == Some(&**block) {
                        self.block_entity_event(p.pos, i32::from(p.b0), i32::from(p.b1));
                    }
                }
            }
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
            C::AddEntity(p) => {
                let kind = self
                    .remote
                    .as_ref()
                    .and_then(|r| {
                        r.builtin
                            .get("minecraft:entity_type")?
                            .name(p.kind)
                            .map(str::to_owned)
                    })
                    .unwrap_or_default();
                // ClientPacketListener.createEntityFromPacket: a player
                // whose UUID has no player-info entry yet is refused before
                // anything is removed, sounded or spawned. The gate is the
                // roster entry alone (`tab_players`, vanilla's
                // `playerInfoMap`): a known-but-unlisted player still spawns.
                // A recording strips other profiles and randomizes the spawn UUID.
                // Only its own synthetic session can use that UUID alone: the
                // nameless level player below wears its default skin, off the list.
                if kind == "minecraft:player"
                    && !self.replay.owns_session()
                    && self
                        .remote
                        .as_ref()
                        .is_some_and(|r| !r.tab_players.contains_key(&p.uuid))
                {
                    log::warn!(
                        "Server attempted to add player prior to sending player info (Player id {})",
                        horizon_protocol::crypto::uuid_string(p.uuid)
                    );
                    return Ok(());
                }
                // EntityLookup.add: an entity whose UUID another one holds never gets its id,
                // so no later packet finds it (SetPassengers seats the others without it).
                // ClientLevel.addEntity has removed the id's old entity by then.
                // shortcut: vanilla's copy still ticks and collides in its section, unseen;
                // keep it apart from `entities` if a server ever relies on that.
                if self
                    .remote
                    .as_ref()
                    .is_some_and(|r| r.uuid_taken(p.id, p.uuid))
                {
                    log::warn!(
                        "Duplicate entity UUID {}: {kind} {}",
                        horizon_protocol::crypto::uuid_string(p.uuid),
                        p.id
                    );
                    if self.tracks_remote_entity(p.id) {
                        let reason = ClientEntityLeaveReason::Replaced;
                        self.tell_client_entities_leave(&[p.id], reason);
                        self.drop_remote_entities(&[p.id]);
                    }
                    return Ok(());
                }
                // ClientLevel.addEntity removes the entity that had the id.
                self.tell_client_entities_leave(&[p.id], ClientEntityLeaveReason::Replaced);
                self.audio.remove_sound_entity(p.id as u32);
                let rotation =
                    [p.yaw, p.pitch, p.head_yaw].map(horizon_protocol::buf::unpack_degrees);
                if let Some(r) = self.remote.as_mut() {
                    r.entity_mirror.apply(&C::AddEntity(p.clone()));
                    // ClientLevel.addEntity: an id it holds already is removed
                    // and added again, after the player.
                    r.ticked_before_player.remove(&(p.id as u32));
                    // A new entity looks its PlayerInfo up afresh, taking a
                    // snapshot right away so same-frame PlayerInfoRemove (NPCs)
                    // does not drop its skin before rendering.
                    if kind == "minecraft:player" {
                        match r.skin_textures.get(&p.uuid) {
                            Some(textures) => {
                                r.level_player_textures.insert(p.id, textures.clone());
                            }
                            None => {
                                r.level_player_textures.remove(&p.id);
                            }
                        }
                        r.level_players.insert(p.id, p.uuid);
                        // ClientLevel.addEntity: a player entity whose
                        // PlayerInfo the client holds is a seen player.
                        if r.tab_players.contains_key(&p.uuid) {
                            r.seen_players.insert(p.uuid);
                        }
                        // createEntityFromPacket: the player takes the profile of its list entry.
                        match r.players.get(&p.uuid) {
                            Some(name) => r.level_player_names.insert(p.id, name.clone()),
                            None => r.level_player_names.remove(&p.id),
                        };
                    } else {
                        r.level_players.remove(&p.id);
                        r.level_player_names.remove(&p.id);
                        r.level_player_textures.remove(&p.id);
                    }
                }
                // Entity.getTeam: a mob is on a team by its UUID, a player by
                // its profile name (`Game::scoreboard_name`).
                self.persist.uuids.insert(
                    p.id as u32,
                    horizon_client::lan::playerdata::uuid_ints(p.uuid),
                );
                let holder = if kind == "minecraft:player" {
                    Holder::Player(p.uuid)
                } else {
                    Holder::Entity(p.id as u32)
                };
                // An accepted AddEntity can replace an id without RemoveEntities.
                // Retire the old general row before binding the new entity's data.
                if let Some(r) = self.remote.as_mut()
                    && r.general_entities.remove(p.id)
                {
                    r.attachments.remove(&Holder::Entity(p.id as u32));
                }
                let previous_kind = self
                    .entity_initialization
                    .constructing_kind
                    .replace((p.id as u32, kind.clone()));
                // Entity constructor fires EntityEvent.Size before EntityConstructing.
                let constructed_size = self.native_client_entity_constructing_size(p.id, &kind);
                self.initialize_entity(holder, &kind);
                let replace = self.tracks_remote_entity(p.id);
                self.spawn_entity(p.id, p.uuid, &kind, p.position, rotation);
                if let Some(r) = self.remote.as_mut() {
                    if let Some(tracked) = r.entities.get_mut(&p.id) {
                        tracked.spawn_data = p.data;
                    }
                    r.cart_lerps.remove(&p.id);
                    r.lerps.remove(&p.id);
                }
                if !self.spawn_remote_object(
                    p.id,
                    &kind,
                    p.position,
                    (rotation[0], rotation[1], rotation[2]),
                    p.data,
                ) {
                    self.spawn_added_projectile(&p, &kind, (rotation[0], rotation[1]), replace);
                }
                self.store_client_entity_size(p.id, constructed_size);
                // Entity.recreateFromPacket: objects must exist before applying motion.
                self.remote_motion(p.id, p.velocity);
                if self.minecart_improvements()
                    && self.carts.iter().any(|c| c.id == p.id as u32)
                    && let Some(r) = self.remote.as_mut()
                {
                    r.cart_lerps.insert(p.id, CartLerp::new());
                }
                let turned = Some((rotation[0], rotation[1]));
                self.move_remote_text_display(p.id, Some(p.position), turned);
                self.move_remote_interaction(p.id, p.position);
                self.entity_initialization.constructing_kind = previous_kind;
            }
            C::RemoveEntities(p) => {
                self.tell_client_entities_leave(&p.ids, ClientEntityLeaveReason::Removed);
                self.drop_remote_entities(&p.ids);
            }
            C::MoveEntityPos(play::MoveEntityPos(m))
            | C::MoveEntityPosRot(play::MoveEntityPosRot(m))
            | C::MoveEntityRot(play::MoveEntityRot(m)) => {
                // handleMoveEntity: the delta counts from the position codec's
                // base, which then moves to the delta's end.
                let base = self
                    .remote
                    .as_ref()
                    .and_then(|r| r.entities.get(&m.id))
                    .map(|t| t.codec_base);
                let Some(base) = base else { return Ok(()) };
                // VecDeltaCodec.decode: each step's position from the last.
                let path = m.delta.as_ref().map(|d| match d {
                    play::VecDelta::Linear(_) => Path::Linear(d.end(base)),
                    play::VecDelta::Stepped(steps, start_immediately) => {
                        let mut at = base;
                        Path::Stepped(
                            steps
                                .iter()
                                .map(|(delta, ticks)| {
                                    at = play::VecDelta::apply(at, *delta);
                                    (at, *ticks)
                                })
                                .collect(),
                            *start_immediately,
                        )
                    }
                });
                let rotation = m.rotation.map(|(y, x)| {
                    (
                        horizon_protocol::buf::unpack_degrees(y),
                        horizon_protocol::buf::unpack_degrees(x),
                    )
                });
                if let (Some(path), Some(t)) = (
                    &path,
                    self.remote.as_mut().and_then(|r| r.entities.get_mut(&m.id)),
                ) {
                    t.codec_base = path.end();
                }
                self.remote_move_entity_and_file(m.id, path, rotation, m.on_ground);
            }
            C::EntityPositionSync(p) => {
                let path = match p.path {
                    play::PositionPath::Linear(at) => Path::Linear(at),
                    play::PositionPath::Stepped(steps, immediate) => {
                        Path::Stepped(steps, immediate)
                    }
                };
                // handleEntityPositionSync: the position codec's base is set.
                if let Some(t) = self.remote.as_mut().and_then(|r| r.entities.get_mut(&p.id)) {
                    t.codec_base = path.end();
                }
                if let Some(r) = self.remote.as_mut() {
                    r.head_lerps.insert(p.id, (p.head_yaw, 3));
                }
                self.remote_position_sync_and_file(p.id, path, p.yaw, p.pitch, p.on_ground);
            }
            C::TeleportEntity(p) if self.remote_teleport_vehicle(&p) => {
                self.entity_section_moved_id(p.id as u32);
            }
            C::TeleportEntity(p) => {
                let base = self
                    .remote
                    .as_ref()
                    .and_then(|r| r.entities.get(&p.id))
                    .map_or([0.0; 3], |t| t.position);
                let rel = |bit: i32, i: usize| {
                    if p.relatives & bit != 0 {
                        base[i] + p.position[i]
                    } else {
                        p.position[i]
                    }
                };
                let position = [
                    rel(play::relative::X, 0),
                    rel(play::relative::Y, 1),
                    rel(play::relative::Z, 2),
                ];
                // setValuesFromPositionPacket: interpolated, unless too far.
                self.move_entity(
                    p.id,
                    Some(Path::Linear(position)),
                    Some((p.yaw, p.pitch)),
                    p.on_ground,
                    MovePacket::Teleport,
                );
                self.entity_section_moved_id(p.id as u32);
            }
            C::SetPassengers(p) => self.remote_set_passengers(p.vehicle, &p.passengers),
            // ClientPacketListener.handleEntityLinkPacket: who holds a mob's
            // lead (this player, another player, a mob or a fence knot), for
            // the rope.
            C::SetEntityLink(p) => {
                let me = self.remote.as_ref().map(|r| r.entity_id);
                use horizon_client::mobs::leash::Holder;
                let holder = match p.dest {
                    0 => None,
                    d if Some(d) == me => Some(Holder::Player),
                    d => match self.remote_knots.get(&(d as u32)) {
                        Some(&block) => Some(Holder::Knot(block)),
                        // Not a known knot yet: kept by id until the knot
                        // arrives (game/network/remote_objects.rs).
                        None if self.boats.iter().any(|b| b.id == d as u32) => {
                            Some(Holder::Boat(d as u32))
                        }
                        None => Some(Holder::Mob(d as u32)),
                    },
                };
                if let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.source as u32) {
                    m.extra.leash = holder;
                } else if let Some(i) = self.boats.iter().position(|b| b.id == p.source as u32) {
                    self.boats.update(i, |b| {
                        // A leashed boat or raft (AbstractBoat is Leashable).
                        b.leash = holder;
                    });
                }
            }
            C::MoveVehicle(p) => self.remote_move_vehicle_and_file(p.position, p.yaw, p.pitch),
            C::MoveMinecartAlongTrack(p) => self.remote_move_minecart(p),
            // ClientPacketListener.handleRotateMob: lerpHeadTo(yHeadRot, 3).
            C::RotateHead(p) => {
                if let Some(r) = self.remote.as_mut() {
                    let yaw = horizon_protocol::buf::unpack_degrees(p.head_yaw);
                    r.head_lerps.insert(p.id, (yaw, 3));
                }
            }
            C::SetEntityData(p) => {
                if let Some(r) = self.remote.as_mut() {
                    for (index, _, value) in &p.values {
                        if let (4, Value::Bool(silent)) = (index, value) {
                            if p.id == r.entity_id {
                                r.local_entity_silent = *silent;
                            }
                            if let Some(t) = r.entities.get_mut(&p.id) {
                                t.silent = *silent;
                            }
                        }
                        if let (
                            horizon_protocol::general_entity::PICKABLE_DATA,
                            Value::Bool(pickable),
                        ) = (*index, value)
                        {
                            r.general_entities.set_pickable(p.id, *pickable);
                        }
                    }
                }
                // Nothing below adds or removes a mob, so one lookup serves the whole packet.
                let mob_at = self.remote_mob_slot(p.id);
                // Entity.DATA_SHARED_FLAGS_ID, DATA_CUSTOM_NAME and
                // DATA_CUSTOM_NAME_VISIBLE: server NPCs and holograms rely on
                // these instead of saved NBT.
                if let Some(m) = mob_at.map(|i| &mut self.mobs[i]) {
                    for (index, _, value) in &p.values {
                        match (index, value) {
                            (0, Value::Byte(flags)) => {
                                m.invisible = flags & 0x20 != 0;
                                m.glowing = flags & 0x40 != 0;
                            }
                            (2, Value::OptText(name)) => {
                                let text = name.as_ref().map(horizon_client::entity_nbt::name_text);
                                m.custom_name =
                                    text.as_ref().map(horizon_client::text::Text::plain);
                                m.custom_name_text = text;
                            }
                            (2, Value::Text(name)) => {
                                let text = horizon_client::entity_nbt::name_text(name);
                                m.custom_name = Some(text.plain());
                                m.custom_name_text = Some(text);
                            }
                            (3, Value::Bool(visible)) => m.name_visible = *visible,
                            _ => {}
                        }
                    }
                }
                if let Some((_, _, Value::Byte(flags))) = p.values.iter().find(|v| v.0 == 0)
                    && let Some(r) = self.remote.as_mut()
                    && r.entities.contains_key(&p.id)
                {
                    if flags & 0x40 != 0 {
                        r.glowing.insert(p.id);
                    } else {
                        r.glowing.remove(&p.id);
                    }
                }
                // `VehicleEntity`'s synched hurt counters (DATA_ID_HURT,
                // DATA_ID_HURTDIR, DATA_ID_DAMAGE): the wobble a hurt
                // minecart or boat shows on this client. A server's
                // `hurtServer` sets them, so they arrive here, not with
                // the damage event.
                if let Some(i) = self.carts.iter().position(|c| c.id == p.id as u32) {
                    self.carts.update(i, |c| {
                        for (index, _, value) in &p.values {
                            match (index, value) {
                                (8, Value::Int(t)) => c.hurt_time = *t,
                                (9, Value::Int(d)) => c.hurt_dir = *d,
                                (10, Value::Float(d)) => c.damage = *d,
                                _ => {}
                            }
                        }
                    });
                } else if let Some(i) = self.boats.iter().position(|b| b.id == p.id as u32) {
                    self.boats.update(i, |b| {
                        for (index, _, value) in &p.values {
                            match (index, value) {
                                (8, Value::Int(t)) => b.hurt_time = *t,
                                (9, Value::Int(d)) => b.hurt_dir = *d,
                                (10, Value::Float(d)) => b.damage = *d,
                                _ => {}
                            }
                        }
                    });
                }
                self.remote_mob_data(mob_at, &p.values);
                if let Some(m) = mob_at.map(|i| &mut self.mobs[i])
                    && m.species() == horizon_client::mobs::Species::Creeper
                {
                    for (index, _, value) in &p.values {
                        match (index, value) {
                            // Creeper.DATA_SWELL_DIR, DATA_IS_POWERED, DATA_IS_IGNITED.
                            (16, Value::Int(dir)) => m.extra.counter = *dir,
                            (17, Value::Bool(powered)) => m.extra.charged = *powered,
                            (18, Value::Bool(ignited)) => m.extra.flag = *ignited,
                            _ => {}
                        }
                    }
                }
                if let Some(m) = mob_at.map(|i| &mut self.mobs[i]) {
                    for (index, _, value) in &p.values {
                        match (index, value) {
                            // Entity.DATA_TICKS_FROZEN: isFullyFrozen shakes it.
                            (7, Value::Int(ticks)) => m.ticks_frozen = *ticks,
                            // Strider.DATA_SUFFOCATING (after AgeableMob's two
                            // and DATA_BOOST_TIME): a cold strider shakes.
                            (19, Value::Bool(cold))
                                if m.species() == horizon_client::mobs::Species::Strider =>
                            {
                                m.extra.flag = *cold;
                            }
                            _ => {}
                        }
                    }
                }
                // LivingEntity.DATA_LIVING_ENTITY_FLAGS: for another player
                // too, remote_mob_data's apply reads index 8 above.
                let mannequin =
                    mob_at.is_some_and(|i| &*self.mobs[i].kind.id == "minecraft:mannequin");
                let other = mannequin
                    || self.remote.as_ref().is_some_and(|r| {
                        r.level_players.contains_key(&p.id) && r.entity_id != p.id
                    });
                // LivingEntity.onSyncedDataUpdated(SLEEPING_POS_ID): another
                // player lies down in their bed (drawn lying in it), or gets up.
                if other {
                    for (index, _, value) in &p.values {
                        if let (14, Value::OptPos(bed)) = (index, value) {
                            let code = bed.map_or(0, |b| self.bed_facing(b));
                            let at = bed.and_then(|head| self.sleeping_position(head));
                            if let Some(m) = mob_at.map(|i| &mut self.mobs[i]) {
                                m.extra.ints[1] = code;
                                if bed.is_some() {
                                    // setPosToBed leaves the server's position alone
                                    // when the client's bed has no sleep shape.
                                    if let Some(at) = at {
                                        m.position = at;
                                        m.previous = at;
                                    }
                                    m.head_pitch = 0.0;
                                    m.previous_head_pitch = 0.0;
                                }
                            }
                        }
                        // Avatar.DATA_PLAYER_MAIN_HAND (HumanoidArm: 0 left, 1
                        // right): the arm a swing of the main hand moves.
                        if let (15, Value::Id(arm)) = (index, value)
                            && let Some(m) = mob_at.map(|i| &mut self.mobs[i])
                        {
                            m.extra.main_hand_left = *arm == 0;
                        }
                        // Avatar.DATA_PLAYER_MODE_CUSTOMISATION: the skin layers
                        // the player shows (PlayerModelPart bits).
                        if let (16, Value::Byte(bits)) = (index, value)
                            && let Some(m) = mob_at.map(|i| &mut self.mobs[i])
                        {
                            m.extra.hidden_model_parts = !(*bits as u8) & 0x7F;
                        }
                    }
                }
                // LivingEntity.onSyncedDataUpdated(SLEEPING_POS_ID): this
                // player lies down in the bed, or gets up.
                if self.remote.as_ref().is_some_and(|r| r.entity_id == p.id) {
                    for (index, _, value) in &p.values {
                        match (index, value) {
                            (14, Value::OptPos(bed)) => {
                                if bed.is_some() && self.sleeping.is_none() {
                                    self.sleep_timer = 0;
                                }
                                self.sleeping = *bed;
                                if let Some(head) = *bed {
                                    // LivingEntity.onSyncedDataUpdated(SLEEPING_POS_ID): setPosToBed.
                                    let at = self.sleeping_position(head);
                                    if let Some(pl) = self.player.as_mut() {
                                        if let Some(at) = at {
                                            pl.position = at;
                                        }
                                        pl.velocity = Vec3::ZERO;
                                        pl.pitch = 0.0;
                                    }
                                    if let Some(at) = at {
                                        self.previous_position = at;
                                        self.drop_local_position_base();
                                    }
                                    self.pitch = 0.0;
                                    self.snap_player_model_rotation();
                                }
                            }
                            // Entity.DATA_SHARED_FLAGS_ID's sprinting bit: the
                            // server stops the sprint after a hit's extra
                            // knockback (the flag only, as assignValues sets
                            // it: the speed modifier and wasSprinting stay).
                            // Its invisible bit (Entity.isInvisible): the
                            // Invisibility effect's, or a plugin's that hides
                            // the real body under a pose (arismoko/horizon#3788).
                            // Its glowing bit: the Glowing tag's or effect's, for
                            // the outline of the player's own body (#18838).
                            (0, Value::Byte(flags)) => {
                                if let Some(pl) = self.player.as_mut() {
                                    pl.sprinting = flags & 0x08 != 0;
                                    // Entity.DATA_SHARED_FLAGS_ID's fall-flying
                                    // bit (0x80, `Entity.setSharedFlag(7, ...)`):
                                    // `LivingEntity.updateFallFlying` clears the
                                    // glide on the server only and `LocalPlayer`
                                    // never ends one itself, so this packet is
                                    // the glide's own end. Applied when it is
                                    // handled — the frame's poll, before its
                                    // ticks — as ClientPacketListener does, so a
                                    // clear that arrives mid-tick lets that tick
                                    // keep its glide travel (#7616).
                                    pl.fall_flying = flags & -128 != 0;
                                }
                                let on_fire = flags & 0x01 != 0;
                                if let Some(r) = self.remote.as_mut() {
                                    r.own_invisible = flags & 0x20 != 0;
                                    r.own_glowing = flags & 0x40 != 0;
                                    let was_on_fire =
                                        std::mem::replace(&mut r.own_on_fire, on_fire);
                                    // The server put the fire out: the
                                    // window's countdown ends with it.
                                    if was_on_fire
                                        && !on_fire
                                        && let Some(pl) = self.player.as_mut()
                                    {
                                        pl.fire_ticks = pl.fire_ticks.min(0);
                                    }
                                }
                            }
                            // Entity.DATA_AIR_SUPPLY_ID and
                            // Player.DATA_PLAYER_ABSORPTION_ID: the bubbles
                            // and golden hearts the server's player has.
                            (1, Value::Int(air)) => {
                                if let Some(pl) = self.player.as_mut() {
                                    pl.air = *air;
                                }
                            }
                            // Entity.DATA_TICKS_FROZEN: the server's count of the
                            // powder snow freeze, which the client's own copy reads
                            // for the frost overlay, the frozen hearts and the
                            // shiver of its third-person model (#11217).
                            (7, Value::Int(ticks)) => {
                                if let Some(pl) = self.player.as_mut() {
                                    pl.ticks_frozen = *ticks;
                                }
                            }
                            // LivingEntity.DATA_ARROW_COUNT_ID and DATA_STINGER_COUNT_ID.
                            (12, Value::Int(count)) => {
                                if let Some(r) = self.remote.as_mut() {
                                    r.own_arrows = *count;
                                }
                            }
                            (13, Value::Int(count)) => {
                                if let Some(r) = self.remote.as_mut() {
                                    r.own_stingers = *count;
                                }
                            }
                            // Entity.DATA_POSE: kept for the third-person body until the next
                            // pose packet or a change of the local pose replaces it.
                            (6, Value::Id(pose)) => {
                                let local = self.player.as_ref().map(|p| p.pose);
                                if let (Some(r), Some(local)) = (self.remote.as_mut(), local) {
                                    r.own_pose = Some((crate::pose::Pose::from_id(*pose), local));
                                }
                            }
                            (19 | 20, Value::Id(v)) => {
                                if let Some(r) = self.remote.as_mut() {
                                    r.own_shoulders[usize::from(*index == 20)] =
                                        (*v > 0).then(|| (*v - 1).clamp(0, 4));
                                }
                            }
                            (17, Value::Float(amount)) => {
                                if let Some(pl) = self.player.as_mut() {
                                    let _ = pl.internal_set_absorption(*amount);
                                }
                            }
                            (18, Value::Int(score)) => self.experience.score = *score,
                            // LivingEntity.DATA_LIVING_ENTITY_FLAGS: the server
                            // starts or stops this player's use, as an axe that
                            // disables the raised shield does (Player.disableShield's
                            // stopUsingItem). LocalPlayer.onSyncedDataUpdated.
                            (8, Value::Byte(flags)) => {
                                let selected = self.selected;
                                let using = self.using;
                                self.using = synced_local_use(using, *flags, selected, |slot| {
                                    self.stack_in(slot).is_some()
                                });
                                // onSyncedDataUpdated's useItemRemaining: getUseDuration,
                                // without startUsingItem's event.
                                if using.is_none()
                                    && let Some((slot, _)) = self.using
                                    && let Some(stack) = self.stack_in(slot).cloned()
                                {
                                    self.use_duration = self.use_duration(&stack);
                                    self.use_start = super::super::using_item::UseStart::of(stack);
                                }
                            }
                            // Entity.DATA_NO_GRAVITY_ID: the server body stops falling, and so does this one.
                            (5, Value::Bool(no_gravity)) => {
                                if let Some(pl) = self.player.as_mut() {
                                    pl.no_gravity = *no_gravity;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                // Entity.DATA_SHARED_FLAGS_ID's crouching and sprinting bits:
                // another player's crouch (the model and Entity.isDiscrete's
                // name tag), and the dust a runner raises. A mannequin crouches
                // by its pose (remote_mob_data's DATA_POSE).
                if (mannequin
                    || self
                        .remote
                        .as_ref()
                        .is_some_and(|r| r.level_players.contains_key(&p.id)))
                    && let Some(m) = mob_at.map(|i| &mut self.mobs[i])
                {
                    for (index, _, value) in &p.values {
                        if let (0, Value::Byte(flags)) = (index, value) {
                            if !mannequin {
                                m.extra.crouching = flags & 2 != 0;
                            }
                            m.extra.sprinting = flags & 8 != 0;
                        }
                    }
                }
                // Entity.DATA_NO_GRAVITY_ID for a dropped item: read before
                // the loop so a spawn carrying both the stack and the flag
                // keeps the flag whatever order they arrive in.
                let item_no_gravity = p.values.iter().find_map(|v| match v {
                    (5, _, Value::Bool(flag)) => Some(*flag),
                    _ => None,
                });
                for (index, _, value) in &p.values {
                    // Entity.DATA_NO_GRAVITY: Entity.isNoGravity for dropped
                    // items (or pending items whose stack has not arrived yet).
                    if *index == 5
                        && let Value::Bool(no_gravity) = value
                    {
                        if let Some(d) = self.dropped.iter_mut().find(|d| d.id == p.id as u32) {
                            d.no_gravity = *no_gravity;
                        } else if let Some(pending) = self
                            .remote
                            .as_mut()
                            .and_then(|r| r.pending_items.get_mut(&p.id))
                        {
                            pending.no_gravity = *no_gravity;
                        }
                    }
                    if *index == ITEM_ENTITY_ITEM
                        && let Value::Item(stack) = value
                    {
                        self.remote_item_data(p.id, stack, item_no_gravity);
                    }
                    // ExperienceOrb.DATA_VALUE (the icon's size).
                    if *index == 8
                        && let Value::Int(v) = value
                        && let Some(o) = self.orbs.iter_mut().find(|o| o.id == p.id as u32)
                    {
                        o.value = *v;
                    }
                }
                self.remote_object_data(p.id, &p.values);
                self.remote_projectile_data(p.id, &p.values);
                self.remote_dragon_data(p.id, &p.values);
                self.native_client_entity_data_size(p.id, &p.values);
            }
            // ClientPacketListener.handleSetEquipment: what a mob or another
            // player holds and wears (EquipmentSlot ordinals).
            C::SetEquipment(p) => {
                self.remote_object_equipment(p.id, &p.slots);
                let items: Vec<(u8, Option<Arc<str>>, Option<ItemStack>)> = p
                    .slots
                    .iter()
                    .map(|(slot, stack)| {
                        (
                            *slot,
                            stack
                                .as_ref()
                                .filter(|s| s.count > 0)
                                .map(|s| self.item_name(s.item)),
                            self.to_stack(stack),
                        )
                    })
                    .collect();
                // CrossbowItem.isCharged: the main hand's `charged_projectiles`
                // (AvatarRenderer.getArmPose holds a loaded crossbow up).
                let charged = p.slots.iter().find(|(slot, _)| *slot == 0).map(|(_, s)| {
                    s.as_ref().is_some_and(|s| {
                        matches!(
                            s.component(horizon_protocol::item::component::CHARGED_PROJECTILES),
                            Some(horizon_protocol::item::Component::Stacks(list))
                                if !list.is_empty()
                        )
                    })
                });
                if let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32) {
                    if let Some(charged) = charged
                        && &*m.kind.id == "minecraft:player"
                    {
                        m.extra.charged = charged;
                    }
                    for (slot, item, stack) in items {
                        let stack = stack.or_else(|| {
                            item.filter(|item| &**item != "minecraft:air")
                                .map(|item| ItemStack::new(&item, 1))
                        });
                        m.set_equipment_stack(slot as usize, stack);
                    }
                }
            }
            C::TakeItemEntity(p) => {
                if !self.is_logical_server()
                    && mod_api::__private::listened(mod_api::HookId::ClientTakeItemEntity)
                    && let Some(collected) = self.entity(p.item as u32)
                {
                    let collector = self.entity(p.player as u32);
                    self.native_client_take_item_entity(collected, collector, p.amount);
                }
                // ClientPacketListener.handleTakeItemEntity: the pickup sound at
                // the orb, item or arrow, whoever collects it (the server sends
                // none); an entity this client doesn't track sounds at this player.
                let orb_at = self
                    .orbs
                    .iter()
                    .find(|o| o.id == p.item as u32)
                    .map(|o| o.position);
                let orb = orb_at.is_some();
                let item = self.dropped.iter().find(|d| d.id == p.item as u32);
                let shot = self
                    .creatures
                    .projectiles
                    .iter()
                    .find(|s| s.id == p.item as u32);
                let shot = shot.map(|s| s.position).or_else(|| {
                    self.tridents
                        .iter()
                        .find(|t| t.id == p.item as u32)
                        .map(|t| t.position)
                });
                let at = match (item, shot) {
                    (Some(d), _) => Some([d.position.x, d.position.y, d.position.z]),
                    (None, Some(s)) => Some([s.x, s.y, s.z]),
                    (None, None)
                        if self
                            .remote
                            .as_ref()
                            .is_some_and(|r| r.entity_id == p.player) =>
                    {
                        self.eye_position()
                    }
                    (None, None) => None,
                };
                // `ClientPacketListener.random`, the listener's own stream: a
                // pickup pitch is never a draw of the level's.
                if let Some(o) = orb_at {
                    let mut r = horizon_client::random_source::create();
                    let pitch = (r.next_float() - r.next_float()) * 0.35 + 0.9;
                    self.audio.play(
                        "minecraft:entity.experience_orb.pickup",
                        Some([o.x, o.y, o.z]),
                        0.1,
                        pitch,
                    );
                } else if let Some(at) = at {
                    let mut r = horizon_client::random_source::create();
                    let pitch = (r.next_float() - r.next_float()) * 1.4 + 2.0;
                    self.audio
                        .play("minecraft:entity.item.pickup", Some(at), 0.2, pitch);
                }
                // ItemPickupParticle toward the collector (this player, another one or a mob).
                let collector = if self
                    .remote
                    .as_ref()
                    .is_some_and(|r| r.entity_id == p.player)
                {
                    super::super::pickups::Collector::Player
                } else {
                    super::super::pickups::Collector::Mob(p.player as u32)
                };
                if let Some(item) = self.dropped.iter().find(|d| d.id == p.item as u32).cloned() {
                    self.add_pickup(
                        super::super::pickups::Taken::Item(Box::new(item)),
                        collector,
                    );
                } else if let Some(orb) = self.orbs.iter().find(|o| o.id == p.item as u32).cloned()
                {
                    self.add_pickup(super::super::pickups::Taken::Orb(Box::new(orb)), collector);
                } else if let Some(shot) = self
                    .creatures
                    .projectiles
                    .iter()
                    .find(|s| s.id == p.item as u32)
                    .cloned()
                {
                    // An arrow flies to its collector too, then goes.
                    self.add_pickup(
                        super::super::pickups::Taken::Arrow(Box::new(shot)),
                        collector,
                    );
                } else if let Some(trident) =
                    (self.tridents.iter().find(|t| t.id == p.item as u32)).cloned()
                {
                    // So does a trident: a server's client keeps them apart.
                    self.add_pickup(
                        super::super::pickups::Taken::Trident(Box::new(trident)),
                        collector,
                    );
                }
                // `handleTakeItemEntity` shrinks a dropped item by the packet's amount and
                // removes it only when empty.
                let rest = self
                    .dropped
                    .iter_mut()
                    .find(|d| d.id == p.item as u32)
                    .and_then(|d| {
                        d.stack.count = d.stack.count.saturating_sub(p.amount.max(0) as u32);
                        (d.stack.count > 0).then_some(())
                    });
                // An orb stays: the server may still hold merged ones in it.
                if !orb && rest.is_none() {
                    self.tell_client_entities_leave(&[p.item], ClientEntityLeaveReason::Removed);
                    self.remove_entity(p.item);
                }
            }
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
            C::DamageEvent(p) => {
                let me = self.remote.as_ref().map(|r| r.entity_id);
                let own = me == Some(p.id);
                self.pvp_hurt(p.id, own, p.direct.map(|d| Some(d) == me));
                if own {
                    // For `events`: this client has no combat tracker of its own here.
                    let cause = self.remote.as_ref().and_then(|r| {
                        r.registries
                            .name("minecraft:damage_type", p.source_type)
                            .map(str::to_owned)
                    });
                    let by = p
                        .cause
                        .map(super::super::wire_entity_id_to_u32)
                        .and_then(|id| {
                            self.mob_index
                                .get(&self.mobs, id)
                                .map(|m| m.kind.id.to_string())
                        });
                    self.events
                        .note_hit(cause.unwrap_or_else(|| "unknown".into()), by);
                    // LivingEntity.handleDamageEvent uses the server's damage
                    // type ids and skips both pitch draws for a muted hurt voice.
                    let quiet = self.remote.as_ref().is_some_and(|r| {
                        r.registries
                            .tag("minecraft:damage_type", "minecraft:no_hurt_sound")
                            .is_some_and(|ids| ids.contains(&p.source_type))
                    });
                    if let Some(pl) = self.player.as_mut() {
                        pl.health.animate_hurt();
                        if !quiet {
                            let pitch = horizon_client::health::sound_pitch(&mut pl.random);
                            let sound = self.remote_hurt_sound(p.source_type);
                            self.play_client_player_sound(sound, 1.0, pitch);
                        }
                        // DamageEvent has no amount. The pad starts at full strength
                        // for any hit; use the short one-point duration. Custom input
                        // sources still get the actual amount from SetHealth.
                        if self.input_source.is_none()
                            && let Some(r) = self.remote.as_mut()
                        {
                            r.hurt_feedback_tick = Some(r.own_tick_count);
                            self.pad_rumble(horizon_client::gamepad::Rumble::Hurt(1.0));
                        }
                    }
                } else if let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32) {
                    m.limb_speed = 1.5;
                    m.hurt_time = 10;
                } else {
                    self.remote_dragon_hurt(p.id);
                }
                self.observe_client_living_hurt(&p);
            }
            C::HurtAnimation(p) => {
                if self.remote.as_ref().is_some_and(|r| r.entity_id == p.id) {
                    // Player.animateHurt: the tilt turns around the yaw.
                    if let Some(pl) = self.player.as_mut() {
                        pl.health.animate_hurt_dir(p.yaw);
                    }
                } else if let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32) {
                    m.hurt_time = 10;
                } else if let Some(i) = self.carts.iter().position(|c| c.id == p.id as u32) {
                    // `AbstractMinecart.animateHurt`: flip the hurt
                    // direction, restart at 10, damage grows by ten times
                    // itself.
                    self.carts.update(i, |c| {
                        c.hurt_dir = -c.hurt_dir;
                        c.hurt_time = 10;
                        c.damage += c.damage * 10.0;
                    });
                } else if let Some(i) = self.boats.iter().position(|b| b.id == p.id as u32) {
                    // `AbstractBoat.animateHurt`: the same wobble.
                    self.boats.update(i, |b| {
                        b.hurt_dir = -b.hurt_dir;
                        b.hurt_time = 10;
                        b.damage *= 11.0;
                    });
                } else {
                    self.remote_dragon_hurt(p.id);
                }
            }
            C::EntityEvent(p) => {
                if let Some(epoch) = self.native_lifecycle.epoch() {
                    let entity = mod_api::EntityRef::new(epoch, p.id as u32);
                    self.native_entity_event_received(entity, p.event as u8);
                }
                if p.event == super::super::fireworks::FIREWORK_EXPLODE_EVENT {
                    self.remote_firework_explosion(p.id);
                }
                self.remote_fangs_event(p.id as u32, p.event);
                self.remote_boat_event(p.id, p.event);
                // FishingHook.handleEntityEvent 31: a reeled-in hook pulls this player.
                self.remote_hook_event(p.id, p.event);
                // MinecartTNT.handleEntityEvent 70: prime the fuse the window draws.
                self.remote_tnt_cart_event(p.id, p.event);
                // Arrow.handleEntityEvent 0: a tipped arrow's burst of particles.
                if p.event == 0 {
                    self.remote_arrow_puff(p.id as u32);
                }
                // LivingEntity.handleEntityEvent 2: a spear's hit felt.
                if p.event == 2 {
                    self.remote_kinetic_hit(p.id);
                }
                // LocalPlayer.setPermissions also refreshes an open World Options screen.
                if (24..=28).contains(&p.event)
                    && self.remote.as_ref().is_some_and(|r| r.entity_id == p.id)
                {
                    self.ui.registries.permission = (p.event - 24) as u8;
                    self.remote_world_options_permission(p.event >= 26);
                }
                // Player.handleEntityEvent 22 / 23: reduced debug info on / off.
                if (22..=23).contains(&p.event)
                    && let Some(r) = self.remote.as_mut().filter(|r| r.entity_id == p.id)
                {
                    r.reduced_debug_info = p.event == 22;
                    self.debug_entries.invalidate();
                }
                // Ravager.handleEntityEvent 69: the roar's puff and push.
                if p.event == 69 {
                    self.remote_ravager_roar(p.id);
                }
                // ClientPacketListener.handleEntityEvent 63: a sniffer's digging sound.
                if p.event == 63 {
                    self.start_sniffer_digging_sound(p.id as u32);
                }
                // ClientPacketListener.handleEntityEvent 21: a guardian's hum.
                if p.event == 21 {
                    self.start_guardian_sound(p.id as u32);
                }
                // ArmorStand.handleEntityEvent 32: a first hit's sound and wobble.
                if p.event == super::super::armor_stands::ARMOR_STAND_HIT_EVENT {
                    self.armor_stand_hit_event(p.id as u32);
                }
                // ZombieVillager.handleEntityEvent 16: the cure starts.
                if p.event == 16 {
                    self.zombie_villager_cure_sound(p.id as u32);
                }
                // Armadillo.handleEntityEvent 64: the peek's playLocalSound
                // (the server sends only the event).
                if let Some(horizon_client::mobs::MobEvent::Sound(name, at, volume, pitch)) = self
                    .mob_index
                    .get(&self.mobs, p.id as u32)
                    .and_then(|m| horizon_client::mobs::armadillo::peek_sound(m, p.event as u8))
                {
                    self.audio
                        .play_unshared(&format!("minecraft:{name}"), Some(at), volume, pitch);
                }
                // Witch.handleEntityEvent 15: the magic puffs over its hat.
                if p.event == 15 {
                    self.witch_magic_particles(p.id as u32);
                }
                // MinecartTNT.handleEntityEvent 70: primeFuse on the client.
                if p.event == 70 {
                    self.remote_cart_primed(p.id as u32);
                }
                // Fox.handleEntityEvent 45: the crumbs of the food in its mouth.
                if p.event == 45 {
                    self.fox_eat_particles(p.id as u32);
                }
                // Rabbit.handleEntityEvent(1): the hop clocks, and
                // Entity.spawnSprintParticle (one block-dust crumb).
                if p.event == 1 {
                    let hop = {
                        let m = self.mob_index.get_mut(&mut self.mobs, p.id as u32);
                        if let Some(m) = m
                            && m.species() == horizon_client::mobs::Species::Rabbit
                        {
                            let sample =
                                (m.position, m.velocity, f64::from(m.width()), m.supporting);
                            horizon_client::mobs::rabbit::hop_event(m);
                            Some(sample)
                        } else {
                            None
                        }
                    };
                    if let Some((position, movement, width, support)) = hop {
                        let id = p.id as u32;
                        self.sprint_particle(position, movement, support, width, |game| {
                            // this.random: the rabbit's own, x then z.
                            game.mob_index
                                .get_mut(&mut game.mobs, id)
                                .map(|m| (m.random.next_double(), m.random.next_double()))
                        });
                    }
                }
                if p.event == 19
                    && let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32)
                {
                    horizon_client::mobs::aquatic::squid_cycle_event(m);
                }
                // LivingEntity.handleEntityEvent 55: another player swapped
                // its main and off hand (`swapHandItems`).
                if p.event == 55
                    && let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32)
                {
                    m.extra.swap_hands();
                }
                // LivingEntity.handleEntityEvent 47 to 52, 65 and 68: an
                // equipped item broke (onEquippedItemBroken).
                if let Some(slot) = horizon_client::mobs::item_break::equipment_break_slot(p.event)
                {
                    self.remote_equipment_break(p.id, slot);
                }
                // EntityEvent.DEATH: start the death animation.
                if p.event == 3
                    && let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32)
                {
                    m.health = 0.0;
                }
                // LivingEntity.handleEntityEvent 3 on this player: its death
                // sound at `(nextFloat() - nextFloat()) * 0.2F + 1.0F` from
                // the entity's own random, on this client alone (the server's
                // `makeSound` copy goes to everyone else).
                if p.event == 3
                    && self.remote.as_ref().is_some_and(|r| r.entity_id == p.id)
                    && let Some(pl) = self.player.as_mut()
                {
                    let sound = "minecraft:entity.player.death";
                    // handleEntityEvent 3's own random: the player's, not the level's.
                    let pitch = horizon_client::health::sound_pitch(&mut pl.random);
                    self.play_client_player_sound(sound, 1.0, pitch);
                }
                // The events that start a mob's animation (the warden's).
                if let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32) {
                    horizon_client::mobs::sync::entity_event(m, p.event as u8);
                }
                // LivingEntity.handleEntityEvent 46: portal particles from the
                // old position to the new one (chorus fruit, an enderman).
                if p.event == 46 {
                    self.entity_teleport_particles(p.id);
                }
                // LivingEntity.handleEntityEvent 60: the poof as the dead body goes.
                if p.event == 60
                    && let Some(m) = self.mob_index.get(&self.mobs, p.id as u32)
                {
                    let (at, w, h) = (m.position, f64::from(m.width()), f64::from(m.height()));
                    self.death_poof([at.x, at.y, at.z], w, h);
                }
                if p.event == super::super::totem::TOTEM_EVENT {
                    self.remote_totem(p.id);
                }
                // Mob.handleEntityEvent 20: the spawn poof.
                if p.event == 20 && self.mobs.iter().any(|m| m.id == p.id as u32) {
                    self.poof_particles(p.id as u32);
                }
                // The particle bursts of Villager 12 to 14 and 42, TamableAnimal
                // and AbstractHorse 6 and 7, Animal and Allay 18, Ocelot 40 and
                // 41, Dolphin 38: the table in `entity_event_burst` is the one
                // list of them; any other event draws nothing here.
                self.entity_event_particles(p.id as u32, p.event);
                // Snowball and ThrownEgg.handleEntityEvent 3: the crumbs where
                // the projectile is (the server removes it right after).
                if p.event == 3
                    && let Some(pr) = self
                        .creatures
                        .projectiles
                        .iter()
                        .find(|pr| pr.id == p.id as u32)
                        .cloned()
                {
                    let at = [pr.position.x, pr.position.y, pr.position.z];
                    self.item_burst(at, &pr);
                }
                if p.event == super::super::combat::DROWN_EVENT {
                    self.remote_drown(p.id);
                }
                // Entity events 53 and 54: honey crumbs while sliding, and the
                // ten from a landing (`HoneyBlock.showSlideParticles` /
                // `showJumpParticles`).
                if horizon_client::landing::honey_particle_count(p.event).is_some() {
                    let at = if self.remote.as_ref().is_some_and(|r| r.entity_id == p.id) {
                        self.player
                            .as_ref()
                            .map(|q| [q.position.x, q.position.y, q.position.z])
                    } else {
                        self.mobs
                            .iter()
                            .find(|m| m.id == p.id as u32)
                            .map(|m| [m.position.x, m.position.y, m.position.z])
                    };
                    if let Some(at) = at {
                        self.honey_entity_particles(at, p.event);
                    }
                }
                if p.event == super::super::consume::USE_ITEM_COMPLETE_EVENT
                    && self.remote.as_ref().is_some_and(|r| r.entity_id == p.id)
                {
                    self.remote_complete_using();
                }
            }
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
            C::SetHealth(p) => {
                let previous = self.remote.as_ref().map(|r| r.health.0);
                let revived = p.health > 0.0 && previous.is_some_and(|health| health <= 0.0);
                let flash = self.remote.as_mut().is_some_and(|r| {
                    if revived {
                        r.death_message = None;
                    }
                    // A later block acknowledgement must never undo SetHealth.
                    r.cake_prediction = None;
                    r.health = (p.health, p.food, p.saturation);
                    r.own_synced.health = true;
                    std::mem::replace(&mut r.flash_on_set_health, true)
                });
                if flash && let Some(pl) = &self.player {
                    let damage = pl.health.health() - p.health;
                    let mut hurt_time = 10;
                    if damage > 0.0
                        && mod_api::__private::listened(mod_api::HookId::ClientLocalHurt)
                    {
                        self.native_client_local_hurt(mod_api::__private::ClientLocalHurtCall {
                            damage,
                            hurt_time: &mut hurt_time,
                        });
                    }
                    if let Some(pl) = self.player.as_mut() {
                        (pl.health).flash_health_change_for(p.health, hurt_time);
                    }
                }
                // Consume at most one matching update. An absorbed hit can have
                // no health change, so don't suppress a later health-only hit.
                let felt = self.remote.as_mut().is_some_and(|r| {
                    r.hurt_feedback_tick
                        .take()
                        .is_some_and(|tick| (0..=4).contains(&r.own_tick_count.wrapping_sub(tick)))
                });
                if flash
                    && !felt
                    && self.player.is_some()
                    && let Some(damage) = previous
                        .map(|health| health - p.health)
                        .filter(|v| *v > 0.0)
                {
                    self.input_feedback(horizon_client::input_source::Feedback::Hurt(damage));
                }
                self.apply_remote_health();
                // A server can heal a cancelled death without a Respawn, even after
                // the twentieth dead tick. Resume this body, not a new player.
                if revived {
                    self.ui.death_time = 0;
                    self.ui.death_confirm = None;
                    if self.screen == Screen::Dead {
                        self.set_screen(Screen::Playing);
                        self.capture(true);
                    }
                }
                // The death screen opens here at once. Hidden by the rule, the
                // respawn is asked for by the death packet or by the next tick
                // (`tick_remote_dead_player`, Gui.tick), which also opens the
                // screen for a player that wasn't there yet.
                let shown = self.remote.as_ref().is_none_or(|r| r.show_death_screen);
                if p.health <= 0.0 && shown && self.screen != Screen::Dead && self.player.is_some()
                {
                    self.open_remote_death_screen();
                }
            }
            // ClientPacketListener.handlePlayerCombatEnter /
            // handlePlayerCombatEnd: empty handlers.
            C::PlayerCombatEnter(_) | C::PlayerCombatEnd(_) => {}
            C::PlayerCombatKill(p) => {
                // The component resolves in the client's current language, as
                // the chat line does, not in the language the session joined
                // with (`Remote.lang` is the vanilla server-language table).
                let message = remote_text(&p.message);
                let me = self.remote.as_ref().is_some_and(|r| r.entity_id == p.id);
                if let Some(r) = self.remote.as_mut() {
                    r.death_message = Some(message);
                }
                // ClientPacketListener.handlePlayerCombatKill: the death
                // screen, whatever health was last sent, or `respawn()` at
                // once when it is hidden.
                if me && self.screen != Screen::Dead && self.player.is_some() {
                    self.agent_player_died();
                    if self.remote.as_ref().is_none_or(|r| r.show_death_screen) {
                        self.open_remote_death_screen();
                    } else {
                        self.respawn_player()?;
                    }
                }
            }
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
            C::GameEvent(p) => match p.event {
                // NO_RESPAWN_BLOCK_AVAILABLE: ClientPacketListener.handleGameEvent
                // sends the player this system message.
                0 => self.system_message(horizon_client::text::Text::translate(
                    "block.minecraft.spawn.not_valid",
                    &[],
                )),
                // LEVEL_CHUNKS_LOAD_START: the server has begun sending the level.
                13 => {
                    if let Some(r) = self.remote.as_mut() {
                        r.level_load.loading_packets_received();
                    }
                }
                // GUARDIAN_ELDER_EFFECT: the apparition, and the curse sound
                // unless the elder guardian is silent.
                10 => {
                    self.particles.elder_guardian();
                    if p.param == 1.0
                        && let Some(at) = self.player.as_ref().map(|m| m.position)
                    {
                        self.play_client_local_sound(
                            LevelSound::new(
                                "minecraft:entity.elder_guardian.curse",
                                [at.x, at.y, at.z],
                                1.0,
                                1.0,
                            )
                            .in_source(mod_api::SoundSource::Hostile),
                        );
                    }
                }
                // WIN_GAME: the poem and credits, then PERFORM_RESPAWN.
                4 if self.screen != Screen::Win => {
                    self.open_win_screen(true, super::super::win::Finish::RemoteRespawn);
                }
                // START_RAINING, STOP_RAINING, RAIN_LEVEL_CHANGE and THUNDER_LEVEL_CHANGE.
                event @ (1 | 2 | 7 | 8) => self.world.weather.game_event(event, p.param),
                3 => {
                    let mode = p.param as i32;
                    self.set_mode_id(mode);
                    if let Some(r) = self.remote.as_mut() {
                        r.game_mode = mode;
                    }
                }
                // IMMEDIATE_RESPAWN: LocalPlayer.setShowDeathScreen.
                11 => {
                    if let Some(r) = self.remote.as_mut() {
                        r.show_death_screen = p.param == 0.0;
                    }
                }
                // PLAY_ARROW_HIT_SOUND: ClientPacketListener.handleGameEvent
                // plays ARROW_HIT_PLAYER at player eye height.
                6 => {
                    if let Some(at) = self.eye_position() {
                        self.play_client_local_sound(
                            LevelSound::new("minecraft:entity.arrow.hit_player", at, 0.18, 0.45)
                                .in_source(mod_api::SoundSource::Players),
                        );
                    }
                }
                // PUFFER_FISH_STING: ClientPacketListener.handleGameEvent
                // plays PUFFER_FISH_STING at player position.
                9 => {
                    if let Some(at) = self.player.as_ref().map(|m| m.position) {
                        self.play_client_local_sound(
                            LevelSound::new(
                                "minecraft:entity.puffer_fish.sting",
                                [at.x, at.y, at.z],
                                1.0,
                                1.0,
                            )
                            .in_source(mod_api::SoundSource::Neutral),
                        );
                    }
                }
                // DEMO_EVENT: the demo intro popup, or a help line in chat.
                5 => self.demo_event(p.param),
                // LIMITED_CRAFTING: LocalPlayer.setDoLimitedCrafting.
                12 => {
                    if let Some(r) = self.remote.as_mut() {
                        r.do_limited_crafting = p.param == 1.0;
                    }
                }
                _ => {}
            },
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
            C::ContainerSetContent(p) => {
                self.remote_menu_state(p.container, p.state);
                if p.container == 0
                    && let Some(r) = self.remote.as_mut()
                {
                    r.own_synced.inventory = true;
                }
                for (slot, item) in p.items.iter().enumerate() {
                    let stack = self.to_stack(item);
                    self.set_menu_slot(p.container, slot as i32, stack);
                }
                if p.container == self.remote_menu().0 {
                    self.carried = self.to_stack(&p.carried);
                }
                self.remote_synced();
                self.observe_menu_contents_synced(p.container, p.state);
            }
            C::ContainerSetSlot(p) => {
                self.remote_menu_state(p.container, p.state);
                let stack = self.to_stack(&p.item);
                self.tutorial_get_item(stack.as_ref());
                // ClientPacketListener.handleContainerSetSlot: a hotbar slot that
                // gains items squeezes for 5 ticks.
                if p.container == 0
                    && (36..=45).contains(&p.slot)
                    && let Some(new) = &stack
                {
                    let (pop, old) = match p.slot {
                        45 => (9, self.offhand.as_ref()),
                        s => (s as usize - 36, self.inventory[s as usize - 36].as_ref()),
                    };
                    if old.is_none_or(|old| old.count < new.count) {
                        self.hotbar_pop[pop] = 5;
                    }
                }
                let before = self.creative_stacks();
                self.set_menu_slot(p.container, i32::from(p.slot), stack);
                self.remote_synced_since(&before);
                self.observe_menu_contents_synced(p.container, p.state);
            }
            C::SetCursorItem(p) => {
                let stack = self.to_stack(&p.item);
                self.tutorial_get_item(stack.as_ref());
                self.carried = stack;
            }
            C::SetPlayerInventory(p) => {
                let stack = self.to_stack(&p.item);
                self.tutorial_get_item(stack.as_ref());
                let before = self.creative_stacks();
                let held = match p.slot {
                    0..=35 => self.inventory[p.slot as usize].as_ref(),
                    40 => self.offhand.as_ref(),
                    _ => None,
                };
                let changed = !super::super::hand::matches_for_swap(held, stack.as_ref());
                if let Ok(slot) = usize::try_from(p.slot) {
                    self.remote_hand_slot_set(slot, changed);
                }
                match p.slot {
                    0..=35 => self.inventory[p.slot as usize] = stack,
                    36..=39 => self.armor[3 - (p.slot - 36) as usize] = stack,
                    // Inventory.SLOT_OFFHAND.
                    40 => self.offhand = stack,
                    _ => {}
                }
                self.remote_synced_since(&before);
            }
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
            C::ContainerSetData(p) => {
                let v = i32::from(p.value);
                match self
                    .container
                    .and_then(|key| self.world.block_entities.get_mut(&key))
                {
                    Some(BlockEntity::Furnace(f)) => match p.id {
                        0 => f.lit_remaining = v,
                        1 => f.lit_total = v,
                        2 => f.cooking_timer = v,
                        3 => f.cooking_total = v,
                        _ => {}
                    },
                    // CrafterBlockEntity.containerData.
                    Some(BlockEntity::Crafter(c)) => match usize::try_from(p.id) {
                        Ok(k @ 0..9) => c.disabled[k] = v == 1,
                        Ok(9) => c.triggered = v,
                        _ => {}
                    },
                    // BrewingStandBlockEntity.dataAccess.
                    Some(BlockEntity::Brewing(b)) => match p.id {
                        0 => b.brew_time = v,
                        1 => b.fuel = v,
                        2 => b.total_brew_time = v,
                        3 => b.total_fuel = v,
                        _ => {}
                    },
                    _ => {}
                }
            }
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
            C::SystemChat(p) => {
                // The component as sent, translated in the client's own
                // language; mods may change or cancel it. ChatListener.handleOverlay
                // for the action bar.
                let mut text = remote_text(&p.content);
                // ChatListener.handleSystemMessage drops a `<Name> …` line from a
                // player the Social Interactions screen hides before any hook sees it.
                if !p.overlay && self.hides_matched_name(&text) {
                    return Ok(());
                }
                // As for a player's message, the narrator says the line the server sent, whatever
                // a mod shows instead.
                let narration = text.clone();
                if !self.chat_received(true, p.overlay, 0, None, None, &mut text) {
                    return Ok(());
                }
                if p.overlay {
                    self.say_system_queued(&narration);
                    self.titles.set_overlay(text, false);
                } else if self.add_chat_line(text, horizon_client::chat::ChatSource::Server) {
                    // handleSystemMessage: said once the chat takes it.
                    self.say_system_chat_queued(&narration);
                }
            }
            C::PlayerChat(p) => {
                use horizon_client::scoreboard::tag_to_json;
                // SignedMessageBody.Packed.unpack: the last seen it names must
                // be in the cache; then the message joins it
                // (MessageSignatureCache.push).
                let Some(r) = self.remote.as_mut() else {
                    return Ok(());
                };
                // handlePlayerChat: the global index counts every chat packet; one out of
                // order disconnects.
                let expected = r.next_chat_index;
                r.next_chat_index = r.next_chat_index.wrapping_add(1);
                if p.global_index != expected {
                    log::error!(
                        "Missing or out-of-order chat message from server, expected index {expected} but got {}",
                        p.global_index
                    );
                    let reason = Text::translate("multiplayer.disconnect.bad_chat_index", &[]);
                    return self.leave_server(Some(reason));
                }
                let last_seen: Option<Vec<Signature>> =
                    p.last_seen.iter().map(|s| r.signatures.unpack(s)).collect();
                let Some(last_seen) = last_seen else {
                    log::error!(
                        "Message from player with ID {:032x} referenced unrecognized signature id",
                        p.sender
                    );
                    let reason = Text::translate("multiplayer.disconnect.invalid_packet", &[]);
                    return self.leave_server(Some(reason));
                };
                let signature = p
                    .signature
                    .as_deref()
                    .and_then(horizon_protocol::secure_chat::signature);
                r.signatures.push(&last_seen, signature.as_ref());
                // The sender's PlayerInfo: none is an error line; else their
                // `SignedMessageValidator` decides (`updateAndValidate`), and a message it
                // takes without a signature of its own shows as unsigned.
                if !r.tab_players.contains_key(&p.sender) {
                    log::error!(
                        "Received player chat packet for unknown player with ID: {:032x}",
                        p.sender
                    );
                    self.handle_chat_message_error(&p.chat_type, signature.as_ref(), p.sender);
                    return Ok(());
                }
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as i64);
                let incoming = secure_chat::Incoming {
                    sender: p.sender,
                    index: p.index,
                    signature: signature.as_ref(),
                    body: secure_chat::Body {
                        content: &p.content,
                        timestamp: p.timestamp,
                        salt: p.salt,
                        last_seen: &last_seen,
                    },
                    unsigned_content: p.unsigned_content.as_ref(),
                    filter: &p.filter,
                };
                let Some(validated) = r.validate_chat(&incoming, now) else {
                    self.handle_chat_message_error(&p.chat_type, signature.as_ref(), p.sender);
                    return Ok(());
                };
                let signature = signature.filter(|_| validated == secure_chat::Validated::Signed);
                // ChatListener.handlePlayerChatMessage: Only Show Secure Chat
                // shows the signed content, never the server's replacement.
                // The narrator says the message's own decorated content
                // (`narrateChatMessage(boundChatType, message.decoratedContent())`).
                let decorated = p
                    .unsigned_content
                    .as_ref()
                    .map_or_else(|| serde_json::Value::from(p.content.as_str()), tag_to_json);
                let content = if self.settings.file.bool("onlyShowSecureChat") {
                    serde_json::Value::from(p.content.as_str())
                } else {
                    decorated.clone()
                };
                let narration = self
                    .decorate_chat(&p.chat_type, &decorated, Decoration::Narration)
                    .plain();
                let line = self.decorate_chat(&p.chat_type, &content, Decoration::Chat);
                let trust = self.chat_trust(
                    p.sender,
                    signature.is_some(),
                    p.timestamp,
                    &p.content,
                    p.unsigned_content.as_ref(),
                    &line,
                );
                // A fully filtered message counts as processed, not shown.
                // (Blocked and friend-restricted senders are dropped when
                // the message shows, in `player_chat_line_body`.)
                let Some((line, narration)) = self.shown_player_chat(&p, line, narration) else {
                    if let Some(signature) = &signature {
                        self.mark_message_processed(signature, false);
                    }
                    return Ok(());
                };
                let listened = mod_api::__private::listened(mod_api::HookId::ClientChatReceived);
                let player =
                    listened.then(|| chat_received::player_chat_info(&p, signature.is_some()));
                self.handle_player_chat(QueuedChat {
                    line,
                    signature,
                    trust,
                    narration,
                    sender: p.sender,
                    chat_type: p.chat_type.chat_type.registry_id(),
                    player,
                });
            }
            C::DisguisedChat(p) => {
                let content = horizon_client::scoreboard::tag_to_json(&p.message);
                let narration = self
                    .decorate_chat(&p.chat_type, &content, Decoration::Narration)
                    .plain();
                let line = self.decorate_chat(&p.chat_type, &content, Decoration::Chat);
                self.handle_player_chat(QueuedChat {
                    line,
                    signature: None,
                    trust: ChatTrust::Secure,
                    narration,
                    sender: 0,
                    chat_type: p.chat_type.chat_type.registry_id(),
                    player: None,
                });
            }
            C::DeleteChat(p) => self.handle_delete_chat(&p.signature)?,
            C::PlayerInfoUpdate(mut p) => {
                drop_long_properties(&mut p.entries);
                let mut added_players = Vec::new();
                if let Some(r) = self.remote.as_mut() {
                    // handlePlayerInfoUpdate: new entries first, then every
                    // action on every known entry.
                    // INITIALIZE_CHAT: the session (or none) each entry carries; the
                    // player's validator is made again when their chat is next read.
                    if p.actions & 2 != 0 {
                        for e in &p.entries {
                            // Its own limit: sessions must not take the player list's room.
                            if r.chat_sessions.len() >= MOST_PLAYERS
                                && !r.chat_sessions.contains_key(&e.uuid)
                            {
                                continue;
                            }
                            r.chat_sessions.insert(e.uuid, e.chat_session.clone());
                            r.chat_validators.remove(&e.uuid);
                        }
                    }
                    if p.actions & 1 != 0 {
                        for e in &p.entries {
                            if let Some(name) = &e.name {
                                if !r.tab_players.contains_key(&e.uuid) {
                                    if r.tab_players.len() >= MOST_PLAYERS {
                                        continue;
                                    }
                                    added_players.push((e.uuid, name.clone()));
                                }
                                r.tab_players.entry(e.uuid).or_insert_with(|| {
                                    horizon_client::tab_list::TabPlayer::new(e.uuid, name.clone())
                                });
                                if let Some(t) = e.properties.iter().find(|p| p.name == "textures")
                                {
                                    // The raw property travels with the
                                    // unpacked textures: `signed` is settled
                                    // against the services' profile-property
                                    // keys (`Remote::settle_skin_signatures`),
                                    // never from the signature's presence.
                                    use horizon_client::skins::{self, Signature};
                                    let textures = skins::unpack(
                                        &t.value,
                                        Signature::Unsigned,
                                        skins::texture_uris(),
                                    );
                                    r.skin_textures.entry(e.uuid).or_insert(
                                        super::StoredTextures {
                                            textures,
                                            property: Some((t.value.clone(), t.signature.clone())),
                                            verified: false,
                                        },
                                    );
                                }
                            }
                        }
                    }
                }
                // `PlayerSocialManager.addPlayer` for each new player-list entry.
                for (id, name) in added_players {
                    self.social_add_player(id, &name);
                }
                for e in p.entries {
                    if mod_api::__private::listened(mod_api::HookId::ClientPlayerChangeGameType)
                        && self.player.is_some()
                        && let Some(mode) = e.game_mode
                        && let Some(r) = self.remote.as_ref()
                        && r.profile == e.uuid
                        && let Some(info) = r.tab_players.get(&e.uuid)
                        && info.game_mode != mode
                    {
                        let current = info.game_mode;
                        self.native_client_player_change_game_type(
                            self.own_entity_id(),
                            e.uuid,
                            current,
                            mode,
                        );
                    }
                    if let Some(r) = self.remote.as_mut() {
                        if let Some(t) = r.tab_players.get_mut(&e.uuid) {
                            if let Some(mode) = e.game_mode {
                                t.game_mode = mode;
                            }
                            if let Some(latency) = e.latency {
                                t.latency = latency;
                            }
                            if let Some(name) = &e.display_name {
                                t.display_name = name
                                    .as_ref()
                                    .map(horizon_client::scoreboard::tag_to_json)
                                    .map(Arc::new);
                            }
                            if let Some(order) = e.list_order {
                                t.list_order = order;
                            }
                            if let Some(hat) = e.show_hat {
                                t.show_hat = hat;
                            }
                            match e.listed {
                                Some(true) => {
                                    r.listed.insert(e.uuid);
                                }
                                Some(false) => {
                                    r.listed.remove(&e.uuid);
                                }
                                None => {}
                            }
                        }
                        if let Some(name) = e.name
                            && r.tab_players.contains_key(&e.uuid)
                        {
                            r.players.insert(e.uuid, name);
                        }
                    }
                }
            }
            C::PlayerInfoRemove(p) => {
                if let Some(r) = self.remote.as_mut() {
                    for u in p.uuids {
                        r.players.remove(&u);
                        r.tab_players.remove(&u);
                        r.chat_sessions.remove(&u);
                        r.chat_validators.remove(&u);
                        r.skin_textures.remove(&u);
                        r.listed.remove(&u);
                        r.attachments.remove(&Holder::Player(u));
                    }
                }
            }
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
                }
            }
            C::BlockEntityData(p) => self.remote_block_entity_packet(p),
            C::OpenSignEditor(p) => self.remote_open_sign_editor(p),
            C::OpenBook(p) => self.remote_open_book(p.hand),
            // handleSetSpawn: ClientLevel.setRespawnData, which spawn compasses point at.
            C::SetDefaultSpawnPosition(p) => {
                let height = |x, z| {
                    self.world.motion_blocking(x, z, |s| {
                        horizon_world::heightmap::HeightmapType::MotionBlocking.is_opaque(
                            horizon_world::worldgen::terrain::TerrainBlockStates::heightmap_state(
                                &self.pack.assets.properties,
                                s,
                            ),
                        )
                    })
                };
                let border = self.border.geometry();
                let [x, y, z] = received_spawn(border, self.dim.id(), &p.pos, height);
                self.spawn = Some(Vec3::new(
                    f64::from(x) + 0.5,
                    f64::from(y),
                    f64::from(z) + 0.5,
                ));
                if let Some(r) = self.remote.as_mut() {
                    r.spawn_dimension = Some(p.pos.dimension);
                }
                // 1.20.2 handleSetSpawn notified ReceivingLevelScreen here; the later
                // LEVEL_CHUNKS_LOAD_START game event did not exist yet.
                if let Some(r) = self.remote.as_mut()
                    && r.session
                        .server_version()
                        .at_most(horizon_protocol::adapter::ServerVersion::V1_20_2)
                {
                    r.level_load.loading_packets_received();
                }
            }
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
            C::AwardStats(p) => {
                let Some(r) = self.remote.as_ref() else {
                    return Ok(());
                };
                let mut known = Vec::new();
                for (ty, value, count) in p.stats {
                    let Some(ty) = r
                        .builtin
                        .get("minecraft:stat_type")
                        .and_then(|t| t.name(ty))
                    else {
                        continue;
                    };
                    let values = match ty {
                        "minecraft:mined" => "minecraft:block",
                        "minecraft:killed" | "minecraft:killed_by" => "minecraft:entity_type",
                        "minecraft:custom" => "minecraft:custom_stat",
                        _ => "minecraft:item",
                    };
                    if let Some(key) = r.builtin.get(values).and_then(|v| v.name(value)) {
                        known.push((ty.to_owned(), key.to_owned(), count));
                    }
                }
                for (ty, key, count) in known {
                    self.stats.set_received(ty, key, count);
                }
            }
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
