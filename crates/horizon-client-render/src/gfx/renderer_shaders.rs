//! Prepared model staging, shader/material setters, indirect buffer growth, lightmap helpers, and animation.

use super::*;

impl Renderer {
    /// The resolved swapchain route, or `None` when it cannot be queried.
    pub fn swapchain_route(&self) -> Option<&'static str> {
        self.surface.as_ref()?;
        device::swapchain_route(&self.instance, self.info.backend)
    }

    /// Uploads one generation of prepared geometry. A failed upload leaves the previous
    /// generation in place.
    pub fn install_prepared_models(
        &mut self,
        generation: u64,
        vertices: &[PreparedModelVertex],
        ranges: Vec<Option<(u32, u32)>>,
    ) -> Result<()> {
        if vertices.is_empty() {
            self.prepared_models = None;
            return Ok(());
        }
        let next = PreparedModels::create(
            &self.device,
            &self.reuse,
            &self.entity_bindings,
            prepared_model::prepared_attachment(self.output.frame.format),
            generation,
            vertices,
            ranges,
        )?;
        self.prepared_models = Some(next);
        Ok(())
    }

    /// The uploaded generation, when a prepared buffer is resident.
    pub fn prepared_generation(&self) -> Option<u64> {
        self.prepared_models
            .as_ref()
            .map(|models| models.generation())
    }

    /// Hand off this frame's draws in entity-stream order, returning the previous allocation.
    pub fn stage_prepared_draws(&mut self, draws: &mut Vec<PreparedModelDraw>) {
        std::mem::swap(&mut self.prepared_draws, draws);
        draws.clear();
    }

    /// Still heads write world depth. Frame generation and the upscaler get their camera
    /// motion from that depth, just as for other stationary blocks. Keep custom entity
    /// shaders and mods that read the entity stream on the ordinary path.
    pub fn instances_still_skulls(&self) -> bool {
        self.pack_post.is_none()
            && self.core_models.is_none()
            && self.executor.is_none_or(still_skulls::ordinary_entities)
            && !native_render::needs().entity_spans
            && !native_render::world_drawn_hooked()
            && BlockInstances::usable(&self.device.limits())
    }

    /// Moving blocks also need the entity stream when tracking object motion.
    pub fn instances_blocks(&self) -> bool {
        !self.frame_gen.on && !self.draws_motion_guide() && self.instances_still_skulls()
    }

    /// This frame's blocks drawn as instances, their runs among the prepared draws. Leaves
    /// `blocks` with an earlier frame's room.
    pub fn stage_block_instances(&mut self, blocks: &mut BlockInstances) {
        std::mem::swap(&mut self.block_instances, blocks);
    }

    /// How many of `incoming` copies still fit after `already` are staged.
    pub fn prepared_instance_room(&self, already: u64, incoming: usize) -> usize {
        prepared_model::prepared_instance_room_for(
            already,
            incoming,
            self.device.limits().max_buffer_size,
        )
    }

    pub(super) fn finish_prepared_frame(&mut self) {
        prepared_model::finish_staged(&mut self.prepared_draws);
        self.prepared_cuts.clear();
        self.prepared_ranges.clear();
    }

    /// The native window, including a replacement at startup, if one was supplied.
    pub fn surface_window(&self) -> Option<&Arc<Window>> {
        self.window.as_ref()
    }

    pub(super) fn on_wayland(&self) -> bool {
        self.window.as_deref().is_some_and(window_on_wayland)
    }

    pub(super) fn pre_present(&self) {
        // Only VSync (Fifo) waits for Wayland's frame callbacks.
        if self.config.present_mode == wgpu::PresentMode::Fifo
            && let Some(window) = &self.window
        {
            window.pre_present_notify();
        }
    }

    /// Classifies this renderer's active GPU adapter + system RAM for first-launch presets.
    pub fn hardware_tier(&self) -> crate::graphics::HardwareTier {
        crate::graphics::detect_hardware_tier(&self.adapter.get_info(), horizon_system::ram_bytes())
    }
    /// The parts of the next frame's hand that mods' pipelines shade: `Frame::hand`'s vertex
    /// ranges with a pipeline's slot, in order and apart.
    pub fn set_hand_shading(&mut self, ranges: &[(std::ops::Range<u32>, u32)]) {
        self.hand_pipelines.set_ranges(ranges);
    }

    /// Builds what `set_hand_shading`'s pipelines need. Under a shader pack nothing is: the
    /// hand is the pack's to shade.
    pub(super) fn prepare_hand_pipelines(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        batch: &mod_pipelines::Batch<'_>,
    ) {
        let pack = self.pack_post.as_ref().is_some_and(|(_, p)| p.is_some());
        let set = batch.set.filter(|_| !pack && self.external.is_none());
        let frame = (self.output.frame.format, self.output.frame.linear_light);
        let overlay = (self.output.frame.overlay_format, false);
        let uploads = &mut self.uploads;
        self.hand_pipelines.prepare(
            &self.device,
            &self.entity_pipeline,
            batch,
            set,
            [frame, overlay],
            [self.config.width, self.config.height],
            &mut |buffer, offset, bytes| uploads.buffer(encoder, buffer, offset, bytes),
        );
    }

    /// The first-person hand's quads, which follow `first` quads of the entity buffer.
    pub(super) fn draw_hand(&self, pass: &mut wgpu::RenderPass<'_>, quads: u32, first: u32) {
        pass.set_pipeline(&self.entity_pipeline);
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
        let shade = Some((&self.entity_pipeline, hand_pipelines::Target::Frame));
        self.draw_hand_runs(pass, quads, (first * 4) as i32, shade);
    }

    /// `shade` is the pipeline the pass draws the hand with and what it draws into, where mods'
    /// pipelines may stand in for it (`shade_hand`); `None` draws all of it as the pass does.
    pub(super) fn draw_hand_runs(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        quads: u32,
        first_vertex: i32,
        shade: Option<(&wgpu::RenderPipeline, hand_pipelines::Target)>,
    ) {
        let draw = |pass: &mut wgpu::RenderPass<'_>, range: std::ops::Range<u32>| {
            let first = first_vertex + (range.start * 4) as i32;
            let count = range.end - range.start;
            let Some((base, target)) = shade else {
                pass.draw_indexed(0..count * 6, first, 0..1);
                return;
            };
            self.hand_pipelines
                .draw(pass, base, target, first_vertex, range);
        };
        if self.entity_dynamic.hand_runs.is_empty() {
            pass.set_bind_group(0, &self.hand_group, &[]);
            draw(pass, 0..quads);
            return;
        }
        for (handle, range) in &self.entity_dynamic.hand_runs {
            let group = handle
                .and_then(|h| self.entity_dynamic.hand_group(h))
                .unwrap_or(&self.hand_group);
            pass.set_bind_group(0, group, &[]);
            draw(pass, range.clone());
        }
    }
    /// The shared atlas's LabPBR maps (`HudAtlas::material_maps`), uploaded for the shader packs
    /// loaded from now on; a map too large for this GPU is left out.
    pub fn set_shared_material_maps(&mut self, maps: &[Option<crate::paged_maps::PagedMap>; 2]) {
        let limit = self.device.limits().max_texture_dimension_2d;
        let sizes: Vec<String> = (maps.iter().zip(["normals", "specular"]))
            .filter_map(|(m, name)| {
                m.as_ref()
                    .map(|m| format!("{name} {}x{}", m.width, m.height))
            })
            .collect();
        if !sizes.is_empty() {
            let bytes: usize = maps.iter().flatten().map(|m| m.pixels.len()).sum();
            log::info!(
                "shared atlas LabPBR maps: {} ({:.1} MiB)",
                sizes.join(", "),
                bytes as f64 / f64::from(1 << 20)
            );
        }
        self.shared_material_maps = maps.each_ref().map(|map| {
            let map = map.as_ref().filter(|m| m.width.max(m.height) <= limit)?;
            Some(self.device.create_texture_with_data(
                &self.queue,
                &wgpu::TextureDescriptor {
                    label: Some("Shared atlas material map"),
                    size: wgpu::Extent3d {
                        width: map.width,
                        height: map.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &map.pixels,
            ))
        });
    }
    /// The pack's custom sky layer textures (`crate::custom_sky::load`).
    pub fn set_custom_sky(&mut self, pack: &dyn crate::custom_sky::SkyLayers) {
        self.custom_sky.set_pack(&self.device, &self.queue, pack);
    }
    /// The custom sky layers the next frame draws (`SkyLayers::draws`): the game refills it each
    /// frame, empty when the world's sky has none.
    pub fn custom_sky_draws(&mut self) -> &mut Vec<crate::custom_sky::Draw> {
        &mut self.custom_sky_draws
    }
    /// The resource packs' `core/rendertype_lines` (`HudAtlas::lines_shader`) for the block
    /// outline, or the built-in one.
    pub fn set_lines_shader(&mut self, program: Option<&crate::core_shader::CoreProgram>) {
        let format = self.output.frame.format;
        // A pack's GLSL writes vanilla's gamma: a frame of linear light keeps the built-in one.
        let program = program.filter(|_| !self.output.frame.linear_light);
        self.core_lines =
            program.and_then(|program| core_lines::CoreLines::new(&self.device, format, program));
    }
    /// The resource packs' sky disc, stars, and sunrise/sunset programs, or the built-in sky.
    pub fn set_sky_shaders(
        &mut self,
        disc: Option<&crate::core_shader::CoreProgram>,
        stars: Option<&crate::core_shader::CoreProgram>,
        sunrise: Option<&crate::core_shader::CoreProgram>,
    ) {
        // As `set_lines_shader`: not on a frame of linear light.
        let keep = !self.output.frame.linear_light;
        self.core_sky = core_sky::CoreSky::new(
            &self.device,
            self.output.frame.format,
            disc.filter(|_| keep),
            stars.filter(|_| keep),
            sunrise.filter(|_| keep),
        );
    }
    /// Pictures for the CPU path, used when no `core/lightmap` shader draws the texture.
    pub fn set_light_palettes(&mut self, palettes: Option<Arc<dyn crate::pack_hooks::Lightmaps>>) {
        self.light_palettes = palettes;
        self.lightmap_key = None;
    }
    /// The GPU this renderer draws on.
    pub fn gpu(&self) -> Gpu {
        Gpu {
            adapter: self.adapter.clone(),
            device: self.device.clone(),
            queue: self.queue.clone(),
        }
    }
    /// The streaks of `atlas`'s rain and snow sprites, which the renderer
    /// holds, so the classic weather pass can draw only those.
    pub fn set_weather_streaks(&mut self, atlas: &crate::hud::HudAtlas) {
        for (kind, name) in crate::weather::SPRITES.into_iter().enumerate() {
            let rect = (atlas.sprites.get(name)).map_or([0.0; 2], |r| [r.u0, r.v0]);
            let streaks = atlas.weather_streaks[kind].as_deref();
            self.weather.set_streaks(&self.queue, kind, rect, streaks);
        }
    }
    /// The resource packs' `core/position_tex_color` on the underwater overlay
    /// (`HudAtlas::water_shader`) over `misc/underwater` of `atlas`, or the native overlay.
    pub fn set_water_shader(
        &mut self,
        program: Option<&crate::core_shader::CoreProgram>,
        atlas: &crate::hud::HudAtlas,
    ) {
        let sprite = "misc/underwater";
        self.core_water = program
            .zip(self.hud.atlas_texture.as_ref())
            .zip(atlas.sprites.get(sprite))
            .and_then(|((program, source), &rect)| {
                core_water::CoreWater::new(
                    &self.device,
                    &self.queue,
                    self.output.frame.overlay_format,
                    program,
                    source,
                    rect,
                    atlas.flags.get(sprite).copied().unwrap_or_default(),
                )
            });
    }
    /// A resource pack's `core/lightmap` (`HudAtlas::lightmap_shader`), which draws the
    /// lightmap texture in place of the CPU-built table.
    pub fn set_lightmap_shader(&mut self, program: Option<&crate::core_shader::CoreProgram>) {
        self.pack_lightmap =
            program.and_then(|p| core_lightmap::PackLightmap::new(&self.device, p));
        // The next frame draws the lightmap again, whichever shader won.
        self.lightmap_uploaded = false;
        self.lightmap_key = None;
        self.lightmap_from_cpu = false;
    }
    /// Resource-pack `core/item` and `core/entity`, bound to this generation's material images.
    pub fn set_core_model_shaders(
        &mut self,
        atlas: &crate::hud::HudAtlas,
        item_sheets: [&std::collections::HashMap<String, crate::hud::Rect>; 2],
        gui_lights: [[glam::Vec3; 2]; 2],
    ) -> crate::hud::ItemSprites {
        self.core_models = self.hud.atlas_texture.as_ref().and_then(|source| {
            core_models::World::new(
                &self.device,
                &self.queue,
                self.output.frame.format,
                source,
                atlas,
                (&self.lightmap_view, &self.lightmap_sampler),
            )
        });
        let gui = self.hud.atlas_texture.as_ref().and_then(|source| {
            core_models::Gui::new(
                &self.device,
                &self.queue,
                self.output.frame.overlay_format,
                self.hud.pack_model_coverage(),
                source,
                atlas,
                item_sheets,
                gui_lights,
                (&self.lightmap_view, &self.lightmap_sampler),
            )
        });
        let Some((gui, sprites)) = gui else {
            self.hud.pack_item = None;
            return Default::default();
        };
        self.hud.pack_item = Some(gui);
        sprites
    }
    /// The `Radius` of the glowing outline's blur passes from the next frame on (vanilla's
    /// is 2).
    pub fn set_outline_radius(&mut self, radius: f32) {
        self.entity_outline.radius = radius;
    }

    /// The terrain's `quads` quad indices: `None` when the device would not make the
    /// buffer, a lost or full one (#15464).
    pub(super) fn quad_indices(device: &wgpu::Device, quads: u32) -> Option<wgpu::Buffer> {
        rt::query::quad_indices(device, quads)
    }
    /// Room in the indirect buffer for the arguments of `draws` draws, grown to the next power
    /// of two: `false` where video memory had none (#13624, warned of once as `kind`), the
    /// buffer left as it was.
    /// Takes the fields it changes rather than `self`, so a frame can grow the buffer while it
    /// still holds other fields of the renderer.
    pub(super) fn grow_indirect(
        device: &wgpu::Device,
        indirect: &mut wgpu::Buffer,
        indirect_capacity: &mut u64,
        draws: usize,
        kind: frame_targets::Kind,
    ) -> bool {
        if draws as u64 <= *indirect_capacity {
            return true;
        }
        // A scaled screenshot's `made` checks nothing, and a buffer that failed would replace
        // this one: the shadow's draws stay in the flat list instead (`pack_shadow_indirect`).
        if matches!(kind, frame_targets::Kind::ShadowDraws) && frame_targets::screenshot_frame() {
            return false;
        }
        let capacity = (draws as u64).next_power_of_two();
        let made = frame_targets::made(device, kind, || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Section draws"),
                size: capacity * 20,
                usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let Some(buffer) = made else {
            return false;
        };
        *indirect_capacity = capacity;
        *indirect = buffer;
        true
    }

    /// A window frame was given up (#13624). Where video memory stays full, every frame would
    /// be: black frames, or the last one held, behind one warning. After `GIVEN_UP_LIMIT` in a
    /// row the game ends, as running out of memory did before.
    pub(super) fn frame_given_up(&mut self) {
        self.static_entity_pool.clear();
        // A frame refused before the HUD is prepared would hold these through every retry.
        self.hud.release_item_pictures();
        // Its last frame may be this one, never shown, and its target one that failed to be made.
        self.motion_guide = None;
        self.world_post.drop_motion();
        self.given_up += 1;
        if self.given_up >= GIVEN_UP_LIMIT {
            panic!(
                "Horizon renderer: video memory is full: {GIVEN_UP_LIMIT} frames in a row could                  not be drawn (#13624)"
            );
        }
    }
    /// After a frame given up whose uploads never reached the GPU (#13624): what frames upload
    /// only when it changes is uploaded again.
    pub(super) fn upload_again(&mut self) {
        self.world_primitives.pipelines.forget();
        // The kept terrain shadow was saved by commands that never ran.
        if let Some(native) = &mut self.external {
            native.forget_kept_shadow();
        }
        if let Some((_, Some(pack))) = &mut self.pack_post {
            external::ExternalPipeline::forget_kept_shadow(pack);
        }
        self.lightmap_uploaded = false;
        self.lightmap_key = None;
        self.lightmap_from_cpu = false;
        self.static_entity_catalog_revision = 0;
        for section in self.static_entity_sections.values_mut() {
            section.revision = 0;
            section.origin = None;
        }
        // The camera's transform was written by commands that never ran.
        self.static_entity_camera = None;
        if let Some(skulls) = &mut self.skull_draws {
            skulls.forget_uploads();
        }
        self.cloud_rebuild.forget();
        self.border_stale = true;
        self.animations.forget();
        self.material_animations.forget();
        self.animated_tick.forget();
        self.last_hud_animated_tick = None;
        self.hud.forget_pictures();
        // The given-up frame's commands never reached the GPU, so TAA history from it is
        // stale (including an external-upscaler handoff recorded into its encoder): the
        // next frame resets instead of sampling it.
        self.world_post.forget_history();
        if let Some(gpu) = &mut self.gpu_culling {
            gpu.forget();
        }
        if let Some(flat) = &mut self.flat {
            flat.forget_origins();
        }
        if let Some(vis) = &mut self.visbuf {
            vis.forget();
        }
        if let Some(mesh_terrain) = &mut self.mesh_terrain {
            mesh_terrain.forget_uploads();
        }
        // Its arena ranges' seen bits were to be cleared, as after `abandon_frame`.
        if let Some(quads) = &mut self.quad_cull {
            quads.remake();
        }
        if let Some(skin) = &mut self.entity_skin {
            skin.forget_uploads();
        }
        if let Some(rt) = &mut self.ray_scene {
            rt.forget(&self.device);
        }
        for section in self.sections.values_mut() {
            section.sort.forget();
        }
        for tile in self.lods.values_mut() {
            for mesh in tile.meshes_mut() {
                mesh.sort.forget();
            }
        }
    }
    /// The atlas patches of the frame the submit thread gave up (#13624), uploaded again.
    pub(super) fn upload_handed_patches(&mut self) {
        if self.handed_patches.is_empty() {
            return;
        }
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Horizon atlas patches"),
            });
        self.hud
            .upload_patches(&mut self.uploads, &mut encoder, &self.handed_patches);
        self.uploads.finish(&encoder);
        self.queue.submit([encoder.finish()]);
        self.handed_patches.clear();
    }
    /// The index buffer of `quads` quads, for a frame that grows one: `None` where there was no
    /// room for it (#13624).
    pub(super) fn grown_quad_indices(
        device: &wgpu::Device,
        queue: &submit::Queue,
        quads: u32,
    ) -> Option<wgpu::Buffer> {
        frame_targets::made(device, frame_targets::Kind::Buffers, || {
            rt::query::written_quad_indices(device, queue, quads)
        })
    }

    /// Measures which pixels of each block sprite may shine (`hdr_stats`), at the current
    /// masks. Only with HDR output on: nothing else reads them.
    pub fn measure_emission(&mut self) {
        if let Some(hdr) = &self.hdr {
            // The thresholds pass binds the first arrays only; past them the texels stay 0
            // and every pixel of a light source may shine, as with HDR off.
            let views = sprite_views(
                &self.sprite_textures,
                &self.sprite_unused,
                None,
                self.sprite_arrays,
            );
            let first = &views[..SPRITE_ARRAYS as usize];
            self.emission_stats
                .measure(&self.device, &self.queue, first, hdr.masks);
        }
    }
    /// The share of real frames frame generation shows a made frame before (1 while it
    /// keeps up), `None` while it isn't running.
    /// The posed models' store size (`SkinFrame::base`), with entity skinning.
    pub fn skinned_models(&self) -> Option<u32> {
        self.entity_skin
            .as_ref()
            .map(entity_skin::EntitySkin::stored)
    }

    /// Whether ordinary entity models may be posed on the GPU (`Frame::skin`, `entity_skin::poses`).
    /// Not while the ray scene has the entity layer (`traces_entities`): its BLAS is built from
    /// the CPU-posed vertices.
    pub fn skins_entities(&self) -> bool {
        self.entity_skin.is_some()
            // The ray scene's entity BLAS is built from the CPU-posed vertices.
            && !self.traces_entities()
            // So is the motion guide's entities' motion (#16011, until it matches posed ones).
            && !self.draws_motion_guide()
            && entity_skin::poses(
                self.frame_gen.on,
                (self.pack_post.as_ref())
                    .map(|(_, p)| p.as_ref().is_some_and(|p| p.skins_entities())),
                self.executor.is_some(),
                || native_render::needs().entity_spans,
            )
    }

    /// Whether this frame's particle quads may come as records (`stage_particle_quads`) instead
    /// of vertices in `Frame::entities`: unless `HORIZON_PARTICLES_GPU=0`, where nothing reads the stream
    /// they then stay out of. A shader pack's `gbuffers_particles` and `gbuffers_textured` draw
    /// its PARTICLES runs (and Horizon's own packs their entity stages), frame generation follows
    /// its motion, the ray scene's entity layer is built from its vertices, and a mod may read
    /// its spans or `world_drawn`'s entities: each keeps the vertices.
    pub fn expands_particles(&self) -> bool {
        particle_expand::wanted()
            && self.pack_post.as_ref().is_none_or(|p| p.1.is_none())
            && self.executor.is_none()
            && !self.frame_gen.on
            && !self.traces_entities()
            && !native_render::needs().entity_spans
            && !native_render::world_drawn_hooked()
    }

    /// This frame's particle quads as records (`ParticleEngine::render_quads_in_view`), for
    /// `render` to put where their `cut` says in the entity stream. They are swapped for the
    /// renderer's last ones, handed back empty.
    pub fn stage_particle_quads(&mut self, quads: &mut ParticleQuads) {
        std::mem::swap(&mut self.particle_quads, quads);
        quads.clear();
    }

    /// Whether the motion guide is drawn: for a `[motion]` pack's post passes, or for an
    /// upscaler (`Post::upscaler_wants_motion`) or a mod's frame generator that reads
    /// per-pixel motion.
    pub(super) fn draws_motion_guide(&self) -> bool {
        self.executor.is_some_and(|c| c.motion)
            || self.world_post.upscaler_wants_motion()
            || self.frame_gen.by_mod()
    }

    /// Whether the layers tagged `OIT_ENTITY` (the eyes render type's, horse
    /// markings, a slime's outer cube) may be posed on the GPU too
    /// (`mobs::skin::SkinModels::tagged`): only with improved transparency off,
    /// where they are ordinary entity quads. On, `EntityBatch` sorts them into
    /// its stages by the CPU vertices' `OIT_ENTITY` tag.
    pub fn skins_tagged(&self) -> bool {
        self.skins_entities() && !self.improved_transparency && self.pack_post.is_none()
    }

    /// Standalone cutouts draw outside the atlas runs. Keep all readers of
    /// the ordinary vertex stream and the shader packs' entity IDs intact.
    pub fn skins_cutouts(&self) -> bool {
        self.skins_tagged()
            && self.executor.is_none()
            && self.core_models.is_none()
            // entity_vertex multiplies alpha by the lightmap. Only the CPU
            // table guarantees that a covered texel stays opaque.
            && (self.fullbright || self.pack_lightmap.is_none())
            && !native_render::needs().entity_spans
            && !native_render::world_drawn_hooked()
    }

    /// Select this frame's light sources once, before filling the 16×16 table.
    pub(super) fn cpu_lightmap_pixels(
        palettes: Option<&dyn crate::pack_hooks::Lightmaps>,
        sky: &Sky,
        darkness: f32,
        gamma: f32,
        night_vision: f32,
        flicker: f32,
        boss_darken: f32,
    ) -> [u8; 16 * 16 * 4] {
        if let Some(rows) = palettes.and_then(|p| p.columns(sky, flicker, night_vision > 0.0)) {
            lightmap_table(darkness, gamma, boss_darken, |s, b| {
                (Vec3::from(rows[s]) + Vec3::from(rows[16 + b])) / 255.0
            })
        } else {
            Self::vanilla_lightmap_pixels(sky, darkness, gamma, night_vision, flicker, boss_darken)
        }
    }
    /// Vanilla's `lightmap.fsh` sources, also used for the debug table during a shader draw.
    pub(super) fn vanilla_lightmap_pixels(
        sky: &Sky,
        darkness: f32,
        gamma: f32,
        night_vision: f32,
        flicker: f32,
        boss_darken: f32,
    ) -> [u8; 16 * 16 * 4] {
        let brightness = |level: f32| level / (4.0 - 3.0 * level);
        lightmap_table(darkness, gamma, boss_darken, |s, b| {
            let block_level = b as f32 / 15.0;
            let sky_level = s as f32 / 15.0;
            let block_brightness = brightness(block_level) * (1.4 + flicker);
            let sky_brightness = brightness(sky_level) * sky.sky_light_factor;
            // NightVisionColor defaults to 0x999999.
            let mut color =
                Vec3::from(sky.ambient_light_color).max(Vec3::splat(0.6 * night_vision));
            color += Vec3::from(sky.sky_light_color) * sky_brightness;
            let parabolic = (2.0 * block_level - 1.0).powi(2);
            let block_color = Vec3::from(sky.block_light_tint).lerp(Vec3::ONE, 0.9 * parabolic);
            color + block_color * block_brightness
        })
    }
    /// Whether the pack's lightmap shader redraws the texture this frame:
    /// nothing drew it yet, or the CPU built it last (a fullbright toggle
    /// overwrote the pack's draw), or an input changed.
    pub(super) fn pack_lightmap_needs_draw(
        uploaded: bool,
        from_cpu: bool,
        key: Option<LightmapKey>,
        next: &LightmapKey,
    ) -> bool {
        !uploaded || from_cpu || key != Some(*next)
    }
    /// Whether the CPU-built lightmap re-uploads this frame: it differs from
    /// the last table, or the texture doesn't hold the CPU's table (including
    /// after a shader draw, when the debug table needn't match the texture).
    pub(super) fn cpu_lightmap_needs_upload(
        pixels: &[u8; 16 * 16 * 4],
        table: &[u8; 16 * 16 * 4],
        uploaded: bool,
    ) -> bool {
        pixels != table || !uploaded
    }

    /// The LabPBR maps native shader packs bind (`stages.rs` `horizon_block_pbr`): the one array
    /// while they fit one; past the device's layers per array, every array stacked down one
    /// texture, a sprite's height each (array `a` at rows `a * size`), made on first use. Native
    /// stages bind one texture a map, so without this the layers past the first array (a pack's
    /// connected-texture variants) read as having no map.
    pub(super) fn native_pbr_maps(&mut self) -> Option<[wgpu::Texture; 2]> {
        let arrays = self.pbr_maps.as_ref()?;
        if arrays.len() == 1 {
            return arrays.first().cloned();
        }
        if let Some(stacked) = &self.native_pbr_maps {
            return Some(stacked.clone());
        }
        let first = &arrays[0];
        let (size, levels, layers) = (
            first[0].width(),
            first[0].mip_level_count(),
            first[0].depth_or_array_layers(),
        );
        let n = arrays.len() as u32;
        // The shader finds a layer's array as layer / layers: every array but the last full.
        if size * n > self.device.limits().max_texture_dimension_2d || layers != self.sprite_split {
            log::warn!(
                "Horizon: the LabPBR maps' {n} arrays of {size} px don't stack on this device; native shader packs see the first {layers} layers' maps"
            );
            return arrays.first().cloned();
        }
        // Made on this thread, outside the pack loader's containment: a device out of room
        // keeps the first array, as one too small does.
        let checks = GpuChecks::push(&self.device);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("LabPBR maps, stacked"),
            });
        let stacked = [0, 1].map(|kind| {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(["LabPBR normals, stacked", "LabPBR specular, stacked"][kind]),
                size: wgpu::Extent3d {
                    width: size,
                    height: size * n,
                    depth_or_array_layers: layers,
                },
                mip_level_count: levels,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: first[kind].format(),
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            for (array, pair) in arrays.iter().enumerate() {
                for level in 0..levels {
                    let side = (size >> level).max(1);
                    encoder.copy_texture_to_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &pair[kind],
                            mip_level: level,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::TexelCopyTextureInfo {
                            texture: &texture,
                            mip_level: level,
                            origin: wgpu::Origin3d {
                                x: 0,
                                y: array as u32 * side,
                                z: 0,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d {
                            width: side,
                            height: side,
                            depth_or_array_layers: pair[kind].depth_or_array_layers().min(layers),
                        },
                    );
                }
            }
            texture
        });
        self.queue.submit([encoder.finish()]);
        if let Some(e) = checks.pop() {
            log::warn!(
                "Horizon: the LabPBR maps' {n} arrays of {size} px didn't stack on this device ({e}); native shader packs see the first {layers} layers' maps"
            );
            return arrays.first().cloned();
        }
        log::info!(
            "Horizon: LabPBR maps stacked for native shader packs: {n} arrays of {layers} layers at {size} px"
        );
        self.native_pbr_maps = Some(stacked.clone());
        Some(stacked)
    }
    pub(super) fn animate(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        tick: u64,
        cull_inactive: bool,
    ) {
        let active = cull_inactive.then_some(&self.active_animated_layers[..]);
        self.animations.animate_modes(
            encoder,
            &mut self.uploads,
            tick,
            active,
            self.own_timing.as_mut(),
        );
        if let Some(arrays) = &self.pbr_maps
            && let Some(pair) = arrays.first()
        {
            let selected = self.animations.changed_frames().iter().copied();
            let size = pair[0].width();
            let levels = pair[0].mip_level_count();
            let changed = self.material_animations.animate(
                selected,
                size,
                levels,
                |layer, kind, level, size, pixels| {
                    let array = layer / self.sprite_split;
                    let Some(pair) = arrays.get(array as usize) else {
                        return;
                    };
                    if let Some(stacked) = &self.native_pbr_maps {
                        self.uploads.texture(
                            encoder,
                            wgpu::TexelCopyTextureInfo {
                                texture: &stacked[kind],
                                mip_level: level,
                                origin: wgpu::Origin3d {
                                    x: 0,
                                    y: array * size,
                                    z: layer % self.sprite_split,
                                },
                                aspect: wgpu::TextureAspect::All,
                            },
                            size,
                            size,
                            pixels,
                        );
                    }
                    self.uploads.texture(
                        encoder,
                        wgpu::TexelCopyTextureInfo {
                            texture: &pair[kind],
                            mip_level: level,
                            origin: wgpu::Origin3d {
                                x: 0,
                                y: 0,
                                z: layer % self.sprite_split,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        size,
                        size,
                        pixels,
                    );
                },
            );
            if let Some(atlases) = &self.pack_atlases.materials {
                for (kind, layers) in changed.into_iter().enumerate() {
                    if layers.is_empty() {
                        continue;
                    }
                    let arrays: Vec<_> = arrays.iter().map(|pair| pair[kind].clone()).collect();
                    atlases[kind].copy(&self.device, encoder, &arrays, layers);
                }
            }
        }
        if let Some(atlas) = &self.pack_atlases.colour {
            atlas.copy(
                &self.device,
                encoder,
                &self.sprite_textures,
                self.animations.changed().iter().copied(),
            );
        }
    }
    /// Whether the renderer is to be made again to draw emissive overlays; true once. Packs and
    /// mods with an `emissive/` texture have it made with them, so this is only for a mod that
    /// lays another sprite over a block.
    pub fn take_emissive_rebuild(&mut self) -> bool {
        std::mem::take(&mut self.emissive_rebuild)
    }
}
