//! Main world render pass: MSAA/visbuffer setup, sky, solid terrain, displacement, entities,
//! features, translucent/OIT passes, clouds, weather, border, see-through, mod primitives, and inline hand.

use super::super::*;

pub(super) struct WorldPassInput<'a, 'f> {
    pub(super) frame: &'a Frame<'f>,
    pub(super) scaled: Option<&'a (wgpu::TextureView, wgpu::TextureView)>,
    pub(super) view_target: &'a wgpu::TextureView,
    pub(super) size: [u32; 2],
    pub(super) clear: wgpu::Color,
    pub(super) jittered: Mat4,
    pub(super) view_proj: Mat4,
    pub(super) hand_view_proj: Mat4,
    pub(super) hdr_gain: bool,
    pub(super) sky_visible: bool,
    pub(super) defer_sky: bool,
    pub(super) visible_stars: Option<(Mat4, f32)>,
    pub(super) celestial_vertices: usize,
    pub(super) pack_tilt: f32,
    pub(super) pack_sky_visibility: horizon_shaders::SkyVisibility,
    pub(super) pack_post: bool,
    pub(super) pack_terrain: bool,
    pub(super) pack_split: bool,
    pub(super) pack_entities: bool,
    pub(super) pack_skin: bool,
    pub(super) pack_draws_sky: bool,
    pub(super) pack_draws_celestial: bool,
    pub(super) pack_draws_terrain: bool,
    pub(super) pack_draws_water: bool,
    pub(super) pack_draws_clouds: bool,
    pub(super) pack_draws_outline: bool,
    pub(super) pack_draws_weather: bool,
    pub(super) native_sky_pass: bool,
    pub(super) msaa_on: bool,
    pub(super) oit_on: bool,
    pub(super) oit_clouds_visible: bool,
    pub(super) oit_world_text: bool,
    pub(super) any_opaque_translucent: bool,
    pub(super) culling: bool,
    pub(super) gpu_frame: bool,
    pub(super) gpu_occluding: bool,
    pub(super) mesh_frame: bool,
    pub(super) mesh_occluding: bool,
    pub(super) flat_frame: bool,
    pub(super) want_flat: bool,
    pub(super) quads_planned: bool,
    pub(super) has_shadow_view: bool,
    pub(super) keep_depth: bool,
    pub(super) world_primitives: bool,
    pub(super) pass_primitives: bool,
    pub(super) mod_clouds: bool,
    pub(super) clouds_in_view: bool,
    pub(super) cloud_draw: Option<crate::clouds::gpu::Draw>,
    pub(super) cloud_quads: u32,
    pub(super) cloud_ranges: &'a [std::ops::Range<u32>],
    pub(super) cloud_alpha: f32,
    pub(super) solid_draws: u32,
    pub(super) phase1_draws: u32,
    pub(super) opaque_end: usize,
    pub(super) cutout_start: usize,
    pub(super) phase2_cutout: u32,
    pub(super) translucent_draws: u32,
    pub(super) translucent_phase2: bool,
    pub(super) counts: QuadCounts,
    pub(super) static_entity_quads: u32,
    pub(super) weather_quads: u32,
    pub(super) additive_quads: u32,
    pub(super) hand_quads: u32,
    pub(super) see_through_quads: u32,
    pub(super) see_through_after_pack: bool,
    pub(super) hand_in_world: bool,
    pub(super) outline_edges: usize,
    pub(super) debug_depth: u32,
    pub(super) debug_opaque: u32,
    pub(super) debug_top: u32,
}

impl Renderer {
    pub(super) fn run_world_pass(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        input: WorldPassInput<'_, '_>,
    ) {
        let WorldPassInput {
            frame,
            scaled,
            view_target,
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
            has_shadow_view,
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
        } = input;
        let QuadCounts {
            entity_quads,
            text_quads,
            translucent_crumbling_quads,
            water_mask_quads,
            swirl_quads,
            shadow_quads,
            translucent_particle_quads,
            translucent_item_quads,
            oit_entity_quads,
            world_text_quads,
            world_text_offset_quads,
            posed,
            world_quads,
            base_quads,
            ..
        } = counts;
        let shadow_view = has_shadow_view.then_some(());
        // Taken again: the call above needs all of `self`.
        let (world_view, world_depth) = match &scaled {
            Some((color, depth)) => (color, depth),
            None => (view_target, self.depth.as_ref().expect(WINDOW_DEPTH)),
        };
        let oit = self.oit.as_ref().filter(|_| oit_on);
        let cull = self.cull.as_ref().filter(|_| culling && solid_draws > 0);
        // One of Horizon's own packs with a material stage, or an entity stage: terrain draws with
        // its layers, and the entities with its pipelines, which read the pack's frame at group 3.
        let native = (self.external.as_deref()).filter(|_| !frame.title);
        let material = native.and_then(|n| n.terrain_layers());
        let entity_stage = native.and_then(|n| n.entity_layers());
        // 4x MSAA's targets, at the size of the scaled world `msaa_on` asked `world_post` for:
        // its seed samples that colour, which the swapchain can't be. Without them (out of video
        // memory) the terrain draws single-sampled.
        self.msaa.fit(
            &self.device,
            scaled.as_ref().map(|(_, depth)| depth).filter(|_| msaa_on),
            material.is_some_and(|m| m.surface.is_some()),
        );
        let msaa = self.msaa.passes();
        // Without HDR output, the solid shaders without its lighting (`SolidPipeline`).
        let hdr = self.hdr.is_some();
        let solid_pipeline = material.map_or(self.solid.antialiased(hdr, msaa.is_some()), |m| {
            let multisampled = m.msaa.filter(|_| msaa.is_some());
            multisampled.map_or(m.solid, |(solid, _)| solid)
        });
        // Two solid passes only where the shader without a discard saves more than the
        // second pass's draw calls and vertex work cost (`splits_solid`), as the lists
        // were laid out.
        let split_solid = splits_solid(&self.info) && !msaa_on && !self.gpu_frame;
        let translucent_pipeline = material.map_or(&self.translucent, |m| m.translucent);
        let pack_flat = material.and_then(|m| m.flat);
        let pack_flat_msaa = material
            .filter(|_| msaa.is_some())
            .and_then(|m| m.msaa?.1.as_ref());
        // A material's depth pre-pass (`TerrainLayers::depth`): drawn over each solid draw
        // before the material's own pipeline, which then shades the nearest point alone.
        let solid_depth = material.and_then(|m| m.depth);
        let depth_msaa = solid_depth.and_then(|d| d.msaa).filter(|_| msaa.is_some());
        let depth_solid = solid_depth.map(|d| depth_msaa.map_or(d.solid, |(solid, _)| solid));
        let depth_flat = solid_depth.and_then(|d| match depth_msaa {
            Some((_, flat)) => flat.as_ref(),
            None => d.flat,
        });
        // A material stage's translucent pass reads a copy of the depth the solid terrain
        // left: it is stored across the pass that ends before the copy.
        // So does a mod pipeline that reads the scene depth: its copy is taken where
        // `AfterOpaqueBlocks` draws.
        let scene_depth = world_primitives
            && !pack_draws_terrain
            && self.world_primitives.pipelines.wants_scene_depth();
        let keep_depth = keep_depth || material.is_some() || msaa_on || scene_depth;
        // A pack's solid terrain that calls `set_surface` also writes the surface target, in
        // passes of its own between the sky and everything else.
        let surface = material
            .and_then(|m| m.surface)
            .filter(|_| !pack_draws_terrain);
        // `[material] surface_albedo`: the target the solid draws write beside the surface.
        let albedo = material
            .and_then(|m| m.albedo)
            .filter(|_| !pack_draws_terrain);
        // `[material] translucent_surface`: the target the translucent draws write beside the
        // world's colour, in passes of their own around them. A pack's material never meets
        // OIT: `improved_transparency_runs` is off while an executor (any native pack) runs.
        let translucent_surface = material
            .and_then(|m| m.translucent_surface)
            .filter(|_| !pack_draws_terrain);
        // Solid terrain through the visibility buffer (`visbuffer`): flat frames without a
        // pack drawing terrain, a material stage, a surface target or a shadow pass.
        let mut vis_frame = (flat_frame || mesh_frame)
            && mesh_vis_frame_allowed(mesh_frame, self.lods.is_empty())
            && !msaa_on
            && !frame.title
            && !pack_terrain
            && !pack_draws_terrain
            && material.is_none()
            && surface.is_none()
            && shadow_view.is_none()
            && self
                .arena
                .page_buffers()
                .all(|(page, _)| page < visbuffer::MAX_PAGES)
            && self.visbuf.is_some();
        if vis_frame && let (Some(vis), Some(flat)) = (&mut self.visbuf, &self.flat) {
            let depth = world_depth.texture();
            // Without the room for its IDs (#13624) solid terrain draws as without it.
            vis_frame = if mesh_frame && let Some(mesh_terrain) = &self.mesh_terrain {
                vis.fit_pages(
                    &self.device,
                    [depth.width(), depth.height()],
                    mesh_terrain.active_pages(),
                )
            } else {
                vis.fit(&self.device, [depth.width(), depth.height()], flat)
            };
        }
        // Gather geometry only at the main sky pass's admission point. The pack ownership is
        // known now, and the upload must be encoded before opening the pass that reads it.
        let mod_celestial_vertices = if let Some(layer) = &mut self.mod_celestial
            && !frame.title
            && sky_visible
            && frame.skybox
            && !frame.end_sky
            && pack_sky_visibility.sky
            && !pack_draws_sky
            && !pack_draws_celestial
            && !native_sky_pass
            && !self.executor.is_some_and(|pack| pack.replaces_sky)
        {
            layer.prepare(
                &self.device,
                &mut self.uploads,
                encoder,
                jittered,
                frame.sky.star_angle,
            )
        } else {
            0
        };
        {
            let draw_sky =
                !defer_sky && (frame.title || (sky_visible && (frame.skybox || frame.end_sky)));
            let after_sky = pass_primitives && !pack_draws_sky && !pack_draws_terrain;
            // The ordinary sky has no depth and fs_solid_msaa writes alpha one.
            // Keep the seed for any other sky/terrain writer or AfterSky draws.
            let sky = msaa
                .filter(|_| {
                    draw_sky
                        && !after_sky
                        && !native_sky_pass
                        && !pack_post
                        && self.external.is_none()
                        && self.executor.is_none()
                        && self.core_sky.is_none()
                        && !self.custom_sky.is_drawing()
                        && mod_celestial_vertices == 0
                })
                .and_then(|p| p.sky(&self.device));
            let attachments = [Some(wgpu::RenderPassColorAttachment {
                view: sky.map_or(world_view, |s| &s.color),
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: if native_sky_pass {
                        wgpu::LoadOp::Load
                    } else {
                        wgpu::LoadOp::Clear(clear)
                    },
                    store: wgpu::StoreOp::Store,
                },
            })];
            // Per-quad culling of the solid draws, where the frame's test reads a depth pyramid
            // and the solid pass is the usual one.
            let mut quads_culled = false;
            if quads_planned
                && want_flat == flat_frame
                && !pack_draws_terrain
                && material.is_none()
                && let Some(quads) = &mut self.quad_cull
                && let Some(cull) = cull
                && let Some(hiz) = cull.hiz_read_group()
            {
                let depth = world_depth.texture();
                quads.prepare(
                    &self.device,
                    &mut self.uploads,
                    encoder,
                    &mut self.arena,
                    quad_cull::Lists {
                        flat: flat_frame,
                        section_draws: &cull.phase2,
                        origins: &self.instances,
                        globals: &self.globals,
                        size: [depth.width(), depth.height()],
                        hiz,
                    },
                    self.own_timing.as_mut(),
                );
                quads_culled = true;
            }
            debug_assert!(!flat_frame || !quads_planned || quads_culled);
            if let Some(quads) = &mut self.quad_cull {
                // Never the same frame as the pre-pass's: a pack's terrain is not culled by quad.
                if let Some(mark) = quads.end_frame(quads_culled)
                    // Flat allocation can fall back even on the trial's unculled frames.
                    && want_flat == flat_frame
                    && let Some(timer) = &mut self.gpu_timer
                {
                    timer.mark(Some(mark));
                }
            }
            let world_pixels = pixel_count(world_depth);
            let world_passes = world_passes::Passes {
                group: &self.group,
                world_view,
                world_depth,
                world_pixels,
                keep_depth,
                material,
                surface,
                albedo,
            };
            let first_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Horizon world"),
                timestamp_writes: self.own_timing.as_mut().and_then(|t| t.writes("World")),
                color_attachments: &attachments,
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: world_depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        // The visibility buffer's passes, and those after an occlusion test,
                        // draw on after it.
                        store: if cull.is_some()
                            || gpu_occluding
                            || mesh_occluding
                            || keep_depth
                            || vis_frame
                        {
                            wgpu::StoreOp::Store
                        } else {
                            wgpu::StoreOp::Discard
                        },
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            let mut pass = pack_timing::counted(
                self.own_timing.as_mut(),
                first_pass,
                world_pixels,
                "before translucent",
            );
            world_passes.bind(&mut pass);
            if draw_sky {
                pass.stage(self.own_timing.as_mut(), "sky");
                let native_sky = !frame.title
                    && (frame.skybox
                        || (frame.end_sky
                            && self.external.as_ref().is_some_and(|n| n.replaces_end_sky())))
                    && !pack_draws_sky
                    && !native_sky_pass
                    && self.external.as_ref().is_some_and(|n| {
                        if n.replaces_end_sky() {
                            pass.set_bind_group(0, &self.entity_group, &[]);
                        }
                        let drawn = n.draw_sky(&mut pass);
                        if n.replaces_end_sky() {
                            pass.set_bind_group(0, &self.group, &[]);
                        }
                        drawn
                    });
                if native_sky {
                    // The sky binds the frame's own group; a material stage that traces draws
                    // with the scene's.
                    world_passes.bind_material(&mut pass);
                }
                if !frame.title
                    && frame.skybox
                    && !pack_draws_sky
                    && !native_sky_pass
                    && !native_sky
                {
                    self.draw_visible_sky_disc(&mut pass, frame, pack_sky_visibility);
                    // OptiFine custom sky layers, over the disc and sunrise and under the
                    // sun, moon and stars.
                    if self.custom_sky.is_drawing() {
                        self.custom_sky.draw(&mut pass);
                        pass.set_bind_group(0, &self.group, &[]);
                    }
                    if mod_celestial_vertices > 0
                        && let Some(layer) = &self.mod_celestial
                    {
                        layer.draw(&mut pass, &self.entity_group, mod_celestial_vertices);
                        pass.set_bind_group(0, &self.group, &[]);
                    }
                }
                if frame.title {
                    self.panorama.draw(&mut pass);
                    pass.set_bind_group(0, &self.group, &[]);
                } else if celestial_vertices > 0 || frame.end_sky {
                    pass.set_pipeline(&self.celestial.added);
                    pass.set_bind_group(0, &self.entity_group, &[]);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    if frame.end_sky {
                        if !native_sky && !native_sky_pass {
                            self.end_sky.draw(&mut pass);
                        }
                        // The End's custom sky layers go over its sky box.
                        if self.custom_sky.is_drawing()
                            && !pack_draws_sky
                            && self.executor.is_none()
                        {
                            self.custom_sky.draw(&mut pass);
                            pass.set_pipeline(&self.celestial.added);
                            pass.set_bind_group(0, &self.entity_group, &[]);
                        }
                    }
                    if celestial_vertices > 0 && !pack_draws_celestial {
                        // The Overworld's bodies are the sun's quad and the moon's
                        // (`Game::celestial_geometry`): a pack sky drawing its own skips
                        // one, and a pack's `sun`/`moon` switch skips it too.
                        let own = |hides: fn(&external::Capabilities) -> bool| {
                            !frame.end_sky && self.executor.as_ref().is_some_and(hides)
                        };
                        // A resource pack's core/sky isn't vanilla's sky times the sky's
                        // lift, which the sun's disc pass assumes: today's add there.
                        let lifted = hdr_gain
                            && self.hdr.as_ref().is_some_and(|h| h.lighting)
                            && !self.core_sky.as_ref().is_some_and(|c| c.draws_disc());
                        let quads = &frame.celestial[..celestial_vertices];
                        let bodies = pack_visibility::visible_bodies(
                            quads,
                            frame.end_sky,
                            (own(|c| c.hides_sun), own(|c| c.hides_moon)),
                            pack_sky_visibility,
                            frame,
                        );
                        pass.set_vertex_buffer(0, self.celestial_buffer.slice(..));
                        self.celestial.draw_bodies(&mut pass, lifted, bodies);
                    }
                    pass.set_bind_group(0, &self.group, &[]);
                }
                if let Some((rotation, brightness)) = visible_stars {
                    let core = self.core_sky.as_ref().filter(|c| c.draws_stars());
                    if self.stars.draw_stage(
                        &self.device,
                        &mut pass,
                        core,
                        || {
                            if core.is_some() {
                                rotation
                            } else {
                                native_pack::sky_turn(pack_tilt, frame.end_sky) * rotation
                            }
                        },
                        frame.sky.star_angle,
                        brightness,
                    ) {
                        pass.set_bind_group(0, &self.group, &[]);
                    }
                }
                if !frame.title && frame.dark_disc && !pack_draws_sky {
                    self.draw_visible_void(&mut pass, pack_sky_visibility);
                }
            }
            // The next stage of the mods' primitives to draw (`RenderLevelStage`): a stage this
            // route does not draw its part of the world at goes with the next one it reaches.
            let mut primitive_stage = 0;
            // RenderLevelStageEvent.AfterSky: behind every terrain, once this pass drew the sky.
            if after_sky {
                self.world_primitives
                    .draw_through(&mut pass, &mut primitive_stage, 0);
                world_passes.bind(&mut pass);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            if let Some(msaa) = msaa {
                drop(pass);
                // With the sky blocked or absent, a clear may be all the world pass did.
                // Keep a pack's earlier sky and any AfterSky primitives, including their depth.
                let background = if sky.is_some() {
                    msaa::Background::Clear(wgpu::Color::TRANSPARENT)
                } else if native_sky_pass || draw_sky || after_sky {
                    msaa::Background::World(world_view, world_depth)
                } else {
                    msaa::Background::Clear(clear)
                };
                let mut multisampled =
                    msaa.begin(&self.device, encoder, background, self.own_timing.as_mut());
                world_passes.bind(&mut multisampled);
                pass = pack_timing::counted(
                    self.own_timing.as_mut(),
                    multisampled,
                    world_pixels,
                    "terrain",
                );
            } else if let Some(surface) = &surface {
                drop(pass);
                pass = world_passes.terrain_pass(
                    encoder,
                    surface,
                    albedo,
                    true,
                    true,
                    self.own_timing.as_mut(),
                    "World, pack terrain",
                );
            }
            match self
                .flat
                .as_ref()
                .filter(|_| (flat_frame || mesh_frame) && !pack_draws_terrain && !quads_culled)
            {
                _ if pack_draws_terrain => {
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                }
                // The visibility buffer: the sky stays in the world pass's colour; the solid
                // calls draw their IDs and depth (phase 1, the occlusion test, phase 2), then
                // the resolve shades them, and the world pass goes on over both.
                Some(flat) if vis_frame => {
                    let vis = self.visbuf.as_ref().expect("a visibility buffer frame");
                    drop(pass);
                    let mut ids = vis.id_pass(encoder, world_depth, true, self.own_timing.as_mut());
                    ids.set_bind_group(0, &self.group, &[]);
                    let mesh_pages = if mesh_frame {
                        let mesh_terrain = self.mesh_terrain.as_ref().expect("a mesh shader frame");
                        mesh_terrain.draw_vis_ids(&mut ids, flat);
                        Some(mesh_terrain.active_pages())
                    } else {
                        let vertices = flat_vertices(&self.arena, self.translucent_arena.as_ref());
                        vis.draw_ids(&mut ids, flat, vertices);
                        None
                    };
                    drop(ids);
                    if mesh_frame && mesh_occluding {
                        if let Some(cull) = self.cull.as_ref() {
                            cull.build_hiz(encoder, self.own_timing.as_mut());
                            if let Some(hiz) = cull.hiz_read_group() {
                                let mesh_terrain =
                                    self.mesh_terrain.as_ref().expect("a mesh shader frame");
                                mesh_terrain.run_phase2_hiz(
                                    encoder,
                                    flat,
                                    hiz,
                                    self.own_timing.as_mut(),
                                );
                                let vis = self.visbuf.as_ref().expect("a visibility buffer frame");
                                let mut ids = vis.id_pass(
                                    encoder,
                                    world_depth,
                                    false,
                                    self.own_timing.as_mut(),
                                );
                                ids.set_bind_group(0, &self.group, &[]);
                                mesh_terrain.draw_vis_ids(&mut ids, flat);
                            }
                        }
                    } else if let Some(cull) = cull {
                        if cull.early() {
                            // The test's pipeline draws into the world's colour.
                            let mut test = world_passes.plain_pass(encoder);
                            cull.test(&mut test);
                        }
                        cull.test_pass(encoder, self.own_timing.as_mut());
                        let vertices = flat_vertices(&self.arena, self.translucent_arena.as_ref());
                        flat.flatten_phase2(encoder, self.own_timing.as_mut());
                        let mut ids =
                            vis.id_pass(encoder, world_depth, false, self.own_timing.as_mut());
                        ids.set_bind_group(0, &self.group, &[]);
                        vis.draw_ids_phase2(&mut ids, flat, vertices);
                    }
                    let vis = self.visbuf.as_mut().expect("a visibility buffer frame");
                    if let Some(pages) = mesh_pages {
                        vis.resolve_pages(
                            &self.device,
                            encoder,
                            world_view,
                            &self.group,
                            flat,
                            &self.arena,
                            pages,
                            self.own_timing.as_mut(),
                        );
                    } else {
                        vis.resolve(
                            &self.device,
                            encoder,
                            world_view,
                            &self.group,
                            flat,
                            &self.arena,
                            self.own_timing.as_mut(),
                        );
                    }
                    pass = world_passes.resume(
                        encoder,
                        self.own_timing.as_mut(),
                        "World after visibility buffer",
                    );
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                }
                Some(flat) if mesh_frame => {
                    let mesh_terrain = self.mesh_terrain.as_ref().expect("a mesh shader frame");
                    let pack_mesh = material.and_then(|m| m.mesh);
                    pass.stage(self.own_timing.as_mut(), "solid terrain");
                    if let Some(pack_mesh) = pack_mesh {
                        world_passes.bind_material(&mut pass);
                        mesh_terrain.draw_pack_solid(&mut pass, flat, pack_mesh);
                    } else {
                        mesh_terrain.draw_solid(&mut pass, flat, hdr);
                    }
                    if mesh_occluding && let Some(cull) = self.cull.as_ref() {
                        drop(pass);
                        cull.build_hiz(encoder, self.own_timing.as_mut());
                        if let Some(hiz) = cull.hiz_read_group() {
                            mesh_terrain.run_phase2_hiz(
                                encoder,
                                flat,
                                hiz,
                                self.own_timing.as_mut(),
                            );
                        }
                        pass = world_passes.after_culling(encoder, self.own_timing.as_mut());
                        pass.stage(self.own_timing.as_mut(), "solid terrain phase 2");
                        if let Some(pack_mesh) = pack_mesh {
                            mesh_terrain.draw_pack_solid(&mut pass, flat, pack_mesh);
                        } else {
                            mesh_terrain.draw_solid(&mut pass, flat, hdr);
                        }
                    }
                    // Far-terrain LOD solid draws run once after the near-section mesh pass(es):
                    // in two-phase Hi-Z frames this keeps LOD depth out of Phase 1's Hi-Z pyramid
                    // (preventing false occlusion during near-section/LOD crossfades) while letting
                    // early-Z reject LOD fragments behind all near terrain.
                    let (lod_first, lod_cutout) =
                        mesh_lod_solid_ranges(split_solid, opaque_end, cutout_start, solid_draws);
                    if !lod_first.is_empty() || !lod_cutout.is_empty() {
                        pass.set_bind_group(0, &self.group, &[]);
                        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                        pass.set_vertex_buffer(1, self.instances.slice(..));
                        pass.stage(self.own_timing.as_mut(), "lod solid terrain");
                        if split_solid {
                            if !lod_first.is_empty() {
                                pass.set_pipeline(self.solid_opaque.get(hdr));
                                self.draw_solid_sections(
                                    &mut pass,
                                    &self.indirect,
                                    0,
                                    lod_first.start,
                                    lod_first.len() as u32,
                                );
                            }
                            if !lod_cutout.is_empty() {
                                pass.set_pipeline(self.solid_cutout.get(hdr));
                                self.draw_solid_sections(
                                    &mut pass,
                                    &self.indirect,
                                    0,
                                    lod_cutout.start,
                                    lod_cutout.len() as u32,
                                );
                            }
                        } else {
                            pass.set_pipeline(solid_pipeline);
                            self.draw_solid_sections(
                                &mut pass,
                                &self.indirect,
                                0,
                                lod_first.start,
                                lod_first.len() as u32,
                            );
                        }
                    }
                    pass.set_bind_group(0, &self.group, &[]);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                }
                Some(flat) => {
                    let vertices = flat_vertices(&self.arena, self.translucent_arena.as_ref());
                    // Without a pack, on Metal, the opaque pass, then the cutout one
                    // (terrain.wgsl's `opaque_quad`), each over phase 1's and phase 2's
                    // calls with quads for it (phase 2's counted from its first).
                    let [opaque, cutout, phase2_split] = flat.pass_calls;
                    let phase2_split = phase2_split - flat.phase1_calls;
                    let phase2_calls = flat.solid_calls - flat.phase1_calls;
                    type Calls = std::ops::Range<usize>;
                    let passes: &[(&wgpu::RenderPipeline, Calls, Calls)] = match pack_flat {
                        Some(p) => match depth_flat {
                            Some(depth) => &[
                                (depth, 0..flat.phase1_calls, 0..phase2_calls),
                                (
                                    pack_flat_msaa.unwrap_or(&p.0),
                                    0..flat.phase1_calls,
                                    0..phase2_calls,
                                ),
                            ],
                            None => &[(
                                pack_flat_msaa.unwrap_or(&p.0),
                                0..flat.phase1_calls,
                                0..phase2_calls,
                            )],
                        },
                        None if split_solid => &[
                            (flat.solid_opaque.get(hdr), 0..opaque, 0..phase2_split),
                            (
                                flat.solid_cutout.get(hdr),
                                cutout..flat.phase1_calls,
                                phase2_split..phase2_calls,
                            ),
                        ],
                        None => &[(
                            flat.solid.antialiased(hdr, msaa.is_some()),
                            0..flat.phase1_calls,
                            0..phase2_calls,
                        )],
                    };
                    let draw = |pass: &mut wgpu::RenderPass<'_>| {
                        for (pipeline, calls, _) in passes {
                            pass.set_pipeline(pipeline);
                            flat.draw(pass, &flat.calls[calls.clone()], vertices);
                        }
                    };
                    pass.stage(self.own_timing.as_mut(), "solid terrain");
                    match cull {
                        // As below: phase 1, the test, then phase 2's draws
                        // that the test saw, copied after it.
                        Some(cull) => {
                            draw(&mut pass);
                            if cull.early() {
                                if surface.is_some() {
                                    drop(pass);
                                    pass = world_passes.plain_pass(encoder);
                                }
                                pass.split(self.own_timing.as_mut(), "occlusion boxes");
                                pass.stage(self.own_timing.as_mut(), "occlusion boxes");
                                cull.test(&mut pass);
                            }
                            drop(pass);
                            cull.test_pass(encoder, self.own_timing.as_mut());
                            flat.flatten_phase2(encoder, self.own_timing.as_mut());
                            pass = world_passes.after_culling(encoder, self.own_timing.as_mut());
                            pass.stage(self.own_timing.as_mut(), "solid terrain phase 2");
                            for (pipeline, _, calls) in passes {
                                pass.set_pipeline(pipeline);
                                flat.draw_phase2(&mut pass, calls.clone(), vertices);
                            }
                        }
                        // Without culling, phase 1 is all the solid calls.
                        None => draw(&mut pass),
                    }
                    pass.set_bind_group(0, &self.group, &[]);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                }
                None => {
                    // Quad draws use the same commands on both paths. Only the flat shader
                    // can recover each section's origin without an instance attribute.
                    let solid_pipeline = if flat_frame {
                        self.flat.as_ref().expect("flat frame").solid.get(hdr)
                    } else {
                        solid_pipeline
                    };
                    // Without a native material, on Metal, the opaque pass, then the
                    // cutout one (terrain.wgsl's `opaque_quad`), each over phase 1's
                    // and phase 2's lists with quads for it. Lists laid out for a split
                    // pack (`pack_split`) reach here when its flat tables found no room
                    // (`Flat::prepare`): their groups go by part alone, so a fading section's
                    // opaque quads sit in the first one, which the opaque pass would clip. Both
                    // passes then go over all of phase 1 (a pack frame has no phase 2): the
                    // two shaders keep complementary quads, so each still draws once.
                    let (opaque, cutout) =
                        metal_solid_bounds(pack_split, opaque_end, cutout_start, phase1_draws);
                    type Draws = std::ops::Range<u32>;
                    let passes: &[(&wgpu::RenderPipeline, Draws, Draws)] = match material {
                        None if split_solid => &[
                            (
                                self.solid_opaque.get(hdr),
                                0..opaque,
                                phase1_draws..phase2_cutout,
                            ),
                            (
                                self.solid_cutout.get(hdr),
                                cutout..phase1_draws,
                                phase2_cutout..solid_draws,
                            ),
                        ],
                        _ => match depth_solid {
                            Some(depth) => &[
                                (depth, 0..phase1_draws, phase1_draws..solid_draws),
                                (solid_pipeline, 0..phase1_draws, phase1_draws..solid_draws),
                            ],
                            None => &[(solid_pipeline, 0..phase1_draws, phase1_draws..solid_draws)],
                        },
                    };
                    // The solid pipelines, a native material's too, read the page themselves.
                    let pulled = self.flat.is_some();
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    if !flat_frame {
                        pass.set_vertex_buffer(1, self.instances.slice(..));
                    }
                    pass.stage(self.own_timing.as_mut(), "solid terrain");
                    match cull {
                        Some(cull) => {
                            // Phase 1 and the boxes against its depth (in
                            // its pass, or one of their own on Metal), then
                            // what they found in sight, in a pass that loads
                            // both targets (it reads the test's results).
                            let quads = self
                                .quad_cull
                                .as_ref()
                                .filter(|_| quads_culled)
                                .zip(self.flat.as_ref());
                            for (pipeline, draws, _) in passes {
                                pass.set_pipeline(pipeline);
                                if let Some((quads, flat)) = quads {
                                    quads.draw(&mut pass, flat, false, self.multi_draw_limit);
                                    pass.set_index_buffer(
                                        self.indices.slice(..),
                                        wgpu::IndexFormat::Uint32,
                                    );
                                    continue;
                                }
                                self.draw_sections_from(
                                    &mut pass,
                                    &self.indirect,
                                    0,
                                    draws.start,
                                    draws.len() as u32,
                                    pulled,
                                );
                            }
                            if cull.early() {
                                if surface.is_some() {
                                    drop(pass);
                                    pass = world_passes.plain_pass(encoder);
                                }
                                pass.split(self.own_timing.as_mut(), "occlusion boxes");
                                pass.stage(self.own_timing.as_mut(), "occlusion boxes");
                                cull.test(&mut pass);
                            }
                            drop(pass);
                            cull.test_pass(encoder, self.own_timing.as_mut());
                            if let Some((quads, _)) = quads {
                                // With no box to test, nothing built this frame's pyramid.
                                if !cull.tests() {
                                    cull.build_hiz(encoder, self.own_timing.as_mut());
                                }
                                if let Some(hiz) = cull.hiz_read_group() {
                                    quads.test(encoder, hiz, self.own_timing.as_mut());
                                }
                            }
                            pass = world_passes.after_culling(encoder, self.own_timing.as_mut());
                            pass.set_index_buffer(
                                self.indices.slice(..),
                                wgpu::IndexFormat::Uint32,
                            );
                            if !flat_frame {
                                pass.set_vertex_buffer(1, self.instances.slice(..));
                            }
                            pass.stage(self.own_timing.as_mut(), "solid terrain phase 2");
                            for (pipeline, _, draws) in passes {
                                pass.set_pipeline(pipeline);
                                if let Some((quads, flat)) = quads {
                                    quads.draw(&mut pass, flat, true, self.multi_draw_limit);
                                    pass.set_index_buffer(
                                        self.indices.slice(..),
                                        wgpu::IndexFormat::Uint32,
                                    );
                                    continue;
                                }
                                self.draw_sections_from(
                                    &mut pass,
                                    &cull.phase2,
                                    phase1_draws,
                                    draws.start,
                                    draws.len() as u32,
                                    pulled,
                                );
                            }
                        }
                        // Without culling, phase 1 is all the solid draws; GPU culling's
                        // own test (`GpuCulling::occluding`) leaves the CPU's to phase 2.
                        None => {
                            let gpu = self.gpu_culling.as_ref().filter(|_| gpu_frame);
                            let occluding = gpu.is_some_and(|g| g.occluding());
                            let page_group = |page: u32| {
                                pulled
                                    .then(|| self.flat.as_ref()?.page_group(page))
                                    .flatten()
                            };
                            for (pipeline, draws, _) in passes {
                                pass.set_pipeline(pipeline);
                                // GPU culling's draws first, all within the render distance.
                                if let Some(gpu) = gpu {
                                    gpu.draw(
                                        &mut pass,
                                        &self.arena,
                                        page_group,
                                        0,
                                        self.look_groups.as_ref(),
                                    );
                                    pass.set_vertex_buffer(1, self.instances.slice(..));
                                }
                                if !occluding {
                                    self.draw_sections_from(
                                        &mut pass,
                                        &self.indirect,
                                        0,
                                        draws.start,
                                        draws.len() as u32,
                                        pulled,
                                    );
                                }
                            }
                            // As cull.rs's arm: the boxes against phase 1's depth, then
                            // phase 2 and the CPU's draws in a pass that loads both targets.
                            if let Some(gpu) = gpu.filter(|_| occluding) {
                                if gpu.uses_hiz() {
                                    drop(pass);
                                    if let Some(cull) = self.cull.as_ref() {
                                        // Either path builds the pyramid once. When the camera
                                        // has translucent boxes, test them in the same pass.
                                        if translucent_phase2 {
                                            cull.test_pass(encoder, self.own_timing.as_mut());
                                        } else {
                                            cull.build_hiz(encoder, self.own_timing.as_mut());
                                        }
                                        if let Some(hiz) = cull.hiz_read_group() {
                                            gpu.test_hiz(encoder, hiz, self.own_timing.as_mut());
                                        }
                                    }
                                } else {
                                    if surface.is_some() {
                                        drop(pass);
                                        pass = world_passes.plain_pass(encoder);
                                    }
                                    pass.split(self.own_timing.as_mut(), "occlusion boxes");
                                    pass.stage(self.own_timing.as_mut(), "occlusion boxes");
                                    gpu.test(&mut pass);
                                    drop(pass);
                                }
                                gpu.compact(encoder, self.own_timing.as_mut());
                                pass =
                                    world_passes.after_culling(encoder, self.own_timing.as_mut());
                                pass.set_index_buffer(
                                    self.indices.slice(..),
                                    wgpu::IndexFormat::Uint32,
                                );
                                pass.stage(self.own_timing.as_mut(), "solid terrain phase 2");
                                for (pipeline, draws, _) in passes {
                                    pass.set_pipeline(pipeline);
                                    gpu.draw(
                                        &mut pass,
                                        &self.arena,
                                        page_group,
                                        1,
                                        self.look_groups.as_ref(),
                                    );
                                    pass.set_vertex_buffer(1, self.instances.slice(..));
                                    self.draw_sections_from(
                                        &mut pass,
                                        &self.indirect,
                                        0,
                                        draws.start,
                                        draws.len() as u32,
                                        pulled,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            // `[displacement]`'s grid over the flat quads it took over, writing its depth.
            if let Some(n) = self
                .external
                .as_ref()
                .filter(|_| !frame.title && !pack_draws_terrain)
                && let Some(m) = material.filter(|m| m.displaced.is_some())
            {
                pass.stage(self.own_timing.as_mut(), "displacement");
                pass.set_bind_group(0, &self.group, &[]);
                n.draw_displaced(&mut pass, m);
            }
            if let Some(msaa) = msaa {
                drop(pass);
                msaa.resolve(
                    encoder,
                    world_view,
                    world_depth,
                    surface,
                    sky,
                    self.own_timing.as_mut(),
                );
                pass = world_passes.plain_pass(encoder);
            } else if surface.is_some() {
                drop(pass);
                pass = world_passes.plain_pass(encoder);
            }
            if defer_sky {
                pass.stage(self.own_timing.as_mut(), "sky");
                pass.set_bind_group(0, &self.group, &[]);
                if frame.skybox {
                    pass.set_pipeline(&self.sky_base_after_solid);
                    pass.draw(0..3, 0..1);
                    if frame.sky.sunrise_color[3] > 0.001
                        && !frame.celestial_visibility.hide_sunrise
                    {
                        pass.set_pipeline(&self.sunrise_after_solid);
                        pass.set_vertex_buffer(0, self.sunrise_buffer.slice(..));
                        pass.draw(0..sunrise_fan::VERTICES as u32, 0..1);
                    }
                }
                if celestial_vertices > 0 || frame.end_sky {
                    pass.set_pipeline(&self.celestial_after_solid.added);
                    pass.set_bind_group(0, &self.celestial_after_solid_group, &[]);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    if frame.end_sky {
                        self.end_sky.draw(&mut pass);
                    }
                    if celestial_vertices > 0 {
                        let lifted = hdr_gain && self.hdr.as_ref().is_some_and(|h| h.lighting);
                        let quads = &frame.celestial[..celestial_vertices];
                        let bodies = celestial::bodies(
                            quads,
                            !frame.end_sky && frame.celestial_visibility.hide_sun,
                            !frame.end_sky && frame.celestial_visibility.hide_moon,
                        );
                        pass.set_vertex_buffer(0, self.celestial_buffer.slice(..));
                        self.celestial_after_solid
                            .draw_bodies(&mut pass, lifted, bodies);
                    }
                    pass.set_bind_group(0, &self.group, &[]);
                }
                // The deferred route never runs with a pack's core stars (`should_defer_sky`).
                if let Some((rotation, brightness)) = frame.stars
                    && self.stars.draw_stage(
                        &self.device,
                        &mut pass,
                        None,
                        || native_pack::sky_turn(pack_tilt, frame.end_sky) * rotation,
                        frame.sky.star_angle,
                        brightness,
                    )
                {
                    pass.set_bind_group(0, &self.group, &[]);
                }
                if frame.dark_disc {
                    pass.set_pipeline(&self.dark_disc_after_solid);
                    pass.draw(0..3, 0..1);
                }
            }
            // RenderLevelStageEvent.AfterOpaqueBlocks: after solid and cutout terrain, before
            // entities.
            if pass_primitives && !pack_draws_terrain {
                // The opaque world's depth for the mods' pipelines that read it: the pass ends,
                // the depth is copied, and a pass that loads both targets carries on.
                if scene_depth {
                    drop(pass);
                    self.world_primitives.pipelines.copy_scene_depth(
                        &self.device,
                        encoder,
                        world_depth.texture(),
                    );
                    pass = world_passes.resume(
                        encoder,
                        self.own_timing.as_mut(),
                        "World after scene depth",
                    );
                }
                self.world_primitives
                    .draw_through(&mut pass, &mut primitive_stage, 1);
                world_passes.bind(&mut pass);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            // `[entity] surface`: the stage's entities write the surface target too, over the
            // material stage's solid terrain or into a cleared one. The mods' prepared draws
            // are Horizon's own pipeline throughout, which writes the colour alone.
            let entity_surface = entity_stage.and_then(|e| e.surface);
            let entity_albedo = entity_stage.and_then(|e| e.albedo);
            let prepared = !self.prepared_draws.is_empty();
            if let Some(target) = entity_surface {
                drop(pass);
                pass = world_passes.terrain_pass(
                    encoder,
                    target,
                    entity_albedo,
                    surface.is_none(),
                    albedo.is_none(),
                    self.own_timing.as_mut(),
                    "World, entity surface",
                );
            }
            if static_entity_quads > 0 {
                pass.stage(self.own_timing.as_mut(), "static block entities");
                for (blended, pipeline) in [
                    (false, &self.static_entity_pipeline),
                    (true, &self.static_text_pipeline),
                ] {
                    let mut set = false;
                    for section in frame.visible_static_block_entity_sections {
                        let Some(gpu) = self.static_entity_sections.get(section) else {
                            continue;
                        };
                        let quads = gpu.vertices / 4;
                        if quads == 0 || gpu.blended != blended {
                            continue;
                        }
                        if !set {
                            set = true;
                            external::set_entity_pipeline(
                                &mut pass,
                                entity_stage.map(|stage| stage.for_retained(blended)),
                                pipeline,
                                true,
                                self.entity_quads.group(),
                            );
                            pass.set_bind_group(0, &self.entity_group, &[]);
                            pass.set_bind_group(1, &self.static_entity_group, &[]);
                            pass.set_index_buffer(
                                self.static_entity_indices.slice(..),
                                wgpu::IndexFormat::Uint32,
                            );
                        }
                        pass.set_vertex_buffer(0, gpu.buffer.slice(..));
                        pass.set_vertex_buffer(1, gpu.origin_buffer.slice(..));
                        pass.draw_indexed(0..quads * 6, 0, 0..1);
                    }
                }
                pass.set_bind_group(0, &self.group, &[]);
            }
            if let Some(skulls) = self.skull_draws.as_ref().filter(|s| !s.is_empty()) {
                pass.stage(self.own_timing.as_mut(), "still skulls");
                skulls.draw(
                    &mut pass,
                    &self.entity_group,
                    &self.static_entity_group,
                    &self.indices,
                    false,
                );
                pass.set_bind_group(0, &self.group, &[]);
            }
            if entity_surface.is_some() && prepared {
                drop(pass);
                pass = world_passes.plain_pass(encoder);
            }
            let model_stage = entity_stage.filter(|e| !prepared || e.surface.is_none());
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            if entity_quads > 0 || prepared {
                pass.stage(self.own_timing.as_mut(), "entities");
                external::set_entity_pipeline(
                    &mut pass,
                    model_stage,
                    &self.entity_pipeline,
                    false,
                    self.entity_quads.group(),
                );
                pass.set_bind_group(0, &self.entity_group, &[]);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                if self.prepared_draws.is_empty() {
                    if let Some(models) = self.core_models.as_ref()
                        && entity_stage.is_none()
                        && !pack_entities
                        && !pack_skin
                        && !frame.title
                    {
                        models.draw(&mut pass, &self.entity_pipeline, &self.entity_group);
                    } else {
                        pass.draw_indexed(0..entity_quads * 6, 0, 0..1);
                    }
                } else {
                    let core_models =
                        (entity_stage.is_none() && !pack_entities && !pack_skin && !frame.title)
                            .then_some(self.core_models.as_ref())
                            .flatten();
                    prepared_model::draw_ordered(
                        &mut pass,
                        &prepared_model::EntityRangePass {
                            pipeline: &self.entity_pipeline,
                            group: &self.entity_group,
                            core_models,
                            vertices: &self.entity_buffer,
                            indices: &self.indices,
                            blocks: self.block_draws.get(),
                            clipped: false,
                        },
                        self.prepared_models.as_ref(),
                        &self.prepared_instance_buffer,
                        &self.prepared_draws,
                        &self.prepared_ranges,
                    );
                }
                pass.set_bind_group(0, &self.group, &[]);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            if entity_surface.is_some() && !prepared {
                drop(pass);
                pass = world_passes.plain_pass(encoder);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            if entity_stage.is_some() {
                // The entity stage binds the frame's own group; a material stage that traces
                // draws translucent terrain with the scene's.
                world_passes.bind_material(&mut pass);
            }
            // The methods borrow all of `self`, so take timing out for the calls.
            let mut own_timing = self.own_timing.take();
            if !oit_on {
                self.draw_text_and_shadows(&mut pass, own_timing.as_mut(), &counts);
            }
            // FeatureRenderDispatcher.PreparedFrame.executeTranslucent: a spectator blends
            // over the opaque displays and shadows, before translucent blocks and items.
            if !oit_on && oit_entity_quads > 0 {
                // A pack's entity stage still stores the frontmost surface and albedo.
                // Load both targets over what the ordinary entities already wrote.
                let target = model_stage.and_then(|e| e.surface);
                if let Some(target) = target {
                    drop(pass);
                    pass = world_passes.terrain_pass(
                        encoder,
                        target,
                        entity_albedo,
                        false,
                        false,
                        own_timing.as_mut(),
                        "World, translucent model surface",
                    );
                }
                pass.stage(own_timing.as_mut(), "translucent models");
                external::set_entity_pipeline(
                    &mut pass,
                    model_stage,
                    &self.entity_pipeline,
                    false,
                    self.entity_quads.group(),
                );
                pass.set_bind_group(0, &self.entity_group, &[]);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                pass.draw_indexed(0..oit_entity_quads * 6, (base_quads * 4) as i32, 0..1);
                if target.is_some() {
                    drop(pass);
                    pass = world_passes.plain_pass(encoder);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                } else {
                    pass.set_bind_group(0, &self.group, &[]);
                    if model_stage.is_some() {
                        world_passes.bind_material(&mut pass);
                    }
                }
            }
            self.draw_features(
                &mut pass,
                own_timing.as_mut(),
                frame,
                &counts,
                oit_on,
                entity_stage,
                &|pass| world_passes.bind_material(pass),
            );
            self.own_timing = own_timing;
            let additive_targets = entity_batch::AdditiveTargets {
                entity_group: &self.entity_group,
                indices: &self.indices,
                entity_buffer: &self.entity_buffer,
                additive_pipeline: &self.additive_pipeline,
                dragon_rays_pipeline: &self.dragon_rays_pipeline,
                world_group: &self.group,
            };
            let has_additive = |p| {
                additive_quads > 0 && !oit_on && entity_batch::has_additive_runs(frame.additive, p)
            };
            if has_additive(false) {
                pass.stage(self.own_timing.as_mut(), "additive entities");
                additive_targets.draw(&mut pass, frame.additive, false, world_quads, false);
            }
            if outline_edges > 0 && !frame.outline_after_terrain && !pack_draws_outline {
                pass.stage(self.own_timing.as_mut(), "block outline");
                self.draw_outline(&mut pass, outline_edges as u32, frame.outline_high_contrast);
            }
            // DrawableGizmoPrimitives' opaque group writes depth, the translucent one does not.
            if debug_opaque > 0 {
                pass.stage(self.own_timing.as_mut(), "debug lines");
                pass.set_pipeline(&self.debug_lines_opaque);
                pass.set_vertex_buffer(0, self.debug_line_buffer.slice(..));
                pass.draw(0..4, 0..debug_opaque);
            }
            if debug_depth > debug_opaque {
                pass.stage(self.own_timing.as_mut(), "debug lines");
                pass.set_pipeline(&self.debug_lines);
                pass.set_vertex_buffer(0, self.debug_line_buffer.slice(..));
                pass.draw(0..4, debug_opaque..debug_depth);
            }
            if debug_top > 0 {
                pass.stage(self.own_timing.as_mut(), "debug lines");
                pass.set_pipeline(&self.debug_lines_on_top);
                pass.set_vertex_buffer(0, self.debug_line_buffer.slice(..));
                pass.draw(0..4, debug_depth..debug_depth + debug_top);
            }
            // One of Horizon's own packs reads the world before translucent terrain
            // (`opaque_depth`, `opaque_color`): the pass ends, the targets are copied, and a
            // pass that loads both carries on.
            // A material pack's translucent terrain drawn per section (no flat draws) gets a
            // pass of its own too, copies or not. Drawn on in the solid world's pass, a pack
            // with `[displacement]` under HDR output lost the Vulkan device (an NVIDIA GPU
            // fault, cause not found); a pass of its own avoids it.
            let reads_opaque = material.is_some_and(|m| m.reads_opaque)
                || native.is_some_and(|p| p.reads_opaque());
            let per_section = material.is_some()
                && !pack_draws_water
                && oit.is_none()
                && !(flat_frame && self.flat.is_some());
            if (reads_opaque || per_section || translucent_surface.is_some())
                && let Some(native) = &self.external
            {
                drop(pass);
                if reads_opaque {
                    native.copy_opaque(external::OpaqueCopy {
                        device: &self.device,
                        encoder,
                        depth: world_depth.texture(),
                        color: scaled.as_ref().map(|(c, _)| c),
                    });
                }
                // The translucent draws' pass writes the translucent surface, cleared whether
                // anything draws or not: a texel left from an earlier frame could match the
                // depth.
                pass = if let Some(target) = translucent_surface {
                    world_passes.terrain_pass(
                        encoder,
                        target,
                        None,
                        true,
                        false,
                        self.own_timing.as_mut(),
                        "World, translucent terrain",
                    )
                } else {
                    world_passes.resume(encoder, self.own_timing.as_mut(), "World after copy")
                };
            }
            let (water_draws, water_base) = match self.cull.as_ref() {
                Some(cull) if translucent_phase2 => (&cull.phase2, phase1_draws),
                _ => (&self.indirect, 0),
            };
            match self.flat.as_ref().filter(|_| flat_frame) {
                // The pack draws translucent terrain after its deferred programs.
                _ if pack_draws_water => {}
                // LevelRenderer.executeOit in place of the classic blend; the
                // composite and what follows share one world pass (and when no
                // OIT geometry is visible, the current world pass stays open).
                flat if let Some(oit) = oit => {
                    let has_oit_terrain =
                        flat.map_or(translucent_draws > 0, |f| !f.translucent_calls().is_empty());
                    let has_oit_features = oit::FeatureCounts {
                        text_quads: text_quads
                            + if oit_world_text {
                                world_text_quads + world_text_offset_quads
                            } else {
                                0
                            },
                        crumbling_quads: if hdr_gain {
                            0
                        } else {
                            translucent_crumbling_quads
                        },
                        swirl_quads,
                        shadow_quads,
                        particle_quads: translucent_particle_quads,
                        item_quads: translucent_item_quads,
                        entity_quads: oit_entity_quads,
                        additive_quads,
                        lightning_bolts: !frame.lightning.bolts.is_empty(),
                        world_border: frame
                            .border
                            .as_ref()
                            .is_some_and(|b| !frame.title && !b.sides.is_empty()),
                    }
                    .any();
                    let has_oit_weather = weather_quads > 0;
                    if has_oit_terrain || has_oit_features || has_oit_weather || oit_clouds_visible
                    {
                        drop(pass);
                        // The draw closures borrow all of `self`.
                        let mut own_timing = self.own_timing.take();
                        // LevelRenderer.executeOitWaterMask and CloudRenderer.renderOit.
                        let mask = |pass: &mut wgpu::RenderPass<'_>| {
                            self.draw_oit_water_mask(pass, &counts);
                        };
                        let clouds =
                            |pass: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline| {
                                self.draw_oit_clouds(pass, pipeline, cloud_quads, cloud_ranges);
                            };
                        // "Features, World Border, Weather": what follows the opaque
                        // world in the classic pass, one stage at a time.
                        let features = |pass: &mut wgpu::RenderPass<'_>, stage: oit::Stage| {
                            self.draw_oit_features(
                                pass,
                                stage,
                                oit,
                                frame,
                                &counts,
                                additive_quads,
                                oit_world_text,
                                hdr_gain,
                            );
                        };
                        let weather = |pass: &mut wgpu::RenderPass<'_>, stage: oit::Stage| {
                            pass.set_index_buffer(
                                self.indices.slice(..),
                                wgpu::IndexFormat::Uint32,
                            );
                            self.weather.draw_with(
                                pass,
                                &oit.features().weather[stage as usize],
                                &self.entity_group,
                            );
                        };
                        let extras = oit::Extras {
                            water_mask: (water_mask_quads > 0).then_some(&mask as _),
                            clouds: oit_clouds_visible.then_some(&clouds as _),
                            features: has_oit_features.then_some(&features as _),
                            weather: has_oit_weather.then_some(&weather as _),
                        };
                        oit.run_stages(
                            encoder,
                            world_view,
                            world_depth,
                            has_oit_terrain,
                            any_opaque_translucent
                                || has_oit_features
                                || has_oit_weather
                                || (oit_clouds_visible && cloud_alpha > 0.99),
                            &|pass, stage| {
                                pass.set_bind_group(0, &self.group, &[]);
                                // Flat section draws take the flat pipelines.
                                if let Some((flat, pipeline)) = flat.zip(oit.flat(stage)) {
                                    pass.set_pipeline(pipeline);
                                    flat.draw(
                                        pass,
                                        flat.translucent_calls(),
                                        flat_vertices(&self.arena, self.translucent_arena.as_ref()),
                                    );
                                    return;
                                }
                                pass.set_pipeline(oit.terrain(stage));
                                pass.set_index_buffer(
                                    self.indices.slice(..),
                                    wgpu::IndexFormat::Uint32,
                                );
                                pass.set_vertex_buffer(1, self.instances.slice(..));
                                self.draw_sections_from(
                                    pass,
                                    water_draws,
                                    water_base,
                                    solid_draws,
                                    translucent_draws,
                                    self.translucent_pulled(),
                                );
                            },
                            &extras,
                            own_timing.as_mut(),
                        );
                        self.own_timing = own_timing;
                        pass = world_pass_after_culling(
                            encoder,
                            world_view,
                            world_depth,
                            true,
                            self.own_timing.as_mut(),
                            "OIT composite",
                            world_pixels,
                        );
                        pass.stage(self.own_timing.as_mut(), "OIT composite");
                        oit.draw_composite(&mut pass);
                        pass.split(self.own_timing.as_mut(), "after OIT");
                    }
                    pass.set_bind_group(0, &self.group, &[]);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                }
                Some(flat) => {
                    pass.split(self.own_timing.as_mut(), "translucent terrain");
                    pass.stage(self.own_timing.as_mut(), "translucent terrain");
                    pass.set_pipeline(pack_flat.map_or(&flat.translucent, |p| &p.1));
                    flat.draw(
                        &mut pass,
                        flat.translucent_calls(),
                        flat_vertices(&self.arena, self.translucent_arena.as_ref()),
                    );
                    pass.set_bind_group(0, &self.group, &[]);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.split(self.own_timing.as_mut(), "after translucent");
                }
                None => {
                    pass.split(self.own_timing.as_mut(), "translucent terrain");
                    pass.stage(self.own_timing.as_mut(), "translucent terrain");
                    pass.set_pipeline(translucent_pipeline);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.set_vertex_buffer(1, self.instances.slice(..));
                    self.draw_sections_from(
                        &mut pass,
                        water_draws,
                        water_base,
                        solid_draws,
                        translucent_draws,
                        // A shader pack's own translucent pipeline takes the vertex buffer.
                        material.is_none() && self.translucent_pulled(),
                    );
                    pass.split(self.own_timing.as_mut(), "after translucent");
                }
            }
            // What follows draws into the world's colour alone.
            if translucent_surface.is_some() {
                drop(pass);
                pass = world_passes.resume(
                    encoder,
                    self.own_timing.as_mut(),
                    "World after translucent",
                );
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            // RenderLevelStageEvent.AfterTranslucentBlocks: after translucent terrain, here or
            // OIT's.
            if pass_primitives && !pack_draws_water && !pack_draws_terrain {
                self.world_primitives
                    .draw_through(&mut pass, &mut primitive_stage, 2);
                world_passes.bind(&mut pass);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            let mut own_timing = self.own_timing.take();
            self.draw_features_after_terrain(
                &mut pass,
                own_timing.as_mut(),
                frame,
                &counts,
                oit_on,
                entity_stage,
                &|pass| world_passes.bind_material(pass),
                has_additive(true).then_some(&additive_targets),
                oit_world_text,
                outline_edges,
                pack_draws_outline,
                hdr_gain,
            );
            self.own_timing = own_timing;
            if mod_clouds && !pack_draws_clouds {
                // A native mod's clouds: it draws into the open world pass where the vanilla
                // clouds would, on the pass's own colour and reversed-depth attachments.
                if let Some(input) = frame.clouds.as_ref() {
                    pass.stage(self.own_timing.as_mut(), "clouds");
                    // The pass attachments' size: smaller than the window when the world
                    // draws at a lower resolution.
                    let pass_size = match &scaled {
                        Some(_) => self.world_post.size().unwrap_or(size),
                        None => size,
                    };
                    let look = pack_uniforms::world_look(
                        frame,
                        (self.pack_post.as_ref())
                            .and_then(|p| p.1.as_ref())
                            .map(|p| (p.sun_path_rotation(), frame.sky.moon_angle))
                            .or_else(|| {
                                (self.external.as_ref())
                                    .map(|p| (p.sun_path_rotation(), p.moon_angle(frame)))
                            }),
                    );
                    native_render::world_clouds(&mut native_render::WorldClouds {
                        device: &self.device,
                        queue: &self.queue,
                        pass: &mut pass,
                        color_format: self.output.frame.format,
                        linear_light: self.output.frame.linear_light,
                        size: pass_size,
                        view_proj,
                        jittered,
                        camera: frame.camera,
                        look,
                        height: input.height,
                        time: input.time,
                        partial_tick: input.partial_tick,
                        color: input.color,
                    });
                    world_passes.bind(&mut pass);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    // A mod can leave its own viewport or scissor set: put the pass's full
                    // ones back for the draws after it.
                    pass.set_viewport(0.0, 0.0, pass_size[0] as f32, pass_size[1] as f32, 0.0, 1.0);
                    pass.set_scissor_rect(0, 0, pass_size[0], pass_size[1]);
                }
            } else if clouds_in_view && !pack_draws_clouds && !oit_on {
                pass.stage(self.own_timing.as_mut(), "clouds");
                pass.set_pipeline(&self.cloud_pipeline);
                pass.set_bind_group(0, &self.entity_group, &[]);
                pass.set_bind_group(1, &self.cloud_group, &[]);
                // The classic pass blends in submission order over a
                // depth-writing target, so it keeps the mesh's original
                // quad order (the sector ranges would reorder overlapping
                // faces). Sector culling applies under OIT, where every
                // stage blends commutatively; here off-screen sectors are
                // clipped by the rasterizer instead.
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                self.cloud_rebuild.near.draw(&mut pass);
                if let Some(draw) = &cloud_draw {
                    draw.draw(&mut pass);
                } else {
                    pass.set_vertex_buffer(0, self.cloud_instances.slice(..));
                    pass.draw_indexed(0..6, 0, 0..cloud_quads);
                }
            }
            // LevelRenderer.executeClassicTransparency: weather after translucent
            // terrain and clouds, so the water behind the rain is drawn first.
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            if !pack_draws_weather && !oit_on {
                pass.stage(self.own_timing.as_mut(), "weather");
                let native = self.external.as_ref().filter(|_| !frame.title);
                if !native
                    .is_some_and(|n| n.draw_weather(&mut pass, &self.weather, &self.entity_group))
                {
                    if frame.dynamic_lights.is_empty()
                        && frame.colored_lights.is_empty()
                        && frame.world_warp.is_none()
                    {
                        self.weather.draw_streaks(&mut pass, &self.entity_group);
                    } else {
                        self.weather.draw(&mut pass, &self.entity_group);
                    }
                }
                pass.set_bind_group(0, &self.group, &[]);
            }
            // RenderLevelStageEvent.AfterWeather: after the rain and snow this pass drew.
            if pass_primitives && !pack_draws_weather && !oit_on {
                self.world_primitives
                    .draw_through(&mut pass, &mut primitive_stage, 3);
                world_passes.bind(&mut pass);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            // LevelRenderer: the world border after translucent terrain and weather.
            if let Some(b) = frame.border.as_ref().filter(|_| !frame.title && !oit_on) {
                pass.stage(self.own_timing.as_mut(), "world border");
                pass.set_pipeline(&self.border_pipeline);
                pass.set_bind_group(0, &self.border_group, &[]);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.set_vertex_buffer(0, self.border_vertices.slice(..));
                for &side in &b.sides {
                    let first = side as u32 * 6;
                    pass.draw_indexed(first..first + 6, 0, 0..1);
                }
                pass.set_bind_group(0, &self.group, &[]);
            }
            // LevelRenderer.executeSeeThrough, after the rest of the world.
            if see_through_quads > 0 && !see_through_after_pack {
                pass.stage(self.own_timing.as_mut(), "see-through");
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                self.draw_world_text(
                    &mut pass,
                    core_text::Mode::SeeThrough,
                    &self.see_through_pipeline,
                    world_quads + additive_quads + hand_quads,
                    see_through_quads,
                    posed,
                );
            }
            // Native mods' primitives: after the entities and the rest of the world, into its
            // targets (its resolution, reversed depth and TAA), before the hand
            // (RenderLevelStageEvent.AfterLevel), with any stage not drawn yet.
            if pass_primitives {
                pass.stage(self.own_timing.as_mut(), "mod primitives");
                self.world_primitives.draw_through(
                    &mut pass,
                    &mut primitive_stage,
                    world_primitives::STAGES - 1,
                );
            }
            if hand_in_world && hand_depth_clears_in_a_pass(&self.info) {
                // The attachment's clear leaves the depth the reset below would write,
                // without filling every pixel.
                drop(pass);
                let hand = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("First-person hand"),
                    timestamp_writes: self.own_timing.as_mut().and_then(|t| t.writes("Hand")),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: world_view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: world_depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: match keep_depth {
                                true => wgpu::StoreOp::Store,
                                false => wgpu::StoreOp::Discard,
                            },
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                let mut hand =
                    pack_timing::counted(self.own_timing.as_mut(), hand, world_pixels, "hand");
                self.draw_hand(&mut hand, hand_quads, world_quads + additive_quads);
            } else if hand_in_world {
                pass.stage(self.own_timing.as_mut(), "hand");
                pass.set_pipeline(&self.depth_reset);
                pass.set_bind_group(0, &self.group, &[]);
                // The built-in hand is the last draw in this pass. Its uploaded positions
                // are Frame::hand's, and its globals use hand_view_proj with no world warp.
                let scissor = if !keep_depth
                    && !pack_post
                    && self.external.is_none()
                    && !self.hand_pipelines.has_shading()
                {
                    hand_depth_scissor(&frame.hand[..hand_quads as usize * 4], hand_view_proj, size)
                } else {
                    None
                };
                if let Some([x, y, width, height]) = scissor {
                    pass.set_scissor_rect(x, y, width, height);
                }
                pass.draw(0..3, 0..1);
                if scissor.is_some() {
                    pass.set_scissor_rect(0, 0, size[0], size[1]);
                }
                self.draw_hand(&mut pass, hand_quads, world_quads + additive_quads);
            }
        }
    }
}
