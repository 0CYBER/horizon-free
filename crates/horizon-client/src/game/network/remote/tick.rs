//! The client's tick while connected, and the local player's.

use super::*;

impl Game<'_> {
    /// Player and mount motion build their damage and block-contact hosts from
    /// World. Lend it ClientLevel.random for the sweep, including the vanilla
    /// draws between callbacks, then restore it before processing sound events.
    pub(in crate::game) fn with_client_motion_random<R>(
        &mut self,
        run: impl FnOnce(&mut Self) -> R,
    ) -> R {
        struct Restore<'a, 'w>(&'a mut Game<'w>);
        impl Drop for Restore<'_, '_> {
            fn drop(&mut self) {
                std::mem::swap(&mut *self.0.world.random, self.0.particles.level_random());
            }
        }
        std::mem::swap(&mut *self.world.random, self.particles.level_random());
        let scope = Restore(self);
        run(scope.0)
    }

    /// `ClientPacketListener.tick`'s `LevelLoadTracker.tickClientLoad`: the
    /// player's section is shown once its column is lit; when the level is
    /// ready the loading screen closes and the server hears `PlayerLoaded`
    /// (`notifyPlayerLoaded`).
    pub(super) fn tick_client_load_body(&mut self) {
        self.tick_client_load_at(client_millis());
    }

    fn tick_client_load_at(&mut self, now: u64) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        if !self
            .remote
            .as_ref()
            .is_some_and(|r| r.level_load.is_active())
        {
            return;
        }
        // `LevelRenderer`'s `playerCompiledSectionCallback` / `isSectionCompiledAndVisible`:
        // wait until the section holding the camera has been compiled and faded in to >= 0.3.
        // Without a renderer (headless / tests / dedicated server), fall back to the lit-column check.
        // The renderer only meshes a section once its column and the eight around it are lit, so
        // this also waits for those neighbours; the tracker's timeout still lets the player in.
        // Vanilla reads the interpolated render camera; this uses the player's eye, which is
        // the same block unless a third-person camera crosses a section edge.
        let bx = player.position.x.floor() as i32;
        let bz = player.position.z.floor() as i32;
        let camera_y = (player.position.y + f64::from(self.eye)).floor() as i32;
        let shape = self.world.shape;
        let (column, eye) = ((bx >> 4, bz >> 4), [bx, camera_y, bz]);
        let lit = self.streaming.is_lit(column.0, column.1);
        let section_ready = match self.renderer.as_mut() {
            Some(renderer) => {
                // A limbo may send the player's chunk alone, whose sections no mesh job takes.
                let air = lit
                    && self.world.chunks.get(&column).is_some_and(|chunk| {
                        chunk
                            .section_index(camera_y)
                            .is_some_and(|sy| chunk.sections[sy].is_uniform(self.world.air.0))
                    });
                if air {
                    renderer.compile_air_section(eye);
                }
                renderer.is_section_compiled_and_visible(eye, self.settings.chunk_fade)
            }
            None => lit,
        };
        let check = horizon_client::level_loading::PlayerCheck {
            outside_build_height: camera_y < shape.min_y || camera_y >= shape.min_y + shape.height,
            spectator: player.spectator,
            alive: player.health.health() > 0.0,
        };
        // LevelLoadingScreen.tick.
        self.tick_load_progress();
        // While the shader pack builds, the world would show without it through its overlay,
        // which takes a moment to cover the frame.
        let pack_building = self.shader_overlay_needed()
            || self
                .shader_reload_overlay
                .as_ref()
                .is_some_and(|overlay| !overlay.is_finished());
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        r.level_load.hold_screen(pack_building);
        if !r.level_load.poll_client_load(now, section_ready, check) {
            return;
        }
        // A ready level can close while held only after its shader wait timed out.
        // Leave the worker running, but retire its overlay along with the level screen.
        if pack_building && !self.shader_toggle_pending {
            self.native_shaders.overlay_timed_out = true;
            if self.shader_reload_overlay.take().is_some() {
                self.reload_overlay_v2_policy = None;
            }
        }
        if !r.loaded_sent {
            r.loaded_sent = true;
            r.status.clear();
            self.send(S::PlayerLoaded(Empty));
        }
        // LevelLoadingScreen.onClose.
        self.say_system_now(&horizon_client::text::Text::translate(
            "narrator.ready_to_play",
            &[],
        ));
        self.capture_loaded_world();
    }

    /// `LocalPlayer.tickDeath` removes the body on its twentieth dead tick.
    /// The window keeps it for the camera, but `ClientLevel.tickEntities` no
    /// longer ticks it and `Minecraft.tick` skips `sendChanges` from then on.
    pub(super) fn local_player_removed(&self) -> bool {
        self.ui.death_time >= 20
    }

    /// One client tick while connected (Minecraft.tick with a ClientLevel).
    pub(super) fn tick_remote_body(&mut self) -> Result<()> {
        // ServerReconfigScreen still counts down to its disconnect button.
        // There is no ClientLevel or game mode to tick until Login, even
        // after the connection has switched back to the Play protocol.
        if self
            .remote
            .as_ref()
            .is_some_and(|r| r.reconfiguring.is_some())
        {
            self.ticks += 1;
            return Ok(());
        }
        self.tick_remote_level()?;
        let mut laps = horizon_client::spans::laps();
        // Its rockets tick after the player (even waiting for chunks), then ParticleEngine.tick.
        self.tick_own_rockets();
        laps.lap("ct_own_rockets");
        // Timed by its own `tp_` steps.
        self.tick_remote_particle_engine();
        laps.skip();
        self.tick_book_snapshot_retry();
        // Far tiles the samplers asked for (`lod_net`).
        if let Some(r) = &self.remote {
            r.session.send_far_terrain();
        }
        // Minecraft.tick sends this even when the player cannot tick yet,
        // including while waiting for chunks. Keep it outside early returns.
        if self.remote.as_ref().is_some_and(Remote::has_level) {
            self.send(S::ClientTickEnd(Empty));
        }
        laps.lap("ct_send");
        Ok(())
    }

    pub(super) fn tick_remote_player_body(&mut self, running: bool, hold: bool) -> Result<()> {
        // The tick's steps as spans.
        let mut laps = horizon_client::spans::laps();
        // Inventory.tick's ItemStack.inventoryTick: the pop time runs down.
        if !hold {
            for pop in &mut self.hotbar_pop {
                *pop = pop.saturating_sub(1);
            }
        }
        // ClientLevel.tick: the border's size change, while the level runs.
        if running {
            self.border.tick();
            if let Some(remote) = &mut self.remote {
                remote.viewed.tick_shulkers(&self.be_anims);
            }
        }
        // ClientLevel.tick: the End's sky flash, frozen or not.
        self.tick_end_flash();
        self.player_border();
        self.player_spawn_protection();
        // The entities added after the player tick after it: their pushes
        // (from where they ended last tick, onto where the player ended)
        // reach its next move, this one.
        let pushed_after = self.remote_pushes(false);
        laps.lap("ct_player_area");
        self.tick_remote_entities(running);
        laps.lap("ct_entities");
        self.tick_random_textures();
        // Breeze.tick's block dust: drawn by each client for the breezes it sees.
        if running {
            self.tick_breeze_effects();
        }
        self.tick_remote_guardian_eyes(running);
        laps.lap("ct_entity_effects");
        // Level.tickBlockEntities: a frozen level ticks no block entities.
        // A step advances the moving pistons created by the block event once,
        // rather than finishing them during the frozen ticks between steps.
        if running {
            self.tick_block_entity_anims();
            self.tick_remote_spawners();
            self.tick_remote_songs();
            self.client_tick_beacons();
            self.tick_remote_potent_sulfur();
            self.with_level(|b, level, ticks| {
                b.client_tick_block_entities(level, ticks);
            });
            // Defer piston entity sweeps (player and other bodies together in
            // ticker order) until after local travel, keeping pre-tick piston
            // collision shapes visible during travel.
            if self.block_ticks.piston_pushes.is_empty() {
                self.sync_moving_pistons();
            }
        }
        laps.lap("ct_block_entities");
        self.tick_hand();
        laps.lap("ct_hand");
        if running {
            // Timed by its own `tp_` steps.
            self.tick_particle_spawns(); // ParticleEngine.tick: tick_remote, after the rockets.
        } else if self.clock.still() {
            self.settle_rain_fog();
        }
        laps.skip();
        self.tick_frame_visuals(running);
        laps.lap("ct_frame_visuals");
        // Under `HORIZON_STILL` they wait for the world too: endermen's and blazes' particles
        // draw on the particles' random, and effects count down, on every tick a frozen
        // client runs, as many as the run took to get there.
        if !hold {
            self.tick_client_ambient();
            self.tick_client_effects();
        }
        laps.lap("ct_ambient");
        // Gui.tick: the titles, the action bar and the held item's name.
        if !hold {
            self.tick_hud();
        } else {
            // Only its countdowns wait: lying down still opens the bed's chat, waking closes it.
            self.tick_in_bed_chat();
        }
        self.tick_subtitles();
        laps.lap("ct_hud");
        self.tick_client_load();
        // Gui.tick: a dead player with no screen open gets the death screen,
        // or its respawn, also when the level loading screen has just closed.
        self.tick_remote_dead_player()?;
        laps.lap("ct_screens");
        // Those added before it tick before it: their pushes reach this move.
        let pushed = pushed_after.add_vector(self.remote_pushes(true));
        let sprint_window = self.settings.sprint_window;
        if self.player.is_none() || self.local_player_removed() {
            return Ok(());
        }
        // `ClientLevel.tickNonPassenger` counts the local player before LocalPlayer.tick's
        // loaded check, including while the level is frozen.
        if let Some(r) = self.remote.as_mut() {
            r.own_tick_count = r.own_tick_count.wrapping_add(1);
        }
        if self.player.is_none() || !self.remote.as_ref().is_some_and(|r| r.loaded_sent) {
            // Block entities still tick while LocalPlayer.tick and sendChanges wait for loading.
            return horizon_client::block_contact::in_client_level(self.dim.id(), || {
                self.push_remote_piston_entities()
            });
        }
        if let Some(remote) = self.remote.as_mut() {
            remote.creative_drops = remote.creative_drops.saturating_sub(1);
        }
        // LocalPlayer.tick reaches Player.tick once the client has loaded
        // (`ClientPacketListener.hasClientLoaded`), wherever the player is; its
        // endpoints bracket that work alone, also on the death screen, not the
        // level pass before it.
        let player = (mod_api::__private::listened(mod_api::HookId::PlayerTickPre)
            || mod_api::__private::listened(mod_api::HookId::PlayerTickPost))
        .then(|| self.local_player())
        .flatten();
        let player_from = entity_section_steps::player_before(self);
        let pre_hook_gliding = self.player.as_ref().map(|p| p.fall_flying);
        if let Some(player) = player {
            self.native_player_tick_pre(mod_api::__private::PlayerTickPreCall { player });
        }
        // A passenger collects obstacles after its vehicle's travel.
        let entity_collisions = if self.riding.is_some() {
            Vec::new()
        } else {
            self.player_vanilla_collisions()
        };
        let result = horizon_client::block_contact::in_client_level(self.dim.id(), || {
            self.tick_local_player(entity_collisions, pushed, sprint_window, pre_hook_gliding)
        });
        entity_section_steps::player_after(self, player_from);
        // `EntityEvent.Size` for the pose the tick set.
        self.native_local_player_size();
        if let Some(player) = player {
            self.native_player_tick_post(mod_api::__private::PlayerTickPostCall { player });
        }
        laps.lap("ct_player");
        result
    }

    /// `LocalPlayer.tick`'s `Player.tick` work: input, riding, motion, sleep
    /// and the state the server hears.
    pub(super) fn tick_local_player_body(
        &mut self,
        entity_collisions: Vec<horizon_core::geometry::Aabb>,
        pushed: Vec3,
        sprint_window: i32,
        was_gliding_before_hook: Option<bool>,
    ) -> Result<()> {
        // Player.tick's ItemCooldowns.tick, after Pre and after
        // handleKeybinds: this path replaces `tick_world`'s for a server's
        // client (multiplayer and the default single player), so the entries
        // advance here or the slot stays shaded until the server says the
        // entry ended. `onCooldownEnded` is the plain ItemCooldowns' no-op on
        // a client. Ticking it after the keybinds keeps a held use from
        // trying again a tick before the server's entry ends.
        self.cooldowns.tick();
        // Player.tick's sleep counter (the darkening and the wake-up fade).
        self.sleep_timer =
            super::super::tick_sleep_timer(self.sleep_timer, self.sleeping.is_some());
        if self.player.is_none() {
            return Ok(());
        }
        // The LevelLoadingScreen takes the input until the level is ready.
        let loading = self
            .remote
            .as_ref()
            .is_some_and(|r| r.level_load.is_active());
        self.tick_player_screen_effects(loading);
        let playing = self.screen == Screen::Playing && !loading && !self.dialog_open();
        let external_server = self.input_is_external_multiplayer();
        let (stick, bypass_square_movement, stick_keys) = if playing {
            self.input_move_for_tick(external_server)
        } else {
            self.input_move_rest();
            (None, false, None)
        };
        let jump = self.jump_for_tick(playing);
        let held = |action| playing && self.keys.held(action);
        let mut keys = Keys {
            forward: held(Action::Forward),
            backward: held(Action::Back),
            left: held(Action::Left),
            right: held(Action::Right),
            jump,
            shift: held(Action::Sneak),
            sprint: held(Action::Sprint),
            sprint_suppressed: false,
            analog: None,
            stick: None,
        }
        .with_stick(stick, stick_keys);
        // On a server (not this game's own server thread), the stick moves as the keys it sets do
        // (`KeyboardInput.tick`: 8 directions, full speed). The server only hears those keys
        // (`ServerboundPlayerInputPacket`), and an anticheat that predicts from them pulls back
        // a player moving at the stick's own angle and speed.
        if external_server {
            keys.analog = None;
        }
        let keys = self.mod_movement_keys(keys);
        let input = u8::from(keys.forward)
            | u8::from(keys.backward) << 1
            | u8::from(keys.left) << 2
            | u8::from(keys.right) << 3
            | u8::from(keys.jump) << 4
            | u8::from(keys.shift) << 5
            | u8::from(keys.sprint) << 6;
        // LocalPlayer.applyInput and aiStep: watching through another
        // entity, the player does not move itself; its keys still reach the
        // server, whose sneak check lets go of the camera.
        let keys = if self.controls_camera() {
            keys
        } else {
            Keys::default()
        };
        // A later movement-input hook may replace the stick with keys or with its own axes.
        // The opt-out belongs only to the analog direction selected by the controller hook.
        let bypass_square_movement = bypass_square_movement
            && !external_server
            && keys.analog.is_some()
            && keys.analog == stick;
        // The held lead's end eases from the look at the start of the tick
        // (`yRotO`/`xRotO`), as the local tick does; `tick` returns before it
        // reaches its own write when this window is a server client.
        self.rope_rot_old = (self.yaw, self.pitch);
        // Before the tick, and a rider's toggle in `remote_ride`.
        let was_flying = self.player.as_ref().is_some_and(|p| p.flying);
        let mut laps = horizon_client::spans::laps();
        // Keep the mod part of this tick's movement snapshot distinct for wall escape.
        let mut entity_collisions = entity_collisions;
        let first_mod = entity_collisions.len();
        if self.riding.is_none() {
            self.add_player_mod_boxes(&mut entity_collisions, self.own_entity_id() as u32, None);
        }
        self.sync_player_body(&entity_collisions[first_mod..]);
        // A dead player stays where it died, as on the death screen: also
        // while the respawn it asked for is on its way (the server hides the
        // screen), or while another screen is still open. It must not be
        // driven by its vehicle either.
        let dead = self.screen == Screen::Dead
            || self
                .player
                .as_ref()
                .is_some_and(|p| p.health.dead_or_dying());
        // Entity.rideTick runs the player's travel before seating it.
        let had_vehicle = self.riding.is_some();
        // A passenger moves with its vehicle (Entity.rideTick), not by itself.
        let riding = !dead && self.remote_ride(keys, sprint_window)?;
        // An unavailable seat makes remote_ride detach and walk this tick.
        // We skipped collecting walking obstacles while still mounted.
        let entity_collisions = if had_vehicle && self.riding.is_none() {
            let mut boxes = self.player_vanilla_collisions();
            let first_mod = boxes.len();
            self.add_player_mod_boxes(&mut boxes, self.own_entity_id() as u32, None);
            // The unavailable seat suppressed the earlier nudge. If the player
            // now walks inside a mod wall, escape on this tick, not the next.
            let solids = &boxes[first_mod..];
            if self.player.as_ref().is_some_and(|p| {
                let nearby = p.bounds().inflate(Vec3::new(2.0, 0.0, 2.0));
                solids.iter().any(|b| b.intersects(nearby))
            }) {
                let nudge = self.closest_space_nudge(solids);
                if let Some(player) = self.player.as_mut() {
                    player.nudge = nudge;
                }
            }
            boxes
        } else {
            entity_collisions
        };
        // The server sends no passenger's position: they sit where their
        // vehicles are now.
        self.position_riders();
        let Some(player) = self.player.as_mut() else {
            return Ok(());
        };
        // `Entity.isPassenger()` for this tick, from the vehicle the player
        // rides (as a guest turn sets it from the guest's vehicle): the
        // flying fall reset in `Player.aiStep` and the swim gate read it.
        player.is_passenger = riding;
        if !riding {
            player.fluids.boat = None;
        }
        if !riding && !self.replay.playing() {
            self.previous_position = player.position;
        }
        let before = (
            player.ground.on_ground,
            [player.velocity.x, player.velocity.y, player.velocity.z],
            [player.position.x, player.position.y, player.position.z],
        );
        let sleeping = self.sleeping;
        let sleep_position = sleeping.and_then(|head| self.sleeping_position(head));
        let Some(player) = self.player.as_mut() else {
            return Ok(());
        };
        // The entity's deathTime, not the age of a possibly replaced DeathScreen.
        if player.health.dead_or_dying() {
            self.ui.death_time += 1;
        }
        let was_gliding = was_gliding_before_hook.unwrap_or(player.fall_flying);
        laps.lap("ct_player_ride");
        // LivingEntity.isImmobile: a sleeper lies still, even if its bed's
        // shape is unavailable here; only the server decides when to wake.
        if sleeping.is_some() {
            if let Some(at) = sleep_position {
                player.position = at;
            }
            player.velocity = Vec3::ZERO;
            player.pitch = 0.0;
        } else if !dead && !riding {
            player.client_side = true;
            player.velocity = player.velocity.add_vector(pushed);
            // LivingEntity.checkAutoSpinAttack: a Riptide spin that touches a
            // mob ends and bounces back; the server deals the hit.
            player.spin_targets.clear();
            if player.auto_spin_attack_ticks > 0 {
                player.spin_targets.extend(
                    self.mobs
                        .iter()
                        .filter(|m| !m.removed)
                        .map(|m| (m.id, m.bounds())),
                );
            }
            self.with_client_motion_random(|game| {
                game.with_local_player_section_observer(|game| -> Result<()> {
                    let Some(player) = game.player.as_mut() else {
                        return Ok(());
                    };
                    let mut motion = MotionWorld {
                        entities: &entity_collisions,
                        player,
                        scene: &mut game.world,
                        assets: &game.pack.assets,
                        collision_binding: game.collision,
                        resources: game.motion,
                        health: &game.health_resources,
                        loop_context: &game.loop_context,
                        damage_hooks: &game.damage_hooks,
                        tag_items: None,
                        block_registries: None,
                    };
                    if bypass_square_movement {
                        motion.controlled_simulation_tick_with_linear_stick(keys, sprint_window)?;
                    } else {
                        motion
                            .controlled_simulation_tick_with_sprint_window(keys, sprint_window)?;
                    }
                    Ok(())
                })
            })?;
        } else if dead {
            player.health.advance_clock();
        }
        laps.lap("ct_player_move");
        let Some(player) = self.player.as_mut() else {
            return Ok(());
        };
        // Player.tick holds the player at the world's edge after the move: X
        // and Z clamp, Y does not (Player.java:264-265). A passenger is left
        // alone: Entity.rideTick runs Player.tick and only then seats the rider
        // on the vehicle (`Entity.java:2433-2439`), so the seat's position is
        // what survives the tick, and clamping here would pull a rider off a
        // seat that legally sits past the edge.
        if !riding {
            player.position.x = player.position.x.clamp(-2.9999999E7, 2.9999999E7);
            player.position.z = player.position.z.clamp(-2.9999999E7, 2.9999999E7);
        }
        // The server decides fire the window cannot predict (blaze fireballs,
        // fire aspect, lightning): Entity.isOnFire reads the synched flag, so
        // the predicted tick's countdown must not end it while it is set.
        player.fire_ticks = hold_server_fire(
            player.fire_ticks,
            self.remote.as_ref().is_some_and(|r| r.own_on_fire),
        );
        // LocalPlayer.onUpdateAbilities: flight turned on or off (a double
        // jump, a spectator, landing) is sent to the server.
        let flying = player.flying;
        // LocalPlayer.aiStep: a glide this client started is sent to the
        // server (ServerboundPlayerCommandPacket START_FALL_FLYING).
        let started_gliding = player.fall_flying && !was_gliding;
        let events = std::mem::take(&mut player.events);
        self.previous_eye = self.eye;
        self.eye += (player.dimensions.eye_height - self.eye) * 0.5;
        self.play_remote_motion_events(events);
        self.seat_own_passengers();
        // The server owns health and hunger.
        self.apply_remote_health();
        self.tick_avatar(before, false);
        // LivingEntity.tick: a sleeper's xRot is 0.
        if sleeping.is_some() {
            self.pitch = 0.0;
            self.snap_player_model_rotation();
        }
        // The player's own model (third person, the inventory's preview).
        if !self.replay.playing() {
            self.tick_player_model();
        }
        self.client_hooks_tick();
        if !dead {
            self.remote_tick_using();
        }
        if flying != was_flying {
            self.send(S::PlayerAbilities(play::PlayerAbilitiesRequest {
                flags: if flying { 2 } else { 0 },
            }));
        }
        if started_gliding {
            let id = self.remote.as_ref().map_or(0, |r| r.entity_id);
            self.send(S::PlayerCommand(play::PlayerCommand {
                id,
                action: 6,
                data: 0,
            }));
        }
        // LocalPlayer.sendChanges sends `input.keyPresses`, which an auto-jump's `makeJump` set to
        // jump for this tick: the server's prediction plays the jump from it. Sent as held, the jump
        // was the client's alone, and the server saw a jump its keys didn't allow.
        let auto_jumped = self.player.as_ref().is_some_and(|p| p.was_auto_jump);
        // Minecraft.tick: travel (including a passenger's rideTick) is over. Apply the
        // moving blocks before sampling the position and flags for this tick's one send.
        if !self.block_ticks.piston_pushes.is_empty() {
            self.push_remote_piston_entities()?;
            if let Some(player) = &mut self.player {
                let events = std::mem::take(&mut player.events);
                self.play_remote_motion_events(events);
            }
        }
        self.observe_local_player_moved();
        self.remote_send_state(input | u8::from(auto_jumped) << 4);
        laps.lap("ct_player_after");
        Ok(())
    }

    /// What rides the local player follows its move (`tickPassenger`).
    pub(in crate::game) fn seat_own_passengers(&mut self) {
        self.seat_own_stands();
        // Other players on this player (possibly through a plugin seat) follow this tick too;
        // the full pass only when something rides this player.
        if self.remote.as_ref().is_some_and(|r| {
            let me = r.entity_id as u32;
            r.passenger_vehicles.values().any(|seat| seat.vehicle == me)
        }) {
            self.position_riders();
        }
    }

    pub(in crate::game) fn play_remote_motion_events(
        &mut self,
        events: Vec<horizon_client::motion::MotionEvent>,
    ) {
        let (sneaking, swimming) = self.player.as_ref().map_or((false, false), |player| {
            (
                player.pose == horizon_client::pose::Pose::Crouching,
                player.swimming,
            )
        });
        for event in events {
            match event {
                horizon_client::motion::MotionEvent::Emission {
                    position,
                    state,
                    muffled,
                } => {
                    let at = [position.x, position.y, position.z];
                    let sounds = self.own_sound_type(at, state, mod_api::BlockSoundCause::Step);
                    // Player.playStepSound: muffled under the swim sound in water.
                    let (volume, pitch) = if muffled {
                        (sounds.volume * 0.05, sounds.pitch * 0.8)
                    } else {
                        (sounds.volume * 0.15, sounds.pitch)
                    };
                    // `entity_footstep`: a mod may take the step over.
                    let mut canceled = false;
                    if mod_api::__private::listened(mod_api::HookId::EntityFootstep) {
                        self.native_entity_footstep(mod_api::__private::EntityFootstepCall {
                            entity: self.own_entity_id() as u32,
                            kind: "minecraft:player",
                            pos: position,
                            state: mod_api::BlockStateId(state.0),
                            sound: &sounds.step,
                            volume,
                            pitch,
                            muffled,
                            sneaking,
                            swimming,
                            canceled: &mut canceled,
                        });
                    }
                    if !canceled {
                        self.play_client_player_sound(&sounds.step, volume, pitch);
                    }
                }
                horizon_client::motion::MotionEvent::Swim { volume, pitch } => {
                    self.play_client_player_sound("minecraft:entity.player.swim", volume, pitch);
                }
                // Entity.doWaterSplashEffect on the client's own level: the
                // server's splash skips this player (Player.playSound), and
                // its particles are the client's own.
                horizon_client::motion::MotionEvent::Splash {
                    high_speed,
                    volume,
                    pitch,
                } => {
                    let name = if high_speed {
                        "minecraft:entity.player.splash.high_speed"
                    } else {
                        "minecraft:entity.player.splash"
                    };
                    self.play_client_player_sound(name, volume, pitch);
                }
                horizon_client::motion::MotionEvent::SplashParticle {
                    bubble,
                    position,
                    velocity,
                } => {
                    use horizon_client::particles::{ParticleOptions, ParticleType};
                    let kind = if bubble {
                        ParticleType::Bubble
                    } else {
                        ParticleType::Splash
                    };
                    self.particles.add(
                        &ParticleOptions::simple(kind),
                        [position.x, position.y, position.z],
                        [velocity.x, velocity.y, velocity.z],
                    );
                }
                horizon_client::motion::MotionEvent::Chime { volume, pitch } => {
                    self.play_client_player_sound(
                        "minecraft:block.amethyst_block.chime",
                        volume,
                        pitch,
                    );
                }
                // NetherPortalBlock.entityInside on the client's own level:
                // the portal overlay and its trigger sound (the server moves
                // the player).
                horizon_client::motion::MotionEvent::PowderSnowMelt { pos } => {
                    self.powder_snow_melt(pos);
                }
                horizon_client::motion::MotionEvent::InsidePortal { .. } => {
                    self.client_inside_nether_portal();
                }
                // HoneyBlock.maybeDoSlideEffects on the client's own level:
                // the slide sound, heard here (LocalPlayer.playSound); the
                // particles come from the server's event 53.
                horizon_client::motion::MotionEvent::HoneySlide { sound: true, .. } => {
                    self.play_client_player_sound("minecraft:block.honey_block.slide", 1.0, 1.0);
                }
                // LivingEntity.causeFallDamage and HoneyBlock.fallOn on the
                // client's own level: the fall and honey sounds are heard here
                // (LocalPlayer.playSound); the server's copy skips this player
                // (Player.playSound).
                horizon_client::motion::MotionEvent::Fall(event) => self.block_fall(event),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::game::native_client_session::tests::logged_client;
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_client::auth::{AuthSession, ChatKeyPair, now_millis, set_chat_keys_for};
    use horizon_client::chunk::Chunk;
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::Vec3;
    use horizon_protocol::rsa::RsaPrivateKey;
    use horizon_protocol::secure_chat::ProfileKey;
    use mod_api::{ClientHost, ClientPacketSendEvent, Flow, Hooks, ModEntry};
    use std::sync::{Arc, Mutex};

    #[test]
    #[ignore = "daily"]
    fn a_slow_shader_cannot_cover_a_ready_world_after_the_hold_expires() {
        use crate::game::Screen;
        use crate::game::native_entity_refs::tests::run_fresh_cases;
        use crate::game::native_hooks::particle_count_tests::frame_scene;
        use horizon_client::level_loading::{Reason, SCREEN_HOLD_TIMEOUT_MS};

        let name = "game::remote::tick::tests::a_slow_shader_cannot_cover_a_ready_world_after_the_hold_expires";
        if run_fresh_cases(name, "HORIZON_SLOW_SHADER_CHILD", &["load"]) {
            return;
        }
        with_client_game(|game| {
            let _server = logged_client(game);
            let _event_loop = frame_scene(game);
            game.screen = Screen::Playing;
            let load = &mut game.remote.as_mut().unwrap().level_load;
            load.start_client_load(0, Reason::Other);
            load.loading_packets_received();
            load.player_section_ready();
            // The build stays pending until polled, even on a fast driver.
            let pack = tempfile::tempdir().unwrap();
            for (file, text) in [
                (
                    "horizon-shaders.toml",
                    "schema = 1\nid = \"slow\"\nname = \"Slow\"\nversion = \"1\"\napi = \"0.2\"\n\
                     [[post]]\nfile = \"post.wgsl\"\n",
                ),
                (
                    "post.wgsl",
                    "fn post(input: PostInput) -> vec4<f32> { return input.color; }\n",
                ),
            ] {
                std::fs::write(pack.path().join(file), text).unwrap();
            }
            game.settings.horizon.shader_pack = pack.path().to_str().unwrap().into();
            game.tick_shader_pack_loading();
            game.tick_client_load_at(1);
            let overlay =
                |g: &mut crate::game::Game<'_>| g.prepare_reload_overlay([320, 240]).0.is_some();
            assert!(overlay(game));
            game.tick_client_load_at(SCREEN_HOLD_TIMEOUT_MS + 1000);
            assert!(!game.remote_loading());
            assert!(
                !overlay(game),
                "the level has stopped waiting for this build"
            );
            game.screen = Screen::Paused;
            assert!(!overlay(game));
            game.screen = Screen::Playing;
            assert!(!overlay(game), "resume must not restart the overlay");
            assert!(game.renderer.as_ref().unwrap().shader_pack_loading());
        });
    }

    struct PacketLog(Arc<Mutex<Vec<String>>>);

    #[mod_api::__subscriptions]
    impl Hooks for PacketLog {
        fn client_packet_send(
            &self,
            _: &dyn ClientHost,
            e: &mut ClientPacketSendEvent<'_>,
        ) -> Flow {
            self.0.lock().unwrap().push(e.packet.id.to_string());
            Flow::Continue
        }
    }

    /// A ping arriving during Minecraft.runTick's tick loop waits for the
    /// next frame's PacketProcessor.processQueuedPackets.
    #[test]
    #[ignore = "daily"]
    fn catch_up_ticks_finish_before_answering_a_new_ping() {
        use horizon_client::net::{Event, ingress::Producer};
        use horizon_protocol::packets::{configuration::Ping, play::Clientbound};

        struct PingAfterTick(Mutex<Option<Producer<Event>>>);

        #[mod_api::__subscriptions]
        impl Hooks for PingAfterTick {
            fn client_tick_post(
                &self,
                _: &mut dyn ClientHost,
                _: &mut mod_api::ClientTickPostEvent,
            ) {
                if let Some(send) = self.0.lock().unwrap().take() {
                    send.send(Event::Packet(Box::new(Clientbound::Ping(Ping { id: 7 }))))
                        .unwrap();
                }
            }
        }

        with_client_game(|game| {
            let _server = logged_client(game);
            let send = game.remote.as_ref().unwrap().session.ingress_for_test();
            let packets = Arc::new(Mutex::new(Vec::new()));
            let mods = vec![
                ModEntry::new("ping", Box::new(PingAfterTick(Mutex::new(Some(send))))),
                ModEntry::new("packet_log", Box::new(PacketLog(packets.clone()))),
            ];
            mod_platform::testing::with_mods(mods.into(), || {
                game.client_tick_steps(2, None).unwrap();
                game.client_tick_steps(1, None).unwrap();
            });
            let packets = packets.lock().unwrap();
            let tick = "minecraft:client_tick_end";
            let pong = "minecraft:pong";
            let sent: Vec<_> = packets
                .iter()
                .map(String::as_str)
                .filter(|&id| id == tick || id == pong)
                .collect();
            assert_eq!(sent, [tick, tick, pong, tick]);
        });
    }

    struct ClearKeysOnDrop(u128);
    impl Drop for ClearKeysOnDrop {
        fn drop(&mut self) {
            set_chat_keys_for(self.0, None);
        }
    }

    /// A client tick and a frame's entity geometry name their steps and families, so a
    /// capture can say where their time went.
    #[test]
    #[ignore = "daily"]
    fn client_tick_and_entity_draw_record_their_spans() {
        use horizon_protocol::packets::play::{self, Clientbound as C};
        with_client_game(|game| {
            let server = logged_client(game);
            game.options.split_guest = true;
            {
                let remote = game.remote.as_mut().unwrap();
                remote.logged_in = true;
                remote.loaded_sent = true;
            }
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(0, 0));
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            let types = {
                let r = game.remote.as_ref().unwrap();
                let types = r.builtin.registries.get("minecraft:entity_type").unwrap();
                ["minecraft:pig", "minecraft:player"].map(|name| types.id(name).unwrap())
            };
            // A player spawns only once the player list holds it.
            game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                actions: 1,
                entries: vec![play::PlayerInfo {
                    uuid: 102,
                    name: Some("Alex".into()),
                    ..Default::default()
                }],
            }))
            .unwrap();
            for (i, kind) in types.into_iter().enumerate() {
                game.handle_packet(C::AddEntity(play::AddEntity {
                    id: 101 + i as i32,
                    uuid: 101 + i as u128,
                    kind,
                    position: [0.5, 64.0, 2.5 + i as f64],
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                }))
                .unwrap();
            }
            assert_eq!(game.mobs.len(), 2, "the pig and the other player");

            horizon_client::spans::record_here(true);
            let _ = horizon_client::spans::take_raw();
            game.tick_remote().unwrap();
            game.joined_geometry(
                glam::DVec3::new(0.5, 65.0, 0.5),
                1.0,
                None,
                &mut Vec::new(),
                &mut Vec::new(),
            );
            let spans = horizon_client::spans::take_raw();
            horizon_client::spans::record_here(false);
            server.shutdown();

            let names: Vec<&str> = spans.iter().map(|s| s.name).collect();
            for name in [
                "ct_level",
                "ct_entities",
                "ct_mobs",
                "ct_objects",
                "ct_player",
                "tp_emitters",
                "tp_added",
                "tp_engine",
                "eg_mobs",
                "eg_players",
            ] {
                assert!(names.contains(&name), "{name} missing: {names:?}");
            }
            // The entities' steps run inside `ct_entities`, so their times are not counted twice.
            let depth = |name| spans.iter().find(|s| s.name == name).unwrap().depth;
            assert_eq!(depth("ct_mobs"), depth("ct_entities") + 1);
            assert_eq!(depth("tp_emitters"), depth("tp_engine") + 1);
        });
    }

    /// Vanilla `MultiPlayerGameMode.tick` runs `ensureHasSentCarriedItem` and
    /// then `connection.tick` (`ClientPacketListener.tick`), so a newly ready
    /// profile key pair sends `ChatSessionUpdate` at the start of the tick
    /// right after `SetCarriedItem` and before the player's movement packet.
    #[test]
    #[ignore = "daily"]
    fn chat_session_update_sends_after_held_slot_and_before_player_move() {
        let uuid: u128 = 0x1030_0000_0000_4000_8000_0000_0000_0103;
        let _clear = ClearKeysOnDrop(uuid);
        let private = RsaPrivateKey::generate(128).unwrap();
        let now = now_millis();
        set_chat_keys_for(
            uuid,
            Some(Arc::new(ChatKeyPair {
                private,
                public: ProfileKey {
                    expires_at: now + 3_600_000,
                    key: vec![1, 2, 3, 4],
                    signature: vec![5, 6, 7, 8],
                },
                refreshed_after: now + 1_800_000,
            })),
        );

        let packets = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new(
            "packet_log",
            Box::new(PacketLog(packets.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                let server = logged_client(game);
                game.options.split_guest = true;
                game.split_auth = Some(Arc::new(AuthSession::new("Tester", uuid, "tok")));
                {
                    let remote = game.remote.as_mut().unwrap();
                    remote.logged_in = true;
                    remote.online_mode = true;
                    remote.profile = uuid;
                    remote.loaded_sent = true;
                    remote.carried.set(Some(0));
                }
                game.selected = 2;
                game.streaming
                    .insert_remote(&mut game.world, Chunk::empty(0, 0));
                game.player =
                    Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
                packets.lock().unwrap().clear();

                game.tick_remote().unwrap();

                let sent = packets.lock().unwrap().clone();
                let carried = sent
                    .iter()
                    .position(|id| id == "minecraft:set_carried_item")
                    .expect("expected SetCarriedItem");
                let chat_session = sent
                    .iter()
                    .position(|id| id == "minecraft:chat_session_update")
                    .expect("expected ChatSessionUpdate");
                let player_move = sent
                    .iter()
                    .position(|id| id.starts_with("minecraft:move_player_"))
                    .expect("expected player movement packet");
                let tick_end = sent
                    .iter()
                    .position(|id| id == "minecraft:client_tick_end")
                    .expect("expected ClientTickEnd");

                assert_eq!(
                    chat_session,
                    carried + 1,
                    "ChatSessionUpdate must immediately follow SetCarriedItem: {sent:?}"
                );
                assert!(
                    chat_session < player_move,
                    "ChatSessionUpdate must precede player movement: {sent:?}"
                );
                assert!(
                    player_move < tick_end,
                    "player movement must precede ClientTickEnd: {sent:?}"
                );
                server.shutdown();
            });
        });
    }
}
