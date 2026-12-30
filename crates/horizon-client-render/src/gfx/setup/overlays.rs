//! Border and screen resources and the final parallel batch of render and cull pipelines.

use super::*;

impl Setup<'_> {
    pub(in crate::gfx) fn overlay_buffers(
        &self,
        bindings: &WorldBindings,
        scene: &ScenePipelines,
        forcefield_size: u32,
        forcefield: (Vec<u8>, u32),
    ) -> Result<OverlayBuffers> {
        let Setup {
            device,
            kept,
            queue,
            ..
        } = *self;
        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let limit = self.max_side;
        // WorldBorderRenderer: misc/forcefield.png as a MipmappedTexture
        // (repeat, linear minification with mipmaps, nearest magnification).
        let (forcefield_mips, forcefield_levels) = forcefield;
        let (forcefield_size, forcefield_levels, forcefield_data): (u32, u32, &[u8]) =
            if texture_within_limit("Forcefield", forcefield_size, forcefield_size, limit) {
                (forcefield_size, forcefield_levels, &forcefield_mips)
            } else {
                (1, 1, FALLBACK_TEXEL)
            };
        let forcefield_texture = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("Forcefield"),
                size: wgpu::Extent3d {
                    width: forcefield_size,
                    height: forcefield_size,
                    depth_or_array_layers: 1,
                },
                mip_level_count: forcefield_levels,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            forcefield_data,
        );
        let forcefield_view = forcefield_texture.create_view(&Default::default());
        let forcefield_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Forcefield"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            min_filter: wgpu::FilterMode::Linear,
            mag_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let border_uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("World border"),
            size: std::mem::size_of::<BorderUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let border_vertices = self.vertex_buffer(
            "World border vertices",
            16 * std::mem::size_of::<crate::border_render::BorderVertex>() as u64,
        );
        let border_bindings = kept.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("World border bindings"),
            entries: &[
                entry(
                    0,
                    vf,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(
                    1,
                    vf,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    2,
                    vf,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
                entry(
                    3,
                    vf,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
            ],
        });
        let border_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("World border resources"),
            layout: &border_bindings,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: bindings.globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&forcefield_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&forcefield_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: border_uniform.as_entire_binding(),
                },
            ],
        });
        let border_layout = kept.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("World border layout"),
            bind_group_layouts: &[Some(&border_bindings)],
            ..Default::default()
        });
        let border_shader = kept.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon world border"),
            source: wgpu::ShaderSource::Wgsl(border_shader().into()),
        });
        let screen_shader = kept.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon screen effects"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../../screen.wgsl").into()),
        });
        let screen_capacity = 64;
        let screen_buffer = self.vertex_buffer(
            "Screen effect vertices",
            screen_capacity * std::mem::size_of::<crate::screen_effects::ScreenVertex>() as u64,
        );
        let celestial_buffer = self.vertex_buffer(
            "Celestial vertices",
            2048 * 4 * std::mem::size_of::<Vertex>() as u64,
        );
        let sunrise_buffer = self.vertex_buffer(
            "Sunrise fan vertices",
            (sunrise_fan::VERTICES * 5 * std::mem::size_of::<f32>()) as u64,
        );
        let entity_capacity = 1 << 14;
        let entity_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Entity vertices"),
            size: entity_capacity * std::mem::size_of::<Vertex>() as u64,
            usage: entity_skin::EntitySkin::usage(
                scene.entity_skin.is_some() || scene.particle_expand.is_some(),
            ),
            mapped_at_creation: false,
        });
        let static_entity_index_quads = 1 << 14;
        let static_entity_indices = Renderer::quad_indices(device, static_entity_index_quads)
            .ok_or("the graphics device did not take the block entities' index buffer")?;
        Ok(OverlayBuffers {
            border_group,
            border_uniform,
            border_vertices,
            screen_capacity,
            screen_buffer,
            celestial_buffer,
            sunrise_buffer,
            entity_capacity,
            entity_buffer,
            static_entity_index_quads,
            static_entity_indices,
            border_layout,
            border_shader,
            screen_shader,
        })
    }

    pub(in crate::gfx) fn build_targets(
        &self,
        layouts: &EntityLayouts,
        terrain: &TerrainProgram<'_>,
        overlays: &OverlayBuffers,
        flat_wanted: bool,
    ) -> TargetPipelines {
        let Setup {
            device,
            adapter,
            info,
            kept,
            parallel,
            frame,
            ..
        } = *self;
        let border_attributes = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x2];
        let screen_attributes =
            wgpu::vertex_attr_array![0=>Float32x4,1=>Float32x2,2=>Float32x4,3=>Float32x4];
        let screen_vertex = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<crate::screen_effects::ScreenVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &screen_attributes,
        })];
        let indirect_execution = self
            .downlevel
            .contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION);
        // Where solid terrain draws in two passes (`splits_solid`), meshes put all
        // their opaque quads first, so each pass draws its part in a run or two.
        crate::mesher::group_parts(splits_solid(info));
        // Section draws can read the same page even without flat-list compute support.
        let mut arena = arena::Arena::new(
            device,
            std::mem::size_of::<TerrainVertex>() as u64,
            1 << 20,
            flat_wanted || TerrainInput::can_pull(adapter, device),
        );
        if info.device_type == wgpu::DeviceType::IntegratedGpu
            || info.device_type == wgpu::DeviceType::Cpu
            || info.backend == wgpu::Backend::Gl
        {
            arena.set_compact_min_free(arena::COMPACT_MIN_FREE_LOW_VRAM);
        }
        // Sections as one index list per frame where multi-draw is emulated.
        // HORIZON_GPU_CULL=0 turns occlusion culling off, `all` culls every
        // frame however few its draws and little it hides, `shader` tests in
        // the fragment shader (`InShader`), `early` forces early-depth box
        // rasterization (`Early`), `compute` forces Hi-Z compute (`Compute`).
        let cull_env = std::env::var("HORIZON_GPU_CULL");
        let cull_non_hiz_override = matches!(cull_env.as_deref(), Ok("shader" | "early"));

        let page_vertices = arena.page_vertices();
        together! { parallel;
        // RenderPipelines.WORLD_BORDER: BlendFunction.OVERLAY, no culling,
        // depth writes with a polygon offset of 3 towards the camera.
        let border_pipeline = kept.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("World border"),
            layout: Some(&overlays.border_layout),
            vertex: wgpu::VertexState {
                module: &overlays.border_shader,
                entry_point: Some("vs_border"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<crate::border_render::BorderVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &border_attributes,
                })],
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState {
                    constant: 3,
                    slope_scale: 3.0,
                    clamp: 0.0,
                },
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &overlays.border_shader,
                entry_point: Some("fs_border"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &linear_blend::frame_constants(frame.format, frame.linear_light),
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format: frame.format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::SrcAlpha,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::Zero,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        // One per blend and `.png.mcmeta` sampling (screen_effects::SAMPLE_*):
        // the shader is specialised, so a pixel pays for none of the others.
        let screen_pipelines = reuse::each(parallel, std::array::from_fn(|i| i), |i: usize| {
            let blur = i as u32 & crate::screen_effects::SAMPLE_BLUR != 0;
            let blend = crate::screen_effects::Blend::ALL[i / 4];
            let entry = match (blend == crate::screen_effects::Blend::Vignette, blur) {
                (false, false) => "fs_screen",
                (false, true) => "fs_screen_blur",
                (true, false) => "fs_vignette",
                (true, true) => "fs_vignette_blur",
            };
            let clamp = i as u32 & crate::screen_effects::SAMPLE_CLAMP != 0;
            let constants = [("CLAMP", f64::from(u8::from(clamp)))];
            let compilation_options = wgpu::PipelineCompilationOptions {
                constants: &constants,
                ..Default::default()
            };
            kept.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("Screen effects"),
                layout: Some(&layouts.entity_layout),
                vertex: wgpu::VertexState {
                    module: &overlays.screen_shader,
                    entry_point: Some("vs_screen"),
                    compilation_options: compilation_options.clone(),
                    buffers: &screen_vertex,
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &overlays.screen_shader,
                    entry_point: Some(entry),
                    compilation_options,
                    targets: &[Some(wgpu::ColorTargetState {
                        format: frame.overlay_format,
                        blend: Some(blend.state()),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        });
        let flat = if flat_wanted {
            let buffers = [Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TerrainVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &TERRAIN_ATTRIBUTES,
            })];

            // Metal's per-section path drops cutout leaves (the canopy above trunks vanishes),
            // and cave culling can drop the listed count below MIN_SECTIONS on a normal view:
            // so Metal draws vanilla terrain flat at any count.
            let min_sections = if flat::is_broken_intel_vulkan(info)
                || flat::is_adreno_dx12(info)
                || info.backend == wgpu::Backend::Metal
                || std::env::var("HORIZON_FLAT_DRAWS").as_deref() == Ok("1")
            {
                0
            } else if flat::for_vanilla(info) {
                flat::MIN_SECTIONS
            } else {
                // Only a shader pack's terrain and shadow pass draw flat here.
                usize::MAX
            };
            flat::Flat::new(
                device,
                &terrain.bindings,
                page_vertices,
                min_sections,
                indirect_execution,
                |layout, label, vertex, fragment, blend, cull, pulled| {
                    let buffers: &[Option<wgpu::VertexBufferLayout<'_>>] =
                        if pulled { &[] } else { &buffers };
                    terrain.pipeline_in(
                        layout, label, vertex, fragment, buffers, wgpu::PrimitiveTopology::TriangleList, cull, true, true, blend,
                    )
                },
                |layout, label, vertex, fragment, cull| {
                    terrain.solid_in(layout, label, vertex, fragment, &[], cull)
                },
            )
            .map(|mut flat| {
                flat.direct = flat::draws_direct(info, indirect_execution);
                flat
            })
        } else {
            None
        };
        let cull = cull::Cull::supported(adapter, device)
            .filter(|_| occlusion_culling_requested(info, cull_env.as_deref().ok()))
            .map(|depth_test| match cull_env.as_deref() {
                Ok("shader") => cull::DepthTest::InShader,
                Ok("compute") if cull::compute_hiz_supported(adapter, device) => {
                    cull::DepthTest::Compute
                }
                Ok("early")
                    if device
                        .features()
                        .contains(wgpu::Features::SHADER_EARLY_DEPTH_TEST) =>
                {
                    cull::DepthTest::Early
                }
                _ => depth_test,
            })
            .and_then(|depth_test| {
                let mut cull = cull::Cull::pick(adapter, device, frame.format, depth_test)?;
                cull.always = cull_env.as_deref() == Ok("all");
                if !cull.always && tiled_solid_gpu(info) {
                    cull.min_sections = cull::TILED_MIN_SECTIONS;
                }
                Some(cull)
            });
        }
        TargetPipelines {
            border_pipeline,
            screen_pipelines,
            flat,
            cull,
            arena,
            cull_non_hiz_override,
            indirect_execution,
        }
    }
}
