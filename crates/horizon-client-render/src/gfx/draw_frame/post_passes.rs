//! Post-world passes: scene hand, motion guide, classic/native shader pack post chains, and mod `world_drawn`.

use super::super::*;

pub(super) struct SceneHandInput<'a> {
    pub(super) scaled: Option<&'a (wgpu::TextureView, wgpu::TextureView)>,
    pub(super) native_post: bool,
    pub(super) scene_hand: bool,
    pub(super) pack_outline: bool,
    pub(super) hand_quads: u32,
    pub(super) world_quads: u32,
    pub(super) additive_quads: u32,
}

pub(super) struct MotionGuideInput<'a, 'f> {
    pub(super) frame: &'a Frame<'f>,
    pub(super) scaled: Option<&'a (wgpu::TextureView, wgpu::TextureView)>,
    pub(super) native_post: bool,
    pub(super) by_mod: bool,
    pub(super) views: &'a ViewSet,
    pub(super) pose: Mat4,
    pub(super) jittered: Mat4,
    pub(super) view_proj: Mat4,
    pub(super) size: [u32; 2],
}

pub(super) struct NativePostInput<'a, 'f> {
    pub(super) color: &'a wgpu::TextureView,
    pub(super) depth: &'a wgpu::TextureView,
    pub(super) target_texture: &'a wgpu::Texture,
    pub(super) view_target: &'a wgpu::TextureView,
    pub(super) frame: &'a Frame<'f>,
    pub(super) motion_view: Option<&'a wgpu::TextureView>,
}

pub(super) struct WorldDrawnInput<'a, 'f> {
    pub(super) frame: &'a Frame<'f>,
    pub(super) scaled: Option<&'a (wgpu::TextureView, wgpu::TextureView)>,
    pub(super) size: [u32; 2],
    pub(super) target_texture: &'a wgpu::Texture,
    pub(super) view_target: &'a wgpu::TextureView,
    pub(super) view_proj: Mat4,
    pub(super) jittered: Mat4,
    pub(super) flat_frame: bool,
    pub(super) globals: Globals,
    pub(super) entity_quads: u32,
    pub(super) raw_world: bool,
}

pub(super) struct ClassicPackPost<'a, 'f> {
    pub(super) frame: &'a Frame<'f>,
    pub(super) color: &'a wgpu::TextureView,
    pub(super) depth: &'a wgpu::TextureView,
    pub(super) view_target: &'a wgpu::TextureView,
    pub(super) target_texture: &'a wgpu::Texture,
    pub(super) shadow_lods: &'a [lod::Visible],
    pub(super) pack_draws_weather: bool,
    pub(super) primitives_after_pack: bool,
    pub(super) see_through_after_pack: bool,
    pub(super) jittered: Mat4,
    pub(super) flat_frame: bool,
    pub(super) pack_draws_terrain: bool,
    pub(super) pack_draws_water: bool,
    pub(super) pack_draws_shadow: bool,
    pub(super) pack_draws_outline: bool,
    pub(super) pack_draws_clouds: bool,
    pub(super) shadow_indirect: bool,
    pub(super) shadow_first: u32,
    pub(super) shadow_solid: u32,
    pub(super) shadow_opaque_end: u32,
    pub(super) shadow_translucent: u32,
    pub(super) solid_draws: u32,
    pub(super) opaque_end: usize,
    pub(super) cutout_start: usize,
    pub(super) phase1_draws: u32,
    pub(super) translucent_draws: u32,
    pub(super) outline_edges: usize,
    pub(super) cloud_quads: u32,
    pub(super) raw_world: bool,
    pub(super) msaa_depth: bool,
    pub(super) post_reads_depth: bool,
    pub(super) world_quads: u32,
    pub(super) additive_quads: u32,
    pub(super) hand_quads: u32,
    pub(super) see_through_quads: u32,
    pub(super) posed: u32,
}

impl Renderer {
    pub(super) fn draw_scene_hand(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        input: SceneHandInput<'_>,
    ) -> bool {
        let SceneHandInput {
            scaled,
            native_post,
            scene_hand,
            pack_outline,
            hand_quads,
            world_quads,
            additive_quads,
        } = input;
        // `[entity] hand = "scene"`: draw the first-person hand into the world target with its
        // own projection and dedicated depth (leaving `scene_depth` intact), and mark its pixels
        // in `hand_mask`. Clear the mask on frames without a scene hand. A resource pack's
        // outline chain runs over the world alone, so its frames draw the hand after it.
        let mut scene_hand_drawn = false;
        if let Some((color, _)) = &scaled
            && native_post
            && let Some(layers) = self.external.as_deref().and_then(|n| n.entity_layers())
            && let Some(hand) = layers.hand_scene
        {
            let size = color.texture().size();
            let fits = hand.mask.texture().size() == size && hand.depth.texture().size() == size;
            if scene_hand && fits && !pack_outline {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("First-person hand (scene)"),
                    color_attachments: &[
                        Some(wgpu::RenderPassColorAttachment {
                            view: color,
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        }),
                        Some(wgpu::RenderPassColorAttachment {
                            view: hand.mask,
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        }),
                    ],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: hand.depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_pipeline(hand.pipeline);
                pass.set_bind_group(horizon_shader_api::stages::GROUP, layers.frame, &[]);
                if layers.materials
                    && let Some(quads) = self.entity_quads.group()
                {
                    pass.set_bind_group(native_entity::QUADS_GROUP, quads, &[]);
                }
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                self.draw_hand_runs(
                    &mut pass,
                    hand_quads,
                    ((world_quads + additive_quads) * 4) as i32,
                    None,
                );
                scene_hand_drawn = true;
            } else {
                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("First-person hand mask clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: hand.mask,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
            }
        }
        scene_hand_drawn
    }

    pub(super) fn run_motion_guide(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        input: MotionGuideInput<'_, '_>,
    ) -> Option<wgpu::TextureView> {
        let MotionGuideInput {
            frame,
            scaled,
            native_post,
            by_mod,
            views,
            pose,
            jittered,
            view_proj,
            size,
        } = input;
        // The `[motion]` pack's guide, at the world's size, before its post passes read it,
        // and the upscaler's per-pixel motion from it.
        let upscale_motion = self.world_post.upscaler_wants_motion() || by_mod;
        let motion_view = match (&scaled, &mut self.motion_guide) {
            (Some((_, depth)), Some(guide)) if native_post || upscale_motion => Some(guide.draw(
                &self.device,
                &self.queue,
                encoder,
                &motion_guide::GuideFrame {
                    depth,
                    size: self.world_post.size().unwrap_or([1, 1]),
                    jittered,
                    view_proj,
                    camera: frame.camera,
                    sky_view_proj: views.primary().view_proj(pose),
                },
            )),
            _ => None,
        };
        let reproject = by_mod
            .then(|| (self.frame_gen).camera_motion(view_proj, frame.camera, None))
            .flatten()
            .filter(|_| !self.world_post.has_camera_cut())
            .map(|(reproject, _)| reproject);
        // Keep tracking the guide across warped frames for the next flat frame, but
        // resolve_upscaler_with skips the external upscaler while either view is bent.
        if (by_mod || (upscale_motion && !self.world_post.warped_motion()))
            && let Some(guide) = &motion_view
        {
            (self.world_post).resolve_motion(&self.device, &self.queue, encoder, guide, reproject);
        }
        self.frame_gen.mod_input = (scaled.as_ref().filter(|_| by_mod))
            .zip(self.world_post.motion())
            .map(
                |((_, depth), motion)| native_render::frame_generation::World {
                    depth: depth.clone(),
                    motion: motion.clone(),
                    render_size: self.world_post.size().unwrap_or(size),
                    projection: world_projection(
                        frame.fov_degrees,
                        size[0] as f32 / size[1] as f32,
                        frame.depth_far,
                    ),
                    view_proj,
                    camera: frame.camera,
                    reproject,
                    jitter_clip: self.world_post.jitter_clip(),
                    near: NEAR_PLANE,
                    far: frame.depth_far,
                    fov_y: frame.fov_degrees.to_radians(),
                },
            );
        motion_view
    }

    pub(super) fn run_classic_pack_post(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        dimension: i32,
        mut post: pack_post::PackPost,
        ctx: ClassicPackPost<'_, '_>,
    ) -> bool {
        let ClassicPackPost {
            frame,
            color,
            depth,
            view_target,
            target_texture,
            shadow_lods,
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
        } = ctx;
        // A far tile joining or leaving the shadow casters changes the
        // shadow map without any cache-key input moving: hash this
        // frame's casters (sorted by key above) into the key.
        {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            for v in shadow_lods {
                v.key.x.hash(&mut hasher);
                v.key.z.hash(&mut hasher);
                v.key.level.hash(&mut hasher);
                v.fade.hash(&mut hasher);
                v.old.hash(&mut hasher);
            }
            post.set_shadow_lods_hash(hasher.finish());
        }
        let size = self.world_post.size().unwrap_or([1, 1]);
        let weather = match &self.hud.atlas_texture {
            Some(atlas) if pack_draws_weather => self
                .pack_weather
                .get_or_insert_with(|| pack_weather::PackWeather::new(&self.device))
                .prepare(
                    &self.device,
                    encoder,
                    &mut self.uploads,
                    atlas,
                    frame.weather,
                    frame.weather_time,
                    &self.indices,
                ),
            _ => None,
        };
        post.set_weather(weather);
        let routed_in_pack = primitives_after_pack && post.colortex0_blendable();
        if routed_in_pack {
            let (uploads, encoder) = (&mut self.uploads, &mut *encoder);
            self.world_primitives.prepare_pack_pass(
                &self.device,
                &mut |buffer, offset, bytes| uploads.buffer(encoder, buffer, offset, bytes),
                post.colortex0_format(),
                jittered,
                size,
                &self.entity_atlas,
            );
        }
        let flat = self.flat.as_ref().filter(|_| flat_frame);
        self.pack_pages.clear();
        if self.pack_terrain_storage
            && (pack_draws_terrain || pack_draws_water || pack_draws_shadow)
        {
            self.pack_pages.extend(
                self.arena
                    .page_buffers()
                    .map(|(p, b)| (p, b.clone(), self.arena.sources(p).cloned())),
            );
        }
        let pages = &self.pack_pages;
        let mut terrain =
            |rp: &mut wgpu::RenderPass<'_>,
             list: pack_post::TerrainList,
             page: &dyn Fn(&mut wgpu::RenderPass<'_>, u32),
             geometry: Option<(u32, &wgpu::BindGroupLayout)>,
             geometry_indices: &mut pack_post::GeometryIndicesCache| {
                use pack_post::TerrainList as L;
                let shadow = matches!(
                    list,
                    L::ShadowSolid
                        | L::ShadowSolidOpaque
                        | L::ShadowSolidCutout
                        | L::ShadowTranslucent
                );
                if !(if shadow {
                    pack_draws_shadow
                } else if matches!(list, L::Translucent) {
                    pack_draws_water
                } else {
                    pack_draws_terrain
                }) {
                    return;
                }
                let lists = SectionLists {
                    draws: &self.draws,
                    pages: &self.draw_pages,
                    arena: &self.arena,
                    translucent_arena: self.translucent_arena.as_ref(),
                    sorted_indices: &self.sorted_indices,
                    indices: &self.indices,
                    flat,
                    multi_draw: self.multi_draw,
                    looks: None,
                };
                match flat {
                    // The shadow camera's solid draws, which the flat list left out: drawn
                    // with indirect multi-draws, each page's run binding the page as the
                    // flat calls do (`pack_shadow_indirect`).
                    Some(_)
                        if shadow_indirect
                            && matches!(
                                list,
                                L::ShadowSolid | L::ShadowSolidOpaque | L::ShadowSolidCutout
                            )
                            && geometry.is_none() =>
                    {
                        let indirect = &self.indirect;
                        let (first, count) = match list {
                            L::ShadowSolid => (shadow_first, shadow_solid),
                            L::ShadowSolidOpaque => {
                                (shadow_first, shadow_opaque_end - shadow_first)
                            }
                            L::ShadowSolidCutout => (
                                shadow_opaque_end,
                                shadow_first + shadow_solid - shadow_opaque_end,
                            ),
                            _ => unreachable!(),
                        };
                        lists.draw_paged(rp, indirect, 0, first, count, true, page);
                    }
                    Some(flat) => {
                        let [shadow, shadow_cutout, shadow_translucent] = flat.shadow_calls;
                        let calls = match list {
                            L::Solid => &flat.calls[..flat.solid_calls],
                            L::SolidOpaque => &flat.calls[..flat.pass_calls[0]],
                            L::SolidCutout => &flat.calls[flat.pass_calls[1]..flat.phase1_calls],
                            L::Translucent => flat.translucent_calls(),
                            L::ShadowSolid => &flat.calls[shadow..shadow_translucent],
                            L::ShadowSolidOpaque => &flat.calls[shadow..shadow_cutout],
                            L::ShadowSolidCutout => &flat.calls[shadow_cutout..shadow_translucent],
                            L::ShadowTranslucent => flat.shadow_translucent_calls(),
                        };
                        match geometry {
                            Some((instances, layout)) => {
                                let indices = geometry_indices.get_or_create(
                                    &self.device,
                                    &flat.indices,
                                    layout,
                                );
                                rp.set_bind_group(5, indices, &[]);
                                let vertices =
                                    flat_vertices(&self.arena, self.translucent_arena.as_ref());
                                flat.draw_geometry(rp, calls, vertices, page, instances);
                            }
                            None => flat.draw_with(
                                rp,
                                calls,
                                flat_vertices(&self.arena, self.translucent_arena.as_ref()),
                                page,
                            ),
                        }
                    }
                    // A geometry stage reads flat draws' indices; without them it draws nothing.
                    None if geometry.is_some() => {}
                    None => {
                        rp.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                        rp.set_vertex_buffer(1, self.instances.slice(..));
                        let (first, count) = match list {
                            L::Solid => (0, solid_draws),
                            L::SolidOpaque => (0, opaque_end as u32),
                            L::SolidCutout => {
                                (cutout_start as u32, phase1_draws - cutout_start as u32)
                            }
                            L::Translucent => (solid_draws, translucent_draws),
                            L::ShadowSolid => (shadow_first, shadow_solid),
                            L::ShadowSolidOpaque => {
                                (shadow_first, shadow_opaque_end - shadow_first)
                            }
                            L::ShadowSolidCutout => (
                                shadow_opaque_end,
                                shadow_first + shadow_solid - shadow_opaque_end,
                            ),
                            L::ShadowTranslucent => {
                                (shadow_first + shadow_solid, shadow_translucent)
                            }
                        };
                        let arena = match list {
                            L::Solid
                            | L::SolidOpaque
                            | L::SolidCutout
                            | L::ShadowSolid
                            | L::ShadowSolidOpaque
                            | L::ShadowSolidCutout => &self.arena,
                            L::Translucent | L::ShadowTranslucent => {
                                self.translucent_arena.as_ref().unwrap_or(&self.arena)
                            }
                        };
                        lists.draw_paged(rp, &self.indirect, 0, first, count, false, &|pass, p| {
                            if arena.attributes() {
                                pass.set_vertex_buffer(
                                    2,
                                    arena.sources(p).expect("attribute page").slice(..),
                                );
                            } else {
                                page(pass, p);
                            }
                        });
                    }
                }
            };
        // Both strokes of a high contrast outline, the black one first.
        post.set_lines(pack_draws_outline.then(|| pack_post::Lines {
            edges: self.outline.clone(),
            count: outline_edges as u32 * if frame.outline_high_contrast { 2 } else { 1 },
        }));
        let pack_clouds = self.cloud_vertices.clone().filter(|_| pack_draws_clouds);
        post.set_clouds(pack_clouds.map(|vertices| pack_post::Clouds {
            vertices,
            group: self.cloud_group.clone(),
            indices: self.indices.clone(),
            quads: cloud_quads,
        }));
        post.set_sharpness(&self.queue, self.world_post.sharpness());
        let drawn = post.run_with_mod_geometry(
            (&self.device, &self.queue, encoder),
            (color, depth, view_target),
            (frame, &frame.pack),
            (size, [self.config.width, self.config.height]),
            (pages, &mut terrain),
            pack_post::ModFrame {
                primitives: routed_in_pack.then_some(&self.world_primitives),
                uniforms: frame.world_primitives.pack_uniforms,
                // Only the raw hook and MSAA post chains (post_depth) can read scaled
                // depth here. Text and primitives below convert depthtex0 separately.
                skip_depth_export: !(raw_world || msaa_depth && post_reads_depth),
            },
        );
        // Keep the capacity, not the buffers: a page the arena frees must not stay alive
        // here until the next shader-pack frame (or forever once the pack is off).
        self.pack_pages.clear();
        self.pack_post = Some((dimension, Some(post)));
        // No room for what the pack draws into (#13624): it kept nothing that failed, and
        // makes it on the next frame.
        if !drawn {
            return false;
        }
        // See-through text, then native mods' primitives, over the pack's picture as after the
        // world: the primitives depth tested against the pack's depth, before the hand
        // (RenderLevelStageEvent.AfterLevel), the text behind a hand the pack drew.
        let pack_depth = (self.pack_post.as_ref())
            .and_then(|p| p.1.as_ref())
            .and_then(|p| p.depth_texture());
        if (primitives_after_pack || see_through_after_pack)
            && let Some(pack_depth) = pack_depth
        {
            let depth = (self.pack_primitives)
                .get_or_insert_with(|| pack_primitives::PackPrimitives::new(&self.device))
                .depth(
                    &self.device,
                    encoder,
                    pack_depth,
                    [target_texture.width(), target_texture.height()],
                );
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("See-through text and mod primitives over the shader pack"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: view_target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            if see_through_after_pack {
                let (width, height) = (
                    target_texture.width() as f32,
                    target_texture.height() as f32,
                );
                let depth = pack_primitives::SEE_THROUGH_DEPTH;
                pass.set_viewport(0.0, 0.0, width, height, depth, depth);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                self.draw_world_text(
                    &mut pass,
                    core_text::Mode::SeeThrough,
                    &self.see_through_over_pack_pipeline,
                    world_quads + additive_quads + hand_quads,
                    see_through_quads,
                    posed,
                );
                pass.set_viewport(0.0, 0.0, width, height, 0.0, 1.0);
            }
            if primitives_after_pack {
                // When stages 0..=3 were already routed through the pack's colortex0 + depthtex0
                // targets, only AfterLevel (the final stage) draws here over the finished picture.
                let first_stage = if routed_in_pack {
                    world_primitives::STAGES - 1
                } else {
                    0
                };
                let mut next = first_stage;
                for stage in first_stage..world_primitives::STAGES {
                    self.world_primitives
                        .draw_through(&mut pass, &mut next, stage);
                }
            }
        }
        true
    }

    pub(super) fn run_native_post_and_resolve(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        input: NativePostInput<'_, '_>,
    ) {
        let NativePostInput {
            color,
            depth,
            target_texture,
            view_target,
            frame,
            motion_view,
        } = input;
        self.run_native_post(
            encoder,
            (color, depth),
            [target_texture.width(), target_texture.height()],
            frame.camera,
            motion_view,
        );
        // The engine's resolve of the pack's world goes here, between its chain and its
        // output (#16126), where no chain draws the picture: the player's TAA, whose
        // history the output reads straight, or FXAA onto a target of the world's size.
        // Where TAA upscales (`Capabilities::engine_upscale`), it sharpens the history
        // at the history's size, in the frame's encoding, before the decode and the
        // `[tonemap]`; elsewhere its upscaling is held (`hold_upscale`).
        let engine_resolve = self.executor.is_some_and(|c| c.engine_resolve);
        let taa_resolved = engine_resolve
            .then(|| {
                (self.world_post).resolve_taa_staged(
                    &self.device,
                    &self.queue,
                    &mut self.uploads,
                    encoder,
                    self.own_timing.as_mut(),
                )
            })
            .flatten();
        let resolved = taa_resolved.or_else(|| {
            let fxaa = (engine_resolve && self.world_post.antialias)
                .then(|| self.world_post.resolved(&self.device))
                .flatten()?;
            self.world_post.finish(
                &self.device,
                &self.queue,
                &mut self.uploads,
                encoder,
                &fxaa,
                self.own_timing.as_mut(),
            );
            Some(fxaa)
        });
        let native = self.external.as_mut().expect("checked above");
        native.run_output(external::WorldOutput {
            device: &self.device,
            encoder,
            screen: view_target,
            resolved: resolved.as_ref(),
        });
    }

    pub(super) fn run_world_drawn_hook(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        input: WorldDrawnInput<'_, '_>,
    ) {
        let WorldDrawnInput {
            frame,
            scaled,
            size,
            target_texture,
            view_target,
            view_proj,
            jittered,
            flat_frame,
            globals,
            entity_quads,
            raw_world,
        } = input;
        if !frame.title {
            self.draw_world_views(encoder, frame, globals, flat_frame, entity_quads);
            if raw_world {
                let (depth, depth_size) = match &scaled {
                    Some((_, depth)) => (depth, self.world_post.size().unwrap_or(size)),
                    None => (self.depth.as_ref().expect(WINDOW_DEPTH), size),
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
                native_render::world_drawn(&mut native_render::WorldDrawn {
                    device: &self.device,
                    queue: &self.queue,
                    encoder,
                    color: target_texture,
                    color_view: view_target,
                    color_format: self.output.frame.overlay_format,
                    size,
                    depth,
                    depth_size,
                    view_proj,
                    jittered,
                    camera: frame.camera,
                    entities: frame.entities,
                    spans: frame.entity_spans,
                    motion: frame.entity_motion,
                    atlas: self.hud.atlas_texture.as_ref(),
                    quad_indices: &self.indices,
                    block_sprites: native_render::BlockSpriteArrays {
                        views: &self.sprite_views,
                        split: self.sprite_split,
                        size: self.sprite_textures[0].width(),
                        nearest: &self.sprite_nearest,
                        filtered: &self.sprite_sampler,
                    },
                    look,
                    shader_pack_active: self.shader_pack_kind().is_some(),
                });
            }
        }
    }
}
