use super::*;

impl NativePost {
    /// The group entries of `block_grid_entries`, where the pack reads the blocks.
    pub(in crate::gfx) fn block_group_entries(&self) -> Vec<wgpu::BindGroupEntry<'_>> {
        use horizon_shader_api::stages::{BLOCK_GRID_BINDING, BLOCK_IDS_BINDING};
        (self.blocks.iter())
            .flat_map(|(view, corner)| {
                [
                    wgpu::BindGroupEntry {
                        binding: BLOCK_IDS_BINDING,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: BLOCK_GRID_BINDING,
                        resource: corner.as_entire_binding(),
                    },
                ]
            })
            .collect()
    }
}

pub(super) fn post_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    module: naga::Module,
    constants: &[(String, f64)],
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let present = present_constants(&module, constants);
    let present: Vec<(&str, f64)> = present.iter().map(|(id, v)| (*id, *v)).collect();
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(&crate::gfx::dx12_compiler::module_label(label)),
        source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module)),
    });
    let options = wgpu::PipelineCompilationOptions {
        constants: &present,
        ..Default::default()
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("horizon_vs_post"),
            compilation_options: options.clone(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("horizon_fs_post"),
            compilation_options: options,
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl NativePost {
    /// Pipelines for `stages` (`[[post]]`'s entries in order, then `[[before_world]]`'s; the kept
    /// store runs the compute ones) with the option values `constants`, the last onto `picture`,
    /// and `tonemap` (else Horizon's) onto a screen of `format`. Errors name the pass wgpu
    /// refused.
    #[cfg(test)]
    pub fn new(
        device: &wgpu::Device,
        stages: Vec<CheckedStage>,
        manifest: &horizon_shader_api::Manifest,
        constants: &[(String, f64)],
        format: wgpu::TextureFormat,
        frame: &NativeFrame,
        tonemap: Option<&CheckedStage>,
    ) -> Result<Self, String> {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        Self::new_cancellable(
            device, stages, manifest, constants, format, frame, tonemap, &cancel,
        )
        .map_err(|e| match e {
            crate::gfx::native_pack::BuildError::Refused(reason) => reason,
            crate::gfx::native_pack::BuildError::Cancelled => "cancelled".into(),
        })
    }

    pub(in crate::gfx) fn new_cancellable(
        device: &wgpu::Device,
        stages: Vec<CheckedStage>,
        manifest: &horizon_shader_api::Manifest,
        constants: &[(String, f64)],
        format: wgpu::TextureFormat,
        frame: &NativeFrame,
        tonemap: Option<&CheckedStage>,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Self, crate::gfx::native_pack::BuildError> {
        use crate::gfx::native_pack::BuildError;
        use std::sync::atomic::Ordering;
        let targets = manifest.post_targets();
        let plan = plan(&kept::outputs(manifest, &targets, constants));
        let float = wgpu::TextureSampleType::Float { filterable: true };
        let post_blocks = post_reads_blocks(&stages);
        let mut entries = vec![
            frame_entry(wgpu::ShaderStages::FRAGMENT),
            texture_entry(1, float),
            texture_entry(2, wgpu::TextureSampleType::Depth),
            texture_entry(3, float),
            sampler_entry(4),
            sampler_entry(5),
            texture_entry(6, wgpu::TextureSampleType::Depth),
            comparison_entry(7),
            texture_entry(9, wgpu::TextureSampleType::Depth),
            texture_entry(10, float),
            texture_entry(11, wgpu::TextureSampleType::Uint),
        ];
        let shadow_extras = (0..manifest.shadow.as_ref().map_or(0, |s| s.extra_outputs))
            .map(|index| {
                entries.push(texture_entry(POST_SHADOW_EXTRA_BINDING + index, float));
                // The shadow option may be off while the binding is still declared.
                frame
                    .shadow_map
                    .extras
                    .get(index as usize)
                    .unwrap_or(&frame.shadow_map.color_view)
                    .clone()
            })
            .collect();
        let shadow_sprite = manifest.shadow.as_ref().filter(|s| s.sprite).map(|_| {
            entries.push(texture_entry(POST_SHADOW_SPRITE_BINDING, float));
            // An option can turn the map off while the stage still declares the binding.
            frame
                .shadow_map
                .sprite_view
                .as_ref()
                .unwrap_or(&frame.shadow_map.color_view)
                .clone()
        });
        if manifest.surface_albedo {
            entries.push(texture_entry(
                POST_ALBEDO_BINDING,
                wgpu::TextureSampleType::Uint,
            ));
        }
        if manifest.translucent_surface {
            entries.push(texture_entry(
                POST_TRANSLUCENT_SURFACE_BINDING,
                wgpu::TextureSampleType::Uint,
            ));
        }
        if manifest.post_opaque {
            entries.extend([
                texture_entry(POST_OPAQUE_DEPTH_BINDING, wgpu::TextureSampleType::Depth),
                texture_entry(POST_OPAQUE_COLOR_BINDING, float),
            ]);
        }
        if frame.block_grid.is_some() {
            entries.extend(block_grid_entries());
        }
        if manifest.entity_hand == horizon_shader_api::Hand::Scene {
            entries.push(texture_entry(POST_HAND_MASK_BINDING, float));
        }
        if manifest.motion.is_some() {
            entries.push(texture_entry(MOTION_BINDING, float));
        }
        entries.extend(pack_texture_entries(&frame.textures));
        entries
            .extend((0..targets.len() as u32).map(|j| {
                texture_entry(horizon_shader_api::stages::POST_TARGET_BINDING + j, float)
            }));
        let (stages, kept) =
            kept::chain_cancellable(device, manifest, stages, &entries, constants, cancel)?;
        // The `[[before_world]]` passes' layouts (in `kept`) take the grid from `entries`; the
        // post chain's only where one of its passes reads it.
        entries.retain(|e| post_blocks || !is_block_binding(e.binding));
        let layout = crate::gfx::native_pack::checked(device, || {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Native shader pack post"),
                entries: &entries,
            })
        })?;
        let mut groups: [Option<&wgpu::BindGroupLayout>; GROUP as usize + 1] = Default::default();
        groups[GROUP as usize] = Some(&layout);
        let pipeline_layout = crate::gfx::native_pack::checked(device, || {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Native shader pack post"),
                bind_group_layouts: &groups,
                ..Default::default()
            })
        })?;
        let mut passes = Vec::with_capacity(stages.len());
        for (i, stage) in stages.into_iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(BuildError::Cancelled);
            }
            let target = kept::target(&kept, plan[i].writes);
            let layout = kept::pass(&kept, Some(i)).map_or(&pipeline_layout, |p| &p.pipeline);
            let label = &stage.label;
            let pipeline = crate::gfx::native_pack::checked(device, || {
                post_pipeline(device, label, layout, stage.module, constants, target)
            })
            .map_err(|e| BuildError::Refused(format!("{}: {e}", stage.file)))?;
            passes.push((stage.label, pipeline));
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(BuildError::Cancelled);
        }
        let source = tonemap.map_or_else(
            || StageKind::Tonemap.prelude() + DEFAULT_TONEMAP,
            |s| s.source.clone(),
        ) + &tonemap_entries(tonemap.is_none());
        let file = tonemap.map_or("<tonemap>", |s| s.file.as_str());
        let module = naga::front::wgsl::parse_str(&source)
            .map_err(|e| BuildError::Refused(format!("{file}: {}", e.emit_to_string(&source))))?;
        let present = present_constants(&module, constants);
        let pipeline = crate::gfx::native_pack::checked(device, || {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Tonemap"),
                source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module)),
            });
            let stages = (
                Some(&pipeline_layout),
                "horizon_vs_tonemap",
                "horizon_fs_tonemap",
            );
            fullscreen_pipeline(device, "Tonemap", &module, stages, format, &present)
        })
        .map_err(|e| BuildError::Refused(format!("{file}: {e}")))?;
        // The world can contain coverage in alpha. Even a raw textureLoad of
        // `scene_color` or the first `previous` must see 1, just as after Decoder.
        let direct = frame.linear
            && device
                .features()
                .contains(wgpu::Features::TEXTURE_COMPONENT_SWIZZLE);
        let display = Display {
            decoder: (!direct).then(|| frame.decoder.clone()),
            label: tonemap.map(|s| s.label.clone()),
            tonemap: pipeline,
            scene: None,
            picture: None,
            pre: None,
        };
        let sampler = |label, filter| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(label),
                mag_filter: filter,
                min_filter: filter,
                ..Default::default()
            })
        };
        Ok(Self {
            passes,
            blocks: (frame.block_grid.as_ref()).map(|g| (g.view.clone(), g.corner.clone())),
            layout,
            entries,
            trace: None,
            traced: None,
            textures: frame.textures.clone(),
            frame: frame.buffer.clone(),
            opaque: manifest.post_opaque.then(|| frame.opaque_views()),
            hand_mask: (manifest.entity_hand == horizon_shader_api::Hand::Scene)
                .then(|| frame.hand_mask_view.clone()),
            reads_motion: manifest.motion.is_some(),
            motion: None,
            shadow: (
                frame.shadow_map.view.clone(),
                frame.shadow_map.sampler.clone(),
                frame.shadow_map.translucent_view.clone(),
                frame.shadow_map.color_view.clone(),
            ),
            shadow_extras,
            shadow_sprite,
            linear: sampler("Native shader pack linear", wgpu::FilterMode::Linear),
            nearest: sampler("Native shader pack nearest", wgpu::FilterMode::Nearest),
            targets: None,
            blank: blank_target(device),
            groups: None,
            scales: targets.iter().map(|t| t.1).collect(),
            named: None,
            plan,
            kept,
            format,
            display,
            upscalable: tonemap_lets_taa_upscale(tonemap),
            engine_antialiasing: manifest.engine_antialiasing,
            taa: None,
        })
    }

    /// Whether the pack has `[motion]`, whose guide `set_motion` gives its passes.
    pub fn reads_motion(&self) -> bool {
        self.reads_motion
    }

    /// This frame's motion guide (`WorldPost::motion`); a new one remakes the bind groups.
    pub fn set_motion(&mut self, motion: Option<&wgpu::TextureView>) {
        if self.reads_motion && self.motion.as_ref() != motion {
            self.motion = motion.cloned();
            self.groups = None;
        }
    }

    /// Whether TAA resolves its chain's picture (`Capabilities::chain_resolve`).
    pub fn resolves_chain(&self) -> bool {
        self.engine_antialiasing && self.chain()
    }

    /// Whether TAA resolves this frame's picture, at `size`; before `run_chain`.
    pub(in crate::gfx) fn set_taa(&mut self, taa: Option<[u32; 2]>) {
        self.taa = taa.filter(|_| self.resolves_chain());
    }

    /// After a `run_chain` that TAA resolves (`set_taa`): what its last pass drew, and the
    /// picture TAA's resolve goes onto.
    pub(in crate::gfx) fn taa_source(&self) -> Option<(wgpu::TextureView, wgpu::TextureView)> {
        self.taa?;
        let (pre, picture) = (self.display.pre.as_ref()?, self.display.picture.as_ref()?);
        Some((pre.1.clone(), picture.1.clone()))
    }

    /// Whether the pack has a `[tonemap]` of its own, which replaces Horizon's tone curve.
    pub fn tonemaps(&self) -> bool {
        self.display.label.is_some()
    }

    /// Whether the pack has post passes, the last of which draws the picture; without them
    /// the tonemap reads the decoded world.
    pub fn chain(&self) -> bool {
        !self.passes.is_empty()
    }

    /// Whether its tonemap lets TAA upscale the world (`tonemap_lets_taa_upscale`).
    pub fn upscalable(&self) -> bool {
        self.upscalable
    }

    /// The passes' labels, in order, then the pack's tonemap's.
    pub fn labels(&self) -> Vec<&str> {
        let tonemap = self.display.label.as_deref();
        self.passes
            .iter()
            .map(|(l, _)| l.as_str())
            .chain(tonemap)
            .collect()
    }

    /// Forgets the pack's own targets (`[[post]] output`): made again, blank, on the next frame,
    /// as for a pack just made. Its pipelines stay.
    pub(in crate::gfx) fn reset_history(&mut self) {
        self.named = None;
        self.groups = None;
    }

    /// The world targets were resized. Drop post groups which still bind the old copies.
    pub(in crate::gfx) fn refresh_opaque(&mut self, frame: &NativeFrame) {
        if self.opaque.is_some() {
            self.opaque = Some(frame.opaque_views());
            self.groups = None;
        }
    }

    /// The scene hand's mask was resized. Drop post groups which still bind the old view.
    pub(in crate::gfx) fn refresh_hand_mask(&mut self, frame: &NativeFrame) {
        if self.hand_mask.is_some() {
            self.hand_mask = Some(frame.hand_mask_view.clone());
            self.groups = None;
        }
    }

    /// Makes what the chain draws into and its groups (`make`), where they are missing or of
    /// another size. Without the video memory for them, all of it is dropped and the chain draws
    /// nothing this frame: kept, a texture that found no room would leave its groups invalid, and
    /// a later frame binding them would panic. A later frame makes them again.
    fn prepare(
        &mut self,
        device: &wgpu::Device,
        world: (
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
        ),
        size: [u32; 2],
        display: [u32; 2],
        window: [u32; 2],
        scene: Option<&trace::Traced<'_>>,
    ) {
        let made =
            crate::gfx::frame_targets::made(device, crate::gfx::frame_targets::Kind::Pack, || {
                self.make(device, world, size, display, window, scene)
            });
        if made.is_none() {
            let d = &mut self.display;
            (d.scene, d.picture, d.pre) = (None, None, None);
            (self.named, self.targets, self.groups) = (None, None, None);
        }
    }

    fn make(
        &mut self,
        device: &wgpu::Device,
        world: (
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
        ),
        size: [u32; 2],
        display: [u32; 2],
        window: [u32; 2],
        scene: Option<&trace::Traced<'_>>,
    ) {
        let chain = !self.passes.is_empty();
        // Only a gamma frame without a chain can have a separate engine resolve.
        let d = &mut self.display;
        let direct = d.decoder.is_none();
        let scene_size = if chain || direct { size } else { display };
        if d.scene.as_ref().is_none_or(|(old_size, view)| {
            *old_size != scene_size || (direct && view.texture() != world.0.texture())
        }) {
            let view = if direct {
                world.0.texture().create_view(&wgpu::TextureViewDescriptor {
                    label: Some("Shader API 0.2 linear scene"),
                    usage: Some(wgpu::TextureUsages::TEXTURE_BINDING),
                    swizzle: wgpu::TextureComponentSwizzle {
                        a: wgpu::ComponentSwizzle::One,
                        ..Default::default()
                    },
                    ..Default::default()
                })
            } else {
                intermediate(device, "Shader API 0.2 scene_color", scene_size)
            };
            d.scene = Some((scene_size, view));
            self.groups = None;
        }
        // Where TAA resolves the picture, it is of TAA's size and the last pass draws `pre`.
        let picture_size = self.taa.unwrap_or(window);
        if chain && d.picture.as_ref().is_none_or(|p| p.0 != picture_size) {
            d.picture = Some((
                picture_size,
                intermediate(device, "Shader API 0.2 picture", picture_size),
            ));
            self.groups = None;
        }
        if self.taa.is_none() {
            d.pre = None;
        } else if d.pre.as_ref().is_none_or(|p| p.0 != size) {
            d.pre = Some((
                size,
                intermediate(device, "Shader API 0.2 picture to resolve", size),
            ));
        }
        if !self.scales.is_empty() && self.named.as_ref().is_none_or(|n| n.0 != size) {
            let views = self
                .scales
                .iter()
                .map(|&scale| {
                    let size = scaled(size, scale);
                    device
                        .create_texture(&wgpu::TextureDescriptor {
                            label: Some("Native shader pack target"),
                            size: wgpu::Extent3d {
                                width: size[0],
                                height: size[1],
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: INTERMEDIATE,
                            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                                | wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                            texture_binding_view_dimension: None,
                        })
                        .create_view(&Default::default())
                })
                .collect();
            self.named = Some((size, views));
            self.groups = None;
        }
        let slots = chain_targets(&self.plan);
        if slots > 0 && self.targets.as_ref().is_none_or(|t| t.0 != size) {
            let target = |label| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width: size[0],
                            height: size[1],
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: INTERMEDIATE,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                        texture_binding_view_dimension: None,
                    })
                    .create_view(&Default::default())
            };
            let labels = ["Native shader pack A", "Native shader pack B"];
            let views = labels[..slots].iter().map(|&label| target(label)).collect();
            self.targets = Some((size, views));
            self.groups = None;
        }
        // The scene's TLAS and store are replaced as they grow: groups holding old ones go.
        let traced = self.trace.as_ref().zip(scene);
        let generation = traced.map(|(_, scene)| scene.generation);
        if self
            .groups
            .as_ref()
            .is_some_and(|((color, depth, surface, albedo, translucent), _)| {
                color == world.0
                    && depth == world.1
                    && surface == world.2
                    && albedo == world.3
                    && translucent == world.4
                    && self.traced == generation
            })
        {
            return;
        }
        let blank = self.blank.create_view(&Default::default());
        // The passes read the world decoded.
        let scene = &self.display.scene.as_ref().expect("made above").1;
        let group = |previous: &wgpu::TextureView, pass: Option<usize>, parity| {
            let writes = pass.and_then(|i| self.plan.get(i)).map(|p| p.writes);
            let mut entries = vec![
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.frame.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(scene),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(world.1),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(previous),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&self.linear),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Sampler(&self.nearest),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(&self.shadow.0),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::Sampler(&self.shadow.1),
                },
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: wgpu::BindingResource::TextureView(&self.shadow.2),
                },
                wgpu::BindGroupEntry {
                    binding: 11,
                    resource: wgpu::BindingResource::TextureView(world.2),
                },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: wgpu::BindingResource::TextureView(&self.shadow.3),
                },
            ];
            for (index, view) in self.shadow_extras.iter().enumerate() {
                entries.push(wgpu::BindGroupEntry {
                    binding: POST_SHADOW_EXTRA_BINDING + index as u32,
                    resource: wgpu::BindingResource::TextureView(view),
                });
            }
            if let Some(sprite) = &self.shadow_sprite {
                entries.push(wgpu::BindGroupEntry {
                    binding: POST_SHADOW_SPRITE_BINDING,
                    resource: wgpu::BindingResource::TextureView(sprite),
                });
            }
            if self
                .entries
                .iter()
                .any(|e| e.binding == POST_ALBEDO_BINDING)
            {
                entries.push(wgpu::BindGroupEntry {
                    binding: POST_ALBEDO_BINDING,
                    resource: wgpu::BindingResource::TextureView(world.3),
                });
            }
            if self
                .entries
                .iter()
                .any(|e| e.binding == POST_TRANSLUCENT_SURFACE_BINDING)
            {
                entries.push(wgpu::BindGroupEntry {
                    binding: POST_TRANSLUCENT_SURFACE_BINDING,
                    resource: wgpu::BindingResource::TextureView(world.4),
                });
            }
            if let Some((depth, color)) = &self.opaque {
                entries.extend([
                    wgpu::BindGroupEntry {
                        binding: POST_OPAQUE_DEPTH_BINDING,
                        resource: wgpu::BindingResource::TextureView(depth),
                    },
                    wgpu::BindGroupEntry {
                        binding: POST_OPAQUE_COLOR_BINDING,
                        resource: wgpu::BindingResource::TextureView(color),
                    },
                ]);
            }
            // The grid where this pass's layout holds it (`post_reads_blocks`).
            let base = kept::pass(&self.kept, pass).map_or(&self.entries, |p| &p.entries);
            if base.iter().any(|e| is_block_binding(e.binding)) {
                entries.extend(self.block_group_entries());
            }
            if let Some(hand_mask) = &self.hand_mask {
                entries.push(wgpu::BindGroupEntry {
                    binding: POST_HAND_MASK_BINDING,
                    resource: wgpu::BindingResource::TextureView(hand_mask),
                });
            }
            if self.reads_motion {
                entries.push(wgpu::BindGroupEntry {
                    binding: MOTION_BINDING,
                    resource: wgpu::BindingResource::TextureView(
                        self.motion.as_ref().unwrap_or(&blank),
                    ),
                });
            }
            entries.extend(pack_texture_group_entries(&self.textures));
            // The pack's targets, a blank one in place of the one this pass writes.
            if let Some((_, views)) = &self.named {
                entries.extend(views.iter().enumerate().map(|(j, view)| {
                    let view = if writes == Some(Writes::Target(j)) {
                        &blank
                    } else {
                        view
                    };
                    wgpu::BindGroupEntry {
                        binding: horizon_shader_api::stages::POST_TARGET_BINDING + j as u32,
                        resource: wgpu::BindingResource::TextureView(view),
                    }
                }));
            }
            // The passes built against the scene read it too; the tonemap has no `trace`.
            entries.extend(kept::entries(&self.kept, pass, parity));
            let with_scene = traced.and_then(|(t, scene)| {
                let pass = pass?;
                Some((t.layout(pass)?, t, scene, pass))
            });
            let layout = match with_scene {
                Some((layout, trace, scene, pass)) => {
                    entries.extend(trace.entries(pass, scene));
                    layout
                }
                None => kept::pass(&self.kept, pass).map_or(&self.layout, |p| &p.layout),
            };
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Native shader pack post"),
                layout,
                entries: &entries,
            })
        };
        // One set a parity of the kept textures' versions.
        let mut groups = Vec::new();
        for parity in 0..1 + usize::from(self.kept.is_some()) {
            groups.extend(kept::order(&self.kept, self.passes.len()).map(|(i, at)| {
                // The chain's picture so far: the world's before its first pass.
                let previous = match (&self.targets, self.plan[at].reads) {
                    (Some((_, t)), Some(slot)) => &t[slot],
                    _ => scene,
                };
                group(previous, Some(i), parity)
            }));
            // The tonemap's, last: the chain's picture, else the decoded world.
            let picture = self.display.picture.as_ref().map_or(scene, |p| &p.1);
            groups.push(group(picture, None, parity));
        }
        self.groups = Some((
            (
                world.0.clone(),
                world.1.clone(),
                world.2.clone(),
                world.3.clone(),
                world.4.clone(),
            ),
            groups,
        ));
        self.traced = generation;
    }

    /// The whole post stage in one call: `run_chain`, then `run_display` onto `screen`, of the
    /// window's size.
    #[cfg(test)]
    pub(in crate::gfx) fn run(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        world: (
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
        ),
        screen: &wgpu::TextureView,
        size: [u32; 2],
        mut timing: Option<&mut crate::gfx::pack_timing::PassTiming>,
        scene: Option<&trace::Traced<'_>>,
    ) {
        let window = [screen.texture().width(), screen.texture().height()];
        let timed = timing.as_deref_mut();
        self.run_chain(device, encoder, world, size, size, window, timed, scene);
        self.run_display(device, encoder, screen, None, timing);
    }

    /// Runs the passes over the world target `world` (colour, depth) of `size`, the last onto
    /// the picture of the `window`'s size, timed by `timing` when it times this frame. With
    /// `scene`, the terrain's scene and the camera (`trace` said this frame's `frame` has it),
    /// the passes built against it draw. Without passes the world, or the world resolved at
    /// `display` (`WorldPost::display`), is decoded in `run_display`.
    pub(in crate::gfx) fn run_chain(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        world: (
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
        ),
        size: [u32; 2],
        display: [u32; 2],
        window: [u32; 2],
        mut timing: Option<&mut crate::gfx::pack_timing::PassTiming>,
        scene: Option<&trace::Traced<'_>>,
    ) {
        self.begin_kept(device, encoder, size);
        self.prepare(device, world, size, display, window, scene);
        if let Some(t) = timing.as_deref_mut() {
            t.mark(device, encoder, (world.0, self.format));
        }
        if self.passes.is_empty() {
            return;
        }
        let Some((_, groups)) = &self.groups else {
            return;
        };
        let groups = kept::current(&self.kept, groups);
        let d = &self.display;
        let (Some((_, scene)), Some((_, passes))) = (&d.scene, groups.split_last()) else {
            return;
        };
        if let Some(decoder) = &d.decoder {
            decoder.run(device, encoder, world.0, scene);
        }
        for (i, ((label, pipeline), group)) in self.passes.iter().zip(passes).enumerate() {
            let computes = self.trace.as_ref().filter(|_| self.traced.is_some());
            let traced = computes.map(|t| t.computes.as_slice());
            let timed = timing.as_deref_mut();
            kept::dispatch(&self.kept, encoder, (passes, traced), i, size, timed);
            let pre = d.pre.as_ref().filter(|_| self.taa.is_some());
            let view = match (self.plan[i].writes, &self.targets, &self.named, &d.picture) {
                (Writes::Chain(slot), Some((_, t)), _, _) => &t[slot],
                (Writes::Target(j), _, Some((_, n)), _) => &n[j],
                (Writes::Kept(r), ..) => kept::output(&self.kept, r),
                (Writes::Picture, _, _, Some((_, picture))) => pre.map_or(picture, |p| &p.1),
                _ => unreachable!("`prepare` makes each pass's target"),
            };
            let attachments = [Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &attachments,
                timestamp_writes: timing.as_deref_mut().and_then(|t| t.writes(label)),
                ..Default::default()
            });
            pass.set_pipeline(match (&self.trace, self.traced) {
                (Some(trace), Some(_)) => &trace.pipelines[i],
                _ => pipeline,
            });
            pass.set_bind_group(GROUP, group, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    /// The tonemap onto `screen`, after `run_chain` in the same frame, which set this frame's
    /// version of the kept resources. Without passes it decodes the world first, or
    /// `resolved`, the world anti-aliased at `run_chain`'s `display`, in its place.
    pub(in crate::gfx) fn run_display(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        screen: &wgpu::TextureView,
        resolved: Option<&wgpu::TextureView>,
        timing: Option<&mut crate::gfx::pack_timing::PassTiming>,
    ) {
        let Some(((world, _, _, _, _), groups)) = &self.groups else {
            return;
        };
        let groups = kept::current(&self.kept, groups);
        let d = &self.display;
        let (Some((_, scene)), Some((group, _))) = (&d.scene, groups.split_last()) else {
            return;
        };
        if self.passes.is_empty()
            && let Some(decoder) = &d.decoder
        {
            decoder.run(device, encoder, resolved.unwrap_or(world), scene);
        }
        let label = d.label.as_deref().unwrap_or("Tonemap");
        fullscreen_pass(encoder, label, screen, &d.tonemap, (GROUP, group), timing);
    }
}

/// A black 1×1 of the pack's targets' format (`NativePost::blank`).
fn blank_target(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Native shader pack blank"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: INTERMEDIATE,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}
