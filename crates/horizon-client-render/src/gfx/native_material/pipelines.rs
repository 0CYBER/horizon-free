impl NativeMaterial {
    /// The pipelines of the pack's material `stage` with the option values `constants`.
    pub(in crate::gfx) fn new(
        device: &wgpu::Device,
        shape: &TerrainShape<'_>,
        frame: &NativeFrame,
        stage: &CheckedStage,
        constants: &[(String, f64)],
        fog: bool,
        coverage: horizon_shader_api::Coverage,
        translucent_coverage: horizon_shader_api::Coverage,
        vertex: bool,
        displaced: Option<&DisplacedShape<'_>>,
        kept: Option<StageReads>,
        targets: SurfaceTargets,
    ) -> Result<Self, String> {
        let writes_surface = writes_surface(&stage.source, targets);
        let writes_albedo = targets.albedo;
        let linear = frame.linear;
        let build = |source: &str, group: &wgpu::BindGroupLayout| {
            let flags = (
                fog,
                vertex,
                writes_surface,
                coverage,
                translucent_coverage,
                targets,
            );
            let terrain = (shape, displaced, constants);
            Self::pipelines(device, terrain, (stage, source), group, flags, linear)
        };
        let limits = device.limits();
        if let Some(why) = (kept.as_ref()).and_then(|k| k.over(frame, &terrain_entries(), &limits))
        {
            return Err(format!("{}: {why}", stage.file));
        }
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let built = build(
            &stage.source,
            kept.as_ref().map_or(&frame.layout, |k| &k.layout),
        );
        let internal = pollster::block_on(internal.pop());
        if let Some(e) = internal.or(pollster::block_on(validation.pop())) {
            return Err(format!("{}: {e}", stage.file));
        }
        let pipelines = built?;
        let scene = stage.scene_source.as_deref().and_then(|source| {
            let traced = TraceShape::of(shape, stage.traces_entities(), None);
            let reads = (stage.traces_looks(), stage.traces_lights());
            let terrain = (&terrain_entries()[..], &traced, reads);
            let own = kept.as_ref().map_or(&[][..], |k| &k.entries);
            TerrainTrace::new(device, frame, terrain, own, |group| build(source, group))
        });
        Ok(Self {
            pipelines,
            scene,
            writes_surface,
            writes_albedo,
            writes_translucent_surface: targets.translucent,
            kept,
        })
    }

    /// Makes the groups the terrain draws with this frame, for the frame's group as it is now,
    /// `scene`, this frame's, where it traces, and the kept resources of `post` it reads.
    pub(super) fn bind(
        &mut self,
        device: &wgpu::Device,
        frame: &NativeFrame,
        scene: Option<&Traced<'_>>,
        post: &NativePost,
    ) {
        if let Some(trace) = &mut self.scene {
            let reads = self.kept.as_ref().and_then(|k| k.reads(post));
            trace.bind(device, frame, scene, reads);
        }
        if let Some(k) = &mut self.kept {
            k.bind(device, frame, post);
        }
    }

    /// This frame's `frame.ray_distance` when the terrain traces `scene`.
    pub(super) fn trace(&self, queue: &wgpu::Queue, scene: Option<&Traced<'_>>) -> Option<f32> {
        self.scene.as_ref()?.trace(queue, scene)
    }

    /// Whether this material stage built valid direct mesh-shader pipelines (including against
    /// the ray-traced scene when it has one).
    pub(super) fn has_mesh(&self) -> bool {
        self.pipelines.mesh.is_some()
            && self
                .scene
                .as_ref()
                .is_none_or(|t| t.pipelines().mesh.is_some())
    }

    /// The pipelines and group 3 the terrain draws with this frame: against the scene where
    /// it traces, else the ones whose `trace` misses with the frame's own `group`, or with the
    /// kept resources it reads, this frame's version `parity`.
    pub(super) fn drawn<'a>(
        &'a self,
        group: &'a wgpu::BindGroup,
        parity: usize,
    ) -> (&'a MaterialPipelines, &'a wgpu::BindGroup) {
        let traced = self.scene.as_ref().and_then(|t| t.drawn(parity));
        let group = (self.kept.as_ref())
            .and_then(|k| k.group(parity))
            .unwrap_or(group);
        traced.unwrap_or((&self.pipelines, group))
    }

    /// One set of a material stage's terrain pipelines, from its `source`, with `frame_group` as
    /// their group 3; `(fog, vertex, writes_surface, coverage, targets)` as
    /// `NativeMaterial::new` has them.
    fn pipelines(
        device: &wgpu::Device,
        (shape, displaced, constants): (
            &TerrainShape<'_>,
            Option<&DisplacedShape<'_>>,
            &[(String, f64)],
        ),
        (stage, source): (&CheckedStage, &str),
        frame_group: &wgpu::BindGroupLayout,
        (fog, vertex, writes_surface, coverage, translucent_coverage, targets): (
            bool,
            bool,
            bool,
            horizon_shader_api::Coverage,
            horizon_shader_api::Coverage,
            SurfaceTargets,
        ),
        linear: bool,
    ) -> Result<MaterialPipelines, String> {
        let source = &(source.to_owned() + super::looks::wgsl(shape.looks.is_some()));
        let inputs = (
            vertex,
            displaced.is_some(),
            stage.shaded_tint(),
            stage.light_source(),
            stage.lit_tint(),
        );
        let linear_frame = linear;
        let module = module_with(
            (source, &stage.file),
            shape.sprite_tags,
            shape.sprite_materials,
            inputs,
            linear_frame,
            targets,
        )?;
        let mut constants = present_constants(&module, constants);
        let sprite_names = [
            "horizon_terrain_SPRITE_ARRAYS",
            "horizon_terrain_SPRITE_SPLIT",
        ];
        constants.extend(sprite_names.into_iter().zip(shape.sprites));
        constants.push(("horizon_material_fog", f64::from(u8::from(fog))));
        let pack = coverage == horizon_shader_api::Coverage::Pack;
        let translucent_pack = translucent_coverage == horizon_shader_api::Coverage::Pack;
        constants.push(("horizon_material_coverage_pack", f64::from(u8::from(pack))));
        constants.push((
            "horizon_material_translucent_coverage_pack",
            f64::from(u8::from(translucent_pack)),
        ));
        let [(_, write_light), (_, linear)] =
            super::linear_blend::frame_constants(shape.format, linear);
        constants.push(("horizon_terrain_HDR_WRITE_LIGHT", write_light));
        constants.push(("horizon_terrain_FRAME_LINEAR", linear));
        constants.push((
            "horizon_displace_distance",
            displaced.map_or(0.0, |d| f64::from(d.distance)),
        ));
        if let Some(d) = displaced {
            constants.push(("horizon_displace_cells", f64::from(d.cells)));
            constants.push(("horizon_displace_steps", f64::from(u8::from(d.steps))));
        }
        let (solid, translucent, flat, msaa, displaced, depth, plain) =
            super::native_pack::checked(device, || {
                let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some(&super::dx12_compiler::module_label(&stage.label)),
                    source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module)),
                });
                let layout = |flat: Option<&wgpu::BindGroupLayout>| {
                    let mut groups: [Option<&wgpu::BindGroupLayout>; GROUP as usize + 1] =
                        Default::default();
                    groups[0] = Some(shape.globals);
                    groups[1] = flat;
                    groups[super::looks::GROUP as usize] = shape.looks;
                    groups[GROUP as usize] = Some(frame_group);
                    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("Native shader pack terrain"),
                        bind_group_layouts: &groups,
                        ..Default::default()
                    })
                };
                let instance_attributes = wgpu::vertex_attr_array![5=>Float32x4];
                let vertices = wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<super::TerrainVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &super::TERRAIN_ATTRIBUTES,
                };
                let instances = wgpu::VertexBufferLayout {
                    array_stride: 16,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &instance_attributes,
                };
                // As the renderer's terrain pipelines (gfx.rs): back faces culled, reversed depth.
                let staged = vertex;
                let pipeline = |layout: &wgpu::PipelineLayout,
                                vertex: &str,
                                buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
                                fragment: &str,
                                blend: Option<wgpu::BlendState>,
                                samples: u32,
                                depth: Depth| {
                    let mut constants = constants.clone();
                    if staged {
                        let translucent = fragment == "horizon_material_fs_translucent";
                        constants.push((
                            "horizon_material_translucent",
                            f64::from(u8::from(translucent)),
                        ));
                    }
                    let options = wgpu::PipelineCompilationOptions {
                        constants: &constants,
                        ..Default::default()
                    };
                    // The pre-pass draws into the same targets, writing none of them.
                    let writes = if fragment.starts_with("horizon_material_fs_depth") {
                        wgpu::ColorWrites::empty()
                    } else {
                        wgpu::ColorWrites::ALL
                    };
                    let mut solid_targets = vec![
                        Some(wgpu::ColorTargetState {
                            format: shape.format,
                            blend,
                            write_mask: writes,
                        }),
                        Some(wgpu::ColorTargetState {
                            format: SURFACE_FORMAT,
                            blend: None,
                            write_mask: writes,
                        }),
                    ];
                    if targets.albedo {
                        solid_targets.push(Some(wgpu::ColorTargetState {
                            format: ALBEDO_FORMAT,
                            blend: None,
                            write_mask: writes,
                        }));
                    }
                    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: Some(&stage.label),
                        layout: Some(layout),
                        vertex: wgpu::VertexState {
                            module: &module,
                            entry_point: Some(vertex),
                            compilation_options: options.clone(),
                            buffers,
                        },
                        primitive: wgpu::PrimitiveState {
                            cull_mode: Some(wgpu::Face::Back),
                            ..Default::default()
                        },
                        depth_stencil: Some(wgpu::DepthStencilState {
                            format: wgpu::TextureFormat::Depth32Float,
                            depth_write_enabled: Some(depth == Depth::Write),
                            depth_compare: Some(match depth {
                                Depth::Write => wgpu::CompareFunction::GreaterEqual,
                                Depth::Equal => wgpu::CompareFunction::Equal,
                            }),
                            stencil: Default::default(),
                            bias: Default::default(),
                        }),
                        multisample: super::msaa::state(samples),
                        fragment: Some(wgpu::FragmentState {
                            module: &module,
                            entry_point: Some(fragment),
                            compilation_options: options,
                            // The translucent draws write the surface target only under
                            // `translucent_surface`, and never the albedo.
                            targets: if fragment != "horizon_material_fs_translucent" {
                                if writes_surface {
                                    &solid_targets
                                } else {
                                    &solid_targets[..1]
                                }
                            } else if targets.translucent {
                                &solid_targets[..2]
                            } else {
                                &solid_targets[..1]
                            },
                        }),
                        multiview_mask: None,
                        cache: None,
                    })
                };
                let blend = Some(wgpu::BlendState::ALPHA_BLENDING);
                let instanced = layout(None);
                let buffers = [Some(vertices.clone()), Some(instances.clone())];
                // With flat draws' page groups the solid draws read the page themselves
                // (`SECTION_CORNER`), in either layout of the solid quads, as the renderer's do.
                let paged = shape.flat.map(|group| layout(Some(group)));
                let origins = [None, Some(instances)];
                // The solid draws' pipeline, single-sampled or 4x MSAA's (`horizon_material_fs_msaa`).
                // Under `coverage = engine`, the solid draws go through a depth pre-pass
                // (`DepthPipelines`) and test equal to it after.
                let prepass = !pack;
                let shaded = if prepass { Depth::Equal } else { Depth::Write };
                let solid_with = |fragment: &str, samples: u32, depth: Depth| match &paged {
                    Some(paged) => pipeline(
                        paged,
                        "horizon_material_vs_section",
                        &origins,
                        fragment,
                        None,
                        samples,
                        depth,
                    ),
                    None => pipeline(
                        &instanced,
                        "horizon_material_vs",
                        &buffers,
                        fragment,
                        None,
                        samples,
                        depth,
                    ),
                };
                let flat_with =
                    |layout: &wgpu::PipelineLayout, fragment: &str, samples: u32, depth: Depth| {
                        pipeline(
                            layout,
                            "horizon_material_vs_section_flat",
                            &[],
                            fragment,
                            None,
                            samples,
                            depth,
                        )
                    };
                let solid = solid_with("horizon_material_fs_solid", 1, shaded);
                let translucent = pipeline(
                    &instanced,
                    "horizon_material_vs",
                    &buffers,
                    "horizon_material_fs_translucent",
                    blend,
                    1,
                    Depth::Write,
                );
                let flat = paged.as_ref().map(|layout| {
                    let buffers = [Some(vertices.clone())];
                    (
                        flat_with(layout, "horizon_material_fs_solid", 1, shaded),
                        pipeline(
                            layout,
                            "horizon_material_vs_flat",
                            &buffers,
                            "horizon_material_fs_translucent",
                            blend,
                            1,
                            Depth::Write,
                        ),
                    )
                });
                // A driver that refuses them costs the pack 4x MSAA, not its load.
                let msaa_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
                let msaa_internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
                let samples = super::msaa::SAMPLES;
                let msaa_with = |fragment: &str, depth: Depth| {
                    let solid = solid_with(fragment, samples, depth);
                    let flat =
                        (paged.as_ref()).map(|layout| flat_with(layout, fragment, samples, depth));
                    (solid, flat)
                };
                // 4x MSAA on `Rg32Uint` isn't guaranteed across devices: under
                // `surface_albedo` the terrain draws single-sampled, as under displacement.
                let msaa = (shape.msaa && displaced.is_none() && !targets.albedo).then(|| {
                    let colour = msaa_with("horizon_material_fs_msaa", shaded);
                    let depth =
                        prepass.then(|| msaa_with("horizon_material_fs_depth_msaa", Depth::Write));
                    let plain =
                        prepass.then(|| msaa_with("horizon_material_fs_msaa", Depth::Write));
                    (colour, depth, plain)
                });
                let msaa_internal = pollster::block_on(msaa_internal.pop());
                let msaa = match msaa_internal.or(pollster::block_on(msaa_scope.pop())) {
                    Some(e) => {
                        log::warn!(
                            "{}: no 4x MSAA pipelines, it draws single-sampled ({e})",
                            stage.file
                        );
                        None
                    }
                    None => msaa,
                };
                let (msaa, msaa_depth, msaa_plain) = msaa
                    .map_or((None, None, None), |(shaded, depth, plain)| {
                        (Some(shaded), depth, plain)
                    });
                // The grid's corners come from its group 1, not from vertex buffers.
                let displaced = displaced.map(|d| {
                    pipeline(
                        &layout(Some(d.layout)),
                        "horizon_material_vs_displaced",
                        &[],
                        "horizon_material_fs_displaced",
                        None,
                        1,
                        Depth::Write,
                    )
                });
                let depth = prepass.then(|| DepthPipelines {
                    solid: solid_with("horizon_material_fs_depth", 1, Depth::Write),
                    flat: (paged.as_ref()).map(|layout| {
                        flat_with(layout, "horizon_material_fs_depth", 1, Depth::Write)
                    }),
                    msaa: msaa_depth,
                });
                let plain = prepass.then(|| PlainPipelines {
                    solid: solid_with("horizon_material_fs_solid", 1, Depth::Write),
                    flat: paged.as_ref().zip(flat.as_ref()).map(|(layout, flat)| {
                        let solid = flat_with(layout, "horizon_material_fs_solid", 1, Depth::Write);
                        (solid, flat.1.clone())
                    }),
                    msaa: msaa_plain,
                });
                (solid, translucent, flat, msaa, displaced, depth, plain)
            })
            .map_err(|e| format!("{}: {e}", stage.file))?;
        let mesh = Self::mesh_pipelines(
            device,
            shape,
            frame_group,
            (stage, source, inputs, linear_frame),
            &constants,
            (
                vertex,
                displaced.is_some(),
                writes_surface,
                depth.is_some(),
                targets,
            ),
        );
        Ok(MaterialPipelines {
            solid,
            translucent,
            flat,
            msaa,
            displaced,
            depth,
            plain,
            mesh,
        })
    }

    /// Builds the optional direct mesh-shader pipelines for a v0.2 `[material]` stage (without
    /// `[vertex]`, `looks`, or `[displacement]`). Wrapped in `wgpu::ErrorScope` so any Naga or
    /// driver rejection leaves `mesh: None` without ever failing pack load.
    fn mesh_pipelines(
        device: &wgpu::Device,
        shape: &TerrainShape<'_>,
        frame_group: &wgpu::BindGroupLayout,
        (stage, source, inputs, linear): (&CheckedStage, &str, Inputs, bool),
        constants: &[(&str, f64)],
        (vertex, has_displaced, writes_surface, prepass, targets): (
            bool,
            bool,
            bool,
            bool,
            SurfaceTargets,
        ),
    ) -> Option<MaterialMeshPipelines> {
        let mesh_shape = shape.mesh?;
        let flat_layout = shape.flat?;
        if vertex || has_displaced || shape.looks.is_some() {
            return None;
        }
        let limits = device.limits();
        let wg_size = mesh_shape.config.max_vertices();
        let fits_limits = wg_size <= limits.max_mesh_invocations_per_workgroup
            && (limits.max_mesh_invocations_per_dimension == 0
                || wg_size <= limits.max_mesh_invocations_per_dimension)
            && mesh_shape.config.max_vertices() <= limits.max_mesh_output_vertices
            && mesh_shape.config.max_primitives() <= limits.max_mesh_output_primitives
            && mesh_shape.config.fits_output(
                HORIZON_MATERIAL_WIRE_BYTES,
                mesh_shape.max_mesh_output_memory_size,
            );
        if !fits_limits {
            return None;
        }

        let mut groups: [Option<&wgpu::BindGroupLayout>; GROUP as usize + 1] = Default::default();
        groups[0] = Some(shape.globals);
        groups[1] = Some(flat_layout);
        groups[2] = Some(&mesh_shape.page_bind_group_layout);
        groups[GROUP as usize] = Some(frame_group);
        let mesh_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Native shader pack terrain mesh"),
            bind_group_layouts: &groups,
            ..Default::default()
        });

        let try_build = |with_prepass: bool,
                         invariant: bool|
         -> Result<MaterialMeshPipelines, String> {
            let text = mesh_shader_source_with(
                source,
                shape.sprite_tags,
                shape.sprite_materials,
                inputs,
                linear,
                mesh_shape.config,
                invariant,
                targets,
            );
            let parsed = naga::front::wgsl::parse_str(&text)
                .map_err(|e| format!("WGSL parse failed: {}", e.emit_to_string(&text)))?;
            let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(&super::dx12_compiler::module_label(&format!(
                    "{} (mesh)",
                    stage.label
                ))),
                source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(parsed)),
            });
            let make = |fragment: &str, depth_compare: wgpu::CompareFunction, depth_write: bool| {
                let writes = if fragment == "horizon_material_fs_depth" {
                    wgpu::ColorWrites::empty()
                } else {
                    wgpu::ColorWrites::ALL
                };
                let mut mesh_targets = vec![
                    Some(wgpu::ColorTargetState {
                        format: shape.format,
                        blend: None,
                        write_mask: writes,
                    }),
                    Some(wgpu::ColorTargetState {
                        format: SURFACE_FORMAT,
                        blend: None,
                        write_mask: writes,
                    }),
                ];
                if targets.albedo {
                    mesh_targets.push(Some(wgpu::ColorTargetState {
                        format: ALBEDO_FORMAT,
                        blend: None,
                        write_mask: writes,
                    }));
                }
                mesh_shader::create_mesh_terrain_pipeline_with(
                    device,
                    Some(&stage.label),
                    Some(&mesh_layout),
                    &module,
                    "horizon_material_ms",
                    fragment,
                    if writes_surface {
                        &mesh_targets
                    } else {
                        &mesh_targets[..1]
                    },
                    Some(wgpu::TextureFormat::Depth32Float),
                    depth_compare,
                    depth_write,
                    Default::default(),
                    constants,
                    None,
                )
            };
            let built = if with_prepass {
                let depth = make(
                    "horizon_material_fs_depth",
                    wgpu::CompareFunction::GreaterEqual,
                    true,
                );
                let solid = make(
                    "horizon_material_fs_solid",
                    wgpu::CompareFunction::Equal,
                    false,
                );
                MaterialMeshPipelines {
                    solid,
                    depth: Some(depth),
                    uses_prepass: true,
                    plain: Some(make(
                        "horizon_material_fs_solid",
                        wgpu::CompareFunction::GreaterEqual,
                        true,
                    )),
                }
            } else {
                let solid = make(
                    "horizon_material_fs_solid",
                    wgpu::CompareFunction::GreaterEqual,
                    true,
                );
                MaterialMeshPipelines {
                    solid,
                    depth: None,
                    uses_prepass: false,
                    plain: None,
                }
            };
            let internal_err = pollster::block_on(internal.pop());
            if let Some(e) = internal_err.or(pollster::block_on(validation.pop())) {
                return Err(e.to_string());
            }
            Ok(built)
        };

        if prepass {
            match try_build(true, true) {
                Ok(built) => return Some(built),
                Err(e) => {
                    log::warn!(
                        "{}: mesh pre-pass with @invariant refused, falling back to single-pass mesh ({e})",
                        stage.file
                    );
                }
            }
        }
        match try_build(false, false) {
            Ok(built) => Some(built),
            Err(e) => {
                log::warn!(
                    "{}: direct mesh terrain pipelines refused, falling back to flat ({e})",
                    stage.file
                );
                None
            }
        }
    }
}

#[cfg(test)]
impl NativeMaterial {
    /// The layout of the group 3 `drawn` gives this frame, where the material reads kept
    /// resources, for a test's own entry points.
    pub(in crate::gfx) fn drawn_layout(&self) -> &wgpu::BindGroupLayout {
        match (
            self.scene.as_ref().filter(|t| t.drawn(0).is_some()),
            &self.kept,
        ) {
            (Some(t), _) => t.layout(),
            (None, Some(k)) => &k.layout,
            (None, None) => unreachable!("the material reads no kept resources"),
        }
    }
}
