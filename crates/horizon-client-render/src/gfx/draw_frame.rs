//! Main world frame rendering pipeline (`Renderer::draw_frame_inner`).

mod globals;
mod native_prepass;
mod post_passes;
mod world_pass;

use super::*;

impl Renderer {
    /// `checks`: the error scopes of a scaled screenshot's frame, checked before its PNG is written.
    /// `output`: what this frame is drawn for, the window's output or a screenshot's.
    pub(super) fn draw_frame_inner(
        &mut self,
        frame: &Frame,
        checks: Option<GpuChecks>,
        output: output::EffectiveOutput,
    ) -> Result<bool> {
        debug_assert_eq!(output.encoding, self.hdr.as_ref().map(|hdr| hdr.output));
        let frame_acquire::Acquired {
            mut laps,
            started,
            by_mod,
            fg_frames,
            surface_frame,
            reconfigure,
            backstop,
            size,
            mut target_texture,
            copies,
            mut encoder,
        } = match self.acquire_frame(frame, checks.is_some())? {
            std::ops::ControlFlow::Break(why) => return self.refuse(why),
            std::ops::ControlFlow::Continue(acquired) => acquired,
        };
        let fg = fg_frames.is_some();
        // Horizon makes the frame between, along with this one; a mod does once it is whole.
        let fg_own = fg_frames.as_ref().is_some_and(|f| !f.by_mod);
        let mut fg_made = 0;
        if self.animated_textures && !self.hud.sprite_animations.is_empty() {
            let same_tick = self.last_hud_animated_tick == Some(frame.ticks)
                && self
                    .hud
                    .sprite_animations
                    .iter()
                    .all(|(_, a, prev)| a.mode().is_none() && prev.0 != usize::MAX);
            if !same_tick {
                self.hud.animate(
                    &mut self.uploads,
                    &mut encoder,
                    frame.ticks,
                    &self.animations,
                );
                if let (Some(item), Some(source)) =
                    (&mut self.hud.pack_item, &self.hud.atlas_texture)
                {
                    let changed = &self.hud.changed_sprites;
                    item.animate(&mut self.uploads, &mut encoder, source, changed);
                }
                self.last_hud_animated_tick = Some(frame.ticks);
                #[cfg(feature = "test-support")]
                if !frame.gui_only
                    && checks.is_none()
                    && ABANDON_HUD_ANIMATION_TICK.with(|armed| armed.get() == Some(frame.ticks))
                {
                    ABANDON_HUD_ANIMATION_TICK.with(|armed| armed.set(None));
                    // This is a controlled discarded encoder, not an actual
                    // video-memory error. Close the frame scopes first.
                    let (memory, validation) = backstop.expect("normal frame scopes").errors();
                    assert!(memory.is_none() && validation.is_none());
                    drop(encoder);
                    ABANDONED_HUD_ANIMATION_TICK.with(|done| done.set(Some(frame.ticks)));
                    return self.abandon_frame(frame_targets::Abandoned {
                        encoder: None,
                        copies,
                        surface: surface_frame,
                        generated: fg_frames,
                        screenshot: None,
                        backstop: None,
                    });
                }
            }
        }
        if frame.gui_only {
            let view_target = self.record_gui(frame, &mut encoder, &target_texture, size);
            return self.present_frame(PresentFrame {
                frame,
                overlay: Overlay {
                    real: true,
                    ..Default::default()
                },
                target_texture,
                view_target,
                encoder,
                copies,
                surface_frame,
                reconfigure,
                fg_frames,
                fg_made,
                checks,
                backstop,
                started,
                laps,
                world: None,
            });
        }
        self.update_lightmap(
            &mut encoder,
            &frame.sky,
            frame.darkness.1,
            (self.gamma - frame.darkness.0).max(0.0),
            frame.night_vision,
            frame.block_flicker,
            frame.boss_darken,
        );
        let views = self.views(frame);
        let pose = frame.bob * frame.spin;
        let view_proj = views.primary().view_proj(pose);
        laps.lap("r_acquire");
        // TAA runs where the world post pass does, and where it resolves a native pack's world.
        let taa = taa_allowed(
            frame.title,
            self.pack_post.as_ref().is_some_and(|p| p.1.is_some()),
            self.executor,
        );
        let hdr_lighting = self.shader_pack_kind().is_none();
        if let Some(hdr) = &mut self.hdr {
            hdr.lighting = hdr_lighting && hdr.look;
        }
        let hdr_gain = no_pack_hdr_gain(
            self.hdr.as_ref().is_some_and(|h| h.layered()),
            self.shader_pack_kind().is_some(),
            !frame.title,
        );
        let hdr_settings = self
            .hdr
            .as_ref()
            .map_or([0.0; 4], |h| h.draw_params(!frame.title));
        self.world_post.baked_light(taa_light_key(
            !frame.title && self.executor.is_some(),
            output.display(),
            hdr_gain,
            hdr_settings,
        ));
        // A pack that resolves its own world may still ask for TAA's offset (`[frame] jitter`).
        let pack_jitter = !frame.title && self.executor.is_some_and(|c| c.jitter);
        let jitter = self.world_post.jitter(
            [self.config.width, self.config.height],
            taa,
            pack_jitter,
            view_proj,
            frame.camera,
            frame.world_warp,
        );
        let jittered = jitter * view_proj;
        if frame.title {
            self.panorama.prepare(
                &self.device,
                &self.queue,
                self.config.width,
                self.config.height,
                frame.yaw,
                frame.pitch,
            );
        } else {
            self.panorama.release();
        }
        let globals::FrameGlobals {
            hand_view,
            fog_color,
            fog,
            sky_visible,
            merged_spread,
            globals,
            pack_post,
            pack_draws_hand,
            hand_projection,
            hand_view_proj,
        } = self.prepare_frame_globals(
            &mut encoder,
            &mut laps,
            globals::FrameGlobalsInput {
                frame,
                views: &views,
                pose,
                jittered,
                hdr_gain,
                hdr_settings,
            },
        );
        // 4x MSAA, unless a classic shader pack runs (a failed or refused one leaves `None`):
        // it and native displacement keep their single-sample pipelines, as does a material
        // whose four-sample layers the driver refused. Nor where its targets ran out of video
        // memory at this size. Decided before culling is, which it switches off: a frame that
        // can't draw it keeps culling.
        let (pack_msaa, pack_surface) = (self.external.as_deref())
            .and_then(|n| n.terrain_layers())
            .map_or((true, false), |layers| {
                (
                    layers.msaa.is_some() && layers.displaced.is_none(),
                    layers.surface.is_some(),
                )
            });
        let msaa_on = self.msaa.wanted()
            && !frame.title
            && self.pack_post.as_ref().is_none_or(|p| p.1.is_none())
            && pack_msaa
            && !self.msaa.failed_at(
                self.world_post.pack_render_size(
                    [self.config.width, self.config.height],
                    self.executor.is_some_and(|c| c.engine_upscale),
                ),
                pack_surface,
            );
        // Frustum culling and camera-relative origins.
        let cull_proj = views.cull().view_proj(pose);
        let view = Frustum::new(frustum(cull_proj)).warped(frame.world_warp);
        let camera = frame.camera;
        let camera_section = camera_section(camera, self.layout.min_y());
        // The water mirror draws the same lists: they take in what its camera sees too
        // (above the screen's top, the far shore, the trees against the sky).
        let mirror_plane = frame
            .water_plane
            .filter(|_| !frame.title && self.wants_water_plane());
        let mirror = mirror_plane.map(|plane| {
            Frustum::new(frustum(view::mirror_view_projection(
                cull_proj,
                plane - frame.camera.y as f32,
            )))
        });
        // Solid quads facing away from the eye are left out: the bob moves
        // the eye off `camera`, so it is found from the projection. With the mirror, those
        // facing its eye are kept too: it sits straight below, at this camera-relative y.
        // Under a world warp the bend turns faces toward the camera that face away from its
        // flat eye, so every side is kept.
        let eye = view::projection_center(cull_proj)
            .filter(|_| self.sides_on && frame.world_warp.is_none());
        let mirror_low = mirror_plane
            .zip(eye)
            .map(|(plane, eye)| 2.0 * (plane - frame.camera.y as f32) - eye.y);
        let culling = !frame.title && frame.cave_culling;
        if culling {
            crate::spans::time("occlusion", || {
                self.start_occlusion(camera, frame.detail_distance)
            });
        }
        // A shader pack's shadow pass draws the sections in its camera's box, all of them (the
        // occlusion graph follows the eye, not the light), within shadowDistanceRenderMul; for
        // an Iris-format pack, only those whose shadow can fall into the camera's view.
        let state = external::FrameState {
            frame,
            output: &output,
        };
        if let Some(pipeline) = self.external.as_mut().filter(|_| !frame.title) {
            pipeline.begin_frame(&state);
        }
        let shadow_view = if frame.title {
            None
        } else {
            self.pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .and_then(|p| external::ExternalPipeline::shadow_request(p, &state))
                .or_else(|| self.external.as_ref()?.shadow_request(&state))
        };
        // Solid or translucent terrain: a pack may have a program for either alone.
        let pack_terrain = !frame.title
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_terrain() || p.has_water());
        // A pack drawing solid and cutout terrain with programs of their own gets each part's
        // quads in draws of their own, as Metal's two solid passes do (`PackPost::split_terrain`),
        // on the frames it draws terrain itself: those whose draws are flat as its programs
        // read them (`pack_draws_terrain`; a frame with a pack's terrain is flat wherever flat
        // draws are on, unless they find no room). Elsewhere the game's own passes draw these
        // lists, laid out for them.
        let pack_split = pack_terrain
            && (self.flat.is_some() && self.flat_on) == self.pack_terrain_flat
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.split_terrain());
        // Build split shadow draw groups whenever the pack splits shadow terrain, independent of
        // the preliminary flat-layout match: if `Flat::prepare` later falls back (`flat_frame ==
        // false`) while `pack_terrain_flat == false`, `matching_layout` still matches and the
        // shadow pass expects opaque and cutout groups to stay split.
        let pack_shadow_split = !frame.title
            && shadow_view.is_some()
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.split_shadow_terrain());
        // `LevelRenderer.extractSectionDrawGroups`' fade-in time, for the instances.
        let fade_ms = self.chunk_fade_millis(frame.chunk_fade);
        // GPU culling's fading sections, decided at `fades.now`: before the gate, the record
        // check and `prepare`, which sends their flags, and no later than the instances' `now`,
        // so a section the pass draws whole is whole there too. Title frames draw no terrain
        // (a loading screen's fade-in time is 0): they leave them as they are.
        let fades = FadeInputs {
            now: Instant::now(),
            fade_ms,
            uploaded: &self.section_uploaded,
            retiring: &self.lod_retiring,
        };
        if !frame.title
            && let Some(gpu) = &mut self.gpu_culling
        {
            let (sections, rows) = (&mut self.sections, self.layout.sections());
            mark_fades(sections, &mut gpu.records, &mut gpu.fades, rows, fades);
        }
        // The near solid sections culled and drawn on the GPU (`gpu_culling`): never where a
        // shader pack's terrain, a shadow pass or the water mirror draws the CPU's lists, nor
        // under a native pack's `[displacement]`, whose grid takes its quads from the walk's
        // `visible`. Decided before the walk, so that a pass whose buffers no longer fit can
        // still switch GPU culling off.
        let radius = (frame.detail_distance / 16.0) as i32;
        let displaced = self.executor.is_some_and(|c| c.displacement);
        // A warped world is culled on the CPU, whose tests bend each box (`Frustum::warped`);
        // GPU culling's boxes stay flat.
        let eligible = self.mesh_terrain.is_none()
            && frame.world_warp.is_none()
            && !msaa_on
            && !frame.title
            && !pack_terrain
            && shadow_view.is_none()
            && mirror_plane.is_none()
            && !displaced
            && !gpu_culling::looks_lose_base_vertex(
                &self.info,
                self.terrain_encoding.looks.terrain,
            );
        self.gpu_baseline =
            eligible && self.gpu_culling.is_none() && self.gpu_culling_offer.reason().is_none();
        let mut gpu_frame = eligible && self.gpu_culling.is_some();
        #[cfg(debug_assertions)]
        if gpu_frame {
            if self.gpu_checks.is_multiple_of(64) {
                self.check_gpu_records(fades);
            }
            self.gpu_checks = self.gpu_checks.wrapping_add(1);
        }
        self.frame_serial += 1;
        let serial = self.frame_serial;
        // GPU frames' statistics come back a frame or a few later (`GpuCulling::collect`).
        if let Some(gpu) = &mut self.gpu_culling
            && let Some((frame, stats)) = gpu.collect(&self.device)
        {
            self.show_stats(frame, stats);
        }
        // The walk reads the graph GPU culling is given (checked after it).
        #[cfg(debug_assertions)]
        let graph_given = self.occlusion.generation();
        if gpu_frame && let Some(gpu) = &mut self.gpu_culling {
            let input = gpu_culling::FrameInputs::new(
                camera,
                self.sections.min_y(),
                self.layout.sections() as i32,
                radius,
                &view,
            )
            .with_reach(self.occlusion.reach().filter(|_| culling))
            .with_eye(eye)
            .with_view_proj(jittered)
            .with_occlude(self.cull_on);
            let prepared = crate::spans::time("gpu culling", || {
                gpu.prepare(
                    &self.device,
                    &self.queue,
                    &mut self.uploads,
                    &mut encoder,
                    &input,
                    self.own_timing.as_mut(),
                )
            });
            // A frame whose planes leave the test's integers (the camera millions of blocks
            // above or below the level), or whose eye is not a number, is the CPU's.
            gpu_frame = prepared == gpu_culling::Prepared::Gpu;
            if prepared == gpu_culling::Prepared::OutOfMemory {
                log::warn!(
                    "Horizon renderer: GPU culling off until the renderer restarts: its buffers do not fit in video memory"
                );
                self.offer_gpu_culling(crate::graphics::GpuCullingOffer::OutOfMemory);
                let _ = self.set_gpu_culling(false);
            }
        }
        self.gpu_frame = gpu_frame;
        let reachable = &self.occlusion;
        let cutout = &self.lod_cutout;
        // Sections fading out (`leave_section`) are past the render distance:
        // drawn there until they have, or they popped out at once.
        self.lod_leaving_scratch.clear();
        self.lod_leaving_scratch
            .extend(self.lod_leaving.iter().map(|&((x, _, z), _)| (x, z)));
        let leaving = &self.lod_leaving_scratch;
        let mut visible = std::mem::take(&mut self.visible);
        visible.clear();
        self.section_view = (!frame.title).then_some((camera, radius, view));
        crate::spans::time("visibility", || {
            // The CPU walk can carry its candidates between frames, both the ordinary
            // one and the marked-only one GPU culling frames take. A mirror, world warp
            // or far terrain needs its own tests.
            if !frame.title
                && mirror.is_none()
                && view.warp.is_none()
                && cutout.is_empty()
                && leaving.is_empty()
            {
                let generation = reachable.reach().filter(|_| culling).map(|g| g.generation);
                self.sections.walk_camera(
                    camera,
                    radius,
                    &view,
                    generation,
                    |k| !culling || reachable.contains(k),
                    gpu_frame,
                    &mut visible,
                );
                return;
            }
            // GPU culling draws the solid quads of the near whole sections it has records of:
            // within the render distance the walk lists only those with translucent quads,
            // without a record or fading (`SectionGpu::listed`).
            self.sections.walk(
                camera,
                radius,
                &Frusta(view, mirror),
                |k| !culling || reachable.contains(k),
                |x, z| {
                    (!cutout.is_empty() && cutout.contains(&(x, z)))
                        || (!leaving.is_empty() && leaving.contains(&(x, z)))
                },
                gpu_frame,
                &mut visible,
            )
        });
        #[cfg(debug_assertions)]
        assert!(
            !gpu_frame || self.occlusion.generation() == graph_given,
            "the walk reads the graph GPU culling was given"
        );
        let now = std::time::Instant::now();
        let mut visible_lods = std::mem::take(&mut self.visible_lods);
        visible_lods.clear();
        if frame.title {
            visible.clear();
        } else if !self.lod_tracker.waiting_for_batch(&self.lods) {
            self.lods.visible(camera, &view, now, &mut visible_lods);
            resident::sort_by_distance(&mut visible_lods, |v| v.distance, |v| v.key);
        }
        let mut shadow_visible = std::mem::take(&mut self.shadow_visible);
        shadow_visible.clear();
        let mut shadow_lods = std::mem::take(&mut self.shadow_lods);
        shadow_lods.clear();
        if let Some(v) = &shadow_view {
            let radius = (frame.detail_distance / 16.0) as i32;
            // Shadow terrain is drawn bent as the view's is: its culls bend each box first too.
            let light = ShadowCull {
                light: shadow_box(v).warped(self.world_warp),
                casters: v
                    .view_casters
                    .then(|| shadow_casters(cull_proj, v.light).map(|f| f.warped(self.world_warp))),
                reach: v.distance,
            };
            let mut boxed = std::mem::take(&mut self.shadow_boxed_scratch);
            let mut seen = std::mem::take(&mut self.shadow_seen_scratch);
            crate::spans::time("shadow visibility", || {
                // Within the unculled distance every section, then those in the light's box.
                if let Some(d) = v.unculled {
                    let all = ShadowCull {
                        light: Frustum::new([glam::Vec4::W; 6]),
                        casters: None,
                        reach: v.distance,
                    };
                    let near = radius.min((d / 16.0).ceil() as i32);
                    self.sections.visible_unsorted(
                        camera,
                        near,
                        &all,
                        |_| true,
                        |_, _| false,
                        &mut shadow_visible,
                    );
                }
                boxed.clear();
                self.sections.visible_unsorted(
                    camera,
                    radius,
                    &light,
                    |_| true,
                    |_, _| false,
                    &mut boxed,
                );
                seen.clear();
                seen.extend(shadow_visible.iter().map(|s| s.key));
                shadow_visible.extend(boxed.drain(..).filter(|s| !seen.contains(&s.key)));
            });
            self.shadow_boxed_scratch = boxed;
            self.shadow_seen_scratch = seen;
            // Nearest the light first. The lists come unsorted: their order by distance from the
            // camera would be undone here.
            sort_shadow_sections(&mut shadow_visible, v.light);
            for v in &shadow_visible {
                self.sort_unseen(&mut encoder, v.slot, v.key, camera);
            }
            // Far tiles cast within the shadow camera's box (the pack's map distance).
            shadow_lods.extend(self.lods.places().filter_map(|(at, &key, tile)| {
                let caster = tile.shadow_caster(key, camera, &light, now)?;
                Some(lod::Visible { at, ..caster })
            }));
            shadow_lods.sort_unstable_by_key(|v| v.key);
        }
        crate::spans::time("world view visibility", || {
            self.walk_world_views(&mut encoder, frame, radius)
        });
        // A `shaders/` pack that draws the terrain, or its shadow, sees it as Iris does.
        let shaders_pack = !frame.title
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(pack_post::PackPost::reads_terrain);
        if shaders_pack {
            let from = pack_terrain_camera(camera);
            let lists = self.world_views.sections.sections_mut();
            for v in visible
                .iter_mut()
                .chain(shadow_visible.iter_mut())
                .chain(lists)
            {
                v.origin = resident::origin(v.key, self.sections.min_y(), from)
                    .as_vec3()
                    .to_array();
            }
        }
        if self.animated_textures {
            let cull_inactive = !frame.title && !gpu_frame;
            let has_modes = self.animations.has_modes();
            // On GPU-culled and title frames (`!cull_inactive`), an unculled pass
            // updates every animated layer for `frame.ticks`, so repeated renders
            // of the same tick skip both the visibility walk and `animate`.
            // On CPU-culled frames (`cull_inactive`), we still gather visible
            // layers and skip `animate` only when every visible animated layer was
            // already processed on this tick; a previously culled sprite entering
            // view mid-tick still animates immediately instead of staying stale.
            if has_modes || !self.animated_tick.all_done_for(frame.ticks) {
                if cull_inactive {
                    self.active_animated_layers.fill(0);
                    let lists = self.world_views.sections.sections();
                    for v in visible.iter().chain(&shadow_visible).chain(lists) {
                        let s = self.sections.get(v.slot);
                        for &layer in &*s.animated_layers {
                            let layer = layer as usize;
                            self.active_animated_layers[layer / u64::BITS as usize] |=
                                1_u64 << (layer % u64::BITS as usize);
                        }
                    }
                    for v in visible_lods.iter().chain(shadow_lods.iter()) {
                        let tile = self.lods.listed(v);
                        // The mesh coming in too, while a stand-in is drawn in its place.
                        let (drawn, mesh) = (tile.drawn(), &*tile.mesh);
                        let next = (!std::ptr::eq(drawn, mesh)).then_some(mesh);
                        for s in std::iter::once(drawn).chain(next) {
                            for &layer in &*s.animated_layers {
                                let layer = layer as usize;
                                self.active_animated_layers[layer / u64::BITS as usize] |=
                                    1_u64 << (layer % u64::BITS as usize);
                            }
                        }
                    }
                    // Visibility is collected before terrain draw commands are recorded,
                    // so upload the current mask here and keep animation updates ahead
                    // of every draw in this command buffer.
                    if has_modes
                        || self
                            .animated_tick
                            .needs_culled_pass(frame.ticks, &self.active_animated_layers)
                    {
                        self.animate(&mut encoder, frame.ticks, true);
                    }
                } else {
                    // A GPU frame's walk leaves out the sections GPU culling draws:
                    // every layer animates.
                    self.animate(&mut encoder, frame.ticks, false);
                    if !has_modes {
                        self.animated_tick.mark_all(frame.ticks);
                    }
                }
            }
        }
        let listed = visible.len() + visible_lods.len();
        let shadow_lod_base = listed;
        let shadow_base = listed + shadow_lods.len();
        let viewed = shadow_base + shadow_visible.len();
        let instances = viewed + self.world_views.sections.sections().count();
        // A buffer a frame grows keeps the old one until the new one is made (#13624): without
        // the room for it, the frame is given up and nothing is recorded with what failed.
        if instances as u64 > self.instance_capacity {
            let capacity = (instances as u64).next_power_of_two();
            let usage = wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::STORAGE;
            let made = frame_targets::buffer(&self.device, "Section origins", capacity * 16, usage);
            let Some(buffer) = made else {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            };
            self.instance_capacity = capacity;
            self.instances = buffer;
        }
        self.origins.clear();
        let sections = &self.sections;
        laps.lap("r_cameras");
        // `LevelRenderer.extractSectionDrawGroups`: each section's `getVisibility`. Once
        // nothing is fading (the usual frame), every section is whole without a lookup.
        let fading_in = self.sections_fading_in(fade_ms, now);
        let fading_over_lods = self.sections_fading_over_lods(now);
        let fade_code =
            move |section: &SectionGpu,
                  key: &SectionKey,
                  retiring: &crate::fast_hash::FxHashSet<SectionKey>| {
                if fading_over_lods {
                    section.fade(retiring.contains(key))
                } else {
                    0
                }
            };
        let visibility = move |section: &SectionGpu| {
            if !fading_in {
                return 1.0;
            }
            section_visibility(section.uploaded.as_ref(), fade_ms, now)
        };
        self.origins.reserve(
            visible.len()
                + visible_lods.len()
                + shadow_lods.len()
                + shadow_visible.len()
                + self.world_views.sections.sections().size_hint().0,
        );
        let lod_instances = visible_lods
            .iter()
            .chain(&shadow_lods)
            .map(lod::Visible::instance);
        if !fading_in && !fading_over_lods {
            for v in &visible {
                self.origins.push(section_instance(v.origin, 0, 1.0));
            }
            self.origins.extend(lod_instances);
            for v in &shadow_visible {
                self.origins.push(section_instance(v.origin, 0, 1.0));
            }
            for v in self.world_views.sections.sections() {
                self.origins.push(section_instance(v.origin, 0, 1.0));
            }
        } else {
            for (i, v) in visible.iter().enumerate() {
                if let Some(next) = visible.get(i + resident::PREFETCH_AHEAD) {
                    sections.prefetch(next.slot);
                }
                let section = sections.get(v.slot);
                let code = fade_code(section, &v.key, &self.lod_retiring);
                self.origins
                    .push(section_instance(v.origin, code, visibility(section)));
            }
            self.origins.extend(lod_instances);
            for v in &shadow_visible {
                self.origins.push(section_instance(
                    v.origin,
                    0,
                    visibility(sections.get(v.slot)),
                ));
            }
            for v in self.world_views.sections.sections() {
                let section = sections.get(v.slot);
                let code = fade_code(section, &v.key, &self.lod_retiring);
                self.origins
                    .push(section_instance(v.origin, code, visibility(section)));
            }
        }
        if !self.origins.is_empty() {
            self.uploads.buffer(
                &mut encoder,
                &self.instances,
                0,
                bytemuck::cast_slice(&self.origins),
            );
        }
        // `[displacement]`: the visible sections' solid quads, nearest first, for its grid to
        // take those it reaches.
        if let Some(n) = &mut self.external {
            // Visible sections are the first entries in the instance buffer, in draw order.
            let mut sections = visible
                .iter()
                .zip(&self.origins)
                .filter(|_| !frame.title)
                .filter_map(|(v, origin)| {
                    let s = self.sections.get(v.slot);
                    (s.solid > 0).then(|| external::Near {
                        buffer: self.arena.buffer(s.page),
                        looks: self.arena.looks(s.page),
                        base: s.solid_base(),
                        quads: s.solid,
                        origin: v.origin,
                        section_w: origin[3],
                    })
                });
            n.prepare_displacement(external::DisplacementPrepare {
                device: &self.device,
                queue: &self.queue,
                encoder: &mut encoder,
                sections: &mut sections,
                view_proj,
            });
        }
        // Solid sections front to back, then translucent ones back to front,
        // as one list of indirect draws over the section arena.
        self.draws.clear();
        self.draw_pages.clear();
        // Occlusion culling leaves the sections its last result did not see
        // to phase 2, after the others, with instance counts of 0. Whether
        // the frame has draws enough goes by the last one's.
        // A shader pack drawing terrain draws all of it: occlusion culling reads the depth of
        // Horizon's own terrain draw.
        let mesh_oom_backing_off = if self.mesh_oom_fallback_frames > 0 {
            self.mesh_oom_fallback_frames -= 1;
            true
        } else {
            false
        };
        let mesh_frame = surface_setup::mesh_shader::mesh_frame_allowed(
            &surface_setup::mesh_shader::MeshGateInputs {
                has_mesh_terrain: self
                    .mesh_terrain
                    .as_ref()
                    .is_some_and(|terrain| terrain.store.pages_fit_dispatch()),
                mesh_oom_backing_off,
                has_flat: self.flat.is_some(),
                visbuf_pages_fit: self.visbuf.is_none()
                    || self
                        .arena
                        .page_buffers()
                        .all(|(page, _)| page < visbuffer::MAX_PAGES),
                gpu_frame,
                world_warp: frame.world_warp.is_some(),
                msaa_on,
                title: frame.title,
                pack_terrain,
                terrain_looks: self.terrain_encoding.looks.terrain,
                has_external: self.external.is_some(),
                external_caps: self.executor,
                has_mirror_plane: mirror_plane.is_some(),
                has_shadow_view: shadow_view.is_some(),
                has_lods: !self.lods.is_empty(),
                cull_non_hiz_active: self.cull_on && self.cull_non_hiz_override,
                counters_frame: self.own_timing.as_ref().is_some_and(|t| t.counters_frame()),
            },
        );
        // Decide this frame's path before the tuner asks to cull every section. Flat
        // draws copy the CPU's lists alone, never the GPU culling or mesh shader lists.
        let want_flat = self.flat_on
            && !mesh_frame
            && !gpu_frame
            && self
                .flat
                .as_ref()
                .is_some_and(|f| listed >= f.min_sections || pack_terrain || shadow_view.is_some());
        // A flat camera's solid draws can use the quad culler's indirect index list.
        // Leave direct draws, emulated multi-draws and packs on their usual paths.
        let flat_quads = self.multi_draw_limit != 0
            && self.quad_cull.as_ref().is_some_and(|q| q.flat)
            && self.flat.as_ref().is_some_and(|f| !f.direct)
            && self.external.is_none()
            && !pack_post
            && shadow_view.is_none();
        // GPU culling's frames draw their solid quads in one pass.
        let split_solid = splits_solid(&self.info) && !msaa_on && !gpu_frame;
        // Quads are culled one by one in one pass only.
        let quads_able = !split_solid
            && (!want_flat || flat_quads)
            && self.visbuf.is_none()
            && mirror_plane.is_none()
            && (self.external.as_deref())
                .filter(|_| !frame.title)
                .and_then(|n| n.terrain_layers())
                .is_none();
        if let Some(quads) = &mut self.quad_cull {
            quads.begin_frame();
        }
        let quads_key = tune::Key {
            // The last frame's render size.
            pixels: {
                let [width, height] = self
                    .world_post
                    .size()
                    .unwrap_or([self.config.width, self.config.height]);
                width as f32 * height as f32
            },
            sections: self.sections.len() as f32,
            msaa: false,
        };
        let mut cull = self
            .cull
            .as_mut()
            .filter(|c| {
                // Its test boxes are drawn flat: a warped world would hide what it draws bent.
                self.cull_on
                    && frame.world_warp.is_none()
                    && !msaa_on
                    && !frame.title
                    && !pack_terrain
                    && self.multi_draw
                    // Occlusion is found from the camera, not the mirror's eye: the water
                    // mirror draws phase 2's sections whole, untested (`Flat::mirror_calls`,
                    // and the instance counts `indirect_upload` is given).
                    // It tests the CPU's lists, which leave out GPU culling's and mesh frames' sections.
                    && !gpu_frame
                    && !mesh_frame
                    && visible.len() >= c.min_sections
            })
            .and_then(|cull| {
                // The tuner uses the last frame's render size. Skip the sample when
                // switching between per-section draws and the flat layout.
                let always = quads_able
                    && self.drew_flat == want_flat
                    && cull.hiz_read_layout().is_some()
                    && self.quad_cull.as_mut().is_some_and(|q| {
                        q.tune_layout(want_flat);
                        q.wants(quads_key, Instant::now())
                    });
                cull.begin(&self.device, always).then_some(cull)
            });
        self.phase2_draws.clear();
        self.phase2_pages.clear();
        self.solid_runs.clear();
        self.phase2_runs.clear();
        // With `split_solid`, phase 1 goes the opaque quads of every list,
        // then the cutout ones (`Part`), each solid pass drawing its own:
        // `[..opaque_draws]`, then the rest; phase 2 likewise. A fading list's
        // quads all draw in the cutout pass. A split shader pack's two programs get the
        // same two groups on any GPU, each quad by its part alone, fading or not, and a
        // distant tile's quads in both (`solid_parts`).
        let parts_split = split_solid || pack_split;
        // The pack's two lists end at phase 1 (`TerrainList::SolidOpaque`): its terrain is
        // never occlusion culled.
        debug_assert!(
            !(pack_split && cull.is_some()),
            "a pack's terrain has no phase 2"
        );
        let parts = |fading: bool| solid_parts(parts_split, pack_split, fading, false);
        let (mut opaque_draws, mut phase2_opaque) = (0, 0);
        // In a GPU frame the GPU draws the solid quads of the whole sections within the
        // render distance that have records (`SectionGpu::gpu_draws_solid`), and the walk
        // listed those among them with translucent quads. Here stay those fading in or out
        // (`gpu_fading`), those without a record and those past the distance (far terrain's
        // cutout, and columns leaving).
        let from = resident::camera_column(camera);
        // Listed sections whose solid quads the pass draws: it counts them among the
        // sections it kept.
        let mut gpu_solid = 0;
        // The sections of `visible` with translucent quads, by their place in it: the sorting
        // loop below visits only these, not every visible section a second time.
        let mut translucent = std::mem::take(&mut self.translucent_scratch);
        translucent.clear();
        if mesh_frame {
            translucent.extend(0..visible.len() as u32);
        } else {
            for (i, v) in visible.iter().enumerate() {
                if let Some(next) = visible.get(i + resident::PREFETCH_AHEAD) {
                    self.sections.prefetch(next.slot);
                }
                let s = self.sections.get(v.slot);
                if s.translucent > 0 {
                    translucent.push(i as u32);
                }
                if gpu_frame
                    && s.gpu_draws_solid(crate::streaming::in_view_distance(
                        from, radius, v.key.0, v.key.2,
                    ))
                {
                    gpu_solid += 1;
                    continue;
                }
                let first_phase = cull.as_ref().is_none_or(|c| c.first(v.slot));
                let (draws, pages) = if first_phase {
                    (&mut self.draws, &mut self.draw_pages)
                } else {
                    (&mut self.phase2_draws, &mut self.phase2_pages)
                };
                let instances = u32::from(first_phase);
                let mut indices = 0;
                if !parts_split {
                    let start = draws.len();
                    facing_runs_from(
                        &s.sides,
                        eye,
                        mirror_low,
                        v.origin,
                        Quads::All,
                        |first, quads| {
                            indices += quads * 6;
                            let base = s.solid_base() + first * 4;
                            draws.push([quads * 6, instances, 0, base, i as u32]);
                            pages.push((s.page, None));
                        },
                    );
                    let len = draws.len() - start;
                    if first_phase {
                        opaque_draws += len;
                        self.solid_runs
                            .push_in(0, v.distance, s.page, start, len, [0; 3]);
                        if let Some(c) = &mut cull {
                            c.drawn(
                                i,
                                v.slot,
                                indices,
                                cull::section_box(self.sections.bounds(v.slot)),
                            );
                        }
                    } else if let Some(c) = &mut cull
                        && let Some(test) = c.deferred(
                            i,
                            v.slot,
                            len,
                            indices,
                            cull::section_box(self.sections.bounds(v.slot)),
                        )
                    {
                        phase2_opaque += len;
                        self.phase2_runs
                            .push_in(0, v.distance, s.page, start, len, [test, 0, 0]);
                    }
                    continue;
                }
                let parts = parts(fade_code(s, &v.key, &self.lod_retiring) != 0);
                // Each part's (group, first draw, draws).
                let mut runs = [(0, 0, 0); 2];
                for (run, &(group, part)) in runs.iter_mut().zip(parts) {
                    let start = draws.len();
                    facing_runs_from(&s.sides, eye, mirror_low, v.origin, part, |first, quads| {
                        indices += quads * 6;
                        let base = s.solid_base() + first * 4;
                        draws.push([quads * 6, instances, 0, base, i as u32]);
                        pages.push((s.page, None));
                    });
                    *run = (group, start, draws.len() - start);
                }
                let runs = &runs[..parts.len()];
                if first_phase {
                    for &(group, start, len) in runs {
                        if group == 0 {
                            opaque_draws += len;
                        }
                        self.solid_runs
                            .push_in(group, v.distance, s.page, start, len, [0; 3]);
                    }
                    if let Some(c) = &mut cull {
                        c.drawn(
                            i,
                            v.slot,
                            indices,
                            cull::section_box(self.sections.bounds(v.slot)),
                        );
                    }
                } else if let Some(c) = &mut cull {
                    // One test sees the section's draws in both passes.
                    let total: usize = runs.iter().map(|r| r.2).sum();
                    if let Some(test) = c.deferred(
                        i,
                        v.slot,
                        total,
                        indices,
                        cull::section_box(self.sections.bounds(v.slot)),
                    ) {
                        for &(group, start, len) in runs {
                            if group == 0 {
                                phase2_opaque += len;
                            }
                            let tag = [test, u32::from(group), 0];
                            self.phase2_runs
                                .push_in(group, v.distance, s.page, start, len, tag);
                        }
                    }
                }
            }
        }
        // Distant terrain tiles are occlusion tested as sections are, with their meshes'
        // bounds, but for those fading or with a stand-in (`lod::Tile::cull_bounds`).
        for (i, v) in visible_lods.iter().enumerate() {
            let tile = self.lods.listed(v);
            let s = tile.drawn();
            let index = visible.len() + i;
            let tested = cull.as_ref().and(tile.cull_bounds(v.fade));
            let slot = cull::TILE | tile.cull_slot;
            let first_phase = tested.is_none() || cull.as_ref().is_some_and(|c| c.first(slot));
            let (draws, pages) = if first_phase {
                (&mut self.draws, &mut self.draw_pages)
            } else {
                (&mut self.phase2_draws, &mut self.phase2_pages)
            };
            let instances = u32::from(first_phase);
            let mut indices = 0;
            let parts = solid_parts(parts_split, pack_split, v.fade != 0, true);
            let mut runs = [(0, 0, 0); 2];
            for (run, &(group, part)) in runs.iter_mut().zip(parts) {
                let start = draws.len();
                facing_runs_from(&s.sides, eye, mirror_low, v.origin, part, |first, quads| {
                    indices += quads * 6;
                    let base = s.solid_base() + first * 4;
                    draws.push([quads * 6, instances, 0, base, index as u32]);
                    pages.push((s.page, None));
                });
                *run = (group, start, draws.len() - start);
            }
            let runs = &runs[..parts.len()];
            let (Some(bounds), Some(c)) = (tested, &mut cull) else {
                for &(group, start, len) in runs {
                    if group == 0 {
                        opaque_draws += len;
                    }
                    self.solid_runs
                        .push_in(group, v.distance, s.page, start, len, [0; 3]);
                }
                continue;
            };
            if first_phase {
                for &(group, start, len) in runs {
                    if group == 0 {
                        opaque_draws += len;
                    }
                    self.solid_runs
                        .push_in(group, v.distance, s.page, start, len, [0; 3]);
                }
                c.drawn(index, slot, indices, bounds);
            } else {
                let total: usize = runs.iter().map(|r| r.2).sum();
                if let Some(test) = c.deferred(index, slot, total, indices, bounds) {
                    for &(group, start, len) in runs {
                        if group == 0 {
                            phase2_opaque += len;
                        }
                        let tag = [test, u32::from(group), 0];
                        self.phase2_runs
                            .push_in(group, v.distance, s.page, start, len, tag);
                    }
                }
            }
        }
        // Phase 2's draws are tested where grouping left them.
        let runs = self
            .phase2_runs
            .regroup(&mut self.phase2_draws, &mut self.phase2_pages, 0);
        if let Some(c) = &mut cull {
            for r in runs {
                c.place(r.tag[0], r.tag[1], r.start, r.len);
            }
        }
        self.solid_runs
            .regroup(&mut self.draws, &mut self.draw_pages, 0);
        let phase1_draws = self.draws.len() as u32;
        // Draws `[..opaque_end]` hold opaque quads, `[cutout_start..phase1_draws]` cutout ones.
        let (opaque_end, cutout_start) = if parts_split {
            (opaque_draws, opaque_draws)
        } else {
            (phase1_draws as usize, 0)
        };
        self.draws.extend_from_slice(&self.phase2_draws);
        self.draw_pages.extend_from_slice(&self.phase2_pages);
        let culling = cull.is_some();
        // The water mirror cuts away what lies below the water plane, so a section wholly under
        // it has nothing to show there: by a draw's first instance, its place in `visible`
        // (distant terrain tiles, after the sections, are kept). Wholly by its mesh's top, which
        // a model reaching out of its cell puts above the section; one without bounds is kept.
        let water = mirror_plane.map(|p| p - camera.y as f32);
        // Each visible section's top, camera-relative, read now: the sections change below.
        // Only occlusion culling's draws ask, so only then (none: every section is kept).
        let mut tops = std::mem::take(&mut self.water_tops_scratch);
        tops.clear();
        if water.is_some() && culling {
            tops.extend(visible.iter().map(|v| {
                let top = self
                    .sections
                    .bounds(v.slot)
                    .map_or(f32::INFINITY, |b| b[1].y);
                v.origin[1] + top
            }));
        }
        let above_water =
            |index: u32| water.is_none_or(|w| tops.get(index as usize).is_none_or(|&top| top >= w));
        let solid_draws = self.draws.len() as u32;
        // Phase 2's draws `[phase1_draws..phase2_cutout]` hold opaque quads, the rest
        // cutout ones (without the split, all of them go through one pipeline).
        let phase2_cutout = phase1_draws + phase2_opaque as u32;
        laps.lap("r_section_groups");
        // LevelRenderer: nearby sections each frame, plus a rotating eighth
        // (at least 15) of the visible list. Cached views avoid needless sorts.
        // Under OIT, every stage blends commutatively (Max / Add), so when OIT
        // targets are already fitted and no flat/shadow/mirror consumer reads
        // `sorted_indices`, skip CPU quad sorting and draw with sequential
        // `self.indices` grouped by arena page for single-call multi-draw batching.
        // The size the world target will have this frame, not merely the one
        // it has now: when `prepare` is about to create a scaled target, the
        // current OIT targets do not match it yet, so the unsorted fast path
        // must wait (its fallback would otherwise emit sequential draws).
        let oit_expected_size = self.world_post.incoming_size(
            [self.config.width, self.config.height],
            fg || msaa_on,
            false,
        );
        let oit_unsorted = !frame.title
            && self.improved_transparency_runs()
            && !pack_post
            && self.executor.is_none()
            && mirror.is_none()
            && shadow_view.is_none()
            && !(self.flat.is_some() && self.flat_on && !mesh_frame && !gpu_frame)
            && !self.world_post.will_replace_target(
                [self.config.width, self.config.height],
                fg || msaa_on,
                false,
            )
            && self
                .oit
                .as_ref()
                .is_some_and(|o| o.ready_for(oit_expected_size));
        self.translucent_draws.clear();
        // Under OIT every section is unsorted and draws by page: none needs the shared range.
        let shared_quads = self.shared_quads.filter(|_| !oit_unsorted);
        let mut any_opaque_translucent = false;
        let mut oit_first_page: Option<(u32, Option<u32>)> = None;
        let mut oit_multi_page = false;
        let count = visible.len() + visible_lods.len();
        let budget = (count / 8).max(15).min(count);
        self.translucency_cursor %= count.max(1);
        for (at, &i) in translucent.iter().enumerate().rev() {
            if let Some(next) = at.checked_sub(resident::PREFETCH_AHEAD) {
                self.sections
                    .prefetch(visible[translucent[next] as usize].slot);
            }
            let (i, v) = (i as usize, &visible[i as usize]);
            let s = self.sections.get_mut(v.slot);
            if s.translucent == 0 {
                continue;
            }
            any_opaque_translucent |= s.has_opaque_translucent;
            let (page, first) = (s.translucent_at.0, s.translucent_base());
            if (s.sorted_indices.is_none() || oit_unsorted) && s.translucent <= self.index_quads {
                if oit_unsorted && s.sorted_indices.is_some() {
                    // The cached order goes stale while sorting is skipped:
                    // forget it so the first classic frame after OIT resorts
                    // instead of reusing the pre-OIT order.
                    s.sort.forget();
                }
                let (index_page, index_start) = unsorted_indices(s.translucent, shared_quads);
                let pages = (page, Some(index_page));
                if let Some(first_pages) = oit_first_page {
                    oit_multi_page |= pages != first_pages;
                } else {
                    oit_first_page = Some(pages);
                }
                self.translucent_draws.push((
                    v.distance,
                    i,
                    [s.translucent * 6, 1, index_start, first, i as u32],
                    pages,
                ));
                continue;
            }
            if let Some((index_page, index_start)) = s.sorted_indices {
                let nearby = (v.key.0 - camera_section.0).abs() <= 2
                    && (v.key.1 - camera_section.1).abs() <= 2
                    && (v.key.2 - camera_section.2).abs() <= 2;
                let scheduled = (i + count - self.translucency_cursor) % count < budget;
                let origin = [
                    v.key.0 * 16,
                    self.layout.min_y() + v.key.1 * 16,
                    v.key.2 * 16,
                ];
                if (!s.sort.is_sorted() || nearby || scheduled)
                    && let Some(indices) =
                        s.sort
                            .update(camera.to_array(), origin, &mut self.translucent_sorter)
                {
                    self.uploads.buffer(
                        &mut encoder,
                        self.sorted_indices.buffer(index_page),
                        index_start * 4,
                        bytemuck::cast_slice(indices),
                    );
                }
                let pages = (page, Some(index_page));
                if let Some(first_pages) = oit_first_page {
                    oit_multi_page |= pages != first_pages;
                } else {
                    oit_first_page = Some(pages);
                }
                self.translucent_draws.push((
                    v.distance,
                    i,
                    [s.translucent * 6, 1, index_start as u32, first, i as u32],
                    pages,
                ));
            }
        }
        self.translucent_scratch = translucent;
        // Sections went back to front (`visible` is sorted by distance, then
        // key): tiles' water only needs sorting in when there is some.
        let section_translucent = self.translucent_draws.len();
        for (i, v) in visible_lods.iter().enumerate() {
            let instance = visible.len() + i;
            let s = self.lods.listed_mut(v).drawn_mut();
            if s.translucent == 0 {
                continue;
            }
            any_opaque_translucent |= s.has_opaque_translucent;
            let (page, first) = (s.translucent_at.0, s.translucent_base());
            if (s.sorted_indices.is_none() || oit_unsorted) && s.translucent <= self.index_quads {
                if oit_unsorted && s.sorted_indices.is_some() {
                    // As for sections above: the cached order goes stale
                    // while sorting is skipped under OIT.
                    s.sort.forget();
                }
                let (index_page, index_start) = unsorted_indices(s.translucent, shared_quads);
                let pages = (page, Some(index_page));
                if let Some(first_pages) = oit_first_page {
                    oit_multi_page |= pages != first_pages;
                } else {
                    oit_first_page = Some(pages);
                }
                self.translucent_draws.push((
                    v.distance,
                    instance,
                    [s.translucent * 6, 1, index_start, first, instance as u32],
                    pages,
                ));
                continue;
            }
            if let Some((index_page, index_start)) = s.sorted_indices {
                let scheduled = (instance + count - self.translucency_cursor) % count < budget;
                if (!s.sort.is_sorted() || scheduled)
                    && let Some(indices) = s.sort.update_lod(
                        camera.to_array(),
                        v.key.origin(),
                        &mut self.translucent_sorter,
                    )
                {
                    self.uploads.buffer(
                        &mut encoder,
                        self.sorted_indices.buffer(index_page),
                        index_start * 4,
                        bytemuck::cast_slice(indices),
                    );
                }
                let pages = (page, Some(index_page));
                if let Some(first_pages) = oit_first_page {
                    oit_multi_page |= pages != first_pages;
                } else {
                    oit_first_page = Some(pages);
                }
                self.translucent_draws.push((
                    v.distance,
                    instance,
                    [
                        s.translucent * 6,
                        1,
                        index_start as u32,
                        first,
                        instance as u32,
                    ],
                    pages,
                ));
            }
        }
        if oit_unsorted {
            // Only sort when sections span multiple arena pages; single-page
            // frames already issue in one multi-draw call with zero CPU sort cost.
            if oit_multi_page {
                self.translucent_draws
                    .sort_unstable_by_key(|&(distance, instance, _, pages)| {
                        (pages, distance, instance)
                    });
            }
        } else if self.translucent_draws.len() > section_translucent {
            // Distant water goes after the near chunks', and replaced tiles' after all: each is a
            // hair behind the one before, so depth leaves it only where that one has none. Back to
            // front together, a far tile's water under a near chunk's (one fading in, or brought
            // into view by a longer render distance) blended twice and looked opaque. The cost: far
            // water just behind near water shows no surface of its own there.
            // Sections are back to front already.
            let tiles = &mut self.translucent_draws[section_translucent..];
            lod::water_order(tiles, |instance| visible_lods[instance - visible.len()].old);
        }
        for &(_, _, draw, pages) in &self.translucent_draws {
            self.draws.push(draw);
            self.draw_pages.push(pages);
        }
        self.translucency_cursor += budget;
        let translucent_draws = self.draws.len() as u32 - solid_draws;
        let section_draws = self.draws.len();
        let ShadowRanges {
            shadow_first,
            shadow_opaque_end,
            shadow_solid,
            shadow_translucent,
        } = self.list_shadow_draws(
            shadow_view.as_ref(),
            &shadow_visible,
            &shadow_lods,
            shadow_base,
            shadow_lod_base,
            pack_shadow_split,
        );
        // Each world view's draws after them (`view_sections`).
        let (lists, draws) = (&mut self.world_views.sections, &mut self.draws);
        lists.push_draws(
            &self.sections,
            draws,
            &mut self.draw_pages,
            self.index_quads,
            viewed as u32,
        );
        laps.lap("r_nearby");
        // Metal replays a multi-draw as one draw call per entry.
        let mut section_draw_calls = if self.multi_draw && self.info.backend != wgpu::Backend::Metal
        {
            (0..section_draws)
                .filter(|&i| {
                    i == 0
                        || i == phase1_draws as usize
                        || i == solid_draws as usize
                        || self.draw_pages[i] != self.draw_pages[i - 1]
                })
                .count()
        } else {
            section_draws
        };
        // GPU culling's draw calls, one per page; its draws come back with its statistics
        // (`GpuCulling::copy_stats`).
        if gpu_frame && let Some(gpu) = &self.gpu_culling {
            section_draw_calls += gpu.draw_calls();
        }
        let debug_depth = frame.debug_lines.len() as u32;
        let debug_opaque = frame
            .debug_lines
            .iter()
            .filter(|l| debug_line_opaque(l))
            .count() as u32;
        let debug_top = frame.debug_lines_on_top.len() as u32;
        let crosshair = frame.debug_crosshair.len() as u32;
        if debug_depth + debug_top + crosshair > 0 {
            let needed = u64::from(debug_depth + debug_top + crosshair);
            if needed > self.debug_line_capacity {
                let capacity = needed.next_power_of_two();
                let usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
                let made = frame_targets::buffer(&self.device, "Debug lines", 32 * capacity, usage);
                let Some(buffer) = made else {
                    return self.abandon_frame(frame_targets::Abandoned::grown(
                        encoder,
                        copies,
                        surface_frame,
                        fg_frames,
                        backstop,
                    ));
                };
                self.debug_line_capacity = capacity;
                self.debug_line_buffer = buffer;
            }
            let lines = &mut self.debug_lines_scratch;
            lines.clear();
            lines.extend(
                debug_lines_opaque_first(frame.debug_lines)
                    .chain(frame.debug_lines_on_top)
                    .chain(frame.debug_crosshair)
                    .copied(),
            );
            self.uploads.buffer(
                &mut encoder,
                &self.debug_line_buffer,
                0,
                bytemuck::cast_slice(lines),
            );
        }
        self.weather.prepare(
            &self.device,
            &mut encoder,
            &mut self.uploads,
            frame.weather,
            frame.weather_time,
        );
        let pack = self.pack_blocks(frame, fog, globals.fog_ends, &globals);
        // Draw native world primitives with the world’s jittered projection and pixel widths.
        let world_primitives = !frame.title && {
            let (uploads, encoder) = (&mut self.uploads, &mut encoder);
            self.world_primitives
                .set_core_blocks(&pack, views.primary(), pose, jitter, fog_color);
            self.world_primitives
                .set_world_warp(WorldWarp::uniform(frame.world_warp));
            self.world_primitives.prepare(
                &self.device,
                &mut |buffer, offset, bytes| uploads.buffer(encoder, buffer, offset, bytes),
                &frame.world_primitives,
                jittered,
                [self.config.width, self.config.height],
                &self.entity_atlas,
            )
        };
        self.prepare_hand_pipelines(&mut encoder, &frame.world_primitives.pipelines);
        self.write_core_text(&pack, frame.hud, views.primary(), pose, jitter, fog_color);
        let outline_edges = frame.outline.len().min(MAX_OUTLINE_EDGES as usize);
        if outline_edges > 0 {
            // The same per-line colour and pixel width layout as the gizmo lines. A high
            // contrast outline is two strokes: the black one first, the bright one after it.
            outline_vertices_into(
                &frame.outline[..outline_edges],
                camera,
                &mut self.outline_edges_scratch,
            );
            let width = outline_width(self.config.width);
            let edges = &self.outline_edges_scratch;
            let lines = &mut self.outline_lines_scratch;
            lines.clear();
            let stroke = |color: u32, width: f32, lines: &mut Vec<[f32; 8]>| {
                for e in edges {
                    let mut line = [0.0; 8];
                    line[..6].copy_from_slice(e);
                    line[6] = f32::from_bits(color);
                    line[7] = width;
                    lines.push(line);
                }
            };
            // A custom outline (PvP & HUD) takes the bright stroke's colour, scales both widths.
            let (custom, scale) = frame.look.outline.map_or((None, 1.0), |o| (Some(o.0), o.1));
            if frame.outline_high_contrast {
                stroke(0xff00_0000, 7.0 * scale, lines);
                stroke(custom.unwrap_or(0xff57_ffe1), width * scale, lines);
            } else {
                stroke(custom.unwrap_or(0x6600_0000), width * scale, lines);
            }
            self.uploads
                .buffer(&mut encoder, &self.outline, 0, bytemuck::cast_slice(lines));
            if let Some(core) = &self.core_lines {
                let data = core_lines::uniforms(
                    pack.globals,
                    views.primary(),
                    pose,
                    jitter,
                    globals.outline_params[3],
                    fog_color,
                    pack.fog,
                );
                self.uploads.buffer(&mut encoder, core.uniform(), 0, &data);
            }
        }
        let pack_draws_sky = pack_post
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_sky());
        let pack_sky_visibility = self.pack_sky_visibility(pack_post);
        let visible_stars = frame.stars.filter(|&(_, brightness)| {
            !frame.title
                && brightness > 0.0
                && !pack_draws_sky
                && !self.executor.is_some_and(|c| c.hides_stars)
                && pack_sky_visibility.stars
        });
        if let Some(core) = &self.core_sky
            && !frame.title
            && sky_visible
            && (frame.skybox || frame.end_sky)
            && !pack_draws_sky
        {
            let view = views.primary();
            let mut projection = None;
            core.prepare(
                frame,
                pack_sky_visibility,
                visible_stars,
                view.view,
                |buffer, model, color| {
                    // Far enough for the disc's rim, 512 out: the sky draws without a depth test.
                    let projection = *projection.get_or_insert_with(|| {
                        let fov = (2.0 * view.tan_half_fov.atan()).to_degrees();
                        jitter * world_projection(fov, view.aspect, 2048.0) * pose
                    });
                    let data = core_uniforms::uniforms(
                        pack.globals,
                        projection,
                        model,
                        color,
                        fog_color,
                        pack.fog,
                    );
                    self.uploads.buffer(&mut encoder, buffer, 0, &data);
                },
            );
        }
        let skin = frame.skin.filter(|skin| match &mut self.entity_skin {
            Some(skinner) => skinner.register(&self.device, &mut self.uploads, &mut encoder, skin),
            None => false,
        });
        let pack_skin = !frame.title
            && skin.is_some()
            && self
                .pack_post
                .as_ref()
                .and_then(|(_, post)| post.as_ref())
                .is_some_and(|post| post.skins_entities());
        // While a shader pack draws entities, the runs of `entity_spans` its programs draw are
        // left out of Horizon's own entity draw.
        let mut entities = frame.entities;
        let mut pack_entities = false;
        if !frame.title
            && let Some((_, Some(post))) = &mut self.pack_post
            && post.has_entities()
        {
            pack_entities = true;
            post.prepare_entities(
                &self.device,
                &self.queue,
                frame.entities,
                frame.entity_spans,
                frame.crumbling_sprite,
                frame.end_portal_sprites[1],
                &mut self.pack_entity_rest,
                skin.filter(|_| pack_skin),
                (frame.entity_motion, frame.entity_motion_posed),
            );
            entities = &self.pack_entity_rest;
        }
        // The world's targets: the screen, or the scaled target of `post`.
        // One of Horizon's own packs reads the same world target.
        let native_post = !frame.title && self.executor.is_some();
        let pack_reads_world = pack_post || native_post;
        // Before the frame chooses how it draws translucent things: the world's size decides
        // whether improved transparency has the room for its targets.
        let world_window = [self.config.width, self.config.height];
        let world_always = pack_reads_world || fg || msaa_on;
        // Release occlusion culling's retained depth view and Hi-Z pyramid before
        // `world_post.prepare` drops and replaces a scaled target so the old
        // depth texture's memory is freed before allocating the replacement.
        if self
            .world_post
            .will_replace_target(world_window, world_always, pack_post)
            && let Some(cull) = &mut self.cull
        {
            cull.forget_depth();
        }
        let scaled = self
            .world_post
            .prepare(&self.device, world_window, world_always, pack_post);
        // A Java shader pack rebuilds the picture from its own buffers, over whatever the world
        // pass drew: see-through text and mods' primitives (every stage in order) draw over its
        // output instead. A pack that draws no geometry and reads no depth keeps the world pass's
        // picture, and leaves its own depth unwritten: they stay in the world pass then.
        let pack_writes_depth = (self.pack_post.as_ref())
            .and_then(|p| p.1.as_ref())
            .is_some_and(|p| p.writes_depth());
        let pack_redraws_world = pack_post && pack_writes_depth && scaled.is_some();
        let primitives_after_pack = world_primitives && pack_redraws_world;
        let pass_primitives = world_primitives && !primitives_after_pack;
        // The over-pack pass's converted depth outlives frames that draw nothing there, so a name
        // or a mod drawing on some frames only doesn't make it again each time; without a pack
        // writing depth, nothing is kept.
        if let Some(primitives) = &mut self.pack_primitives {
            let pack_depth = pack_post
                && pack_writes_depth
                && (self.pack_post.as_ref())
                    .and_then(|p| p.1.as_ref())
                    .is_some_and(|p| p.depth_texture().is_some());
            if pack_depth {
                primitives.keep_for([target_texture.width(), target_texture.height()]);
            } else {
                primitives.release();
            }
        }
        // GameRenderer.useImprovedTransparency. A shader pack keeps its own
        // path. Without the room for its targets (#13624) this frame draws translucent things
        // the ordinary way.
        let mut oit_on = !frame.title && self.improved_transparency_runs();
        if oit_on {
            let size = self
                .world_post
                .size()
                .filter(|_| scaled.is_some())
                .unwrap_or([self.config.width, self.config.height]);
            let (device, layout, sprites) =
                (&self.device, &self.terrain_layout, self.terrain_sprites);
            let clouds = [0, 1].map(|i| self.cloud_pipeline.get_bind_group_layout(i));
            let format = self.output.frame.format;
            let flat = self
                .flat
                .as_ref()
                .map(|f| f.translucent.get_bind_group_layout(1));
            let features = [
                self.entity_pipeline.get_bind_group_layout(0),
                self.weather.pipeline().get_bind_group_layout(1),
                self.border_pipeline.get_bind_group_layout(0),
            ];
            oit_on = self
                .oit
                .get_or_insert_with(|| {
                    oit::Oit::new(
                        device,
                        layout,
                        flat.as_ref(),
                        [&features[0], &features[1], &features[2]],
                        [&clouds[0], &clouds[1]],
                        sprites,
                        format,
                    )
                })
                .fit(&self.device, size);
        }
        // Off for want of room (#13624): its targets are let go until the size changes.
        if !oit_on
            && let Some(oit) = &mut self.oit
            && oit.no_room
        {
            oit.let_go();
        }
        self.cracks_transparent = oit_on && !hdr_gain;
        // The particle quads the game handed over as records (`stage_particle_quads`) go where
        // their vertices would have been. `expands_particles` kept them vertices where a pack or a
        // native pack's entity runs read the stream; a frame where one started since leaves them
        // out rather than put them anywhere else.
        let particles_placed =
            !self.particle_quads.is_empty() && !pack_entities && self.entity_batch.kinds.is_empty();
        // Their vertices are written on the GPU after the upload (`ParticleExpand`), or by the
        // batch: without the pass, and while the ray scene's entity layer uploads the batch
        // again (`ray_prepare`). The records buffer is grown first: where its allocation
        // fails the batch writes the vertices, so the upload never skips a room no dispatch
        // fills.
        let particle_count = self.particle_quads.len();
        let particles_on_gpu = particles_placed
            && self.particle_expand.is_some()
            && !self.traces_entities()
            && self
                .particle_expand
                .as_mut()
                .is_some_and(|expand| expand.ensure_records(&self.device, particle_count));
        let particle_room = particles_placed.then_some(entity_batch::ParticleRoom {
            quads: &self.particle_quads,
            expand: !particles_on_gpu,
        });
        let [
            entity_quads,
            text_quads,
            crumbling_quads,
            translucent_crumbling_quads,
            water_mask_quads,
            swirl_quads,
            shadow_quads,
            translucent_particle_quads,
            translucent_item_quads,
            oit_entity_quads,
            fluid_quads,
            world_text_quads,
            world_text_offset_quads,
            native_solid_quads,
            native_cutout_quads,
            native_cutout_mipped_quads,
            native_translucent_quads,
            dynamic_opaque_quads,
            dynamic_translucent_quads,
        ] = self.entity_batch.update_with_particles(
            entities,
            frame.additive,
            frame.hand,
            frame.see_through,
            oit_on,
            particle_room,
        );
        let oit_world_text = oit_on
            && self
                .core_text
                .as_ref()
                .is_some_and(core_text::CoreText::routes_normal);
        // A Horizon pack's entity stage lights the first-person hand where Horizon draws it, over
        // the finished frame (`draw_overlay`), with the stage's colour-only pipeline built in the
        // overlays' format. Only where that frame holds vanilla's gamma (no linear blend) and is
        // the real one alone (no HDR output, no made frame of Horizon's): else the hand stays
        // Horizon's.
        let stage_hand = frame.hand.len() >= 4
            && !pack_draws_hand
            && !fg_own
            && self.hdr.is_none()
            && !self.output.frame.linear_light
            && (self.external.as_deref())
                .filter(|_| !frame.title)
                .and_then(|n| n.entity_layers())
                .and_then(|l| l.hand(self.output.frame.overlay_format))
                .is_some();
        let scene_hand = frame.hand.len() >= 4
            && !pack_draws_hand
            && scene_hand_allowed(taa, self.world_post.taa, fg)
            && scaled.is_some()
            && (self.external.as_deref())
                .filter(|_| !frame.title)
                .and_then(|n| n.entity_layers())
                .is_some_and(|l| l.hand_scene.is_some());
        if stage_hand || scene_hand {
            self.entity_batch.stage_hand(&self.hand_materials);
        }
        // The posed models' vertices come first: the ordinary entities' draw takes them in.
        let posed = if pack_skin {
            0
        } else {
            skin.map_or(0, |s| s.vertices)
        };
        let entity_quads = entity_quads + posed / 4;
        let weather_quads = frame.weather.len() as u32 / 4;
        let world_quads = entity_quads
            + text_quads
            + crumbling_quads
            + translucent_crumbling_quads
            + water_mask_quads
            + swirl_quads
            + shadow_quads
            + translucent_particle_quads
            + translucent_item_quads
            + oit_entity_quads
            + fluid_quads
            + world_text_quads
            + world_text_offset_quads
            + native_solid_quads
            + native_cutout_quads
            + native_cutout_mipped_quads
            + native_translucent_quads
            + dynamic_opaque_quads
            + dynamic_translucent_quads;
        laps.lap("r_draw_lists");
        // Where the tail of materials the classic and the improved passes
        // both draw ends: the shadows, particles and items count back from it.
        let base_quads = world_quads
            - oit_entity_quads
            - fluid_quads
            - world_text_quads
            - world_text_offset_quads
            - native_solid_quads
            - native_cutout_quads
            - native_cutout_mipped_quads
            - native_translucent_quads
            - dynamic_opaque_quads
            - dynamic_translucent_quads;
        let counts = QuadCounts {
            entity_quads,
            text_quads,
            crumbling_quads,
            translucent_crumbling_quads,
            water_mask_quads,
            swirl_quads,
            shadow_quads,
            translucent_particle_quads,
            translucent_item_quads,
            oit_entity_quads,
            fluid_quads,
            world_text_quads,
            world_text_offset_quads,
            native_solid_quads,
            native_cutout_quads,
            native_cutout_mipped_quads,
            native_translucent_quads,
            dynamic_opaque_quads,
            dynamic_translucent_quads,
            posed,
            world_quads,
            base_quads,
        };
        let pack_draws_clouds = pack_post
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_clouds());
        // A native mod replacing the clouds (`world_clouds`) draws them itself in the classic
        // pass below, so the vanilla mesh is not prepared or uploaded for it. Under the OIT
        // composite the hook is not called and the vanilla clouds stay, and a shader pack's
        // cloud program still draws the vanilla mesh.
        let mod_clouds = native_render::world_clouds_hooked() && !oit_on && !pack_draws_clouds;
        let Some(PreparedClouds {
            indirect: cloud_draw,
            quads: cloud_quads,
            alpha: cloud_alpha,
            ranges: cloud_range_buf,
            range_count: cloud_range_count,
        }) = self.prepare_clouds(
            &mut encoder,
            frame,
            &view,
            mod_clouds,
            pack_draws_clouds,
            oit_on,
        )
        else {
            return self.abandon_frame(frame_targets::Abandoned::grown(
                encoder,
                copies,
                surface_frame,
                fg_frames,
                backstop,
            ));
        };
        // Taken again: the call above needs all of `self`.
        let entities = if pack_entities {
            &self.pack_entity_rest[..]
        } else {
            frame.entities
        };
        let cloud_ranges = &cloud_range_buf[..cloud_range_count];
        let clouds_in_view = cloud_draw.is_some() || !cloud_ranges.is_empty();
        // OIT clouds are gated on a positive `cloud_alpha` on the CPU so the
        // depth-bounds fragment shader needs no `discard` and keeps Early-Z.
        // Faint positive alpha still runs every stage (its transmittance and
        // colour contribution below 0.01 is preserved, as before).
        let oit_clouds_visible = clouds_in_view && cloud_alpha > 0.0;
        self.lightning.prepare(
            &self.device,
            &mut self.uploads,
            &mut encoder,
            &frame.lightning,
            camera,
        );
        // Frame generation's made frame draws its own hand, halfway, after the others.
        let made_hand_start = self.entity_batch.combined.len();
        let made_hand_vertex = (posed as usize + made_hand_start) as i32;
        if fg_own {
            self.frame_gen
                .halfway_hand(frame.hand, hand_view, &mut self.entity_batch.combined);
            self.frame_gen.track_entities(
                &self.device,
                &self.entity_atlas,
                frame.entities,
                frame.entity_motion,
                frame.camera,
            );
        }
        if !frame.hand.is_empty() && !pack_draws_hand && !stage_hand && !scene_hand {
            self.entity_batch.set_hand_uv_origins(made_hand_start);
        }
        if !frame.title && self.draws_motion_guide() {
            let atlas = &self.entity_atlas;
            let device = &self.device;
            (self
                .motion_guide
                .get_or_insert_with(|| motion_guide::MotionGuide::new(device, atlas)))
            .track(
                frame.entities,
                frame.entity_motion,
                frame.camera,
                self.world_post.has_camera_cut(),
            );
        }
        let hand_quads = (frame.hand.len() / 4) as u32;
        let additive_quads = (frame.additive.len() / 4) as u32 - self.entity_batch.moved_additive;
        let see_through_quads = (frame.see_through.len() / 4) as u32;
        let see_through_after_pack = see_through_quads > 0 && pack_redraws_world;
        // Keep the shadow-only range together after the made frame's hand.
        self.entity_batch.append_shadow_only(frame.shadow_only);
        let mut shadow_only_quads = (frame.shadow_only.len() / 4) as u32;
        // Moving faded models out of the ordinary draw must still let a native pack's
        // entity_shadow decide whether they cast. Its second range ends at outline_base.
        if self.native_entity_shadow()
            && let Some((first, count)) = self.entity_batch.classic_models()
        {
            self.entity_batch
                .combined
                .extend_from_within(first as usize * 4..(first + count) as usize * 4);
            shadow_only_quads += count;
        }
        // The outline pass reads the posed silhouettes after the CPU stream.
        // Standalone skins follow them, in their own texture runs.
        let outline_base = posed + self.entity_batch.combined.len() as u32;
        let outlined = skin.map_or(0, |s| s.outline_vertices);
        let cutouts = skin.map_or(0, |s| s.cutout_vertices());
        let entity_vertices = u64::from(outline_base) + u64::from(outlined) + u64::from(cutouts);
        if entity_vertices > self.entity_capacity {
            let capacity = entity_vertices.next_power_of_two();
            let size = capacity * std::mem::size_of::<Vertex>() as u64;
            let usage = self.entity_usage();
            let made = frame_targets::buffer(&self.device, "Entity vertices", size, usage);
            let Some(buffer) = made else {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            };
            self.entity_capacity = capacity;
            self.entity_buffer = buffer;
        }
        // The pass binds the whole entity buffer and its records as storage. Past the device's
        // limits that is a validation error, so the batch writes the room this frame instead.
        let particles_on_gpu = if particles_on_gpu
            && !particle_expand::binds(
                &self.device.limits(),
                self.entity_buffer.size(),
                self.particle_quads.len(),
            ) {
            self.entity_batch.expand_particle_room(&self.particle_quads);
            false
        } else {
            particles_on_gpu
        };
        let all_entities = &self.entity_batch.combined;
        if !all_entities.is_empty() {
            // The particles' room is left out: the GPU writes it (below).
            let rooms = match particles_on_gpu {
                true => self.entity_batch.particle_room,
                false => [(0, 0); 2],
            };
            let vertex = std::mem::size_of::<Vertex>() as u64;
            let mut from = 0;
            for (first, vertices) in
                rooms.map(|(first, vertices)| (first as usize, vertices as usize))
            {
                if vertices == 0 {
                    continue;
                }
                if first > from {
                    self.uploads.buffer(
                        &mut encoder,
                        &self.entity_buffer,
                        (u64::from(posed) + from as u64) * vertex,
                        bytemuck::cast_slice(&all_entities[from..first]),
                    );
                }
                from = from.max(first + vertices);
            }
            if all_entities.len() > from {
                self.uploads.buffer(
                    &mut encoder,
                    &self.entity_buffer,
                    (u64::from(posed) + from as u64) * vertex,
                    bytemuck::cast_slice(&all_entities[from..]),
                );
            }
        }
        if particles_on_gpu && let Some(expand) = &mut self.particle_expand {
            let rooms = self
                .entity_batch
                .particle_room
                .map(|(first, _)| posed + first);
            expand.dispatch(
                &self.device,
                &mut self.uploads,
                &mut encoder,
                &self.particle_quads,
                rooms,
                &self.entity_buffer,
            );
        }
        if pack_entities {
            // The pack replaced `frame.entities`. A staged cut indexes the original stream,
            // and the game does not stage one while that pack is loaded.
            self.prepared_draws.clear();
        }
        if let Some(models) = self.core_models.as_mut()
            && !pack_entities
            && !pack_skin
            && !frame.title
        {
            let lights = [
                glam::Vec3::new(0.2, 1.0, -0.7).normalize(),
                glam::Vec3::new(-0.2, if frame.nether_lighting { -1.0 } else { 1.0 }, 0.7)
                    .normalize(),
            ];
            let primary = views.primary();
            let uniforms = core_models::Uniforms::new(
                pack.globals,
                jitter * primary.projection * pose,
                primary.view,
                fog_color,
                pack.fog,
                lights,
                self.output.frame.linear_light,
            )
            .with_dynamic_lights(frame.dynamic_lights);
            models.prepare(
                &self.queue,
                &mut encoder,
                &uniforms,
                skin,
                posed,
                &self.entity_batch.combined[..((entity_quads * 4 - posed) as usize)],
            );
        }
        if let Some(models) = self.core_models.as_mut() {
            let first = base_quads - translucent_item_quads;
            let vertices = if pack_entities || pack_skin || frame.title {
                &[]
            } else {
                &self.entity_batch.combined
                    [(first * 4 - posed) as usize..(base_quads * 4 - posed) as usize]
            };
            models.prepare_translucent(first, vertices);
        }
        if !self.block_instances.is_empty() && self.block_draws.get().is_none() {
            let _ = self.ensure_block_draws();
        }
        let uploaded = match self.block_draws.get_mut() {
            Some(draws) => draws.upload(
                &self.device,
                &mut self.uploads,
                &mut encoder,
                &mut self.block_instances,
            ),
            None => self.block_instances.is_empty(),
        };
        if !uploaded {
            return self.abandon_frame(frame_targets::Abandoned::grown(
                encoder,
                copies,
                surface_frame,
                fg_frames,
                backstop,
            ));
        }
        let prepared_count = self.prepared_draws.len() as u64;
        let stride = std::mem::size_of::<PreparedModelInstance>() as u64;
        let slots = prepared_model::instance_slot_capacity(
            prepared_count,
            stride,
            self.device.limits().max_buffer_size,
        )?;
        if slots > self.prepared_instance_capacity {
            let usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
            let made = frame_targets::buffer(
                &self.device,
                "Prepared model instances",
                slots * stride,
                usage,
            );
            let Some(buffer) = made else {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            };
            self.prepared_instance_buffer = buffer;
            self.prepared_instance_capacity = slots;
        }
        if prepared_count > 0 {
            self.uploads.write_buffer(
                &mut encoder,
                &self.prepared_instance_buffer,
                0,
                prepared_count * stride,
                |mut view| {
                    for (i, draw) in self.prepared_draws.iter().enumerate() {
                        let offset = i * size_of::<PreparedModelInstance>();
                        let bytes = bytemuck::bytes_of(&draw.instance);
                        view.slice(offset..offset + bytes.len())
                            .copy_from_slice(bytes);
                    }
                },
            );
        }
        self.prepared_ranges.clear();
        if prepared_count > 0 {
            entity_batch::ordinary_vertices_at_cuts(
                entities,
                self.prepared_draws.iter().map(|draw| draw.cpu_vertices),
                oit_on,
                &mut self.prepared_cuts,
            );
            // A copy drawn after the particles comes after their opaque quads' room too.
            if particles_placed {
                self.particle_quads.shift_cuts(
                    self.prepared_draws.iter().map(|draw| draw.cpu_vertices),
                    &mut self.prepared_cuts,
                );
            }
            prepared_model::fill_instance_ranges(
                entity_quads * 4,
                &self.prepared_draws,
                &self.prepared_cuts,
                posed,
                &mut self.prepared_ranges,
            );
        }
        if let (Some(skinner), Some(skin)) = (&mut self.entity_skin, skin) {
            if pack_skin {
                let target = self
                    .pack_post
                    .as_ref()
                    .and_then(|(_, post)| post.as_ref())
                    .and_then(|post| post.skin_target())
                    .expect("GPU pack entity target");
                skinner.dispatch_pack(
                    &self.device,
                    &mut self.uploads,
                    &mut encoder,
                    skin,
                    target,
                    &self.entity_buffer,
                    outline_base,
                );
            } else {
                skinner.dispatch(
                    &self.device,
                    &mut self.uploads,
                    &mut encoder,
                    skin,
                    &self.entity_buffer,
                    0,
                    outline_base,
                );
            }
        }
        let reads_materials = (self.external.as_deref())
            .filter(|_| !frame.title)
            .and_then(|n| n.entity_layers())
            .is_some_and(|e| e.materials);
        if reads_materials {
            // `dispatch` left the skin's ids for this frame where it ran: a frame without one
            // poses nothing (`posed` 0).
            let skin_ids = self.entity_skin.as_ref().map_or(&[][..], |s| &s.quad_ids);
            self.entity_quads.write(
                &self.device,
                &mut self.uploads,
                &mut encoder,
                (skin_ids, posed / 4),
                &self.entity_batch.quad_ids,
            );
        }
        let Some(static_entity_quads) = self.upload_static_block_entities(&mut encoder, frame)
        else {
            return self.abandon_frame(frame_targets::Abandoned::grown(
                encoder,
                copies,
                surface_frame,
                fg_frames,
                backstop,
            ));
        };
        if !self.upload_still_skulls(&mut encoder, frame.still_skulls) {
            return self.abandon_frame(frame_targets::Abandoned::grown(
                encoder,
                copies,
                surface_frame,
                fg_frames,
                backstop,
            ));
        }
        self.entity_outline.prepare(
            &self.device,
            &mut self.uploads,
            &mut encoder,
            frame.glowing,
            (outline_base, outlined / 4),
            [self.config.width, self.config.height],
        );
        self.custom_sky.prepare(
            &mut self.uploads,
            &mut encoder,
            jittered,
            &self.custom_sky_draws,
            &globals,
        );
        let celestial_vertices = frame.celestial.len().min(2048 * 4);
        // In vanilla frames (no shader pack, custom sky, core/sky, visbuffer,
        // world primitives, MSAA, or GL depth remapping), draw the sky after solid
        // terrain at reversed-Z `z = 0.0` with `CompareFunction::Equal` so
        // early-Z skips shading every sky pixel occluded by opaque terrain.
        // `!pack_post` already gates `pack_draws_sky`, `pack_draws_celestial`, and
        // non-default `pack_sky_visibility`; loosening `!pack_post` here must also
        // check all three so the sky and celestial bodies are never drawn twice or
        // when hidden by `shaders.properties`.
        let defer_sky = should_defer_sky(SkyDeferral {
            title: frame.title,
            msaa_on,
            sky_visible,
            skybox: frame.skybox,
            end_sky: frame.end_sky,
            custom_sky_drawing: self.custom_sky.is_drawing(),
            mod_celestial: self.mod_celestial.is_some() && frame.skybox && !frame.end_sky,
            pack_post,
            external_pack: self.external.is_some(),
            executor_active: self.executor.is_some(),
            visbuf_active: self.visbuf.is_some(),
            world_primitives,
            gl_backend: self.info.backend == wgpu::Backend::Gl,
            has_stars: frame.stars.is_some(),
            core_sky_draws_disc: self.core_sky.as_ref().is_some_and(|c| c.draws_disc()),
            core_sky_draws_stars: self.core_sky.as_ref().is_some_and(|c| c.draws_stars()),
            core_sky_draws_sunrise: frame.sky.sunrise_color[3] > 0.001
                && !frame.celestial_visibility.hide_sunrise
                && self.core_sky.as_ref().is_some_and(|c| c.draws_sunrise()),
        });
        let pack_tilt = self
            .external
            .as_ref()
            .map_or(0.0, |p| p.sun_path_rotation());
        if let Some((rotation, brightness)) = frame.stars {
            self.stars.prepare(
                &mut self.uploads,
                &mut encoder,
                jittered * native_pack::sky_turn(pack_tilt, frame.end_sky) * rotation,
                brightness,
                &globals,
                defer_sky,
            );
        }
        if frame.end_sky && !frame.title {
            self.end_sky.prepare(&self.device, frame.end_sky_sprite);
        }
        if celestial_vertices > 0 {
            let bytes = native_pack::celestial_bytes(
                pack_tilt,
                frame,
                celestial_vertices,
                &mut self.celestial_scratch,
            );
            self.uploads
                .buffer(&mut encoder, &self.celestial_buffer, 0, bytes);
        }
        if defer_sky && (celestial_vertices > 0 || frame.end_sky) {
            let sky_celestial_globals = Globals {
                view_proj: zero_z_row(jittered),
                ..globals
            };
            self.uploads.buffer(
                &mut encoder,
                &self.celestial_after_solid_globals,
                0,
                bytemuck::bytes_of(&sky_celestial_globals),
            );
        }
        let max_quads =
            (world_quads + additive_quads + hand_quads + see_through_quads + shadow_only_quads)
                .max(cloud_quads)
                .max(if frame.lightning.bolts.is_empty() {
                    0
                } else {
                    lightning::QUADS
                })
                .max(weather_quads)
                .max(frame.glowing.len() as u32 / 4)
                .max(outlined / 4)
                // Adjacent CPU and posed copies can use one texture run.
                .max(dynamic_opaque_quads + cutouts / 4);
        if max_quads > self.index_quads {
            let quads = max_quads.next_power_of_two();
            let Some(indices) = Self::grown_quad_indices(&self.device, &self.queue, quads) else {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            };
            self.index_quads = quads;
            self.indices = indices;
        }
        if let Some(b) = &frame.border {
            if b.rebuilt || std::mem::take(&mut self.border_stale) {
                self.uploads.buffer(
                    &mut encoder,
                    &self.border_vertices,
                    0,
                    bytemuck::cast_slice(&b.vertices),
                );
            }
            let t = &b.transforms;
            let uniform = BorderUniform {
                color: t.color,
                offset: [
                    t.model_offset[0],
                    t.model_offset[1],
                    t.model_offset[2],
                    t.texture_offset,
                ],
                warp: WorldWarp::uniform(frame.world_warp),
            };
            self.uploads.buffer(
                &mut encoder,
                &self.border_uniform,
                0,
                bytemuck::bytes_of(&uniform),
            );
        }
        laps.lap("r_materials");
        // Every upload before the frame's first pass: a pass ends wgpu-core's
        // command buffer, so copies between passes would need one more.
        if !frame.screen.is_empty() {
            let vertices = &mut self.screen_vertices_scratch;
            vertices.clear();
            vertices.extend(frame.screen.iter().flat_map(|q| q.vertices));
            if vertices.len() as u64 > self.screen_capacity {
                let capacity = (vertices.len() as u64).next_power_of_two();
                let size =
                    capacity * std::mem::size_of::<crate::screen_effects::ScreenVertex>() as u64;
                let usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
                let made =
                    frame_targets::buffer(&self.device, "Screen effect vertices", size, usage);
                let Some(buffer) = made else {
                    return self.abandon_frame(frame_targets::Abandoned::grown(
                        encoder,
                        copies,
                        surface_frame,
                        fg_frames,
                        backstop,
                    ));
                };
                self.screen_capacity = capacity;
                self.screen_buffer = buffer;
            }
            self.uploads.buffer(
                &mut encoder,
                &self.screen_buffer,
                0,
                bytemuck::cast_slice(vertices),
            );
            // The underwater overlay through the pack's `core/position_tex_color`, under
            // `render3dHud`'s projection.
            if let Some(water) = &self.core_water
                && let Some(quad) = frame.screen.iter().find(|q| q.water)
            {
                water.write(
                    &self.queue,
                    quad,
                    pack.globals,
                    hand_projection,
                    (fog_color, pack.fog),
                );
            }
        }
        self.hud.prepare(
            &self.device,
            &mut self.uploads,
            &mut encoder,
            frame.hud,
            [self.config.width, self.config.height],
        );
        self.entity_dynamic.prepare(
            entity_batch::EntityDynamicContext {
                cutouts: skin.map_or(&[], |s| s.cutouts.as_slice()),
                // Runs count from the first dynamic opaque quad. The
                // posed skins lie past the CPU stream and the outlines.
                cutout_start: (outline_base + outlined) / 4
                    - (world_quads - dynamic_opaque_quads - dynamic_translucent_quads),
                device: &self.device,
                entity_bindings: &self.entity_bindings,
                globals: &self.globals,
                hand_globals: &self.hand_globals,
                lightmap_view: &self.lightmap_view,
                lightmap_sampler: &self.lightmap_sampler,
                hud: frame.hud,
            },
            &mut self.uploads,
            &mut encoder,
            &self.entity_batch.combined,
            [
                (world_quads - dynamic_opaque_quads - dynamic_translucent_quads - posed / 4)
                    as usize,
                dynamic_opaque_quads as usize,
                dynamic_translucent_quads as usize,
            ],
            frame.hand,
        );
        let gpu_occluding = gpu_frame && self.gpu_culling.as_ref().is_some_and(|g| g.occluding());
        let camera_water = &self.draws[solid_draws as usize..section_draws];
        let gpu_translucent = gpu_occluding
            && self.multi_draw
            && self.gpu_culling.as_ref().is_some_and(|gpu| {
                gpu.uses_hiz()
                    && gpu.hidden().is_some_and(|(_, share)| {
                        cull::worth_translucent(share, camera_water, visible.len())
                    })
            });
        let mut translucent_phase2 = false;
        if (culling || gpu_translucent)
            && let Some(cull) = &mut self.cull
        {
            // Only the camera's indirect lists. Both paths already exclude pack terrain.
            // A split solid pass uses both draw ranges.
            if !parts_split
                && self.external.is_none()
                && shadow_view.is_none()
                && !want_flat
                && (gpu_translucent || phase1_draws < solid_draws)
                && section_translucent > 0
            {
                if gpu_translucent {
                    cull.clear_tests();
                }
                translucent_phase2 = cull.attach_translucent(
                    &self.device,
                    &mut self.phase2_draws,
                    camera_water,
                    visible.len(),
                    &mut self.translucent_scratch,
                    |i| {
                        let v = &visible[i];
                        let section = self.sections.get(v.slot);
                        // terrain.wgsl's fade_depth can pull a retiring section in front
                        // of its box. Only add tests at the mesh's original depth.
                        if (!gpu_translucent && section.solid != 0)
                            || fade_code(section, &v.key, &self.lod_retiring) != 0
                        {
                            return None;
                        }
                        let bounds = self.sections.bounds(v.slot)?;
                        Some(cull::section_box(Some(bounds)))
                    },
                );
            }
            let world_depth = match &scaled {
                Some((_, depth)) => depth,
                None => self.depth.as_ref().expect(WINDOW_DEPTH),
            };
            let world_size = world_depth.texture().size();
            if (culling || translucent_phase2)
                && !cull.upload(
                    &self.device,
                    &mut self.uploads,
                    &mut encoder,
                    &self.phase2_draws,
                    &self.instances,
                    &self.globals,
                    [world_size.width, world_size.height],
                )
            {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            }
        }
        // A `shaders/` pack's shadow pass draws its solid list with indirect multi-draws, as
        // frames without a pack draw theirs, not from the flat list (`pack_shadow_indirect`):
        // only its flat programs read the page as the flat list's calls have them do.
        let shadow_solid_draws = shadow_first as usize..(shadow_first + shadow_solid) as usize;
        let shadow_indirect = self.pack_terrain_flat
            && pack_shadow_indirect(
                pack_shadow_indirect_wanted(),
                self.multi_draw_limit,
                (self.flat.as_ref()).is_some_and(|f| f.min_sections != usize::MAX),
                (self.pack_post.as_ref())
                    .and_then(|p| p.1.as_ref())
                    .is_some_and(|p| p.shadow_solid_flat()),
                &self.draws,
                shadow_solid_draws.clone(),
            )
            // Their arguments need room in the indirect buffer before the flat list leaves them
            // out: where video memory has none for a larger one (#13624), the flat list keeps
            // them this frame rather than the frame being given up.
            && Self::grow_indirect(
                &self.device,
                &mut self.indirect,
                &mut self.indirect_capacity,
                shadow_solid_draws.end,
                frame_targets::Kind::ShadowDraws,
            );
        let shadow_texels = shadow_view.as_ref().and_then(|view| {
            if pack_post || shadow_indirect || shadow_solid == 0 {
                return None;
            }
            flat::shadow::View::new(self.external.as_deref()?, view)
        });
        // Reserve camera solids for the quad culler before building the flat list. The
        // other draws keep their order and the same page tables, including all world views.
        let quads_planned = self.quad_cull.as_mut().is_some_and(|quads| {
            let draws = &self.draws[..solid_draws as usize];
            let count = draws.iter().map(|d| u64::from(d[0] / 6)).sum();
            quads.gate.listed(count)
                && quads_able
                && quads.allowed()
                && culling
                && !split_solid
                && self
                    .cull
                    .as_ref()
                    .is_some_and(|c| c.hiz_read_layout().is_some())
                && quads.plan(
                    draws,
                    &self.draw_pages[..draws.len()],
                    phase1_draws as usize,
                    visible.len(),
                )
        });
        let flat_frame = match &mut self.flat {
            Some(flat) if want_flat && !self.draws.is_empty() => {
                // The visibility buffer's phase 2 IDs need each call's page (`visbuffer`).
                flat.page_instances = self.visbuf.is_some()
                    && !pack_terrain
                    && shadow_view.is_none()
                    && self.executor.is_none_or(|c| !c.material);
                let sections = &self.sections;
                let lods = &self.lods;
                let (sorted, lists) = (&self.sorted_indices, &self.world_views.sections);
                let phase2 = self.cull.as_ref().filter(|_| culling).map(|c| &c.phase2);
                crate::spans::time("flatten", || {
                    flat.prepare(
                        &self.device,
                        &mut encoder,
                        &mut self.uploads,
                        &self.draws,
                        &self.draw_pages,
                        phase1_draws as usize,
                        solid_draws as usize,
                        lists.marks([shadow_first, shadow_opaque_end, shadow_first + shadow_solid]),
                        [opaque_end, cutout_start, phase2_cutout as usize],
                        if quads_planned {
                            0..solid_draws as usize
                        } else if shadow_indirect {
                            shadow_solid_draws.clone()
                        } else {
                            0..0
                        },
                        phase2,
                        mirror
                            .is_some()
                            .then_some(&above_water as &dyn Fn(u32) -> bool),
                        self.translucent_arena.is_some(),
                        visible
                            .iter()
                            .chain(&shadow_visible)
                            .chain(lists.sections())
                            .filter_map(|v| {
                                let section = sections.get(v.slot);
                                let code = fade_code(section, &v.key, &self.lod_retiring);
                                Some((
                                    section.flat_id?,
                                    section_instance(v.origin, code, visibility(section)),
                                ))
                            })
                            .chain(flat::tile_origins(
                                &visible_lods,
                                &shadow_lods,
                                &mut self.translucent_scratch,
                                |v| Some((lods.listed(v).drawn().flat_id?, v.instance())),
                            )),
                        |page| sorted.buffer(page).clone(),
                        &self.indices,
                        pack_terrain || shadow_view.is_some(),
                        shadow_texels.map(|light| (&self.arena, light)),
                        self.own_timing.as_mut(),
                    )
                })
            }
            _ => false,
        };
        if mesh_frame
            && !flat_frame
            && let Some(flat) = &mut self.flat
        {
            let sections = &self.sections;
            // Mesh culling scans every resident meshlet. It needs origin.w == 0
            // for every section outside this frame's visible list.
            flat.forget_origins();
            let written = flat.write_origins(
                &self.device,
                &mut encoder,
                &mut self.uploads,
                visible.iter().filter_map(|v| {
                    let section = sections.get(v.slot);
                    let code = fade_code(section, &v.key, &self.lod_retiring);
                    Some((
                        section.flat_id?,
                        section_instance(v.origin, code, visibility(section)),
                    ))
                }),
            );
            // No room to grow the origins (#13624): the mesh draws would read past them.
            // Back off to the legacy solid path (matching the mesh-page OOM fallback below)
            // so persistent VRAM pressure doesn't hit the consecutive-abandon panic limit.
            if !written {
                self.mesh_oom_fallback_frames = 120;
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            }
        }
        // Each page's group binds the page for the solid draws, flat or not.
        if let Some(looks) = &mut self.look_groups {
            looks.refresh(&self.device, &self.arena, self.translucent_arena.as_ref());
        }
        if let Some(flat) = &mut self.flat {
            let arena = &self.arena;
            let translucent = self.translucent_arena.as_ref();
            flat.bind_pages(&self.device, |key| {
                let (arena, page) = match key.checked_sub(flat::TRANSLUCENT_KEYS) {
                    Some(page) => (translucent?, page),
                    None => (arena, key),
                };
                arena.has_page(page).then(|| arena.buffer(page))
            });
            flat.bind_looks(self.look_groups.as_ref());
        }
        self.drew_flat = flat_frame;
        if flat_frame {
            section_draw_calls = self.flat.as_ref().map_or(0, |f| f.shadow_calls[0]);
            if quads_planned && let Some(quads) = &self.quad_cull {
                section_draw_calls += quads.draw_calls(self.multi_draw_limit);
            }
        }
        // The draws the indirect buffer gives (`indirect_upload`).
        // The water mirror draws phase 2's sections whole from the indirect buffer (the camera's
        // phase 2 draws from `cull.phase2`, which `upload` took with instance counts of 0).
        if culling && mirror.is_some() && !flat_frame {
            for d in &mut self.draws[phase1_draws as usize..solid_draws as usize] {
                d[1] = u32::from(above_water(d[4]));
            }
        }
        self.water_tops_scratch = tops;
        let shadow = shadow_indirect.then(|| shadow_solid_draws.clone());
        // With no other views the phase 2 buffer owns the entire tail.
        let end = if translucent_phase2 && mirror.is_none() && self.draws.len() == section_draws {
            phase1_draws as usize
        } else {
            self.draws.len()
        };
        if let Some((offset, range)) =
            indirect_upload(&mut self.draws[..end], flat_frame, shadow, self.multi_draw)
        {
            // A flat frame's shadow draws found their room before the flat list left them out.
            if !Self::grow_indirect(
                &self.device,
                &mut self.indirect,
                &mut self.indirect_capacity,
                range.end,
                frame_targets::Kind::Buffers,
            ) {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            }
            self.uploads.buffer(
                &mut encoder,
                &self.indirect,
                offset,
                bytemuck::cast_slice(&self.draws[range]),
            );
        }
        let mesh_occluding = mesh_frame
            && self.cull_on
            && mirror.is_none()
            && self.mesh_terrain.as_ref().is_some_and(|m| m.uses_hiz())
            && self
                .cull
                .as_ref()
                .is_some_and(|c| c.hiz_read_layout().is_some());
        if mesh_frame && let (Some(mesh_terrain), Some(flat)) = (&mut self.mesh_terrain, &self.flat)
        {
            let eye_xyz = eye.map_or([0.0; 3], |e| e.to_array());
            let low_y = mirror_low.unwrap_or(eye_xyz[1]).min(eye_xyz[1]);
            let depth_size = match &scaled {
                Some((_, depth)) => depth.texture().size(),
                None => self.depth.as_ref().expect(WINDOW_DEPTH).texture().size(),
            };
            let Some(mesh_calls) = mesh_terrain.prepare_gpu_cull_frame(
                &self.device,
                &mut self.uploads,
                &mut encoder,
                flat,
                camera,
                view.planes().map(|p| p.to_array()),
                jittered.to_cols_array_2d(),
                [eye_xyz[0], eye_xyz[1], eye_xyz[2], low_y],
                [depth_size.width as f32, depth_size.height as f32],
                merged_spread,
                eye.is_none(),
                mesh_occluding,
                self.own_timing.as_mut(),
            ) else {
                // Out of GPU memory growing a mesh page's buffers: legacy solid draws were
                // already skipped for this frame, so abandon it instead of presenting with a
                // missing page, and back off to the legacy solid path so redraws continue
                // without hitting the consecutive-abandon panic threshold.
                self.mesh_oom_fallback_frames = 120;
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            };
            // When two-phase mesh Hi-Z is active, both the color and visbuffer ID paths issue a
            // second pair of indirect mesh commands per active page (opaque + cutout).
            let phase2_mesh_calls = if mesh_occluding { mesh_calls } else { 0 };
            let lod_solid_calls = if solid_draws == 0 {
                0
            } else if self.multi_draw && self.info.backend != wgpu::Backend::Metal {
                let (first, second) =
                    mesh_lod_solid_ranges(split_solid, opaque_end, cutout_start, solid_draws);
                let runs = |range: std::ops::Range<u32>| {
                    (range.start as usize..range.end as usize)
                        .filter(|&i| {
                            i == range.start as usize
                                || self.draw_pages[i] != self.draw_pages[i - 1]
                        })
                        .count()
                };
                runs(first) + runs(second)
            } else {
                solid_draws as usize
            };
            let translucent_calls = if flat_frame {
                self.flat
                    .as_ref()
                    .map_or(0, |f| f.translucent_calls().len())
            } else if self.multi_draw && self.info.backend != wgpu::Backend::Metal {
                (solid_draws as usize..section_draws)
                    .filter(|&i| {
                        i == solid_draws as usize || self.draw_pages[i] != self.draw_pages[i - 1]
                    })
                    .count()
            } else {
                translucent_draws as usize
            };
            section_draw_calls =
                mesh_calls + phase2_mesh_calls + lod_solid_calls + translucent_calls;
        }
        // The frame draws into whatever `target_texture` gave: the surface's image,
        // a readback stand-in in the frame's format (a 0.2 pack's float frame, with
        // frame generation too), or HDR's own frame. The view is in its format.
        let mut view_target = target_texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(target_texture.format().remove_srgb_suffix()),
            ..Default::default()
        });
        if let Some(timer) = &mut self.gpu_timer {
            timer.begin(&mut encoder);
        }
        // The frame's statistics (`show_stats`): a CPU frame's at once; a GPU frame's when the
        // pass's counts come back, with the CPU's part of it: the sections the walk listed but
        // those whose solid quads the pass drew (it counts them), its draws and every call.
        let cpu = [listed - gpu_solid, section_draws, section_draw_calls];
        if gpu_frame && let Some(gpu) = &mut self.gpu_culling {
            gpu.dispatch(&mut encoder, self.own_timing.as_mut());
        } else {
            self.show_stats(serial, cpu);
        }
        self.set_up_pack_timing();
        laps.lap("r_uploads");
        self.ray_prepare(&mut encoder, camera, frame);
        // Phase 2 of occlusion culling draws over the depth, and a shader pack or TAA reads it.
        // Post effects (a resource pack's chains, `use_depth_buffer`) read the world's depth
        // after the world pass, as `GameRenderer.render` hands them the main target's.
        // So may a pack's `entity_outline` chain, before the hand.
        let pack_outline = !frame.title && self.entity_outline.packed(frame.post_effects.root);
        let post_reads_depth =
            !frame.title && (pack_outline || !frame.post_effects.effects.is_empty());
        let keep_depth = pack_reads_world
            || post_reads_depth
            || (taa && self.world_post.taa)
            || oit_on
            || native_render::needs().world_depth
            || fg;
        // The pack's program reads the vertices this frame's draws bind.
        let matching_layout = flat_frame == self.pack_terrain_flat;
        let (pack_draws_terrain, pack_draws_water) = pack_terrain_draws(
            pack_terrain && matching_layout,
            self.pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .map_or((false, false), |p| (p.has_terrain(), p.has_water())),
        );
        // The shadow camera's lists, drawn by the pack's shadow programs.
        let pack_draws_shadow = shadow_view.is_some() && matching_layout;
        let pack_draws_celestial = pack_post
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_celestial());
        let pack_draws_outline = pack_post
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_lines());
        let pack_draws_weather = pack_post
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_weather());
        let (_, world_depth) = match &scaled {
            Some((color, depth)) => (color, depth),
            None => (&view_target, self.depth.as_ref().expect(WINDOW_DEPTH)),
        };
        // GPU culling and mesh occlusion share `cull`'s Hi-Z pyramid.
        if (culling || gpu_occluding || mesh_occluding)
            && let Some(cull) = &mut self.cull
        {
            cull.bind_depth(&self.device, world_depth);
        }
        // The hand draws right after the world, into its targets and over a reset depth, when
        // nothing runs between them (a scaled world's post pass, HDR's world copy, a native
        // mod's `world_drawn`, a pack's outline chain). `hand_depth_clears_in_a_pass` says how the
        // depth is reset.
        let hand_in_world = (frame.hand.len() / 4) > 0
            && !pack_draws_hand
            && scaled.is_none()
            && self.hdr.is_none()
            // Frame generation draws the hand over the real and the made frame after the world.
            && fg_frames.is_none()
            && !pack_outline
            && !native_render::world_drawn_hooked();
        if oit_on && let Some(oit) = &mut self.oit {
            oit.prepare(
                &self.device,
                &mut self.uploads,
                &mut encoder,
                &views.primary().projection,
                !self.fullbright && self.pack_lightmap.is_some(),
                [water_mask_quads > 0, oit_clouds_visible, weather_quads > 0],
            );
        }
        let pack_sky_clear = pack_draws_sky
            .then(|| self.pack_post.as_ref().and_then(|p| p.1.as_ref()))
            .flatten()
            .and_then(|p| p.sky_clear());
        let clear = if let Some([r, g, b, a]) = pack_sky_clear {
            wgpu::Color {
                r: f64::from(r),
                g: f64::from(g),
                b: f64::from(b),
                a: f64::from(a),
            }
        } else if frame.title || (frame.end_sky && !frame.underwater && sky_open(frame)) {
            wgpu::Color::BLACK
        } else {
            wgpu::Color {
                r: f64::from(fog_color[0]),
                g: f64::from(fog_color[1]),
                b: f64::from(fog_color[2]),
                a: 1.0,
            }
        };
        let clear = linear_blend::stored_clear(clear, self.output.frame.linear_light);
        laps.lap("r_world_pass");
        let native_sky_pass = self.run_native_prepass(
            &mut encoder,
            &mut laps,
            native_prepass::NativePrepass {
                frame,
                scaled: scaled.as_ref(),
                view_target: &view_target,
                views: &views,
                output: &output,
                sky_visible,
                has_shadow_view: shadow_view.is_some(),
                flat_frame,
                shadow_first,
                shadow_solid,
                shadow_translucent,
                entity_quads,
                shadow_only_quads,
                outline_base,
                clear,
                globals: &globals,
                mirror_plane,
                view_proj,
                jitter,
                solid_draws,
                msaa_on,
            },
        );
        self.run_world_pass(
            &mut encoder,
            world_pass::WorldPassInput {
                frame,
                scaled: scaled.as_ref(),
                view_target: &view_target,
                size,
                clear,
                jittered,
                view_proj,
                hand_view_proj,
                hdr_gain,
                sky_visible,
                defer_sky,
                visible_stars,
                celestial_vertices,
                pack_tilt,
                pack_sky_visibility,
                pack_post,
                pack_terrain,
                pack_split,
                pack_entities,
                pack_skin,
                pack_draws_sky,
                pack_draws_celestial,
                pack_draws_terrain,
                pack_draws_water,
                pack_draws_clouds,
                pack_draws_outline,
                pack_draws_weather,
                native_sky_pass,
                msaa_on,
                oit_on,
                oit_clouds_visible,
                oit_world_text,
                any_opaque_translucent,
                culling,
                gpu_frame,
                gpu_occluding,
                mesh_frame,
                mesh_occluding,
                flat_frame,
                want_flat,
                quads_planned,
                has_shadow_view: shadow_view.is_some(),
                keep_depth,
                world_primitives,
                pass_primitives,
                mod_clouds,
                clouds_in_view,
                cloud_draw,
                cloud_quads,
                cloud_ranges,
                cloud_alpha,
                solid_draws,
                phase1_draws,
                opaque_end,
                cutout_start,
                phase2_cutout,
                translucent_draws,
                translucent_phase2,
                counts,
                static_entity_quads,
                weather_quads,
                additive_quads,
                hand_quads,
                see_through_quads,
                see_through_after_pack,
                hand_in_world,
                outline_edges,
                debug_depth,
                debug_opaque,
                debug_top,
            },
        );
        let scene_hand_drawn = self.draw_scene_hand(
            &mut encoder,
            post_passes::SceneHandInput {
                scaled: scaled.as_ref(),
                native_post,
                scene_hand,
                pack_outline,
                hand_quads,
                world_quads,
                additive_quads,
            },
        );
        let motion_view = self.run_motion_guide(
            &mut encoder,
            post_passes::MotionGuideInput {
                frame,
                scaled: scaled.as_ref(),
                native_post,
                by_mod,
                views: &views,
                pose,
                jittered,
                view_proj,
                size,
            },
        );
        let raw_world = !frame.title && native_render::world_drawn_hooked();
        let msaa_depth = !fg && self.msaa_samples() > 1;
        if let Some((color, depth)) = &scaled
            && pack_post
            && let Some((dimension, Some(post))) = self.pack_post.take()
        {
            if !self.run_classic_pack_post(
                &mut encoder,
                dimension,
                post,
                post_passes::ClassicPackPost {
                    frame,
                    color,
                    depth,
                    view_target: &view_target,
                    target_texture: &target_texture,
                    shadow_lods: &shadow_lods,
                    pack_draws_weather,
                    primitives_after_pack,
                    see_through_after_pack,
                    jittered,
                    flat_frame,
                    pack_draws_terrain,
                    pack_draws_water,
                    pack_draws_shadow,
                    pack_draws_outline,
                    pack_draws_clouds,
                    shadow_indirect,
                    shadow_first,
                    shadow_solid,
                    shadow_opaque_end,
                    shadow_translucent,
                    solid_draws,
                    opaque_end,
                    cutout_start,
                    phase1_draws,
                    translucent_draws,
                    outline_edges,
                    cloud_quads,
                    raw_world,
                    msaa_depth,
                    post_reads_depth,
                    world_quads,
                    additive_quads,
                    hand_quads,
                    see_through_quads,
                    posed,
                },
            ) {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            }
        } else if let Some((color, depth)) = &scaled
            && native_post
            && !fg_own // frame generation's branch runs the chain itself
            && self.external.is_some()
        {
            self.run_native_post_and_resolve(
                &mut encoder,
                post_passes::NativePostInput {
                    color,
                    depth,
                    target_texture: &target_texture,
                    view_target: &view_target,
                    frame,
                    motion_view: motion_view.as_ref(),
                },
            );
        } else if let (Some(frames), Some((color, depth))) =
            (fg_frames.as_ref().filter(|_| fg_own), &scaled)
        {
            // Frame generation owns this frame; the branch above (the ordinary native
            // one) is skipped for it. A native pack's post chain runs here as without
            // frame generation, and its output is composed by draw_generated: onto the
            // readback stand-in at the frame's format, finished onto the real frame.
            if native_post {
                self.run_native_post(
                    &mut encoder,
                    (color, depth),
                    [target_texture.width(), target_texture.height()],
                    frame.camera,
                    motion_view.as_ref(),
                );
            }
            let camera = frame_gen::Camera {
                jittered,
                view_proj,
                depth: depth.clone(),
                render_size: self.world_post.size().unwrap_or(size),
                jitter: self.world_post.jitter_pixels(),
                reproject: self
                    .frame_gen
                    .camera_motion(view_proj, frame.camera, frame.world_warp),
                near: NEAR_PLANE,
                far: frame.depth_far,
                fov_y: frame.fov_degrees.to_radians(),
                world_warp: WorldWarp::uniform(frame.world_warp),
            };
            let overlay = Overlay {
                pack_outline,
                hand_quads: hand_quads * u32::from(!pack_draws_hand),
                stage_hand: false,
                first_hand_vertex: made_hand_vertex,
                crosshair,
                first_crosshair: debug_depth + debug_top,
                world_depth: false,
                msaa_depth: false,
                real: false,
                hand_drawn: !pack_draws_hand,
                hand_view_proj,
            };
            let onto = (&mut view_target, &mut target_texture, &frames.made[0]);
            fg_made = self
                .draw_generated(&mut encoder, frame, &camera, &overlay, onto)
                .into();
        } else if scaled.is_some() {
            self.world_post.finish(
                &self.device,
                &self.queue,
                &mut self.uploads,
                &mut encoder,
                &view_target,
                self.own_timing.as_mut(),
            );
        }
        self.run_world_drawn_hook(
            &mut encoder,
            post_passes::WorldDrawnInput {
                frame,
                scaled: scaled.as_ref(),
                size,
                target_texture: &target_texture,
                view_target: &view_target,
                view_proj,
                jittered,
                flat_frame,
                globals,
                entity_quads,
                raw_world,
            },
        );
        let overlay = Overlay {
            pack_outline,
            hand_quads: hand_quads
                * u32::from(!pack_draws_hand && !hand_in_world && !scene_hand_drawn),
            stage_hand: stage_hand && !hand_in_world && !scene_hand_drawn,
            first_hand_vertex: match fg_made > 0
                && frame_gen::generated_only()
                && self.hdr.is_some()
            {
                true => made_hand_vertex,
                false => ((world_quads + additive_quads) * 4) as i32,
            },
            crosshair,
            first_crosshair: debug_depth + debug_top,
            world_depth: scaled.is_none(),
            msaa_depth,
            real: true,
            hand_drawn: !pack_draws_hand,
            hand_view_proj,
        };
        self.present_frame(PresentFrame {
            frame,
            overlay,
            target_texture,
            view_target,
            encoder,
            copies,
            surface_frame,
            reconfigure,
            fg_frames,
            fg_made,
            checks,
            backstop,
            started,
            laps,
            world: Some(DrawnWorld {
                visible,
                visible_lods,
                shadow_lods,
                shadow_visible,
                culling,
                gpu_stats: gpu_frame.then_some((serial, cpu)),
            }),
        })
    }
}
