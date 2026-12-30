use super::*;
use mod_api::DimensionTransitionCause;

impl Game<'_> {
    pub(super) fn apply_login_packet(&mut self, p: play::Login) -> Result<()> {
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
            r.clear_extra_inventory();
            // A new ClientPacketListener owns a fresh clock manager.
            r.clocks.clear();
            r.clock_game_time = 0;
            self.world.game_time = 0;
            r.reset_chat_session();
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
        Ok(())
    }

    pub(super) fn apply_respawn_packet(&mut self, p: play::Respawn) {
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
}
