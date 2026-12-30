//! Entity, weather and cloud bindings and the parallel entity pipeline batch.

use super::*;

const ENTITY_VERTEX: [Option<wgpu::VertexBufferLayout<'static>>; 1] =
    [Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ENTITY_ATTRIBUTES,
    })];

impl Setup<'_> {
    pub(in crate::gfx) fn entity_layouts(
        &self,
        bindings: &WorldBindings,
        atlas: &EntityAtlas,
    ) -> EntityLayouts {
        let Setup { device, kept, .. } = *self;
        let entity_shader = kept.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon entities"),
            source: wgpu::ShaderSource::Wgsl(entity_shader().into()),
        });
        let static_entity_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon static block entities"),
            source: wgpu::ShaderSource::Wgsl(static_entity_shader().into()),
        });
        let entity_bindings = kept.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Entity bindings"),
            entries: &entity_binding_entries(),
        });
        let static_entity_bindings =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Static block-entity transform"),
                entries: &[entry(
                    0,
                    wgpu::ShaderStages::VERTEX,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                )],
            });
        let atlas_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Atlas"),
            ..Default::default()
        });
        let make_group = |label, globals: &wgpu::Buffer| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &entity_bindings,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: globals.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&atlas.atlas_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&atlas_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&bindings.lightmap_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Sampler(&bindings.lightmap_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(&atlas.glint_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: wgpu::BindingResource::Sampler(&atlas.glint_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: wgpu::BindingResource::TextureView(&atlas.glint_armor_view),
                    },
                ],
            })
        };
        let entity_group = make_group("Entity resources", &bindings.globals);
        let static_entity_transform =
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Static block-entity camera position"),
                contents: bytemuck::bytes_of(&StaticEntityUniform {
                    camera_block: [0; 4],
                    camera_fraction: [0.0; 4],
                }),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
        let static_entity_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Static block-entity transform"),
            layout: &static_entity_bindings,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: static_entity_transform.as_entire_binding(),
            }],
        });
        let hand_group = make_group("First-person hand resources", &bindings.hand_globals);
        let celestial_after_solid_group = make_group(
            "Sky celestial resources",
            &bindings.celestial_after_solid_globals,
        );
        let entity_layout = kept.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Entity layout"),
            bind_group_layouts: &[Some(&entity_bindings)],
            ..Default::default()
        });
        let static_entity_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Static block-entity layout"),
            bind_group_layouts: &[Some(&entity_bindings), Some(&static_entity_bindings)],
            ..Default::default()
        });
        let cloud_bindings = kept.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Cloud bindings"),
            entries: &[entry(
                0,
                wgpu::ShaderStages::VERTEX,
                wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            )],
        });
        let cloud_uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Cloud transforms and colors"),
            size: std::mem::size_of::<crate::clouds::Uniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cloud_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Cloud resources"),
            layout: &cloud_bindings,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: cloud_uniform.as_entire_binding(),
            }],
        });
        let cloud_layout = kept.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Cloud layout"),
            bind_group_layouts: &[Some(&entity_bindings), Some(&cloud_bindings)],
            ..Default::default()
        });
        let cloud_instances = self.vertex_buffer("Cloud quads", 4);
        EntityLayouts {
            entity_bindings,
            entity_group,
            static_entity_group,
            static_entity_transform,
            hand_group,
            celestial_after_solid_group,
            cloud_bindings,
            cloud_uniform,
            cloud_group,
            cloud_instances,
            entity_shader,
            static_entity_shader,
            entity_layout,
            static_entity_layout,
            cloud_layout,
        }
    }

    pub(in crate::gfx) fn entity_factory<'a>(
        &'a self,
        layouts: &'a EntityLayouts,
    ) -> impl Fn(EntityPipelineOptions<'_>) -> wgpu::RenderPipeline + Copy + 'a {
        let Setup { kept, frame, .. } = *self;
        entity_pipeline_factory(
            kept,
            &layouts.entity_layout,
            &layouts.cloud_layout,
            &layouts.entity_shader,
            &ENTITY_VERTEX,
            frame.format,
            frame.linear_light,
        )
    }

    pub(in crate::gfx) fn entity_passes(
        &self,
        layouts: &EntityLayouts,
        atlas: &EntityAtlas,
        previous_clouds: Option<&crate::clouds::Rebuild>,
    ) -> Result<EntityPasses> {
        let Setup {
            device,
            kept,
            frame,
            parallel,
            ..
        } = *self;
        let alpha_blend = wgpu::BlendState::ALPHA_BLENDING;
        let static_entity_origin_attributes = wgpu::vertex_attr_array![7=>Sint32x3];
        let static_entity_vertex = [
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &ENTITY_ATTRIBUTES,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<[i32; 3]>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &static_entity_origin_attributes,
            }),
        ];
        let entity_pipeline_with = self.entity_factory(layouts);
        let entity_pipeline = |label, cull_mode, depth_write, compare, bias, blend, clouds| {
            entity_pipeline_with(EntityPipelineOptions {
                label,
                cull_mode,
                depth_write,
                compare,
                bias,
                blend,
                clouds,
                vertex: "vs_entity",
                fragment: "fs_entity",
                write_mask: wgpu::ColorWrites::ALL,
            })
        };
        // RenderPipelines.ENTITY_SOLID: a surface of an entity that is coplanar with
        // terrain wins the tie in vanilla (the boat's floor over the trapdoor on the
        // ground it is stopped by, #5950). Terrain and entities are separate draw
        // paths here, so their fp32 depths of the same plane differ by a few dozen
        // ulps and the tie came out either way, as a jagged strip of the trapdoor
        // through the hull's floor. The same constant as the shadows' covers that
        // spread; a model's feet sit 0.001 above the ground, far beyond it.
        let entity_bias = ENTITY_BIAS;
        // RenderPipelines.ENERGY_SWIRL: BlendFunction.ADDITIVE (one, one), no culling; no depth
        // writes either: vanilla sorts the quads far to near, so every face passes the test.
        let one_one = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let static_entities = |blend, fragment| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("Static block entities"),
                layout: Some(&layouts.static_entity_layout),
                vertex: wgpu::VertexState {
                    module: &layouts.static_entity_shader,
                    entry_point: Some("vs_static_entity"),
                    compilation_options: Default::default(),
                    buffers: &static_entity_vertex,
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &layouts.static_entity_shader,
                    entry_point: Some(fragment),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &linear_blend::frame_constants(frame.format, frame.linear_light),
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format: frame.format,
                        // fs_entity's discard handles binary cutout alpha. Any
                        // sprite with fractional alpha stays on the blended
                        // dynamic entity path; a section with sign text blends,
                        // as a pack's font may have partly clear pixels.
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        // Attribute 7: 6 is the entity vertex buffer's glint UV.
        let lightning_attributes = wgpu::vertex_attr_array![7=>Float32x3];
        let lightning_vertex = [
            ENTITY_VERTEX[0].clone(),
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<[f32; 3]>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &lightning_attributes,
            }),
        ];
        // BlendFunction.LIGHTNING: src alpha, one; no depth writes.
        let additive_descriptor = wgpu::RenderPipelineDescriptor {
            label: Some("Additive entities"),
            layout: Some(&layouts.entity_layout),
            vertex: wgpu::VertexState {
                module: &layouts.entity_shader,
                entry_point: Some("vs_entity"),
                compilation_options: Default::default(),
                buffers: &ENTITY_VERTEX,
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                // The entities' bias: the dragon's eyes lie on its head, which `entity_bias`
                // lifts, and lost every tie to it.
                bias: entity_bias,
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &layouts.entity_shader,
                entry_point: Some("fs_celestial"),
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
                            src_factor: wgpu::BlendFactor::SrcAlpha,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        };
        together! { parallel;
        let cloud_rebuild = if crate::clouds::gpu::wanted(self.info) {
            crate::clouds::Rebuild::new(self.adapter, device, previous_clouds)
        } else {
            crate::clouds::Rebuild::default()
        };
        let hud = HudRenderer::new(
            device,
            frame.overlay_format,
            &atlas.atlas_view,
            &atlas.glint_view,
            &atlas.glint_armor_view,
            &atlas.glint_sampler,
            frame.hud_layer,
        )
        .map_err(|error| error.to_string());
        let weather = weather::Weather::new(
            device,
            (frame.format, frame.linear_light),
            &layouts.entity_bindings,
            &layouts.entity_shader,
        );
        // RenderPipelines.WATER_MASK: the boat's water patch writes depth only.
        let water_mask_pipeline = entity_pipeline_with(EntityPipelineOptions {
            label: "Water mask",
            cull_mode: None,
            depth_write: true,
            compare: wgpu::CompareFunction::GreaterEqual,
            bias: Default::default(),
            blend: alpha_blend,
            clouds: false,
            vertex: "vs_entity",
            fragment: "fs_water_mask",
            write_mask: wgpu::ColorWrites::empty(),
        });
        let crumbling_pipeline = entity_pipeline(
            "Breaking cracks",
            Some(wgpu::Face::Back),
            false,
            wgpu::CompareFunction::GreaterEqual,
            wgpu::DepthBiasState {
                constant: 10,
                slope_scale: 1.0,
                clamp: 0.0,
            },
            CRUMBLING_BLEND,
            false,
        );
        // RenderPipelines.ENTITY_SHADOW: translucent, back-face culled, depth
        // test without writes. The quads lie exactly on the block tops like
        // vanilla's, facing +Y so looking up from below culls them, but
        // terrain and shadows are separate draw paths, so their fp32 depth
        // interpolations disagree by a few dozen ulps of the fragment depth
        // and the shadow's rim z-fights with the block top (speckle that
        // re-rolls as the camera drifts a subpixel). A constant bias of 128
        // ulps covers that spread at any resolution while staying far below
        // the 0.001 a model's feet sit higher, so shadows never bleed onto
        // the feet.
        let shadow_blob_pipeline = entity_pipeline_with(EntityPipelineOptions {
            label: "Entity shadows",
            cull_mode: Some(wgpu::Face::Back),
            depth_write: false,
            compare: wgpu::CompareFunction::GreaterEqual,
            bias: wgpu::DepthBiasState {
                constant: 128,
                slope_scale: 0.015,
                clamp: 0.0,
            },
            blend: alpha_blend,
            clouds: false,
            vertex: "vs_entity",
            fragment: "fs_entity_shadow",
            write_mask: wgpu::ColorWrites::ALL,
        });
        // RenderPipelines.ITEM_TRANSLUCENT: blended, depth tested and, like
        // every vanilla pipeline that does not turn it off, depth writing.
        // `LevelRenderer.executeClassicTransparency` draws the translucent
        // features before the translucent terrain, so without the writes
        // ice or water behind a dropped slime block or glass item would blend
        // over it and the item would all but vanish (#7031, #7033).
        let translucent_item_pipeline = entity_pipeline(
            "Translucent items",
            None,
            true,
            wgpu::CompareFunction::GreaterEqual,
            Default::default(),
            alpha_blend,
            false,
        );
        let cloud_pipeline = entity_pipeline(
            "Clouds",
            Some(wgpu::Face::Back),
            true,
            wgpu::CompareFunction::GreaterEqual,
            Default::default(),
            alpha_blend,
            true,
        );
        // RenderPipelines.TEXT_SEE_THROUGH: translucent, no depth test or
        // writes, culled like every world text pipeline (TEXT_SNIPPET keeps
        // RenderPipeline.Builder's default): a name tag or text display hides
        // its back.
        let see_through_pipeline = entity_pipeline_with(EntityPipelineOptions {
            label: "See-through text",
            cull_mode: Some(wgpu::Face::Back),
            depth_write: false,
            compare: wgpu::CompareFunction::Always,
            bias: Default::default(),
            blend: alpha_blend,
            clouds: false,
            vertex: "vs_entity",
            fragment: "fs_entity_unmarked",
            write_mask: wgpu::ColorWrites::ALL,
        });
        // The same over a Java shader pack's picture, which may already hold the hand: drawn at
        // one depth (`pack_primitives::SEE_THROUGH_DEPTH`) that only the hand is in front of.
        let see_through_over_pack_pipeline = entity_pipeline_with(EntityPipelineOptions {
            label: "See-through text over the shader pack",
            cull_mode: Some(wgpu::Face::Back),
            depth_write: false,
            compare: wgpu::CompareFunction::GreaterEqual,
            bias: Default::default(),
            blend: alpha_blend,
            clouds: false,
            vertex: "vs_entity",
            fragment: "fs_entity_unmarked",
            write_mask: wgpu::ColorWrites::ALL,
        });
        // RenderPipelines.TEXT_POLYGON_OFFSET: a text display's text and
        // background win against the surface they lie on (bias 1, 10), from
        // the front only.
        let text_polygon_offset_pipeline = entity_pipeline_with(EntityPipelineOptions {
            label: "Polygon offset text",
            cull_mode: Some(wgpu::Face::Back),
            depth_write: true,
            compare: wgpu::CompareFunction::GreaterEqual,
            bias: wgpu::DepthBiasState {
                constant: 10,
                slope_scale: 1.0,
                clamp: 0.0,
            },
            blend: alpha_blend,
            clouds: false,
            vertex: "vs_entity",
            fragment: "fs_world_text",
            write_mask: wgpu::ColorWrites::ALL,
        });
        let world_text_pipeline = world_text::pipeline(
            device,
            Some(&layouts.entity_layout),
            &layouts.entity_shader,
            (frame.format, frame.linear_light),
        );
        let entity_pipeline = entity_pipeline(
            "Entities",
            None,
            true,
            wgpu::CompareFunction::GreaterEqual,
            entity_bias,
            alpha_blend,
            false,
        );
        // The hand as `entity_pipeline` draws it, in the overlays' format.
        let overlay_hand = (frame.overlay_format != frame.format || frame.linear_light).then(|| {
            entity_pipeline_factory(
                kept,
                &layouts.entity_layout,
                &layouts.cloud_layout,
                &layouts.entity_shader,
                &ENTITY_VERTEX,
                frame.overlay_format,
                false,
            )(EntityPipelineOptions {
                label: "First-person hand",
                cull_mode: None,
                depth_write: true,
                compare: wgpu::CompareFunction::GreaterEqual,
                bias: entity_bias,
                blend: alpha_blend,
                clouds: false,
                vertex: "vs_entity",
                fragment: "fs_entity",
                write_mask: wgpu::ColorWrites::ALL,
            })
        });
        let static_entity_pipeline = static_entities(None, "fs_entity_unmarked");
        let static_text_pipeline = static_entities(Some(alpha_blend), "fs_entity");
        let energy_swirl_pipeline = entity_pipeline_with(EntityPipelineOptions {
            label: "Energy swirls",
            cull_mode: None,
            depth_write: false,
            compare: wgpu::CompareFunction::GreaterEqual,
            bias: Default::default(),
            blend: wgpu::BlendState {
                color: one_one,
                alpha: one_one,
            },
            clouds: false,
            vertex: "vs_entity",
            fragment: "fs_energy_swirl",
            write_mask: wgpu::ColorWrites::ALL,
        });
        let additive_pipeline = kept.create_render_pipeline(&additive_descriptor);
        // `RenderPipelines.DRAGON_RAYS` uses DepthStencilState.DEFAULT:
        // unlike eyes, a ray hides the faces and rays behind it.
        let dragon_rays_pipeline = kept.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Dragon death rays"),
            primitive: wgpu::PrimitiveState {
                cull_mode: Some(wgpu::Face::Back),
                ..additive_descriptor.primitive
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                depth_write_enabled: Some(true),
                ..additive_descriptor.depth_stencil.clone().unwrap()
            }),
            ..additive_descriptor.clone()
        });
        let lightning_pipeline = kept.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Lightning"),
            vertex: wgpu::VertexState {
                entry_point: Some("vs_lightning"),
                buffers: &lightning_vertex,
                ..additive_descriptor.vertex.clone()
            },
            ..additive_descriptor.clone()
        });
        let celestial = celestial::Celestial::new(
            kept,
            &layouts.entity_layout,
            &layouts.entity_shader,
            &ENTITY_VERTEX,
            (frame.format, frame.linear_light),
            wgpu::CompareFunction::Always,
        );
        let celestial_after_solid = celestial::Celestial::new(
            kept,
            &layouts.entity_layout,
            &layouts.entity_shader,
            &ENTITY_VERTEX,
            (frame.format, frame.linear_light),
            wgpu::CompareFunction::Equal,
        );
        let entity_outline = entity_outline::EntityOutline::new(
            device,
            (&layouts.entity_shader, &layouts.entity_layout, &ENTITY_VERTEX),
            frame.overlay_format,
        );
        }
        let hud = hud?;
        Ok(EntityPasses {
            hud,
            weather,
            cloud_pipeline,
            static_entity_pipeline,
            static_text_pipeline,
            celestial,
            celestial_after_solid,
            entity_outline,
            cloud_rebuild,
            entity_pipeline,
            crumbling_pipeline,
            shadow_blob_pipeline,
            translucent_item_pipeline,
            water_mask_pipeline,
            additive_pipeline,
            dragon_rays_pipeline,
            energy_swirl_pipeline,
            lightning_pipeline,
            see_through_pipeline,
            see_through_over_pack_pipeline,
            text_polygon_offset_pipeline,
            world_text_pipeline,
            overlay_hand,
        })
    }
}
