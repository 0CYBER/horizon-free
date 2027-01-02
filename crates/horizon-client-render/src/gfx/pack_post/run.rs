use super::*;

impl PackPost {
    pub(super) fn shadow_cache_hit(&self, key: &ShadowCacheKey) -> bool {
        // Entity vertices are interpolated each frame, so their shadows cannot be reused.
        let has_shadow_entities = self
            .entities
            .as_ref()
            .is_some_and(|entities| entities.geometry.draws.iter().any(|draw| draw.shadow));
        // Custom images are cleared each frame before the shadow pass writes them.
        self.can_cache_shadows()
            && !has_shadow_entities
            && self.shadow_cache.key.as_ref() == Some(key)
    }

    /// The shadow pass (2.1, passes 2 and 3): the shadow buffers cleared, then the `shadowcomp`
    /// programs, each drawing into the "alt" side of what it writes and flipping it after.
    pub(super) fn run_shadow(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        terrain: &mut TerrainDraw<'_>,
        frame: &crate::gfx::Frame,
        mods: Option<&crate::gfx::world_primitives::WorldPrimitives>,
    ) {
        // Opt-in only (`horizon-graphics.txt` shadowCache). Off: always redraw, drop any cache.
        if !frame.shadow_cache {
            self.shadow_cache = ShadowCache::default();
            self.draw_shadow_pass(device, queue, encoder, terrain, mods);
            return;
        }

        // Compute the current frame's cache key before borrowing shadow_targets mutably.
        let cache_key = self.compute_shadow_cache_key(frame);

        let cache_hit = self.shadow_cache_hit(&cache_key);
        if cache_hit {
            // The targets still hold this map (and `main`, the A/B side
            // `shadowcomp` left current).
            return;
        }
        self.draw_shadow_pass(device, queue, encoder, terrain, mods);
        self.shadow_cache.key = self.shadow_targets.is_some().then_some(cache_key);
    }

    /// The shadow pass body: terrain, entities, clears, and `shadowcomp`.
    pub(super) fn draw_shadow_pass(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        terrain: &mut TerrainDraw<'_>,
        mods: Option<&crate::gfx::world_primitives::WorldPrimitives>,
    ) {
        let Some(t) = &mut self.shadow_targets else {
            return;
        };
        let size = [t.size; 2];
        self.draw_terrain(
            device,
            queue,
            encoder,
            size,
            TerrainList::ShadowSolid,
            terrain,
        );
        self.draw_shadow_entities(device, queue, encoder, size);
        self.draw_mod_slot(
            device,
            queue,
            encoder,
            size,
            horizon_shaders::ModPassSlot::Shadow,
            mods,
        );
        let t = self.shadow_targets.as_mut().expect("shadow pass");
        t.clear_rest(encoder);
        t.copy_depth1(encoder);
        self.draw_terrain(
            device,
            queue,
            encoder,
            size,
            TerrainList::ShadowTranslucent,
            terrain,
        );
        let mut comp = std::mem::take(&mut self.shadow_comp);
        for pass in &mut comp {
            let mut compute = std::mem::take(&mut pass.compute);
            for c in &mut compute {
                self.dispatch(device, queue, encoder, c, size);
            }
            pass.compute = compute;
            if matches!(pass.pipeline, Pipeline::Compute { .. }) {
                self.dispatch(device, queue, encoder, pass, size);
                continue;
            }
            let group = self.bind(device, queue, encoder, pass, size);
            let t = self.shadow_targets.as_ref().expect("shadow pass");
            // Proven full-screen overwrites clear instead of loading stale tile contents.
            let overwrite = wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            };
            let mut attachments: SmallVec<[Option<wgpu::RenderPassColorAttachment>; BUFFERS]> =
                SmallVec::new();
            #[cfg(test)]
            let mut pass_loads = Vec::new();
            for &(location, buffer) in &pass.writes {
                let l = location as usize;
                if attachments.len() <= l {
                    attachments.resize(l + 1, None);
                }
                let ops = if pass.can_overwrite(location) {
                    overwrite
                } else {
                    crate::gfx::pack_shadow::load()
                };
                #[cfg(test)]
                pass_loads.push((pass.name.clone(), location, ops.load));
                attachments[l] = t.color(buffer, true).and_then(|v| attach(v, ops));
            }
            if pass.sink {
                let sink_ops = if pass.viewport.is_none() {
                    overwrite
                } else {
                    crate::gfx::pack_shadow::load()
                };
                attachments.push(t.sink.as_ref().and_then(|view| attach(view, sink_ops)));
            }
            {
                let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(&pass.name),
                    color_attachments: &attachments,
                    timestamp_writes: self.timing.as_mut().and_then(|t| t.writes(&pass.name)),
                    ..Default::default()
                });
                rp.set_pipeline(pass.render());
                pass.bind_render_groups(&mut rp, &group, &self.buffers);
                rp.draw(0..6, 0..1);
            }
            drop(attachments);
            #[cfg(test)]
            self.recorded_post_loads.extend(pass_loads);
            if let Some(t) = &mut self.shadow_targets {
                t.main ^= pass.flip;
            }
        }
        self.shadow_comp = comp;
    }

    /// Computes the cache key for the current frame.
    pub(super) fn compute_shadow_cache_key(&self, frame: &crate::gfx::Frame) -> ShadowCacheKey {
        let shadow = &self.uniforms.shadow;
        // Use the same logic as shadow_camera to compute the light direction and snapped camera.
        // Use the public shadow_light function which returns the normalized light direction.
        let light = crate::gfx::pack_uniforms::shadow_light(frame, shadow);
        let light = light.as_dvec3();
        let up = if light.z.abs() > 0.99 {
            DVec3::Y
        } else {
            DVec3::Z
        };
        let rotation = DMat4::look_to_rh(DVec3::ZERO, -light, up);
        let at = rotation.transform_vector3(frame.camera);
        let step = f64::from(shadow.interval);
        let snapped_camera = if step > 0.0 {
            Some((at / step).floor() * step)
        } else {
            Some(at)
        };

        // Hash the shadow settings that affect the shadow map.
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        shadow.resolution.hash(&mut hasher);
        shadow.distance.to_bits().hash(&mut hasher);
        shadow.render_mul.to_bits().hash(&mut hasher);
        shadow.interval.to_bits().hash(&mut hasher);
        shadow.sun_path_rotation.to_bits().hash(&mut hasher);
        shadow.fov.map(|f| f.to_bits()).hash(&mut hasher);
        shadow.near.map(f32::to_bits).hash(&mut hasher);
        shadow.far.map(f32::to_bits).hash(&mut hasher);
        for hf in &shadow.hardware_filtering {
            hf.hash(&mut hasher);
        }
        for color in &shadow.colors {
            format!("{:?}", color.format).hash(&mut hasher);
            color.clear.hash(&mut hasher);
            if let Some(cc) = color.clear_color {
                for c in cc {
                    c.to_bits().hash(&mut hasher);
                }
            }
            color.mipmap.hash(&mut hasher);
        }
        let shadow_settings_hash = hasher.finish();
        let shadow_uniforms_hash = self.shadow_uniforms_hash();

        ShadowCacheKey {
            sun_angle: frame.sky.sun_angle,
            moon_angle: frame.sky.moon_angle,
            snapped_camera,
            shadow_settings_hash,
            shadow_scene_revision: frame.shadow_scene_revision,
            ticks: frame.ticks,
            day_time: frame.pack.day_time,
            shadow_uniforms_hash,
            shadow_lods_hash: self.shadow_lods_hash,
        }
    }

    pub(super) fn shadow_uniforms_hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let passes = self
            .shadow_terrain
            .iter()
            .chain(self.shadow_terrain_cutout.iter())
            .chain(self.shadow_water.iter())
            .chain(self.shadow_comp.iter())
            .chain(
                self.entities
                    .iter()
                    .flat_map(|entities| entities.shadow.iter().flatten()),
            );
        for pass in passes {
            pass.name.hash(&mut hasher);
            for (index, ty, offset) in &pass.uniforms {
                index.hash(&mut hasher);
                ty.hash(&mut hasher);
                offset.hash(&mut hasher);
                let Some(value) = index.and_then(|index| self.uniforms.values.get(index)) else {
                    continue;
                };
                match value {
                    pack_uniforms::Value::F(values) => {
                        0u8.hash(&mut hasher);
                        for value in values {
                            value.to_bits().hash(&mut hasher);
                        }
                    }
                    pack_uniforms::Value::I(values) => {
                        1u8.hash(&mut hasher);
                        values.hash(&mut hasher);
                    }
                }
            }
        }
        hasher.finish()
    }

    /// Runs the pack over the world drawn into `world` (colour) and `world_depth`, then draws
    /// the result onto `screen`. `false` where video memory had no room for what the frame
    /// draws into (`targets.rs`): nothing reached `screen`, and the frame is given up.
    #[cfg(any(test, feature = "test-support"))]
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::TextureView,
        world_depth: &wgpu::TextureView,
        screen: &wgpu::TextureView,
        frame: &crate::gfx::Frame,
        inputs: &PackInputs,
        size: [u32; 2],
        window: [u32; 2],
        pages: &[TerrainPage],
        terrain: &mut TerrainDraw<'_>,
    ) -> bool {
        self.run_with_mod_geometry(
            (device, queue, encoder),
            (world, world_depth, screen),
            (frame, inputs),
            (size, window),
            (pages, terrain),
            ModFrame::default(),
        )
    }

    /// Runs the pack with optional mod world geometry (`WorldPrimitives` + `ModPipelines`)
    /// routed through pack targets and compiled `PackBinding` mod programs, and exports pack
    /// depth back to `world_depth` unless the renderer knows it is unused.
    pub fn run_with_mod_geometry(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue, &mut wgpu::CommandEncoder),
        views: (&wgpu::TextureView, &wgpu::TextureView, &wgpu::TextureView),
        scene: (&crate::gfx::Frame, &PackInputs),
        extents: ([u32; 2], [u32; 2]),
        geometry: (&[TerrainPage], &mut TerrainDraw<'_>),
        mods: ModFrame<'_>,
    ) -> bool {
        let (device, queue, encoder) = gpu;
        let (world, world_depth, screen) = views;
        let (frame, inputs) = scene;
        let (size, window) = extents;
        let (pages, terrain) = geometry;
        let mod_primitives = mods.primitives;
        if !self.fit(device, queue, size, window) {
            return false;
        }
        self.mod_uniform_store.begin_frame(mods.uniforms);
        self.clear_mod_aux_depths(encoder);
        // Last frame's water patches (or a new texture's zeros) out: depth 1 is no patch.
        if self.water_mask_dirty
            && let Some((_, view)) = self.targets.as_ref().and_then(|t| t.water_mask.as_ref())
        {
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack water patches clear"),
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            self.water_mask_dirty = false;
        }
        let final_view = self.final_target.as_ref().map(|t| t.view.clone());
        if let Some((layout, ids, rects)) = &self.block_ids {
            // A page that grew has a new buffer.
            self.page_groups
                .retain(|p, (b, s, _)| pages.iter().any(|(q, c, t)| q == p && c == b && s == t));
            for (page, buffer, sources) in pages {
                self.page_groups.entry(*page).or_insert_with(|| {
                    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Shader pack terrain"),
                        layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: sources.as_ref().unwrap_or(ids).as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: rects.as_entire_binding(),
                            },
                        ],
                    });
                    (buffer.clone(), sources.clone(), group)
                });
            }
        }
        if let Some(t) = &mut self.timing {
            t.begin(device, queue);
        }
        self.uniforms.center_depth_raw = self
            .center_depth
            .get_or_insert_with(|| crate::gfx::pack_center_depth::CenterDepth::new(device))
            .collect(device);
        self.uniforms.update(frame, inputs, size);
        // `smooth` starts on the first frame that knows the camera's biome.
        self.custom.world_frame(inputs.biome_known);
        self.uniforms.eval_custom(&mut self.custom);
        if self.targets.is_none() {
            return false;
        }
        // Images start the frame cleared, before the shadow pass writes them.
        if let Some(dump) = &mut self.dump {
            dump.read(device);
            dump.copy(device, encoder, &self.images);
        }
        pack_images::clear(
            device,
            encoder,
            &self.images,
            self.gpu.clear,
            &mut self.zeros,
        );
        let Some(targets) = &self.targets else {
            return false;
        };
        // Restore observable history on A without disturbing B (#9009). The world replaces
        // colortex0 below. All pass and coverage analysis was done at pack load.
        let mut restore = self.main & self.history_copies;
        #[cfg(test)]
        {
            self.recorded_history_copies = 0;
        }
        while restore != 0 {
            let b = restore.trailing_zeros() as usize;
            restore &= restore - 1;
            if let Some([a, b_side]) = &targets.color[b] {
                #[cfg(test)]
                {
                    self.recorded_history_copies |= 1 << b;
                }
                encoder.copy_texture_to_texture(
                    b_side.texture().as_image_copy(),
                    a.texture().as_image_copy(),
                    a.texture().size(),
                );
            }
        }
        self.main = 0;
        #[cfg(test)]
        self.recorded_post_loads.clear();
        #[cfg(test)]
        self.recorded_mipmaps.clear();
        let main = |m: u16, i: usize| usize::from(m & 1 << i != 0);
        let view = |m: u16, i: usize, alt: bool| {
            targets.color[i]
                .as_ref()
                .map(|t| &t[main(m, i) ^ usize::from(alt)])
        };

        if !self.shadow_cleared {
            self.shadow_cleared = true;
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack shadow stand-in"),
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow.0,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
        }
        // Three-channel buffers start out with alpha 1 on both sides: a pass writes the side the
        // frame's clear didn't touch.
        if self.rgb_unset {
            self.rgb_unset = false;
            let start = wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            };
            for b in (0..BUFFERS).filter(|&b| self.rgb & 1 << b != 0) {
                for alt in [false, true]
                    .into_iter()
                    .take(1 + usize::from(self.doubled & 1 << b != 0))
                {
                    if let Some(v) = view(self.main, b, alt) {
                        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("Shader pack three-channel start"),
                            color_attachments: &[attach(v, start)],
                            ..Default::default()
                        });
                    }
                }
            }
        }
        let clear_op = |b: usize| {
            let c = self.clears[b].unwrap_or_default();
            wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color {
                    r: c[0].into(),
                    g: c[1].into(),
                    b: c[2].into(),
                    a: c[3].into(),
                }),
                store: wgpu::StoreOp::Store,
            }
        };
        // Overwritten whole: clearing lets a tiled GPU skip loading the old content.
        let overwrite = wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
        };
        // Attachments share a size and stay within the device's count and byte limits.
        let limits = device.limits();
        let max_attachments = (limits.max_color_attachments as usize).min(8);
        // The buffers the blit doesn't clear, and the other texture of every cleared buffer.
        let alt_clears = (0..BUFFERS)
            .filter(|&b| self.clears[b].is_some() && self.doubled & 1 << b != 0)
            .filter(|&b| view(self.main, b, true).is_some())
            .map(|b| (b, true));
        let mut by_size: Vec<([u32; 2], Vec<(usize, bool)>)> = Vec::new();
        for (b, alt) in self
            .other_clears
            .iter()
            .map(|&b| (b, false))
            .chain(alt_clears)
        {
            let at = targets.sizes[b];
            match by_size.iter_mut().find(|(s, buffers)| {
                let bytes = buffers
                    .iter()
                    .fold(0, |bytes, &(b, _)| attachment_bytes(bytes, self.formats[b]));
                *s == at
                    && buffers.len() < max_attachments
                    && attachment_bytes(bytes, self.formats[b])
                        <= limits.max_color_attachment_bytes_per_sample
            }) {
                Some((_, l)) => l.push((b, alt)),
                None => by_size.push((at, vec![(b, alt)])),
            }
        }
        for (_, chunk) in &by_size {
            let attachments: Vec<_> = chunk
                .iter()
                .map(|&(b, alt)| attach(view(self.main, b, alt).expect("used buffer"), clear_op(b)))
                .collect();
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack clear"),
                color_attachments: &attachments,
                timestamp_writes: self.timing.as_mut().and_then(|t| t.writes("clear")),
                ..Default::default()
            });
        }

        // The world into colortex0 and depthtex0, flipped to GL's rows, and the clears.
        if let Some(blit) = &self.blit
            && self
                .blit_group
                .as_ref()
                .is_none_or(|g| g.0[0] != *world || g.0[1] != *world_depth)
        {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Shader pack world"),
                layout: &blit.1,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(world),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(world_depth),
                    },
                ],
            });
            self.blit_group = Some(([world.clone(), world_depth.clone()], group));
        }
        if let Some(blit) = &self.blit {
            // The blit leaves a three-channel colortex0's alpha at the 1 it starts with.
            let world_ops = if self.rgb & 1 != 0 {
                wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                }
            } else {
                overwrite
            };
            let mut attachments = vec![if holds_floats(self.formats[0]) {
                attach(view(self.main, 0, false).expect("colortex0"), world_ops)
            } else {
                None
            }];
            for &b in &self.blit_clears {
                attachments.push(attach(
                    view(self.main, b, false).expect("used buffer"),
                    clear_op(b),
                ));
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack world"),
                color_attachments: &attachments,
                timestamp_writes: self.timing.as_mut().and_then(|t| t.writes("world")),
                depth_stencil_attachment: self.blit_depth.then_some(
                    wgpu::RenderPassDepthStencilAttachment {
                        view: &targets.depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    },
                ),
                ..Default::default()
            });
            pass.set_pipeline(&blit.0);
            pass.set_bind_group(0, self.blit_group.as_ref().map(|g| &g.1), &[]);
            pass.draw(0..3, 0..1);
        }

        // The world and the clears just rewrote the buffers' first levels.
        self.mips_valid = 0;
        // Initialize storage-backed shadow buffers before setup/begin can access them.
        // A cache hit keeps both the contents and the main/alt mapping from the last draw.
        let shadow_hit =
            frame.shadow_cache && self.shadow_cache_hit(&self.compute_shadow_cache_key(frame));
        if !shadow_hit && let Some(shadow) = &mut self.shadow_targets {
            shadow.begin_frame(encoder);
        }
        let mut passes = std::mem::take(&mut self.passes);
        let mut seen = (false, false);
        let mut shown = false;
        let has_opaque_mod = mod_primitives.is_some_and(|p| p.has_stage_geometry(0, 1))
            || self.mod_passes.iter().any(|m| {
                matches!(
                    m.slot,
                    horizon_shaders::ModPassSlot::AfterSky
                        | horizon_shaders::ModPassSlot::AfterOpaqueGbuffers
                )
            });
        let has_translucent_mod = mod_primitives.is_some_and(|p| p.has_stage_geometry(2, 3))
            || self.mod_passes.iter().any(|m| {
                matches!(
                    m.slot,
                    horizon_shaders::ModPassSlot::AfterTranslucentGbuffers
                        | horizon_shaders::ModPassSlot::AfterWeather
                )
            });
        // A water-only pack still needs the opaque phase to populate requested snapshots.
        let mut terrain_drawn = self.terrain.is_none()
            && self.terrain_cutout.is_none()
            && self.sky.is_none()
            && !self.entities.as_ref().is_some_and(Entities::drawn)
            && self.clouds.is_none()
            && self.lines.is_none()
            && self.hand.is_none()
            && !self.depth1
            && !self.depth2
            && !has_opaque_mod;
        let late_entities = self.entities.as_ref().is_some_and(|e| {
            e.passes
                .iter()
                .zip(e.late)
                .any(|(p, late)| p.is_some() && late)
        });
        let mut water_drawn = self.water.is_none()
            && self.weather.is_none()
            && !late_entities
            && !has_translucent_mod;
        let mut shadow_drawn = false;
        for pass in &mut passes {
            if pass.group == Group::Setup && !self.setup_pending {
                continue;
            }
            let early = matches!(pass.group, Group::Setup | Group::Begin);
            if !early && !shadow_drawn {
                self.run_shadow(device, queue, encoder, terrain, frame, mod_primitives);
                shadow_drawn = true;
            }
            if !terrain_drawn && !early && pass.group != Group::Prepare {
                terrain_drawn = true;
                self.draw_opaque(
                    (device, queue),
                    encoder,
                    size,
                    frame,
                    terrain,
                    mod_primitives,
                );
            }
            // As if the pack didn't have it: no compute stages, flips or stage changes.
            if self.sizes_differ(pass) {
                continue;
            }
            if !water_drawn && matches!(pass.group, Group::Composite | Group::Final) {
                water_drawn = true;
                self.draw_translucent(device, queue, encoder, size, terrain, mod_primitives);
            }
            if pass.group == Group::Deferred && !seen.0 {
                seen.0 = true;
                self.main ^= self.deferred_pre;
            }
            if pass.group == Group::Composite && !seen.1 {
                seen.1 = true;
                self.main ^= self.composite_pre;
            }
            let mut compute = std::mem::take(&mut pass.compute);
            for c in &mut compute {
                self.dispatch(device, queue, encoder, c, size);
            }
            pass.compute = compute;
            if matches!(pass.pipeline, Pipeline::Compute { .. }) {
                self.dispatch(device, queue, encoder, pass, size);
                continue;
            }
            let stale = pass.mipmaps & self.mipped & !self.mips_valid;
            for b in (0..BUFFERS).filter(|b| stale & 1 << b != 0) {
                self.mipmap(encoder, b, &pass.name);
            }
            self.mips_valid |= stale;
            let final_pass = pass.group == Group::Final;
            // A pass writing buffers of a size of their own draws at that size (they share it).
            // `final` draws the picture at the world's size; a copy takes it to the window.
            let out = match pass.writes.first() {
                Some(&(_, b)) => self.targets.as_ref().map_or(size, |t| t.sizes[b]),
                None => size,
            };
            let group = self.bind(device, queue, encoder, pass, out);
            let targets = self.targets.as_ref().expect("resized");
            let view = |i: usize| {
                targets.color[i]
                    .as_ref()
                    .map(|t| &t[usize::from(self.main & 1 << i == 0)])
            };
            let mut attachments: SmallVec<[Option<wgpu::RenderPassColorAttachment>; BUFFERS]> =
                SmallVec::new();
            // Proven full-screen overwrites clear instead of loading stale tile contents
            // (`Color::BLACK` for 3-channel RGB targets to preserve alpha = 1, `Color::TRANSPARENT`
            // for 4-channel targets); blended/partial/discard/viewport passes keep LoadOp::Load.
            let load = wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            };
            let rgb_overwrite = wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            };
            #[cfg(test)]
            let mut pass_loads = Vec::new();
            if final_pass {
                attachments.push(attach(final_view.as_ref().unwrap_or(screen), overwrite));
                shown = true;
            } else if pass.sink {
                let sink_ops = if pass.viewport.is_none() {
                    overwrite
                } else {
                    load
                };
                attachments.push(attach(&targets.sink, sink_ops));
            } else {
                for &(location, buffer) in &pass.writes {
                    let l = location as usize;
                    if attachments.len() <= l {
                        attachments.resize(l + 1, None);
                    }
                    let ops = if pass.can_overwrite(location) {
                        if self.rgb & 1 << buffer != 0 {
                            rgb_overwrite
                        } else {
                            overwrite
                        }
                    } else {
                        load
                    };
                    #[cfg(test)]
                    pass_loads.push((pass.name.clone(), location, ops.load));
                    attachments[l] = view(buffer).and_then(|v| attach(v, ops));
                }
            }
            {
                let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(&pass.name),
                    color_attachments: &attachments,
                    timestamp_writes: self.timing.as_mut().and_then(|t| t.writes(&pass.name)),
                    ..Default::default()
                });
                rp.set_pipeline(pass.render());
                pass.bind_render_groups(&mut rp, &group, &self.buffers);
                if let Some(scale) = pass.viewport {
                    let [x, y, w, h] = viewport(out, scale);
                    rp.set_viewport(x, y, w, h, 0.0, 1.0);
                }
                rp.draw(0..6, 0..1);
            }
            drop(attachments);
            #[cfg(test)]
            self.recorded_post_loads.extend(pass_loads);
            self.main ^= pass.flip;
            self.mips_valid &= !pass.written;
        }
        self.passes = passes;
        self.setup_pending = false;
        if !shadow_drawn {
            self.run_shadow(device, queue, encoder, terrain, frame, mod_primitives);
        }
        if !terrain_drawn {
            self.draw_opaque(
                (device, queue),
                encoder,
                size,
                frame,
                terrain,
                mod_primitives,
            );
        }
        if !water_drawn {
            self.draw_translucent(device, queue, encoder, size, terrain, mod_primitives);
        }
        if !mods.skip_depth_export {
            self.export_depth_to_world(device, encoder, world_depth);
        }
        let targets = self.targets.as_ref().expect("resized");
        // depthtex0 as the frame leaves it, for next frames' `centerDepthSmooth`.
        if let Some(center) = &mut self.center_depth {
            center.copy(device, encoder, &targets.depth_texture);
        }
        let view = |m: u16, i: usize, alt: bool| {
            targets.color[i]
                .as_ref()
                .map(|t| &t[main(m, i) ^ usize::from(alt)])
        };
        // Without `final`, colortex0 holds floats (`new` refuses an integer one).
        if !shown {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Shader pack colortex0"),
                layout: &self.copy.1,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(
                            view(self.main, 0, false).expect("colortex0"),
                        ),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.linear),
                    },
                ],
            });
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack colortex0"),
                color_attachments: &[attach(screen, overwrite)],
                ..Default::default()
            });
            rp.set_pipeline(&self.copy.0);
            rp.set_bind_group(0, &group, &[]);
            rp.draw(0..3, 0..1);
        } else if let Some(picture) = &final_view {
            // The picture at the world's size onto the window: one pass, sharpened where it
            // is enlarged.
            let enlarges = size[0] < window[0] && size[1] < window[1] && self.sharpness > 0.0;
            let (pipeline, layout) = if enlarges {
                &self.enlarge
            } else {
                &self.upscale
            };
            let entries = [
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(picture),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.linear),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.sharpness_buffer.as_entire_binding(),
                },
            ];
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Shader pack final"),
                layout,
                entries: if enlarges { &entries } else { &entries[..2] },
            });
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack final"),
                color_attachments: &[attach(screen, overwrite)],
                timestamp_writes: self.timing.as_mut().and_then(|t| t.writes("final copy")),
                ..Default::default()
            });
            rp.set_pipeline(pipeline);
            rp.set_bind_group(0, &group, &[]);
            rp.draw(0..3, 0..1);
        }
        true
    }
}
