//! Native shader pack frame inputs, shadow passes, native sky pass, water mirror, and pre-pass tuning.

use super::super::*;

pub(super) struct NativePrepass<'a, 'f> {
    pub(super) frame: &'a Frame<'f>,
    pub(super) scaled: Option<&'a (wgpu::TextureView, wgpu::TextureView)>,
    pub(super) view_target: &'a wgpu::TextureView,
    pub(super) views: &'a ViewSet,
    pub(super) output: &'a output::EffectiveOutput,
    pub(super) sky_visible: bool,
    pub(super) has_shadow_view: bool,
    pub(super) flat_frame: bool,
    pub(super) shadow_first: u32,
    pub(super) shadow_solid: u32,
    pub(super) shadow_translucent: u32,
    pub(super) entity_quads: u32,
    pub(super) shadow_only_quads: u32,
    pub(super) outline_base: u32,
    pub(super) clear: wgpu::Color,
    pub(super) globals: &'a Globals,
    pub(super) mirror_plane: Option<f32>,
    pub(super) view_proj: Mat4,
    pub(super) jitter: Mat4,
    pub(super) solid_draws: u32,
    pub(super) msaa_on: bool,
}

impl Renderer {
    pub(super) fn run_native_prepass(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        laps: &mut crate::spans::Laps,
        ctx: NativePrepass<'_, '_>,
    ) -> bool {
        let NativePrepass {
            frame,
            scaled,
            view_target,
            views,
            output,
            sky_visible,
            has_shadow_view,
            flat_frame,
            shadow_first,
            shadow_solid,
            shadow_translucent,
            entity_quads,
            shadow_only_quads,
            outline_base,
            clear,
            globals,
            mirror_plane,
            view_proj,
            jitter,
            solid_draws,
            msaa_on,
        } = ctx;
        let (world_view, world_depth) = match &scaled {
            Some((color, depth)) => (color, depth),
            None => (view_target, self.depth.as_ref().expect(WINDOW_DEPTH)),
        };
        let shadow_view = has_shadow_view.then_some(());
        // One of Horizon's own packs: this frame's inputs; in a timed frame its sky draws in a
        // pass of its own, so that it has a time of its own.
        let mut native_sky_pass = false;
        if !frame.title
            && let Some(native) = &mut self.external
        {
            native_sky_pass = native.start_frame(external::FrameStart {
                device: &self.device,
                queue: &self.queue,
                frame,
                size: self
                    .world_post
                    .size()
                    .filter(|_| scaled.is_some())
                    .unwrap_or([self.config.width, self.config.height]),
                projection: views.primary().projection,
                output,
                lights: &self.light_blocks,
                light_revision: self.light_revision,
                min_y: self.layout.min_y(),
                sky_visible,
                scene: self.ray_scene.as_ref(),
                lightmap: &self.lightmap_pixels,
                jitter: self.world_post.jitter_clip(),
            });
        }
        // One of Horizon's own packs: its shadow passes, from the shadow camera's lists.
        if !frame.title
            && let Some(native) = &mut self.external
        {
            let lists = shadow_view.is_some().then(|| external::ShadowLists {
                group: &self.group,
                sections: SectionLists {
                    draws: &self.draws,
                    pages: &self.draw_pages,
                    arena: &self.arena,
                    translucent_arena: self.translucent_arena.as_ref(),
                    sorted_indices: &self.sorted_indices,
                    indices: &self.indices,
                    flat: self.flat.as_ref(),
                    multi_draw: self.multi_draw,
                    looks: self.look_groups.as_ref(),
                },
                flat_frame,
                cache: frame.shadow_cache.then(|| external::ShadowScene {
                    revision: frame.shadow_scene_revision,
                    meshes: (self.sections.insertions(), self.sections.removals()),
                    camera: frame.camera.to_array().map(f64::to_bits),
                    ticks: frame.ticks,
                }),
                instances: &self.instances,
                indirect: &self.indirect,
                draws: [shadow_first, shadow_solid, shadow_translucent],
                entity_group: &self.entity_group,
                entity_vertices: &self.entity_buffer,
                entity_quads,
                shadow_only_quads,
                outline_base,
                // Every retained block-entity section, in view or not: the light sees past the
                // camera's frustum, and sections that aren't resident hold nothing to cast.
                static_entities: external::StaticEntityLists {
                    group: &self.static_entity_group,
                    indices: &self.static_entity_indices,
                    sections: (self.static_entity_sections.values())
                        .filter(|gpu| gpu.vertices / 4 <= self.static_entity_index_quads)
                        .map(|gpu| external::StaticEntitySection {
                            vertices: &gpu.buffer,
                            origin: &gpu.origin_buffer,
                            quads: gpu.vertices / 4,
                        })
                        .collect(),
                },
            });
            native.draw_shadow(external::ShadowDraws {
                device: &self.device,
                encoder,
                timing: self.own_timing.as_mut(),
                lists,
            });
            let scene = self.ray_scene.as_ref().and_then(|s| s.traced(frame.camera));
            native.before_world(&self.device, encoder, scene.as_ref());
        }
        if native_sky_pass && let Some(native) = &mut self.external {
            native.draw_sky_pass(external::SkyPass {
                device: &self.device,
                encoder,
                target: (world_view, self.output.frame.format),
                depth: world_depth,
                clear,
                globals: if native.replaces_end_sky() {
                    &self.entity_group
                } else {
                    &self.group
                },
            });
        }
        laps.lap("r_pack_inputs");
        let reflection = self.draw_water_mirror(
            encoder,
            frame,
            globals,
            mirror_plane,
            scaled.is_some(),
            view_proj,
            jitter,
            clear,
            sky_visible,
            flat_frame,
            solid_draws,
        );
        // Taken again: the call above needs all of `self`.
        let (_, world_depth) = match &scaled {
            Some((color, depth)) => (color, depth),
            None => (view_target, self.depth.as_ref().expect(WINDOW_DEPTH)),
        };
        // One of Horizon's own packs: the mirror its material reads, and its copies of the world
        // before translucent terrain and its surface target, the size of this frame's targets.
        if let Some(native) = &mut self.external {
            native.prepare_world_targets(external::WorldTargets {
                device: &self.device,
                encoder,
                reflection,
                title: frame.title,
                depth: world_depth.texture(),
                color: scaled.as_ref().map(|(c, _)| c.texture()),
            });
            if !frame.title {
                native.bind_scene(&self.device, self.ray_scene.as_ref(), frame.camera);
            }
        }
        laps.lap("r_mirror");
        // A pack's solid terrain may draw with or without its depth pre-pass, and an integrated
        // GPU's frames with or without per-quad culling, whichever their GPU times favour
        // (`tune`). Without timestamps a pack keeps the pre-pass, and quads go unculled there.
        if let Some(timer) = &mut self.gpu_timer {
            for (mark, ms) in timer.marked.drain(..) {
                if let Some(native) = &mut self.external {
                    native.prepass_sample(mark, ms);
                }
                if let Some((_, Some(pack))) = &mut self.pack_post {
                    external::ExternalPipeline::prepass_sample(pack, mark, ms);
                }
                if let Some(quads) = &mut self.quad_cull {
                    quads.sample(mark, ms);
                }
            }
            // One of the two draws the world: a native pack, or a `shaders/` one.
            let pack: Option<&mut dyn external::ExternalPipeline> =
                match (&mut self.external, &mut self.pack_post) {
                    (Some(native), _) => Some(&mut **native),
                    (None, Some((_, Some(pack)))) => Some(pack),
                    _ => None,
                };
            if let Some(pack) = pack
                && !frame.title
            {
                let size = world_depth.texture().size();
                let key = tune::Key {
                    pixels: size.width as f32 * size.height as f32,
                    sections: self.sections.len() as f32,
                    msaa: msaa_on,
                };
                timer.mark(pack.tune_prepass(key, Instant::now()));
            }
        }
        native_sky_pass
    }
}
