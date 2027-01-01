use super::*;

impl PackPost {
    /// Writes `pass`'s uniforms for a target of `out` pixels; its bind group for the buffers'
    /// current mapping. The buffers it both samples and stores to are copied first, and it
    /// samples the copies.
    pub(super) fn bind(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pass: &mut Pass,
        out: [u32; 2],
    ) -> wgpu::BindGroup {
        pack_images::copy(encoder, &self.images, pass.image_copies);
        if let Some(shadow) = &self.shadow_targets {
            shadow.copy_colors(encoder, shadow_copies(pass));
        }
        for &(_, image) in &pass.images {
            if let Image::StandIn(format, dimension) = image
                && let Some(s) = pack_images::stand_in(&self.stand_ins, format, dimension)
            {
                s.clear(encoder);
            }
        }
        if let Some(targets) = &self.targets {
            for i in (0..BUFFERS).filter(|i| pass.copies & 1 << i != 0) {
                if let (Some(t), Some(copy)) = (&targets.color[i], &targets.scratch[i]) {
                    let side = usize::from(self.main & 1 << i != 0);
                    encoder.copy_texture_to_texture(
                        t[side].texture().as_image_copy(),
                        copy.texture().as_image_copy(),
                        t[side].texture().size(),
                    );
                }
            }
        }
        let fog = self.uniforms.fog();
        // Our block members first (`hz_target`, `hz_fog_color`, `hz_fog`, `hz_depth_linear`),
        // then the pack's.
        let ours = [
            [
                out[0] as f32,
                out[1] as f32,
                1.0 / out[0] as f32,
                1.0 / out[1] as f32,
            ],
            fog[0].to_array(),
            fog[1].to_array(),
            pass.depth_linear,
        ];
        let head: &[u8] = bytemuck::cast_slice(&ours);
        let n = head.len().min(pass.block.len());
        pass.block[..n].copy_from_slice(&head[..n]);
        // `atlasSize` is the size of the texture bound to `texture`: the pass's own texture when
        // it overrides the block atlas (the shared HUD atlas for entities, the hand and sky
        // sprites; a cropped sprite for weather or End portals), else the block atlas.
        let bound_atlas = pass
            .atlas
            .as_ref()
            .map(|view| [view.texture().width(), view.texture().height()]);
        for (index, ty, offset) in &pass.uniforms {
            let Some((i, v)) = index.and_then(|i| Some((i, self.uniforms.values.get(i)?))) else {
                continue;
            };
            let name = pack_uniforms::NAMES.get(i).copied();
            let atlas;
            let v = if name == Some("atlasSize") {
                atlas = self.uniforms.atlas_size(bound_atlas);
                &atlas
            } else {
                v
            };
            // A built-in of another type keeps its initial value (0); custom uniforms were
            // checked when the pass was built.
            if name.is_none_or(|name| v.read_as(name, ty)) {
                v.write(ty, &mut pass.block, *offset as usize);
            }
        }
        for (slot_idx, ty, offset) in &pass.mod_uniforms {
            self.mod_uniform_store
                .write(*slot_idx, ty, &mut pass.block, *offset as usize);
        }
        if !pass.block.is_empty() && pass.uploaded_block.changed(&pass.block) {
            queue.write_buffer(&pass.ubo, 0, &pass.block);
        }
        let targets = self.targets.as_ref().expect("resized");
        let shadow = self.shadow_targets.as_ref();
        let shadow_main = shadow.map_or(0, |s| s.main);
        let shadow_space = pass.group.shadow();
        // A chain is sampled only while it is current: a buffer written since its last chain
        // reads its first level, never stale levels (6.1.7). The shadow buffers have none.
        let (main, current) = if shadow_space {
            (shadow_main, 0)
        } else {
            (self.main, self.mips_valid & self.mipped & pass.reads)
        };
        let key = u64::from(main & pass.reads)
            | u64::from(current) << 16
            | u64::from(shadow_main & pass.shadow_reads) << 32;
        let shadow_copied = shadow_copies(pass);
        let group = pass.groups.entry(key).or_insert_with(|| {
            let mut entries = vec![wgpu::BindGroupEntry {
                binding: 0,
                resource: pass.ubo.as_entire_binding(),
            }];
            for s in &pass.samplers {
                let shadow_color = |i: usize, side: usize| {
                    shadow.and_then(|t| t.color[i].as_ref()).map(|c| &c[side])
                };
                let texture = match s.source {
                    Source::Color(i) if shadow_space => {
                        if shadow_copied & 1 << i != 0 {
                            shadow
                                .and_then(|t| t.scratch[i].as_ref())
                                .unwrap_or(&self.dummy)
                        } else {
                            shadow_color(i, usize::from(key & 1 << i != 0)).unwrap_or(&self.dummy)
                        }
                    }
                    Source::ShadowColor(i) => {
                        if shadow_copied & 1 << i != 0 {
                            shadow
                                .and_then(|t| t.scratch[i].as_ref())
                                .unwrap_or(&self.dummy)
                        } else {
                            shadow_color(i, usize::from(key & 1 << (32 + i) != 0))
                                .unwrap_or(&self.dummy)
                        }
                    }
                    Source::ShadowDepth(i, _) => match shadow {
                        Some(t) => match (i, &t.depth1) {
                            (1, Some(d)) => &d.1,
                            _ => &t.depth.1,
                        },
                        None => &self.shadow.0,
                    },
                    Source::Color(i) if pass.copies & 1 << i != 0 => {
                        targets.scratch[i].as_ref().unwrap_or(&self.dummy)
                    }
                    Source::Color(i) => {
                        let side = usize::from(key & 1 << i != 0);
                        match (&targets.mips[i], &targets.color[i]) {
                            (Some(m), _) if current & 1 << i != 0 => &m[side].all,
                            (_, Some(t)) => &t[side],
                            (_, None) => &self.dummy,
                        }
                    }
                    Source::Depth => &targets.depth,
                    Source::WaterMask => targets.water_mask.as_ref().map_or(&self.dummy, |m| &m.1),
                    Source::ModDepth(idx) => targets
                        .mod_depths
                        .get(idx)
                        .and_then(Option::as_ref)
                        .map_or(&self.dummy, |(_, view)| view),
                    // Before translucent terrain the two are the same.
                    Source::Depth1 => match &targets.depth1 {
                        Some(d)
                            if matches!(
                                pass.group,
                                Group::Deferred
                                    | Group::Composite
                                    | Group::Final
                                    | Group::Translucent
                            ) =>
                        {
                            &d.1
                        }
                        _ => &targets.depth,
                    },
                    Source::Depth2 => match &targets.depth2 {
                        Some(d)
                            if matches!(
                                pass.group,
                                Group::Deferred
                                    | Group::Composite
                                    | Group::Final
                                    | Group::Translucent
                            ) =>
                        {
                            &d.1
                        }
                        _ => match &targets.depth1 {
                            Some(d)
                                if matches!(
                                    pass.group,
                                    Group::Deferred
                                        | Group::Composite
                                        | Group::Final
                                        | Group::Translucent
                                ) =>
                            {
                                &d.1
                            }
                            _ => &targets.depth,
                        },
                    },
                    Source::Noise => &self.noise,
                    Source::Dummy if s.dimension == wgpu::TextureViewDimension::D3 => {
                        &self.dummy_3d
                    }
                    Source::Dummy if s.dimension == wgpu::TextureViewDimension::D1 => {
                        &self.dummy_1d
                    }
                    Source::Normals if pass.paged => {
                        self.paged_maps[0].as_ref().unwrap_or(&self.dummy_normal)
                    }
                    Source::Specular if pass.paged => {
                        self.paged_maps[1].as_ref().unwrap_or(&self.dummy_black)
                    }
                    Source::Normals => self
                        .material_maps
                        .as_ref()
                        .filter(|_| pass.material_maps)
                        .map_or(&self.dummy_normal, |maps| &maps[0]),
                    Source::Specular => self
                        .material_maps
                        .as_ref()
                        .filter(|_| pass.material_maps)
                        .map_or(&self.dummy_black, |maps| &maps[1]),
                    Source::Dummy => &self.dummy,
                    Source::Image(k) if pass.image_copies & 1 << k != 0 => {
                        self.images[k].copy.as_ref().unwrap_or(&self.dummy)
                    }
                    Source::Image(k) => self.images[k].view.as_ref().unwrap_or(&self.dummy),
                    Source::Custom { index, .. } => match &self.textures[index].image {
                        pack_textures::Image::View(v) => v,
                        _ => &self.dummy,
                    },
                    Source::Shadow => &self.shadow.0,
                    Source::Atlas => pass
                        .atlas
                        .as_ref()
                        .or(self.atlas.as_ref())
                        .unwrap_or(&self.dummy),
                    Source::Lightmap => &self.lightmap,
                };
                let sampler = match SamplerKind::of(s.source, s.filtering) {
                    SamplerKind::Linear => &self.linear,
                    SamplerKind::Nearest => &self.nearest,
                    SamplerKind::Repeat => &self.repeat,
                    SamplerKind::NearestRepeat => &self.nearest_repeat,
                    SamplerKind::Atlas => &self.atlas_sampler,
                    SamplerKind::Buffer => &self.buffer_sampler,
                    SamplerKind::Comparison => shadow.map_or(&self.shadow.1, |t| &t.comparison),
                };
                entries.push(wgpu::BindGroupEntry {
                    binding: s.binding,
                    resource: wgpu::BindingResource::TextureView(texture),
                });
                if s.sampler == s.binding + 1 {
                    entries.push(wgpu::BindGroupEntry {
                        binding: s.sampler,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    });
                }
            }
            // An image is the side its buffer's sampler reads.
            for &(binding, image) in &pass.images {
                let view = match image {
                    Image::Color(i) => {
                        let side = usize::from(key & 1 << i != 0);
                        targets.color[i].as_ref().map_or(&self.dummy, |t| &t[side])
                    }
                    Image::Shadow(i) => shadow
                        .and_then(|t| t.color(i, false))
                        .unwrap_or(&self.dummy),
                    Image::ShadowBefore(i) => shadow
                        .and_then(|t| t.scratch[i].as_ref())
                        .unwrap_or(&self.dummy),
                    Image::Custom(k) => self.images[k].view.as_ref().unwrap_or(&self.dummy),
                    Image::ColorBefore(i) => targets.scratch[i].as_ref().unwrap_or(&self.dummy),
                    Image::CustomBefore(k) => self.images[k].before.as_ref().unwrap_or(&self.dummy),
                    Image::StandIn(format, dimension) => {
                        pack_images::stand_in(&self.stand_ins, format, dimension)
                            .map_or(&self.dummy, |s| &s.view)
                    }
                };
                entries.push(wgpu::BindGroupEntry {
                    binding,
                    resource: wgpu::BindingResource::TextureView(view),
                });
            }
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(&pass.name),
                layout: &pass.layout,
                entries: &entries,
            })
        });
        group.clone()
    }

    /// Dispatches compute pass `pass` over a target of `size`.
    pub(super) fn dispatch(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pass: &mut Pass,
        size: [u32; 2],
    ) {
        let Pipeline::Compute {
            pipeline,
            groups,
            render,
            local,
            indirect,
        } = &pass.pipeline
        else {
            return;
        };
        let pipeline = pipeline.get().expect("compiled with its pack");
        let groups = groups.unwrap_or_else(|| {
            let n = |k: usize| (size[k] as f32 * render[k] / local[k] as f32).ceil() as u32;
            [n(0), n(1), 1]
        });
        let (pipeline, groups) = (pipeline.clone(), groups);
        // wgpu panics on a dispatch over its limit. The translator reshapes a large
        // `workGroups`; a `workGroupsRender` that large is not run.
        let most = device.limits().max_compute_workgroups_per_dimension;
        if indirect.is_none() && groups.iter().any(|&n| n > most) {
            log::warn!(
                "shader pack: {}: {groups:?} work groups is over {most} per dimension; not run",
                pass.name
            );
            return;
        }
        if let Some(indirect) = indirect {
            let request = indirect.request;
            let Some(source) = self.buffers.indirect_source(request.buffer, request.offset) else {
                log::warn!(
                    "shader pack: {}: indirect argument range is outside buffer {}; not run",
                    pass.name,
                    request.buffer
                );
                return;
            };
            indirect.prepare(encoder, source);
        }
        for image in (0..self.images.len()).filter(|k| pass.snapshots & 1 << k != 0) {
            pack_images::snapshot(encoder, &self.images[image]);
        }
        let group = self.bind(device, queue, encoder, pass, size);
        let mut cp = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(&pass.name),
            timestamp_writes: self
                .timing
                .as_mut()
                .and_then(|t| t.compute_writes(&format!("{} (compute)", pass.name))),
        });
        cp.set_pipeline(&pipeline);
        cp.set_bind_group(0, &group, &[]);
        if pass.buffers
            && let Some(g) = &self.buffers.group
        {
            cp.set_bind_group(4, g, &[]);
        }
        if let Pipeline::Compute {
            indirect: Some(indirect),
            ..
        } = &pass.pipeline
        {
            cp.dispatch_workgroups_indirect(&indirect.arguments, 0);
        } else {
            cp.dispatch_workgroups(groups[0], groups[1], groups[2]);
        }
        drop(cp);
        self.mips_valid &= !pass.written;
    }

    /// A render pass into the buffers `pass` writes, in place, tested against the world's depth.
    pub(super) fn begin<'e>(
        &mut self,
        encoder: &'e mut wgpu::CommandEncoder,
        pass: &Pass,
    ) -> wgpu::RenderPass<'e> {
        self.begin_with(encoder, pass, false, None)
    }

    /// `begin`, or with `water_mask` into the water patches' depth instead of the frame's.
    pub(super) fn begin_with<'e>(
        &mut self,
        encoder: &'e mut wgpu::CommandEncoder,
        pass: &Pass,
        water_mask: bool,
        aux_depth: Option<usize>,
    ) -> wgpu::RenderPass<'e> {
        self.begin_labelled(encoder, pass, &pass.name, water_mask, aux_depth)
    }

    pub(super) fn begin_labelled<'e>(
        &mut self,
        encoder: &'e mut wgpu::CommandEncoder,
        pass: &Pass,
        label: &str,
        water_mask: bool,
        aux_depth: Option<usize>,
    ) -> wgpu::RenderPass<'e> {
        let targets = self.targets.as_ref().expect("resized");
        let load = wgpu::Operations {
            load: wgpu::LoadOp::Load,
            store: wgpu::StoreOp::Store,
        };
        // The shadow pass draws into the shadow buffers and the shadow map, the frame's first
        // one clearing them.
        let (depth_ops, shadow_ops) = match &mut self.shadow_targets {
            Some(s) if pass.group.shadow() => s.clear_ops(pass.writes.iter().map(|w| w.1)),
            _ => (crate::gfx::pack_shadow::load(), [load; SHADOW_COLORS]),
        };
        let shadow = self.shadow_targets.as_ref().filter(|_| pass.group.shadow());
        let mut attachments: SmallVec<[Option<wgpu::RenderPassColorAttachment>; BUFFERS]> =
            SmallVec::new();
        for &(location, buffer) in &pass.writes {
            let l = location as usize;
            if attachments.len() <= l {
                attachments.resize(l + 1, None);
            }
            attachments[l] = match shadow {
                Some(s) => s
                    .color(buffer, false)
                    .and_then(|v| attach(v, shadow_ops.get(buffer).copied().unwrap_or(load))),
                None => targets.color[buffer]
                    .as_ref()
                    .and_then(|t| attach(&t[usize::from(self.main & 1 << buffer != 0)], load)),
            };
        }
        let timestamp_writes = self.timing.as_mut().and_then(|t| t.writes(label));
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &attachments,
            timestamp_writes,
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: match &targets.water_mask {
                    Some((_, view)) if water_mask => view,
                    _ => match aux_depth {
                        Some(idx) => {
                            &targets.mod_depths[idx]
                                .as_ref()
                                .expect("allocated mod attachment")
                                .1
                        }
                        None => shadow.map_or(&targets.depth, |s| &s.depth.1),
                    },
                },
                depth_ops: Some(depth_ops),
                stencil_ops: None,
            }),
            ..Default::default()
        })
    }

    /// A depth-only render pass into the frame's depth buffer (loading existing world/sky depth),
    /// for a kill-sliced terrain depth pre-pass (`Pass::depth_prepass`).
    pub(super) fn begin_depth_only<'e>(
        &mut self,
        encoder: &'e mut wgpu::CommandEncoder,
        label: &str,
    ) -> wgpu::RenderPass<'e> {
        let targets = self.targets.as_ref().expect("resized");
        let timestamp_writes = self.timing.as_mut().and_then(|t| t.writes(label));
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            timestamp_writes,
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &targets.depth,
                depth_ops: Some(crate::gfx::pack_shadow::load()),
                stencil_ops: None,
            }),
            ..Default::default()
        })
    }

    /// Terrain (or, `translucent`, translucent terrain) with the pack's program; `draw` issues
    /// the game's draws. Solid terrain in two parts draws the opaque part first, sharing one
    /// render pass whenever attachments match without a read-after-write or storage hazard so
    /// tiled GPUs keep colour and depth on-chip between them.
    pub(super) fn draw_terrain(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        list: TerrainList,
        draw: &mut TerrainDraw<'_>,
    ) {
        #[cfg(test)]
        if list == TerrainList::Solid {
            self.recorded_solid_terrain_passes.clear();
        } else if list == TerrainList::ShadowSolid {
            self.recorded_shadow_terrain_passes.clear();
        }
        if list == TerrainList::Solid && self.split_terrain() {
            if let (Some(solid), Some(cutout)) = (&self.terrain, &self.terrain_cutout)
                && can_share_terrain_pass(solid, cutout)
            {
                let mut solid = self.terrain.take().expect("checked");
                let mut cutout = self.terrain_cutout.take().expect("checked");
                let solid_group = self.bind(device, queue, encoder, &mut solid, size);
                let cutout_group = self.bind(device, queue, encoder, &mut cutout, size);
                let shared_label = self.shared_terrain_label.take();
                let label = shared_label.as_deref().unwrap_or(solid.name.as_str());
                let stages: SmallVec<[(&wgpu::RenderPipeline, &wgpu::RenderPipeline, bool); 2]> =
                    match (
                        solid
                            .depth_prepass_pipelines()
                            .filter(|_| self.prepass_on()),
                        cutout
                            .depth_prepass_pipelines()
                            .filter(|_| self.prepass_on()),
                    ) {
                        (Some((sp, ss)), Some((cp, cs))) => {
                            smallvec::smallvec![(sp, cp, true), (ss, cs, false)]
                        }
                        _ => smallvec::smallvec![(solid.render(), cutout.render(), false)],
                    };
                for (solid_pso, cutout_pso, depth_only) in stages {
                    let mut rp = if depth_only {
                        self.begin_depth_only(encoder, label)
                    } else {
                        #[cfg(test)]
                        self.recorded_solid_terrain_passes.push(label.to_owned());
                        self.begin_labelled(encoder, &solid, label, false, None)
                    };
                    self.encode_terrain_pass(
                        &mut rp,
                        &solid,
                        solid_pso,
                        &solid_group,
                        TerrainList::SolidOpaque,
                        draw,
                    );
                    self.encode_terrain_pass(
                        &mut rp,
                        &cutout,
                        cutout_pso,
                        &cutout_group,
                        TerrainList::SolidCutout,
                        draw,
                    );
                }
                self.shared_terrain_label = shared_label;
                self.mips_valid &= !(solid.written | cutout.written);
                self.terrain = Some(solid);
                self.terrain_cutout = Some(cutout);
                return;
            }
            for part in [TerrainList::SolidOpaque, TerrainList::SolidCutout] {
                self.draw_terrain_part(device, queue, encoder, size, part, draw);
            }
        } else if list == TerrainList::ShadowSolid && self.split_shadow_terrain() {
            if let (Some(solid), Some(cutout)) = (&self.shadow_terrain, &self.shadow_terrain_cutout)
                && can_share_terrain_pass(solid, cutout)
            {
                let mut solid = self.shadow_terrain.take().expect("checked");
                let mut cutout = self.shadow_terrain_cutout.take().expect("checked");
                let solid_group = self.bind(device, queue, encoder, &mut solid, size);
                let cutout_group = self.bind(device, queue, encoder, &mut cutout, size);
                let shared_label = self.shared_shadow_terrain_label.take();
                let label = shared_label.as_deref().unwrap_or(solid.name.as_str());
                {
                    let mut rp = self.begin_labelled(encoder, &solid, label, false, None);
                    #[cfg(test)]
                    self.recorded_shadow_terrain_passes.push(label.to_owned());
                    self.encode_terrain_pass(
                        &mut rp,
                        &solid,
                        solid.render(),
                        &solid_group,
                        TerrainList::ShadowSolidOpaque,
                        draw,
                    );
                    self.encode_terrain_pass(
                        &mut rp,
                        &cutout,
                        cutout.render(),
                        &cutout_group,
                        TerrainList::ShadowSolidCutout,
                        draw,
                    );
                }
                self.shared_shadow_terrain_label = shared_label;
                self.shadow_terrain = Some(solid);
                self.shadow_terrain_cutout = Some(cutout);
                return;
            }
            for part in [
                TerrainList::ShadowSolidOpaque,
                TerrainList::ShadowSolidCutout,
            ] {
                self.draw_terrain_part(device, queue, encoder, size, part, draw);
            }
        } else {
            self.draw_terrain_part(device, queue, encoder, size, list, draw);
        }
    }

    /// Whether solid terrain draws in two parts, each with a program of its own that leaves out
    /// the other part's quads: the game then gives each part's program only that part's draws
    /// (`TerrainList::SolidOpaque`, `TerrainList::SolidCutout`), instead of every solid draw to
    /// both.
    pub fn split_terrain(&self) -> bool {
        self.terrain_cutout.is_some()
    }

    /// Whether solid shadow terrain draws in two parts (`TerrainList::ShadowSolidOpaque`,
    /// `TerrainList::ShadowSolidCutout`).
    pub fn split_shadow_terrain(&self) -> bool {
        self.shadow_terrain_cutout.is_some()
    }

    /// The pass that draws `list`.
    pub(super) fn terrain_slot(&mut self, list: TerrainList) -> &mut Option<Pass> {
        match list {
            TerrainList::Solid | TerrainList::SolidOpaque => &mut self.terrain,
            TerrainList::SolidCutout => &mut self.terrain_cutout,
            TerrainList::Translucent => &mut self.water,
            TerrainList::ShadowSolid | TerrainList::ShadowSolidOpaque => &mut self.shadow_terrain,
            TerrainList::ShadowSolidCutout => &mut self.shadow_terrain_cutout,
            TerrainList::ShadowTranslucent => &mut self.shadow_water,
        }
    }

    pub(super) fn encode_terrain_pass<'a>(
        &mut self,
        rp: &mut wgpu::RenderPass<'a>,
        pass: &'a Pass,
        pipeline: &'a wgpu::RenderPipeline,
        group: &'a wgpu::BindGroup,
        list: TerrainList,
        draw: &mut TerrainDraw<'_>,
    ) {
        rp.set_pipeline(pipeline);
        pass.bind_render_groups(rp, group, &self.buffers);
        if pass.draw {
            let stage = if list.translucent() {
                "TERRAIN_TRANSLUCENT"
            } else {
                "TERRAIN_SOLID"
            };
            self.draws.bind(rp, stage);
        }
        let (groups, ids) = (&self.page_groups, pass.ids);
        let page = |rp: &mut wgpu::RenderPass<'_>, page: u32| {
            if let Some((_, _, group)) = groups.get(&page).filter(|_| ids) {
                rp.set_bind_group(3, group, &[]);
            }
        };
        let geometry = self
            .indices
            .as_ref()
            .filter(|_| pass.geometry > 0)
            .map(|indices| (pass.geometry, indices));
        draw(rp, list, &page, geometry, &mut self.geometry_indices);
    }

    /// Whether terrain that compiled a depth pre-pass takes it this frame.
    fn prepass_on(&self) -> bool {
        self.prepass_tune.as_ref().is_none_or(|tune| tune.on())
    }

    pub(super) fn draw_terrain_part(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        list: TerrainList,
        draw: &mut TerrainDraw<'_>,
    ) {
        let Some(mut pass) = self.terrain_slot(list).take() else {
            return;
        };
        let group = self.bind(device, queue, encoder, &mut pass, size);
        let stages: SmallVec<[(&wgpu::RenderPipeline, bool); 2]> =
            match (!list.translucent() && !pass.group.shadow() && self.prepass_on())
                .then(|| pass.depth_prepass_pipelines())
                .flatten()
            {
                Some((prepass_pso, shaded_pso)) => {
                    smallvec::smallvec![(prepass_pso, true), (shaded_pso, false)]
                }
                None => smallvec::smallvec![(pass.render(), false)],
            };
        for (pipeline, depth_only) in stages {
            let mut rp = if depth_only {
                self.begin_depth_only(encoder, &pass.name)
            } else {
                #[cfg(test)]
                if list.solid() {
                    self.recorded_solid_terrain_passes.push(pass.name.clone());
                } else if list.shadow_solid() {
                    self.recorded_shadow_terrain_passes.push(pass.name.clone());
                }
                self.begin(encoder, &pass)
            };
            self.encode_terrain_pass(&mut rp, &pass, pipeline, &group, list, draw);
        }
        if !pass.group.shadow() {
            self.mips_valid &= !pass.written;
        }
        *self.terrain_slot(list) = Some(pass);
    }

    /// Whether the terrain and terrain-cutout passes compiled active depth pre-pass pairs.
    #[cfg(test)]
    pub(in crate::gfx) fn terrain_depth_prepass_active(&self) -> (bool, bool) {
        (
            self.terrain
                .as_ref()
                .is_some_and(|p| p.depth_prepass_pipelines().is_some()),
            self.terrain_cutout
                .as_ref()
                .is_some_and(|p| p.depth_prepass_pipelines().is_some()),
        )
    }

    pub(super) fn entity_in_phase(program: usize, late: bool, phase: EntityPhase) -> bool {
        use crate::gfx::pack_entities::{BEAM, TRANSLUCENT};
        // `LevelRenderer.executeClassicTransparency`: translucent entities, then terrain.
        let pre_water = matches!(program, BEAM | TRANSLUCENT);
        match phase {
            EntityPhase::Early => !late,
            EntityPhase::PreWater => late && pre_water,
            EntityPhase::Late => late && !pre_water,
        }
    }

    /// Entities, block entities, translucent entity parts and particles with the pack's
    /// programs, those drawn before deferred (`Early`), between deferred and translucent terrain
    /// (`PreWater`), or after translucent terrain (`Late`): each run `prepare_entities` kept
    /// is one draw with its own `entityId` or `blockEntityId` and `entityColor`.
    pub(super) fn draw_entities(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        phase: EntityPhase,
    ) {
        let Some(mut entities) = self.entities.take() else {
            return;
        };
        let geometry = &entities.geometry;
        for (program, pass) in entities.passes.iter_mut().enumerate() {
            let Some(pass) = pass
                .as_mut()
                .filter(|_| Self::entity_in_phase(program, entities.late[program], phase))
            else {
                continue;
            };
            let mut draws = geometry
                .draws
                .iter()
                .filter(|d| d.pack && d.program == program && !d.water_mask && !d.no_depth_write)
                .peekable();
            // The beams' glow after their cores, without depth writes: what lies behind it
            // still draws later, and the core keeps its depth (`RenderTypes.beaconBeam`). Banner
            // patterns likewise after the flags (`RenderTypes.bannerPattern`).
            let glows: Vec<_> = (geometry.draws.iter())
                .filter(|d| d.pack && d.program == program && d.no_depth_write)
                .collect();
            let masks: Vec<_> = (geometry.draws.iter())
                .filter(|d| d.pack && d.program == program && d.water_mask)
                .collect();
            if draws.peek().is_none() && glows.is_empty() {
                continue;
            }
            let group = self.bind(device, queue, encoder, pass, size);
            let portal_group = self.portal_group(
                device,
                queue,
                encoder,
                pass,
                size,
                geometry
                    .draws
                    .iter()
                    .any(|d| d.pack && d.program == program && d.portal),
            );
            {
                let mut rp = self.begin(encoder, pass);
                rp.set_pipeline(pass.render());
                pass.bind_render_groups(&mut rp, &group, &self.buffers);
                rp.set_bind_group(1, &geometry.table_group, &[]);
                rp.set_vertex_buffer(0, geometry.vertices());
                rp.set_index_buffer(geometry.indices.slice(..), wgpu::IndexFormat::Uint32);
                let mut on_offset = false;
                let mut on_portal = false;
                for d in draws {
                    if let Some(offset) = &pass.text_offset
                        && d.text_offset != on_offset
                    {
                        rp.set_pipeline(if d.text_offset {
                            offset.get().expect("compiled block text")
                        } else {
                            pass.render()
                        });
                        on_offset = d.text_offset;
                    }
                    if let Some(portal) = &portal_group
                        && d.portal != on_portal
                    {
                        rp.set_bind_group(0, if d.portal { portal } else { &group }, &[]);
                        on_portal = d.portal;
                    }
                    if pass.draw {
                        rp.set_bind_group(2, &geometry.group, &[geometry.offset(d.slot)]);
                    }
                    rp.draw_indexed(0..d.quads * 6, d.base as i32, 0..1);
                }
                if !glows.is_empty() {
                    if on_portal {
                        rp.set_bind_group(0, &group, &[]);
                    }
                    let glow = pass.no_depth_write.as_ref().and_then(|p| p.get());
                    rp.set_pipeline(glow.unwrap_or_else(|| pass.render()));
                    for d in &glows {
                        if pass.draw {
                            rp.set_bind_group(2, &geometry.group, &[geometry.offset(d.slot)]);
                        }
                        rp.draw_indexed(0..d.quads * 6, d.base as i32, 0..1);
                    }
                }
            }
            // The boats' water patches, depth only, into their own depth: translucent terrain
            // discards what lies behind them, and the frame's depth stays the pack's.
            if let Some(mask) = pass.water_mask.as_ref().and_then(|m| m.get())
                && !masks.is_empty()
                && self
                    .targets
                    .as_ref()
                    .is_some_and(|t| t.water_mask.is_some())
            {
                let mut rp = self.begin_with(encoder, pass, true, None);
                rp.set_pipeline(mask);
                pass.bind_render_groups(&mut rp, &group, &self.buffers);
                rp.set_bind_group(1, &geometry.table_group, &[]);
                rp.set_vertex_buffer(0, geometry.vertices());
                rp.set_index_buffer(geometry.indices.slice(..), wgpu::IndexFormat::Uint32);
                for d in &masks {
                    if pass.draw {
                        rp.set_bind_group(2, &geometry.group, &[geometry.offset(d.slot)]);
                    }
                    rp.draw_indexed(0..d.quads * 6, d.base as i32, 0..1);
                }
                drop(rp);
                self.water_mask_dirty = true;
            }
            self.mips_valid &= !pass.written;
        }
        self.entities = Some(entities);
    }

    /// End portal faces bind `end_portal.png` as the atlas, a texture of its own, so packs that
    /// wrap it with their own coordinates sample the portal sprite only. `None` when no portal
    /// face draws in this pass.
    pub(super) fn portal_group(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pass: &mut Pass,
        size: [u32; 2],
        wanted: bool,
    ) -> Option<wgpu::BindGroup> {
        let atlas = pass.atlas.clone().or_else(|| self.atlas.clone())?;
        if !wanted || self.portal_rect[2] <= 0.0 {
            return None;
        }
        if self
            .portal_texture
            .as_ref()
            .is_none_or(|(rect, _)| *rect != self.portal_rect)
        {
            let view = crate::gfx::pack_weather::copy_sprite(
                device,
                encoder,
                atlas.texture(),
                self.portal_rect,
            );
            self.portal_texture = Some((self.portal_rect, view));
            pass.portal_groups.clear();
        }
        // `bind` caches groups by a key without the atlas and uploads uniforms into `pass.ubo`:
        // portal groups keep a cache and UBO of their own, swapped in with the texture so entity
        // draws in the same render pass keep the shared atlas's `atlasSize`.
        let view = self.portal_texture.as_ref().map(|p| p.1.clone());
        let saved_atlas = std::mem::replace(&mut pass.atlas, view);
        let (portal_ubo, portal_uploaded) = pass.portal_ubo.take().unwrap_or_else(|| {
            (
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&pass.name),
                    size: pass.ubo.size(),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                UploadCache::new(),
            )
        });
        let saved_ubo = std::mem::replace(&mut pass.ubo, portal_ubo);
        let saved_uploaded = std::mem::replace(&mut pass.uploaded_block, portal_uploaded);
        let groups = std::mem::replace(&mut pass.groups, std::mem::take(&mut pass.portal_groups));
        let group = self.bind(device, queue, encoder, pass, size);
        pass.portal_groups = std::mem::replace(&mut pass.groups, groups);
        let portal_uploaded = std::mem::replace(&mut pass.uploaded_block, saved_uploaded);
        let portal_ubo = std::mem::replace(&mut pass.ubo, saved_ubo);
        pass.portal_ubo = Some((portal_ubo, portal_uploaded));
        pass.atlas = saved_atlas;
        Some(group)
    }

    /// Entities and block entities into the shadow map, each run with the per-draw uniforms
    /// of its gbuffers draw (2.4): opaque, so before the `shadowtex1` copy.
    pub(super) fn draw_shadow_entities(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
    ) {
        let Some(mut entities) = self.entities.take() else {
            return;
        };
        let geometry = &entities.geometry;
        for (program, pass) in entities.shadow.iter_mut().enumerate() {
            let Some(pass) = pass else {
                continue;
            };
            let mut draws = (geometry.draws.iter())
                .filter(|d| {
                    d.shadow && crate::gfx::pack_entities::shadow_program(d.program) == program
                })
                .peekable();
            if draws.peek().is_none() {
                continue;
            }
            let group = self.bind(device, queue, encoder, pass, size);
            let portal_group = self.portal_group(
                device,
                queue,
                encoder,
                pass,
                size,
                (geometry.draws.iter()).any(|d| {
                    d.shadow
                        && crate::gfx::pack_entities::shadow_program(d.program) == program
                        && d.portal
                }),
            );
            let mut on_portal = false;
            let mut rp = self.begin(encoder, pass);
            rp.set_pipeline(pass.render());
            pass.bind_render_groups(&mut rp, &group, &self.buffers);
            rp.set_bind_group(1, &geometry.table_group, &[]);
            rp.set_vertex_buffer(0, geometry.vertices());
            rp.set_index_buffer(geometry.indices.slice(..), wgpu::IndexFormat::Uint32);
            for d in draws {
                if let Some(portal) = &portal_group
                    && d.portal != on_portal
                {
                    rp.set_bind_group(0, if d.portal { portal } else { &group }, &[]);
                    on_portal = d.portal;
                }
                if pass.draw {
                    rp.set_bind_group(2, &geometry.group, &[geometry.offset(d.slot)]);
                }
                if pass.geometry > 0 {
                    // A geometry stage reads its vertices itself: corner `c` of the run is
                    // vertex `c` past the run's first quad's six (`geometry_inputs`), one
                    // instance per triangle the stage can emit.
                    let first = d.base / 4 * 6;
                    rp.draw(first..first + d.quads * 6, 0..pass.geometry);
                } else {
                    rp.draw_indexed(0..d.quads * 6, d.base as i32, 0..1);
                }
            }
        }
        self.entities = Some(entities);
    }

    /// The sky, when it shows, then terrain, entities and block entities.
    pub(super) fn draw_opaque(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue),
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        frame: &crate::gfx::Frame,
        terrain: &mut TerrainDraw<'_>,
        mod_primitives: Option<&crate::gfx::world_primitives::WorldPrimitives>,
    ) {
        let (device, queue) = gpu;
        if crate::gfx::sky_visible(frame) || crate::gfx::end_fog_sky(frame) {
            self.draw_sky(device, queue, encoder, size, frame);
        }
        self.draw_mod_slot(
            device,
            queue,
            encoder,
            size,
            horizon_shaders::ModPassSlot::AfterSky,
            mod_primitives,
        );
        self.draw_world_boundary(encoder, WorldBoundary::Sky, mod_primitives);
        self.draw_terrain(device, queue, encoder, size, TerrainList::Solid, terrain);
        self.draw_entities(device, queue, encoder, size, EntityPhase::Early);
        self.draw_lines(device, queue, encoder, size);
        self.draw_clouds(device, queue, encoder, size);
        self.draw_mod_slot(
            device,
            queue,
            encoder,
            size,
            horizon_shaders::ModPassSlot::AfterOpaqueGbuffers,
            mod_primitives,
        );
        self.draw_world_boundary(encoder, WorldBoundary::OpaqueBlocks, mod_primitives);
        // Only depth2 excludes the opaque first-person hand.
        if let Some(t) = &self.targets
            && let Some((copy, _)) = &t.depth2
        {
            encoder.copy_texture_to_texture(
                t.depth_texture.as_image_copy(),
                copy.as_image_copy(),
                t.depth_texture.size(),
            );
        }
        self.draw_hand(device, queue, encoder, size, frame);
        // Depth1 includes that hand, but still precedes translucent terrain.
        if let Some(t) = &self.targets
            && let Some((copy, _)) = &t.depth1
        {
            encoder.copy_texture_to_texture(
                t.depth_texture.as_image_copy(),
                copy.as_image_copy(),
                t.depth_texture.size(),
            );
        }
    }

    /// The first-person hand and held items, with `gbuffers_hand` at the hand's projection.
    pub(super) fn draw_hand(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        frame: &crate::gfx::Frame,
    ) {
        let Some((mut pass, mut geometry)) = self.hand.take() else {
            return;
        };
        // The hand draws through `gbufferModelView`, which holds the nausea spin the world
        // turns with; the hand doesn't (as vanilla's), so its projection takes the spin out.
        let unspin = frame.bob * frame.spin.inverse() * frame.bob.inverse();
        let projection = crate::gfx::pack_hand::projection(
            frame.hand_fov_degrees,
            size[0] as f32 / size[1].max(1) as f32,
            frame.depth_far,
        ) * unspin;
        geometry.prepare(device, queue, frame.hand, frame.hand_items, projection);
        if geometry.quads > 0 {
            let group = self.bind(device, queue, encoder, &mut pass, size);
            {
                let mut rp = self.begin(encoder, &pass);
                rp.set_pipeline(pass.render());
                pass.bind_render_groups(&mut rp, &group, &self.buffers);
                rp.set_bind_group(1, &geometry.group, &[]);
                rp.set_vertex_buffer(0, geometry.vertices());
                rp.set_index_buffer(geometry.indices.slice(..), wgpu::IndexFormat::Uint32);
                // The arm and each held item: their own `currentRenderedItemId`. Translucent
                // quads wait for `gbuffers_hand_water` when the pack has one.
                let late = self.hand_water.is_some();
                let runs = geometry
                    .runs
                    .iter()
                    .chain(geometry.translucent_runs.iter().filter(|_| !late));
                for &(first, quads, offset) in runs {
                    if pass.draw {
                        rp.set_bind_group(2, &geometry.slot_group, &[offset]);
                    }
                    rp.draw_indexed(first * 6..(first + quads) * 6, 0, 0..1);
                }
            }
            self.mips_valid &= !pass.written;
        }
        self.hand = Some((pass, geometry));
    }

    /// The pack's `sunPathRotation` in degrees: how far it turns the sky's bodies' path.
    pub fn sun_path_rotation(&self) -> f32 {
        self.uniforms.shadow.sun_path_rotation
    }

    /// `depthtex0` as the last frame left it: GL's rows and depth (`pack_primitives`).
    pub fn depth_texture(&self) -> Option<&wgpu::Texture> {
        self.targets.as_ref().map(|t| &t.depth_texture)
    }

    /// Whether `depthtex0` holds the scene's depth. A pack that draws no geometry and reads
    /// no depth never writes it.
    pub fn writes_depth(&self) -> bool {
        self.blit_depth
    }

    /// Whether the pack draws the first-person hand itself.
    pub fn has_hand(&self) -> bool {
        self.hand.is_some()
    }

    /// The clouds `set_clouds` gave for this frame, with `gbuffers_clouds`.
    pub(super) fn draw_clouds(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
    ) {
        // The pass stays for later frames when this one has no clouds.
        let Some(clouds) = self.cloud_draw.take() else {
            return;
        };
        let Some(mut pass) = self.clouds.take() else {
            return;
        };
        let group = self.bind(device, queue, encoder, &mut pass, size);
        {
            let mut rp = self.begin(encoder, &pass);
            rp.set_pipeline(pass.render());
            pass.bind_render_groups(&mut rp, &group, &self.buffers);
            rp.set_bind_group(1, &clouds.group, &[]);
            if pass.draw {
                self.draws.bind(&mut rp, "CLOUDS");
            }
            rp.set_vertex_buffer(0, clouds.vertices.slice(..));
            rp.set_index_buffer(clouds.indices.slice(..), wgpu::IndexFormat::Uint32);
            rp.draw_indexed(0..clouds.quads * 6, 0, 0..1);
        }
        self.mips_valid &= !pass.written;
        self.clouds = Some(pass);
    }

    /// The block outline `set_lines` gave for this frame, with the pack's lines program.
    pub(super) fn draw_lines(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
    ) {
        // The pass stays for later frames when this one has no outline.
        let Some(lines) = self.line_draw.take() else {
            return;
        };
        let Some(mut pass) = self.lines.take() else {
            return;
        };
        let group = self.bind(device, queue, encoder, &mut pass, size);
        {
            let mut rp = self.begin(encoder, &pass);
            rp.set_pipeline(pass.render());
            pass.bind_render_groups(&mut rp, &group, &self.buffers);
            if pass.draw {
                self.draws.bind(&mut rp, "OUTLINE");
            }
            rp.set_vertex_buffer(0, lines.edges.slice(..));
            rp.draw(0..6, 0..lines.count);
        }
        self.mips_valid &= !pass.written;
        self.lines = Some(pass);
    }

    /// Whether the pack draws the block outline itself.
    pub fn has_lines(&self) -> bool {
        self.lines.is_some()
    }

    /// The block outline to draw this frame (`None`: none).
    pub fn set_lines(&mut self, lines: Option<Lines>) {
        self.line_draw = lines.filter(|l| l.count > 0);
    }

    /// Whether the pack draws the clouds itself (or hides them).
    pub fn has_clouds(&self) -> bool {
        self.hides_clouds
    }

    /// The clouds to draw this frame (`None`: none).
    pub fn set_clouds(&mut self, clouds: Option<Clouds>) {
        self.cloud_draw = clouds.filter(|c| c.quads > 0);
    }

    /// Beacon beams and translucent entities (before water depth writes), translucent terrain,
    /// then the remaining late entity parts.
    pub(super) fn draw_translucent(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        terrain: &mut TerrainDraw<'_>,
        mod_primitives: Option<&crate::gfx::world_primitives::WorldPrimitives>,
    ) {
        for step in TRANSLUCENT_STEPS {
            match step {
                TranslucentStep::PreWaterEntities => {
                    self.draw_entities(device, queue, encoder, size, EntityPhase::PreWater);
                }
                TranslucentStep::WaterTerrain => {
                    self.draw_terrain(
                        device,
                        queue,
                        encoder,
                        size,
                        TerrainList::Translucent,
                        terrain,
                    );
                }
                TranslucentStep::LateEntities => {
                    self.draw_entities(device, queue, encoder, size, EntityPhase::Late);
                }
            }
        }
        self.draw_mod_slot(
            device,
            queue,
            encoder,
            size,
            horizon_shaders::ModPassSlot::AfterTranslucentGbuffers,
            mod_primitives,
        );
        self.draw_world_boundary(encoder, WorldBoundary::TranslucentBlocks, mod_primitives);
        self.draw_hand_water(device, queue, encoder, size);
        self.draw_weather(device, queue, encoder, size);
        self.draw_mod_slot(
            device,
            queue,
            encoder,
            size,
            horizon_shaders::ModPassSlot::AfterWeather,
            mod_primitives,
        );
        self.draw_world_boundary(encoder, WorldBoundary::Weather, mod_primitives);
    }

    /// The hand's translucent quads (uploaded by `draw_hand` this frame), with
    /// `gbuffers_hand_water`.
    pub(super) fn draw_hand_water(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
    ) {
        let Some(mut pass) = self.hand_water.take() else {
            return;
        };
        let hand = self.hand.take();
        if let Some((_, geometry)) = hand
            .as_ref()
            .filter(|(_, g)| g.quads > 0 && !g.translucent_runs.is_empty())
        {
            let group = self.bind(device, queue, encoder, &mut pass, size);
            {
                let mut rp = self.begin(encoder, &pass);
                rp.set_pipeline(pass.render());
                pass.bind_render_groups(&mut rp, &group, &self.buffers);
                rp.set_bind_group(1, &geometry.group, &[]);
                rp.set_vertex_buffer(0, geometry.vertices());
                rp.set_index_buffer(geometry.indices.slice(..), wgpu::IndexFormat::Uint32);
                for &(first, quads, offset) in &geometry.translucent_runs {
                    if pass.draw {
                        rp.set_bind_group(2, &geometry.slot_group, &[offset]);
                    }
                    rp.draw_indexed(first * 6..(first + quads) * 6, 0, 0..1);
                }
            }
            self.mips_valid &= !pass.written;
        }
        self.hand = hand;
        self.hand_water = Some(pass);
    }

    /// The rain, then the snow, `set_weather` gave for this frame, with `gbuffers_weather`.
    pub(super) fn draw_weather(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
    ) {
        // The passes stay for later frames when this one has no rain or snow.
        let Some(weather) = self.weather_draw.take() else {
            return;
        };
        let Some(mut passes) = self.weather.take() else {
            return;
        };
        if weather.generation != self.weather_generation {
            self.weather_generation = weather.generation;
            for (pass, sprite) in passes.iter_mut().zip(&weather.sprites) {
                pass.atlas = sprite.clone();
                pass.groups.clear();
            }
        }
        for (pass, quads) in passes.iter_mut().zip(weather.quads.clone()) {
            if quads.is_empty() {
                continue;
            }
            let group = self.bind(device, queue, encoder, pass, size);
            {
                let mut rp = self.begin(encoder, pass);
                rp.set_pipeline(pass.render());
                pass.bind_render_groups(&mut rp, &group, &self.buffers);
                if pass.draw {
                    self.draws.bind(&mut rp, "RAIN_SNOW");
                }
                rp.set_vertex_buffer(0, weather.vertices.slice(..));
                rp.set_index_buffer(weather.indices.slice(..), wgpu::IndexFormat::Uint32);
                rp.draw_indexed(quads.start * 6..quads.end * 6, 0, 0..1);
            }
            self.mips_valid &= !pass.written;
        }
        self.weather = Some(passes);
    }

    /// Whether the pack draws rain and snow itself.
    pub fn has_weather(&self) -> bool {
        self.weather.is_some()
    }

    /// The rain and snow to draw this frame (`None`: none).
    pub fn set_weather(&mut self, weather: Option<Weather>) {
        self.weather_draw = weather;
    }

    /// This frame's far-tile shadow casters (`shadow_lods_hash` on the cache key).
    pub(in crate::gfx) fn set_shadow_lods_hash(&mut self, hash: u64) {
        self.shadow_lods_hash = hash;
    }

    /// Regenerates the mip chain of buffer `b`'s side that programs read.
    pub(super) fn mipmap(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        b: usize,
        _pass_name: &str,
    ) {
        let (Some(targets), Some(down)) = (&self.targets, self.down.get(&self.formats[b])) else {
            return;
        };
        let Some(mips) = &targets.mips[b] else { return };
        #[cfg(test)]
        self.recorded_mipmaps.push((_pass_name.to_owned(), b));
        let side = &mips[usize::from(self.main & 1 << b != 0)];
        // Timed as one pass per buffer (its first level), so the pass timer shows the chains.
        let label = format!("mipmaps colortex{b}");
        let mut first = true;
        for (attachment, group, even) in &side.levels {
            let timestamp_writes = if std::mem::take(&mut first) {
                self.timing.as_mut().and_then(|t| t.writes(&label))
            } else {
                None
            };
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack mipmap"),
                timestamp_writes,
                color_attachments: &[attach(
                    attachment,
                    wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                )],
                ..Default::default()
            });
            rp.set_pipeline(if *even { &down.even } else { &down.odd });
            rp.set_bind_group(0, group, &[]);
            rp.draw(0..3, 0..1);
        }
    }

    /// Whether the buffers `pass` writes have different sizes at the current render size: then
    /// it is skipped, as one whose `size.buffer` sizes never meet is when the pack loads. Only
    /// a pass writing buffers sized relative to the render size and in pixels can.
    pub(super) fn sizes_differ(&self, pass: &Pass) -> bool {
        let Some(targets) = &self.targets else {
            return false;
        };
        let mut sizes = pass.writes.iter().map(|&(_, b)| targets.sizes[b]);
        let first = sizes.next();
        !pass.group.shadow() && pass.group != Group::Final && sizes.any(|s| Some(s) != first)
    }
}
