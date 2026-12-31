//! 3D scene view setup, occlusion, environment sampling, and world-pass rendering.

use super::*;

/// The viewed entity's pose, before panorama rotation and projection effects.
pub(super) struct SceneView {
    pub(super) camera: glam::DVec3,
    pub(super) eye: Option<(glam::DVec3, [f32; 2])>,
    pub(super) underwater: bool,
    pub(super) view_yaw: f32,
    pub(super) view_pitch: f32,
}

pub(super) struct SceneEnvironment {
    pub(super) sky: horizon_client::environment::Sky,
    pub(super) biome: u16,
    pub(super) water_fog: [f32; 3],
    pub(super) rain: f32,
    pub(super) thunder: f32,
    pub(super) polytone_frame: Option<horizon_client::environment::Frame>,
}

impl Game<'_> {
    pub(super) fn prepare_scene_view(&mut self, camera_alpha: f64) -> SceneView {
        self.apply_requested_camera_type();
        let vanilla = self.camera_view(camera_alpha as f32);
        let mod_camera = !self.shows_panorama();
        // Asked for again each frame, in `camera_pose` or `camera_roll`.
        self.hand_follows_camera.set(false);
        let view = vanilla.map(|view| {
            if mod_camera {
                self.native_camera_pose_now(camera_alpha as f32, view)
            } else {
                view
            }
        });
        let sequence = self.sequence_frame_roll.take();
        // A sequence's `camera_roll` was asked ahead of this frame: what it asked of the
        // hand still holds.
        if matches!(sequence, Some((_, true))) {
            self.hand_follows_camera.set(true);
        }
        let sequence_roll = sequence.map(|(roll, _)| roll);
        self.posed_roll = if mod_camera && view.is_some() {
            self.control_camera
                .and_then(|camera| camera.roll)
                .or(sequence_roll)
                .unwrap_or_else(|| self.native_camera_roll_now(camera_alpha as f32))
        } else {
            0.0
        };
        // What faces the camera (particles, item sprites, block entity text) faces a mod's.
        // A spectated entity's view is not the local player's yaw and pitch
        // (`Camera.setup` reads the camera entity), so it is kept too.
        let spectating = self.spectated_camera_snapshot().is_some();
        self.posed_rotation = view
            .filter(|posed| spectating || Some(*posed) != vanilla)
            .map(|(_, yaw, pitch)| (yaw, pitch));
        let eye = view.map(|_| {
            (
                glam::DVec3::from_array(self.view.eye),
                self.view.eye_rotation,
            )
        });
        let (camera, underwater, view_yaw, view_pitch) = match view {
            Some((c, yaw, pitch)) => (
                c,
                self.camera_submersion([c.x, c.y, c.z]) == horizon_client::fog::FogType::Water,
                yaw,
                pitch,
            ),
            None => (
                glam::DVec3::new(0.5, 100.0, 0.5),
                false,
                self.yaw,
                self.pitch,
            ),
        };
        SceneView {
            camera,
            eye,
            underwater,
            view_yaw,
            view_pitch,
        }
    }

    pub(super) fn start_scene_occlusion(&mut self, camera: glam::DVec3, block: [i32; 3]) -> bool {
        // The camera inside an opaque block sees nothing through it: disable.
        let cave_culling = !self
            .res
            .facts()
            .get(self.world.drawn_block(block[0], block[1], block[2]))
            .solid_render;
        // The cave culling search runs on its worker while the frame is prepared.
        if cave_culling
            && self.title.is_none()
            && let Some(renderer) = self.renderer.as_mut()
        {
            horizon_client::spans::time("occlusion", || {
                renderer.start_occlusion(camera, (self.streaming.radius * 16) as f32)
            });
        }
        self.wake_hidden_meshes(camera, cave_culling);
        cave_culling
    }

    pub(super) fn sample_scene_environment(
        &mut self,
        pose: &SceneView,
        block: [i32; 3],
        alpha: f64,
    ) -> SceneEnvironment {
        let SceneView {
            camera, underwater, ..
        } = *pose;
        let biome = self
            .world
            .chunks
            .get(&(block[0] >> 4, block[2] >> 4))
            .map(|c| c.biome(block[0], block[1], block[2]))
            .unwrap_or(0);
        let environment = self.view_environment();
        // EnvironmentAttributeProbe: the spatially interpolated biome colours,
        // Gaussian-weighted over the biomes around the camera at each quart cell's
        // block 4q + 2 (26.4's SpatialAttributeInterpolator; the cell's own biome
        // where the column holds one per quart cell), plains where no chunk is loaded.
        let biomes = world_biomes!(self);
        let weights = {
            let chunks = &self.world.chunks;
            let plains = biomes.id("minecraft:plains");
            horizon_client::biome::gaussian_weights(camera.to_array(), |qx, qy, qz| {
                chunks
                    .get(&(qx >> 2, qz >> 2))
                    .map_or(plains, |c| c.biome(qx * 4 + 2, qy * 4 + 2, qz * 4 + 2))
            })
        };
        // visual/water_fog_color: no dimension sets it, its default is #050533.
        let water_fog = horizon_client::biome::blend_rgb(&weights, |b| {
            horizon_client::biome::rgb(biomes.get(b).water_fog)
        });
        // The attribute stack, with the camera's biome mix in the probe's order; the biome
        // maps as the packs left them.
        let attributes_of = |b: u16| {
            let info = biomes.get(b);
            environment.biome(&info.name).unwrap_or(&info.attributes)
        };
        let mut blend = horizon_world::environment_system::BiomeBlend::default();
        for &(b, weight) in &weights {
            blend.accumulate(weight, attributes_of(b));
        }
        // The packs' biome post-process group, mixed the same way where they set one.
        let empty = horizon_world::environment_attributes::AttributeMap::default();
        let post_of = |b: u16| {
            environment
                .biome_post(&biomes.get(b).name)
                .unwrap_or(&empty)
        };
        let mut post_blend = horizon_world::environment_system::BiomeBlend::default();
        if environment.has_biome_post() {
            for &(b, weight) in &weights {
                post_blend.accumulate(weight, post_of(b));
            }
        }
        let (rain, thunder) = self.view_weather(alpha as f32);
        // What the packs' attribute expressions read (only a pack's stack has any).
        let mut polytone_frame = None;
        if self.pack.environments.is_some()
            || self.pack.polytone_particles.is_some()
            || self.pack.polytone_post.is_some()
            || self.gui.atlas.text_shaders.needs_frame()
        {
            let light = self.world.light(block[0], block[1], block[2]);
            let frame = horizon_client::environment::Frame {
                rain,
                thunder,
                game_time: self.world.game_time,
                day_time: self.view_day_time(),
                render_distance: self.streaming.radius,
                sky_type: match self.dimension_type().skybox {
                    horizon_world::dimension_type::Skybox::Overworld => 1,
                    horizon_world::dimension_type::Skybox::End => 2,
                    horizon_world::dimension_type::Skybox::None => 0,
                },
                dimension: self.dim.id().to_owned(),
                player: self.player.as_ref().map_or(camera.to_array(), |p| {
                    [p.position.x, p.position.y, p.position.z]
                }),
                player_velocity: self
                    .player
                    .as_ref()
                    .map_or([0.0; 3], |p| [p.velocity.x, p.velocity.y, p.velocity.z]),
                player_on_ground: self.player.as_ref().is_some_and(|p| p.ground.on_ground),
                in_water: underwater,
                camera: camera.to_array(),
                sky_light: i32::from(light >> 4),
                block_light: i32::from(light & 15),
                biome: biomes.get(biome).name.clone(),
                temperature: biomes.get(biome).temperature,
                downfall: biomes.get(biome).downfall,
            };
            if let Some(particles) = &self.pack.polytone_particles
                && let Ok(mut f) = particles.frame.write()
            {
                f.clone_from(&frame);
            }
            polytone_frame = Some(frame.clone());
            environment.set_frame(frame);
        }
        let view_day_time = self.view_day_time();
        // A timeline track reads the clock its timeline names; the clock
        // the viewed day time follows is the viewed day time itself (with
        // any view override applied), every other clock its own total --
        // so an overworld-named track in another dimension reads the
        // overworld clock, not this dimension's day time.
        let clock = |name: &str| {
            if name == self.active_clock() {
                view_day_time
            } else {
                self.named_clock_time(name)
            }
        };
        let mut sky = environment.sample(&horizon_client::environment::Sample {
            day_time: view_day_time,
            clock: Some(&clock),
            rain,
            thunder,
            blend: Some(&blend),
            biome: Some(attributes_of(biome)),
            post_blend: Some(&post_blend),
            post_biome: Some(post_of(biome)),
        });
        self.end_flash_sky(&mut sky, alpha);
        // Shader pack uniforms can be absent, and use the world's weather rather than the
        // camera's. Resource pack lighting always follows the view, even without shaders.
        sky.lightmap_world = match self.dim {
            Dim::Overworld => 0,
            Dim::Nether => -1,
            Dim::End => 1,
            Dim::Extra(_) => 2,
        };
        if self.flash > 0 && !self.settings.file.bool("hideLightningFlashes") {
            // ClientLevel's flash layer while skyFlashTime > 0: the sky colour
            // moves 22% of the way to (0.8, 0.8, 1.0).
            let flash = [0.8, 0.8, 1.0];
            sky.sky_color =
                std::array::from_fn(|i| sky.sky_color[i] + (flash[i] - sky.sky_color[i]) * 0.22);
            sky.sky_light_factor = 1.0;
            sky.lightning_flash = true;
        }

        SceneEnvironment {
            sky,
            biome,
            water_fog,
            rain,
            thunder,
            polytone_frame,
        }
    }

    pub(super) fn render_scene_with(
        &mut self,
        size: [u32; 2],
        reload_frame: Option<ReloadOverlayFrame>,
        prepare: spans::Guard,
        mut pr: spans::Laps,
        consume: impl FnOnce(&mut Renderer, &Frame<'_>) -> Result<bool>,
    ) -> Result<bool> {
        let alpha = self.frame_world_partial_tick();
        // Camera.getCameraEntityPartialTicks: the view, the hand and the
        // player's own model stay smooth while the level is frozen.
        let camera_alpha = self.clock.camera_fraction();

        let pose = self.prepare_scene_view(camera_alpha);
        let SceneView {
            camera,
            eye,
            underwater,
            view_yaw,
            view_pitch,
        } = pose;
        pr.lap("pr_camera");
        self.update_audio_listener([camera.x, camera.y, camera.z], view_yaw, view_pitch);
        pr.lap("pr_listener");
        let block = [
            camera.x.floor() as i32,
            camera.y.floor() as i32,
            camera.z.floor() as i32,
        ];
        // LevelRenderer.compileSections uses the positioned camera, including a
        // spectator's view and third-person pullback, to identify nearby edits.
        self.flush_immediate_meshes(Some(block));

        let cave_culling = self.start_scene_occlusion(camera, block);
        pr.lap("pr_occlusion");

        let SceneEnvironment {
            mut sky,
            biome,
            water_fog,
            rain,
            thunder,
            polytone_frame,
        } = self.sample_scene_environment(&pose, block, alpha);
        pr.lap("pr_environment");
        let mut lines = Vec::new();
        let visuals = if self.title.is_none() {
            self.native_frame_visuals(alpha, &mut lines)
        } else {
            native_visuals::FrameVisuals::default()
        };
        let emissive_layers = if self.title.is_none() {
            let mut requests = Vec::new();
            self.native_emissive(&mut requests);
            // Native mods' overlays first, then the packs' OptiFine emissive blocks.
            horizon_client::native_emissive::table(
                &self.pack.render.sprite_layers,
                requests,
                &self.pack.render.emissive,
            )
        } else {
            Vec::new()
        };
        pr.lap("pr_native_visuals");
        let view = horizon_client::camera::view_matrix(view_yaw, view_pitch);
        let at = camera.to_array();
        // GameRenderer.render3dHud: the debug crosshair, first person with the HUD shown.
        let mut crosshair = horizon_client::gizmos::Gizmos::default();
        if debug_crosshair_drawn(
            self.debug_crosshair(),
            self.camera_type.is_first_person(),
            self.ui.hide_gui,
            self.shows_panorama(),
            self.overlay_holds_view(),
        ) {
            let scale = Self::gui_metrics(size, self.settings.gui_scale_inputs()).scale;
            crosshair.debug_crosshair(at, view_pitch, view_yaw, scale);
            // Its pass draws with the view alone, no pose: a mod's roll turns the axes about
            // the view direction instead, so they turn with the world.
            if self.posed_roll != 0.0 {
                let turn =
                    view.inverse() * horizon_client::camera::view_roll(self.posed_roll) * view;
                crosshair.turn_on_top(at, turn.as_dmat4());
            }
        }
        let debug_crosshair = horizon_client::gizmos::camera_relative(&crosshair.on_top, at, view);
        // LevelExtractor.extractBlockOutline: model translucency controls draw order;
        // no outline when an entity is targeted (Minecraft.hitResult an EntityHitResult).
        let mut outline_after_terrain = false;
        // GameRenderer.shouldRenderBlockOutline: not with the HUD hidden (F1), and only for a
        // player who may build. Adventure players only get one with a CAN_BREAK or
        // CAN_PLACE_ON item matching the block, and spectators only over a block that
        // shows as interactable in spectator mode (a menu block or a portal), whether
        // or not Horizon opens its menu for them. An open screen does not hide it:
        // vanilla checks the HUD and the game mode, not the screen.
        let adventure = self.mode == horizon_client::command::args::GameMode::Adventure;
        self.ask_crosshair();
        let spectator_hit = if self.spectator() { self.pick() } else { None };
        let can_build = self.may_build()
            || adventure
            || spectator_hit.is_some_and(|h| self.block_outline_allowed(&h));
        let entity_targeted = self.entity_targeted();
        let panorama = self.shows_panorama();
        let draw_outline =
            block_outline_drawn(self.ui.hide_gui, entity_targeted, can_build, panorama);
        let block_hit = if draw_outline {
            spectator_hit.or_else(|| self.pick())
        } else {
            None
        };
        let outline = if draw_outline {
            block_hit
                .as_ref()
                .filter(|h| self.block_outline_allowed(h))
                .filter(|h| {
                    let state = self.crosshair_state(h.pos);
                    let mut canceled = false;
                    self.native_block_highlight(h.pos, state, alpha as f32, &mut canceled);
                    !canceled
                })
                .map(|h| {
                    let state = self.crosshair_state(h.pos);
                    let f = self.res.facts().get(state);
                    outline_after_terrain = self
                        .pack
                        .render
                        .model_catalog
                        .collect(state, BlockPos::new(h.pos[0], h.pos[1], h.pos[2]))
                        .is_ok_and(|models| {
                            models
                                .iter()
                                .any(|(_, model)| model.faces.iter().any(|f| f.translucent))
                        });
                    let o = if f.outline_offset {
                        self.pack
                            .context
                            .tables
                            .offset(state, h.pos[0], h.pos[2])
                            .unwrap_or([0.0; 3])
                    } else {
                        [0.0; 3]
                    };
                    let p = h.pos.map(f64::from);
                    if let Some(published) = self.published_shapes(state, h.pos) {
                        return published
                            .outline_shape()
                            .edges()
                            .iter()
                            .map(|e| std::array::from_fn(|i| p[i % 3] + e[i]))
                            .collect();
                    }
                    if let Some(edges) = self
                        .collision
                        .cached_shapes()
                        .context_outline_edges(state, self.outline_context_kind())
                    {
                        return edges
                            .iter()
                            .map(|e| std::array::from_fn(|i| p[i % 3] + o[i % 3] + e[i]))
                            .collect();
                    }
                    if let Some(b) =
                        self.context_outline(&self.world, h.pos, state, true, &self.be_anims)
                    {
                        return horizon_client::blocks::cube_edges()
                            .iter()
                            .map(|e| {
                                std::array::from_fn(|i| {
                                    let k = i % 3;
                                    p[k] + b[k] + e[i] * (b[k + 3] - b[k])
                                })
                            })
                            .collect();
                    }
                    f.outline_edges
                        .iter()
                        .map(|e| std::array::from_fn(|i| p[i % 3] + o[i % 3] + e[i]))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        pr.lap("pr_outline");
        let title = self.shows_panorama();
        let (yaw, pitch) = if title {
            // PanoramaRenderer: the title cube spins at 0.1 degrees per tick, pitched 10 degrees.
            (
                self.panorama_rotation.update(
                    self.started.elapsed().as_secs_f32(),
                    self.settings.file.double("panoramaScrollSpeed") as f32,
                ),
                10.0,
            )
        } else {
            (view_yaw, view_pitch)
        };
        let fov_degrees = if title {
            85.0
        } else {
            self.fov_degrees(camera_alpha as f32, camera.to_array())
        };
        let camera_effects = !title;
        let bob = if !camera_effects {
            glam::Mat4::IDENTITY
        } else {
            self.bob_matrix(camera_alpha as f32)
        };
        let spin = if !camera_effects {
            glam::Mat4::IDENTITY
        } else {
            self.spinning_matrix(camera_alpha as f32)
        };
        // A mod's roll turns the camera itself (NeoForge's ComputeCameraAngles roll), so it sits
        // last in the pose, right in front of the view rotation: the world, its culling, the
        // sky, the packs' model-view and `Camera.view` all read `bob * spin`. The hand takes
        // `bob` alone and stays level. Not gated by `camera_effects` or Distortion Effects.
        let spin = if self.posed_roll == 0.0 {
            spin
        } else {
            spin * horizon_client::camera::view_roll(self.posed_roll)
        };
        let terrain_distance = self.terrain_distance();
        let distance = (terrain_distance * 16) as f32;
        let depth_far =
            horizon_client::camera::depth_far(terrain_distance, self.settings.cloud_range);
        let world_camera_active = !title && self.player.is_some();
        self.screen_blur_requested.set(false);
        self.extract_native_camera_frame(
            world_camera_active,
            camera,
            yaw,
            pitch,
            fov_degrees,
            depth_far,
            size,
            camera_alpha as f32,
            bob * spin,
        );
        let _projection_frame = world_camera_active.then(|| self.activate_projection_frame());
        pr.lap("pr_projection");
        // Held-arm poses for this frame's draws, extracted before the HUD builds
        // its inventory preview of the player model, so the preview and the
        // world geometry pose the arms the same way.
        // Local player skin override is resolved once here; the HUD's skin resolution
        // re-applies it (see `reapply_local_player_skin_override`) so previews and
        // world/hand extraction below all draw the override, and it is restored after
        // the hand.
        if !title {
            self.extract_arm_poses();
            self.apply_local_player_skin_override();
            // The mods' `set_player_pose`: each player model's body for this frame, before any
            // is drawn, the inventory's preview of the player in the HUD as much as the entity
            // pass.
            self.pose_players(alpha as f32);
        }
        // GUI hooks project against this frame's camera, including its bob/spin and FOV.
        let mut hud = self.prepare_frame_hud(size, reload_frame);
        pr.lap("pr_hud");
        self.locator_camera =
            (!title).then_some((camera.to_array(), view_yaw, view_pitch, fov_degrees));
        let mut requested_post_effects = self.requested_post_effects();
        // The packs' Polytone post chains, after vanilla's (#11486).
        let game_ticks = self.world.game_time as f64 + alpha;
        let delta_ticks = (game_ticks - self.polytone_post_ticks).clamp(0.0, 20.0) as f32;
        self.polytone_post_ticks = game_ticks;
        let text_shaders = &self.gui.atlas.text_shaders;
        let mut polytone_extras = match &polytone_frame {
            Some(frame) if self.pack.polytone_post.is_some() || text_shaders.needs_frame() => {
                let view = bob * spin * horizon_client::camera::view_matrix(yaw, pitch);
                let globals = horizon_client::polytone_post::PolyGlobals {
                    // 26.3's reverse-Z projection, as the world's (and its depth) is.
                    projection: glam::Mat4::perspective_rh(
                        fov_degrees.to_radians(),
                        size[0] as f32 / size[1].max(1) as f32,
                        depth_far,
                        0.05,
                    ),
                    model_view: view,
                    sun_angle: sky.sun_angle.to_radians() - std::f32::consts::FRAC_PI_2,
                    day_time: self.view_day_time().rem_euclid(24000) as f32,
                    delta_time: delta_ticks,
                    player: self.player.as_ref().map_or(camera.to_array(), |p| {
                        [p.position.x, p.position.y, p.position.z]
                    }),
                };
                if !title {
                    text_shaders.prepare_frame(&mut hud, frame, &globals);
                }
                self.pack.polytone_post.as_ref().map(|post| {
                    let (effects, extras) = post.frame(frame, &globals);
                    requested_post_effects.extend(effects);
                    extras
                })
            }
            _ => None,
        };
        if !title && self.player.is_some() {
            let mut requests = Vec::new();
            self.native_mod_post_effects(alpha as f32, self.screen_effect_scale(), &mut requests);
            for entry in requests {
                let effect = entry.answer;
                if !mod_api::__private::owns_namespace(entry.mod_id, effect.id.namespace())
                    || effect
                        .id
                        .path()
                        .split('/')
                        .any(|p| matches!(p, "" | "." | ".."))
                {
                    continue;
                }
                let params = effect.params.map(|v| if v.is_finite() { v } else { 0.0 });
                polytone_extras
                    .get_or_insert_default()
                    .mod_effects
                    .insert(effect.id.to_string(), params);
            }
            if let Some(extras) = &polytone_extras {
                requested_post_effects.extend(extras.mod_effects.keys().cloned());
            }
        }

        // This frame's warp, before the culls that keep what it bends into view.
        let world_warp = if title {
            None
        } else {
            self.frame_world_warp(camera)
                .and_then(horizon_client::gfx::WorldWarp::installed)
        };
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.set_world_warp(world_warp);
        }
        // A panorama looks from the camera entity's eye, also in a third-person view.
        if let Some(renderer) = self.renderer.as_mut().filter(|_| !title) {
            renderer.set_cube_capture_eye(eye.map_or(camera, |e| e.0));
        }
        self.view_frustum =
            self.world_view_frustum(camera, [fov_degrees, yaw, pitch], bob * spin, depth_far);
        self.streaming.set_view(camera, self.view_frustum);
        // The world is jittered by the player's TAA or by a pack's `[frame] jitter`.
        let jittered =
            self.settings.horizon.taa || self.renderer.as_ref().is_some_and(|r| r.pack_jitters());
        let billboard_frustum = if jittered {
            self.renderer.as_ref().map(|r| {
                r.camera_frustum_with_jitter(fov_degrees, yaw, pitch, bob * spin, depth_far)
            })
        } else {
            self.view_frustum
        };
        // Keep the buffer local while builders need mutable access to the game.
        let mut entities = std::mem::take(&mut self.entity_vertices);
        entities.clear();
        let mut static_block_entities = std::sync::Arc::from([]);
        let mut visible_static_block_entity_sections = Vec::new();
        let mut static_block_entity_stats = StaticCacheFrameStats::default();
        let mut still_skulls = StillSkullFrame::default();
        self.see_through_vertices.clear();
        self.glowing_vertices.get_mut().clear();
        self.shadow_only_vertices.get_mut().clear();
        pr.lap("pr_entity_setup");
        // The pack is chosen before entity geometry, so a pack that starts this frame
        // keeps block-entity models in the CPU stream instead of dropping them.
        let mut pack_inputs = if title {
            Default::default()
        } else {
            self.shader_pack_inputs(camera, alpha as f32, &sky)
        };
        if !title
            && self.screen == Screen::Playing
            && self.player.is_some()
            && self.pack_reload.is_none()
            && self.shader_reload_overlay.is_none()
            && self.shader_overlay_needed()
        {
            // Building `pack_inputs` above can kick off a shader-pack compile mid-frame.
            // Show the covered opaque fallback immediately so no unshaded frame flashes,
            // and arm the shared overlay for subsequent frames.
            self.shader_overlay_frame = true;
            self.cover_with_shader_loading(size, &mut hud);
            pr.lap("pr_loading");
            drop(prepare);
            return self.renderer.as_mut().unwrap().render(&loading_frame(&hud));
        }
        // Building the frame inputs can install a native pack on this frame.
        if !entity_targeted
            && !panorama
            && self
                .renderer
                .as_ref()
                .is_some_and(|r| r.native_pack_name().is_some())
        {
            let selected_hit = if draw_outline {
                block_hit
            } else {
                spectator_hit.or_else(|| self.pick())
            };
            pack_inputs.selected_block = selected_hit.map(|hit| {
                let state = self.crosshair_state(hit.pos);
                (hit.pos, Self::block_particle_layer(&self.pack, state))
            });
        }
        let mut additive = self.particles.take_additive();
        if !title {
            let (built, static_sections, visible_static_sections, static_stats, skulls) =
                spans::time("entity_geometry", || {
                    self.entity_geometry(camera, alpha, billboard_frustum, entities, &mut additive)
                });
            entities = built;
            static_block_entities = static_sections;
            visible_static_block_entity_sections = visible_static_sections;
            static_block_entity_stats = static_stats;
            still_skulls = skulls;
        } else {
            // No level behind the panorama, so no entity either: the GPU path's
            // draws are started by `begin_skinning`, which only `entity_geometry`
            // runs, and would otherwise stay those of the last world frame and
            // be drawn over the title (#8192). Its models stay stored.
            self.skin_frame.get_mut().clear_draws();
        }
        // After the entities: a mod may have hidden a bobber, and its line with it.
        let fishing = self.fishing_line(alpha, size);
        let fishing_end = fishing.len();
        lines.splice(0..0, fishing);
        pr.lap("pr_entities");
        let bolts = if title {
            Vec::new()
        } else {
            self.drawn_bolts(camera)
        };
        pr.lap("pr_bolts");
        let (celestial, stars) = if title {
            (Vec::new(), None)
        } else if self.overworld_skybox()
            && self.potions.effects.get("darkness").is_none()
            && self.potions.effects.get("blindness").is_none()
        {
            // Camera.doesMobEffectBlockSky: no sun, moon or stars.
            self.celestial_geometry(&sky, rain)
        } else if self.end_skybox() && self.settings.horizon.sky {
            (self.end_flash_geometry(), None)
        } else {
            (Vec::new(), None)
        };
        self.custom_sky_frame([camera.x, camera.y, camera.z], &sky, (rain, thunder), title);
        pr.lap("pr_celestial");
        let (mut hand, hand_items) = if title || self.scoping() {
            self.hand_shading.clear();
            Default::default()
        } else {
            self.hand_geometry(camera_alpha)
        };
        // GameRenderer.render3dHud: the screen effects after the hand, in
        // its pass (the hand pass draws with `bob * view`).
        if !title {
            let view = bob * horizon_client::camera::view_matrix(yaw, pitch);
            let aspect = size[0] as f32 / size[1].max(1) as f32;
            self.item_activation_geometry(camera_alpha as f32, view, aspect, &mut hand);
        }
        pr.lap("pr_hand");
        self.restore_local_player_skin();
        let hud_fov = self.hud_fov_degrees(camera_alpha as f32, camera.to_array());
        let screen = if title {
            Vec::new()
        } else {
            let scale = self
                .player
                .as_mut()
                .and_then(|p| p.attribute("minecraft:scale").ok())
                .unwrap_or(1.0) as f32;
            let hand_projection = horizon_client::camera::hand_projection(
                hud_fov,
                size[0] as f32,
                size[1].max(1) as f32,
                depth_far,
            );
            self.screen_quads(alpha as f32, size, scale, hand_projection)
        };
        self.outline_fill(&outline, camera, &mut entities);
        pr.lap("pr_screen_end");
        let weather = if title {
            Vec::new()
        } else {
            self.frame_weather(camera, alpha)
        };
        let border = (!title)
            .then(|| self.border_draw(camera.to_array(), alpha as f32))
            .flatten();
        let see_through = std::mem::take(&mut self.see_through_vertices);
        pr.lap("pr_weather_border");
        if title {
            self.dynamic_lights.clear();
        } else {
            self.gather_dynamic_lights(camera, alpha);
        }
        pr.lap("pr_lights");
        pack_inputs.frame_timing = self.frame_timing();
        pr.lap("pr_shader_inputs");
        // Fog hooks may clear particles too. They must run before the final clear
        // boundary, not while constructing Frame after geometry has been extracted.
        let fog = self.frame_fog(camera, &sky, biome, water_fog);
        if !title {
            // Cloud colour follows the frame's sky, as fog does: a client mod may tint it
            // or hide the clouds, and only the picture follows.
            let mut cloud_color = sky.cloud_color;
            self.native_compute_cloud_color(alpha as f32, camera.to_array(), &mut cloud_color);
            sky.cloud_color = horizon_client::clouds::accepted_color(sky.cloud_color, cloud_color);
            self.client_particle_geometry(camera, alpha, fov_degrees, &mut entities);
        }
        let mut world_geometry = self.world_geometry.take().expect("view storage");
        let mut g = self.fill_world_geometry(
            title,
            camera.to_array(),
            view,
            alpha,
            &mut world_geometry,
            &mut entities,
        );
        // FishingHookRenderer's line, then DebugRenderer: chunk borders and
        // hitboxes (F3+G, F3+B) and mod rims in their usual order.
        let have_rims = lines.len() != fishing_end;
        let gizmo_count = g.lines.len();
        // Without other lines the gizmos' list is the frame's: nothing to copy.
        if lines.is_empty() {
            std::mem::swap(&mut lines, &mut g.lines);
        } else {
            lines.append(&mut g.lines);
        }
        if have_rims {
            lines[fishing_end..].rotate_right(gizmo_count);
        }
        let debug_lines_on_top = horizon_client::gizmos::camera_relative(&g.on_top, at, view);
        pr.lap("pr_debug");
        let debug_lines = horizon_client::gizmos::camera_relative(&lines, at, view);
        // The larger of the two lists takes the next frame's gizmos.
        lines.clear();
        if lines.capacity() > g.lines.capacity() {
            g.lines = lines;
        }
        g.on_top.clear();
        self.gizmo_scratch = g;
        let colored_lights = if self.title.is_none() {
            visuals.finish(self, camera)
        } else {
            Vec::new()
        };
        // Map textures and font glyphs changed while building this frame's
        // geometry (game/blocks/maps/mod.rs, world text) upload with this batch; draining
        // map_patches any earlier leaves them a frame behind.
        hud.patches.append(&mut self.map_patches);
        // Client mods' standalone dynamic textures queued this frame.
        hud.dynamic_commands = self.dynamic_textures.take_commands();
        hud.dynamic_store = Some(self.dynamic_textures.gpu_store());
        hud.patches.append(self.text_patches.get_mut());
        let entity_spans = std::mem::take(self.entity_spans.get_mut());
        let entity_motion = std::mem::take(self.entity_motion.get_mut());
        let entity_motion_posed = std::mem::take(self.entity_motion_posed.get_mut());
        let glowing = std::mem::take(self.glowing_vertices.get_mut());
        let shadow_only = std::mem::take(self.shadow_only_vertices.get_mut());
        let mut skin = std::mem::take(self.skin_frame.get_mut());
        skin.separate_cutouts();
        let outline_radius = self.ask_outline_radius(&glowing, skin.outline_vertices);
        let shader_game_time =
            horizon_client::gfx::shader_game_time(self.world.game_time, alpha as f32);
        let frame = Frame {
            weather: &weather,
            weather_time: horizon_client::weather::Time::new(self.world.game_time, alpha as f32),
            nether_lighting: self.nether_lighting(),
            camera,
            yaw,
            pitch,
            fov_degrees,
            eye: eye.filter(|_| !title).map_or(camera, |e| e.0),
            eye_rotation: eye.filter(|_| !title).map_or([yaw, pitch], |e| e.1),
            first_person: eye.is_none() || title || !self.view.detached,
            bob,
            spin,
            sky,
            celestial_visibility: horizon_client::gfx::CelestialVisibility {
                hide_sun: self.dimension_type().hide_sun,
                hide_moon: self.dimension_type().hide_moon,
                hide_sunrise: self.dimension_type().hide_sunrise,
            },
            shadow_scene_revision: (self.world.revision, self.world.chunks.membership_revision()),
            shadow_cache: self.settings.horizon.shadow_cache,
            distance,
            detail_distance: (self.streaming.radius * 16) as f32,
            world_warp,
            depth_far,
            underwater,
            water_plane: if title
                || underwater
                || !self
                    .renderer
                    .as_ref()
                    .is_some_and(|r| r.wants_water_plane())
            {
                None
            } else {
                self.water_plane(camera)
            },
            title,
            gui_only: false,
            sky_blocked: horizon_client::fog::sky_pass_skipped(
                self.camera_submersion([camera.x, camera.y, camera.z]),
                self.potions.effects.get("blindness").is_some()
                    || self.potions.effects.get("darkness").is_some(),
                self.boss_overlay.should_create_world_fog(),
            ),
            skybox: self.overworld_skybox() && self.settings.horizon.sky,
            end_sky: self.end_skybox() && self.settings.horizon.sky,
            end_sky_sprite: self
                .gui
                .atlas
                .sprites
                .get("environment/end_sky")
                .map(|r| [r.u0, r.v0, r.u1, r.v1]),
            boss_world_fog: self.boss_overlay.should_create_world_fog(),
            environment_fog: (self.dim == Dim::Nether).then_some((sky.fog_start, sky.fog_end)),
            cave_culling,
            water_fog,
            fog: Some(fog),
            dark_disc: self.dark_disc(camera),
            outline,
            outline_after_terrain,
            outline_high_contrast: self.settings.file.bool("highContrastBlockOutline"),
            look: self.pvp_render_frame(),
            debug_lines: &debug_lines,
            debug_lines_on_top: &debug_lines_on_top,
            debug_crosshair: &debug_crosshair,
            hud: &hud,
            glint_alpha: self.glint_frame.alpha,
            glint_ticks: self.glint_frame.scroll_ticks(),
            // LevelExtractor.extract / LevelRenderer.prepareTranslucents: the sampled
            // color controls visibility, even for a dimension without an overworld skybox.
            clouds: (!title
                && horizon_client::clouds::visible(&self.settings.clouds, sky.cloud_color[3]))
            .then(|| self.gui.atlas.sprites.get("horizon/white"))
            .flatten()
            .map(|white| horizon_client::clouds::Input {
                texture: &self.pack.clouds,
                uv: [(white.u0 + white.u1) / 2.0, (white.v0 + white.v1) / 2.0],
                camera,
                height: sky.cloud_height,
                time: self.world.game_time,
                partial_tick: alpha,
                range: self.settings.cloud_range,
                fast: self.settings.clouds == "fast",
                color: sky.cloud_color,
            }),
            entities: &entities,
            static_block_entities: &static_block_entities,
            visible_static_block_entity_sections: &visible_static_block_entity_sections,
            static_block_entity_stats,
            still_skulls: Some(&still_skulls),
            entity_motion: &entity_motion,
            entity_motion_posed: &entity_motion_posed,
            entity_spans: &entity_spans,
            skin: skin.pending().then_some(&skin),
            glowing: &glowing,
            dynamic_lights: &self.dynamic_lights,
            colored_lights: &colored_lights,
            emissive_layers: &emissive_layers,
            lightning: horizon_client::gfx::lightning::Input {
                bolts: &bolts,
                uv: horizon_client::gfx::lightning::white_uv(&self.gui.atlas.font.white()),
            },
            additive: &additive,
            see_through: &see_through,
            world_primitives: world_geometry.batch_with(&self.pack.render.mod_pipelines),
            shadow_only: &shadow_only,
            celestial: if self.settings.horizon.sky || title {
                &celestial
            } else {
                &[]
            },
            stars: stars.filter(|_| self.settings.horizon.sky || title),
            hand: &hand,
            hand_items: &hand_items,
            hand_fov_degrees: hud_fov,
            screen: &screen,
            pack: pack_inputs,
            border,
            game_time: self.world.game_time as f32,
            shader_game_time,
            crumbling_sprite: frame_geometry::crumbling_sprite(&self.gui.atlas.sprites),
            end_portal_sprites: ["environment/end_sky", "entity/end_portal/end_portal"].map(|n| {
                self.gui
                    .atlas
                    .sprites
                    .get(n)
                    .map_or([0.0; 4], |r| [r.u0, r.v0, r.u1 - r.u0, r.v1 - r.v0])
            }),
            ticks: self.texture_clock(),
            darkness: self.darkness_lighting(alpha as f32),
            night_vision: self.night_vision_intensity(alpha as f32),
            block_flicker: self.fog.block_light_flicker,
            boss_darken: self
                .boss_overlay
                .darken_amount(self.clock.fraction() as f32),
            menu_blur: self.menu_blur(),
            post_effects: horizon_client::post_chain::Request {
                effects: &requested_post_effects,
                root: &self.pack.source,
                extras: polytone_extras.as_ref(),
                menu_blur_radius: self.settings.menu_blur as f32,
                // GlobalSettingsUniform.update.
                globals: horizon_client::post_chain::Globals {
                    camera_block_pos: [
                        camera.x.floor() as i32,
                        camera.y.floor() as i32,
                        camera.z.floor() as i32,
                    ],
                    camera_offset: [
                        (camera.x.floor() - camera.x) as f32,
                        (camera.y.floor() - camera.y) as f32,
                        (camera.z.floor() - camera.z) as f32,
                    ],
                    game_time: shader_game_time,
                    ..Default::default()
                },
            },
            chunk_fade: self.settings.chunk_fade,
        };
        pr.lap("pr_frame");
        // Renderer encoding and GPU waiting belong to render, not prepare.
        drop(prepare);
        let debug_passes = self.debug_lists_gpu_passes() || self.slowdown.times_passes();
        let result = match self.renderer.as_mut() {
            Some(renderer) => {
                configure_frame_timing(
                    renderer,
                    self.profile.gpu(),
                    debug_passes,
                    self.gpu_passes,
                    self.gpu_pass_detail,
                );
                self.native_shaders.hand_over(renderer);
                // A pack whose passes read the blocks around the camera (`blocks = true`).
                if !frame.title && renderer.reads_blocks() {
                    renderer.feed_blocks(
                        frame.camera,
                        &self.world.chunks,
                        frame.shadow_scene_revision,
                    );
                }
                renderer.stage_prepared_draws(&mut self.prepared_model_draws.borrow_mut());
                renderer.stage_block_instances(&mut self.block_instances.borrow_mut());
                renderer.stage_particle_quads(&mut self.particle_quads);
                renderer.set_outline_radius(outline_radius);
                renderer.set_hand_shading(&self.hand_shading);
                consume(renderer, &frame)
            }
            None => {
                self.prepared_model_draws.borrow_mut().clear();
                Err("renderer".into())
            }
        };
        let _cleanup = spans::guard("pr_cleanup");
        // A frame the surface refused (occluded, lost, timed out) is `Ok(false)`.
        self.frame_drawn = matches!(result, Ok(true));
        self.hud_throttle.frame_ended(self.frame_drawn);
        if self.frame_drawn
            && matches!(
                self.loading_overlay_preview.get(),
                Some(LoadingOverlayPreview::Closing)
            )
        {
            self.loading_overlay_preview.set(None);
            self.loading_overlay_preview_policy.set(None);
        }
        // Restore storage even when rendering fails (for example, a lost surface).
        self.hud_batch = hud;
        self.entity_vertices = entities;
        self.world_geometry = Some(world_geometry);
        *self.entity_spans.get_mut() = entity_spans;
        *self.entity_motion.get_mut() = entity_motion;
        *self.entity_motion_posed.get_mut() = entity_motion_posed;
        *self.glowing_vertices.get_mut() = glowing;
        *self.shadow_only_vertices.get_mut() = shadow_only;
        // The renderer took the new models when its store grew by them; otherwise they stay
        // pending, or the stores restart (`SkinModels::begin`).
        if self
            .renderer
            .as_ref()
            .and_then(|r| r.skinned_models())
            .is_some_and(|stored| stored == skin.base + skin.new_model.len() as u32)
        {
            skin.handed();
        }
        *self.skin_frame.get_mut() = skin;
        self.see_through_vertices = see_through;
        result
    }

    /// Turns `hud` into the loading overlay over a frame whose shader pack turned out to be
    /// still compiling: a mod's opaque replacement takes its place, anything else goes over it.
    pub(super) fn cover_with_shader_loading(&mut self, size: [u32; 2], hud: &mut HudBatch) {
        let spec = self.reload_transition_spec().for_shader_compile();
        let mut overlay = horizon_client::level_loading::ReloadOverlay::with_spec(spec);
        let (actual, line) = game_render_frame::shader_compile_status(
            self.renderer.as_ref().and_then(Renderer::shader_job_counts),
        );
        let frame = overlay.frame(Instant::now(), actual, self.frame_ticks);
        let gui = Self::gui_metrics(size, self.settings.gui_scale_inputs());
        let (style, _) = Self::native_loading_overlay_brand(
            self.settings.file.bool("darkMojangStudiosBackground"),
            gui.width,
            gui.height,
            mod_api::LoadingOverlayPhase::Startup,
            frame.progress,
        );
        let v2_state = mod_api::ReloadOverlayState::new(
            mod_api::ReloadOverlayCause::ShaderCompile,
            actual,
            style,
        )
        .with_timing(frame.progress, 0.0, self.frame_ticks * 50.0, None);
        self.shader_reload_overlay = Some(overlay);
        if let Some((mut batch, rep)) = self.try_reload_overlay_v2(size, v2_state, &line) {
            let was_blocked = self.reload_overlay_shown();
            self.reload_overlay_v2_policy = Some(rep);
            if !was_blocked && rep.block_input {
                self.clear_held_inputs_for_overlay();
            }
            if rep.opaque {
                self.finish_opaque_overlay_batch(&mut batch);
                *hud = batch;
            } else {
                hud.append(&mut batch);
            }
        } else {
            self.reload_overlay_v2_policy = None;
            Self::draw_native_loading_overlay(
                hud,
                &self.gui.atlas,
                &line,
                frame.progress,
                self.settings.file.bool("darkMojangStudiosBackground"),
                mod_api::LoadingOverlayPhase::Startup,
            );
        }
        self.session_joins.hidden();
    }
}
