//! Shared terrain pipeline factory and the first parallel batch of world, sky and debug programs.

use super::*;

impl<'a> TerrainProgram<'a> {
    pub(in crate::gfx) fn new(setup: &'a Setup<'a>, layers: u32) -> Self {
        let Setup {
            device,
            kept,
            split,
            ..
        } = *setup;
        let shader = kept.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon terrain"),
            source: wgpu::ShaderSource::Wgsl(terrain_shader().into()),
        });
        let sprite_arrays = layers.div_ceil(split).max(1);
        if sprite_arrays > 1 {
            log::info!("Horizon: {layers} block textures in {sprite_arrays} arrays");
        }
        let sprite_constants = [
            ("SPRITE_ARRAYS", f64::from(sprite_arrays)),
            ("SPRITE_SPLIT", f64::from(split)),
        ];
        let terrain_entries = if surface_setup::mesh_shader::on(device) {
            surface_setup::mesh_shader::terrain_entries()
        } else {
            native_material::terrain_entries()
        };
        let bindings = kept.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Horizon terrain bindings"),
            entries: &terrain_entries,
        });
        let layout = kept.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Horizon terrain layout"),
            bind_group_layouts: &[Some(&bindings)],
            ..Default::default()
        });
        const INSTANCE_ATTRIBUTES: [wgpu::VertexAttribute; 1] =
            wgpu::vertex_attr_array![5=>Float32x4];
        let terrain_buffers = [
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TerrainVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &TERRAIN_ATTRIBUTES,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: 16,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &INSTANCE_ATTRIBUTES,
            }),
        ];
        // The solid terrain's fragment constants without HDR output's lighting, for the
        // frames HDR is off (`SolidPipeline`).
        let plain_constants = [
            sprite_constants[0],
            sprite_constants[1],
            ("HDR_LIGHTING", 0.0),
        ];
        Self {
            setup,
            shader,
            layout,
            bindings,
            terrain_buffers,
            sprite_constants,
            plain_constants,
            sprite_arrays,
        }
    }

    // `hud`: the debug crosshair, drawn with the HUD in the overlays' format, with its
    // coverage or without.
    fn pipeline_with(
        &self,
        constants: &[(&str, f64)],
        layout: &wgpu::PipelineLayout,
        label: &str,
        vertex: &str,
        fragment: &str,
        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
        topology: wgpu::PrimitiveTopology,
        cull: Option<wgpu::Face>,
        depth_write: bool,
        depth_test: bool,
        blend: Option<wgpu::BlendState>,
        hud: Option<bool>,
        samples: u32,
    ) -> wgpu::RenderPipeline {
        let mut constants = constants.to_vec();
        // The debug crosshair draws with the HUD, in gamma.
        constants.extend(linear_blend::frame_constants(
            self.setup.frame.format,
            self.setup.frame.linear_light && hud.is_none(),
        ));
        let desc = wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some(vertex),
                compilation_options: Default::default(),
                buffers,
            },
            primitive: wgpu::PrimitiveState {
                topology,
                cull_mode: cull,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(depth_write),
                depth_compare: Some(if depth_test {
                    wgpu::CompareFunction::GreaterEqual
                } else {
                    wgpu::CompareFunction::Always
                }),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: msaa::state(samples),
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some(fragment),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &constants,
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format: if hud.is_some() {
                        self.setup.frame.overlay_format
                    } else {
                        self.setup.frame.format
                    },
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        };
        if hud == Some(true) {
            hud_coverage::pipeline(
                self.setup.device,
                &desc,
                wgpu::ShaderSource::Wgsl(terrain_shader().into()),
            )
            .expect("the debug crosshair's coverage")
        } else {
            self.setup.kept.create_render_pipeline(&desc)
        }
    }

    pub(super) fn pipeline_in(
        &self,
        layout: &wgpu::PipelineLayout,
        label: &str,
        vertex: &str,
        fragment: &str,
        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
        topology: wgpu::PrimitiveTopology,
        cull: Option<wgpu::Face>,
        depth_write: bool,
        depth_test: bool,
        blend: Option<wgpu::BlendState>,
    ) -> wgpu::RenderPipeline {
        self.pipeline_with(
            &self.sprite_constants,
            layout,
            label,
            vertex,
            fragment,
            buffers,
            topology,
            cull,
            depth_write,
            depth_test,
            blend,
            None,
            1,
        )
    }

    // A solid terrain pipeline (`cull` faces culled, depth written, no blend) without HDR
    // output's lighting, and with it where the display offers HDR output.
    pub(super) fn solid_in(
        &self,
        layout: &wgpu::PipelineLayout,
        label: &str,
        vertex: &str,
        fragment: &str,
        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
        cull: wgpu::Face,
    ) -> SolidPipeline {
        let build = |constants: &[(&str, f64)], fragment: &str, samples| {
            self.pipeline_with(
                constants,
                layout,
                label,
                vertex,
                fragment,
                buffers,
                wgpu::PrimitiveTopology::TriangleList,
                Some(cull),
                true,
                true,
                None,
                None,
                samples,
            )
        };
        let pair = |fragment, samples| SolidPipeline {
            plain: build(&self.plain_constants, fragment, samples),
            hdr: self
                .setup
                .hdr
                .then(|| build(&self.sprite_constants, fragment, samples)),
            msaa: None,
        };
        // 4x MSAA draws the solid quads in one pass: the cutout pass's pipelines get none.
        let multisampled =
            self.setup.msaa && fragment == "fs_solid" && !vertex.ends_with("_cutout");
        SolidPipeline {
            msaa: multisampled.then(|| Box::new(pair("fs_solid_msaa", msaa::SAMPLES))),
            ..pair(fragment, 1)
        }
    }

    fn pipeline(
        &self,
        label: &str,
        vertex: &str,
        fragment: &str,
        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
        topology: wgpu::PrimitiveTopology,
        cull: Option<wgpu::Face>,
        depth_write: bool,
        depth_test: bool,
        blend: Option<wgpu::BlendState>,
    ) -> wgpu::RenderPipeline {
        self.pipeline_in(
            &self.layout,
            label,
            vertex,
            fragment,
            buffers,
            topology,
            cull,
            depth_write,
            depth_test,
            blend,
        )
    }

    // The water mirror's camera sees the world from the other side of the plane, and a
    // mirrored world view's picture is flipped (`world_views::Flipped`): each turns the
    // winding round, so their terrain culls the front.
    fn front(
        &self,
        label: &str,
        fragment: &str,
        blend: Option<wgpu::BlendState>,
    ) -> wgpu::RenderPipeline {
        self.pipeline(
            label,
            "vs_terrain",
            fragment,
            &self.terrain_buffers,
            wgpu::PrimitiveTopology::TriangleList,
            Some(wgpu::Face::Front),
            true,
            true,
            blend,
        )
    }

    // Depth-equal (`z == 0.0` in reversed-Z) sky pipelines for drawing after
    // solid terrain: only pixels left untouched at the cleared far plane run
    // the sky fragment shaders.
    fn sky_depth_equal(
        &self,
        label: &str,
        vertex: &str,
        fragment: &str,
        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
        blend: Option<wgpu::BlendState>,
    ) -> wgpu::RenderPipeline {
        let mut constants = self.sprite_constants.to_vec();
        constants.extend(linear_blend::frame_constants(
            self.setup.frame.format,
            self.setup.frame.linear_light,
        ));
        self.setup
            .kept
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&self.layout),
                vertex: wgpu::VertexState {
                    module: &self.shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::Equal),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &self.shader,
                    entry_point: Some(fragment),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &constants,
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.setup.frame.format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
    }

    // Flat draws bring per-section pipelines of their own (below): these are for
    // the backends without them, or when the flat ones can't be made.
    pub(super) fn buffered_solids(&self) -> BufferedSolids {
        let parallel = self.setup.parallel;
        together! { parallel;
        let solid = self.solid_in(
            &self.layout,
            "Terrain solid",
            "vs_terrain",
            "fs_solid",
            &self.terrain_buffers,
            wgpu::Face::Back,
        );
        // `solid` in two passes (terrain.wgsl's `opaque_quad`, `mesher::Part`), for the
        // world pass without a shader pack: no cutout first, through a shader that never
        // discards, then the rest.
        let solid_opaque = self.solid_in(
            &self.layout,
            "Terrain solid opaque",
            "vs_terrain_opaque",
            "fs_opaque",
            &self.terrain_buffers,
            wgpu::Face::Back,
        );
        let solid_cutout = self.solid_in(
            &self.layout,
            "Terrain solid cutout",
            "vs_terrain_cutout",
            "fs_solid",
            &self.terrain_buffers,
            wgpu::Face::Back,
        );
        let solid_mirror = self.front("Terrain solid (mirrored)", "fs_solid_mirror", None);
        let flipped = self.solid_in(
            &self.layout,
            "Terrain solid (flipped)",
            "vs_terrain",
            "fs_solid",
            &self.terrain_buffers,
            wgpu::Face::Front,
        );
        }
        (solid, solid_opaque, solid_cutout, solid_mirror, flipped)
    }

    pub(in crate::gfx) fn scene_pipelines(
        &self,
        panorama_faces: &Arc<panorama::Faces>,
        shown_panorama: Option<&panorama::Panorama>,
    ) -> ScenePipelines {
        let Setup {
            device,
            adapter,
            kept,
            frame,
            parallel,
            split,
            ..
        } = *self.setup;
        let alpha_blend = wgpu::BlendState::ALPHA_BLENDING;
        let debug_line_attributes =
            wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Unorm8x4,3=>Float32];
        let debug_line_buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: 32,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &debug_line_attributes,
        })];
        let tri = wgpu::PrimitiveTopology::TriangleList;
        let alpha = Some(alpha_blend);
        let sunrise_attributes = wgpu::vertex_attr_array![0=>Float32x4, 1=>Float32];
        let sunrise_buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: 20,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &sunrise_attributes,
        })];
        let sunrise_blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            // The sky's HDR alpha is the destination's; the fan only tints it.
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        // The debug crosshair with the HUD: with its coverage on the layered frame, and in the
        // overlays' format where that isn't the frame's.
        let crosshair = |coverage| {
            self.pipeline_with(
                &self.sprite_constants,
                &self.layout,
                "3d crosshair",
                "vs_debug_line",
                "fs_debug_line",
                &debug_line_buffers,
                wgpu::PrimitiveTopology::TriangleStrip,
                None,
                false,
                false,
                Some(alpha_blend),
                Some(coverage),
                1,
            )
        };
        let flat_wanted = flat::wanted(adapter, device);
        let compute = animate::SpriteAnimator::compute(adapter, device);
        together! { parallel;
        let fluid_pipeline = fluid::pipeline(
            device,
            Some(&self.layout),
            &self.shader,
            (frame.format, frame.linear_light),
            &self.sprite_constants,
        );
        let terrain_model_pipelines = terrain_model::pipelines(
            device,
            Some(&self.layout),
            &self.shader,
            (frame.format, frame.linear_light),
            &self.sprite_constants,
        );
        let buffered = (!flat_wanted).then(|| self.buffered_solids());
        let translucent_flipped = self.front("Terrain translucent (flipped)", "fs_translucent", alpha);
        let translucent = self.pipeline(
            "Terrain translucent",
            "vs_terrain",
            "fs_translucent",
            &self.terrain_buffers,
            tri,
            Some(wgpu::Face::Back),
            true,
            true,
            Some(alpha_blend),
        );
        // Only the water mirror draws it: the colour over the clear's, the clear's alpha kept
        // (`native_post::MIRROR_SKY_BLEND`).
        let sky = self.pipeline(
            "Sky",
            "vs_sky",
            "fs_sky",
            &[],
            tri,
            None,
            false,
            false,
            Some(native_post::MIRROR_SKY_BLEND),
        );
        let sky_base = self.pipeline(
            "Sky base",
            "vs_sky",
            "fs_sky_base",
            &[],
            tri,
            None,
            false,
            false,
            None,
        );
        let sky_base_after_solid =
            self.sky_depth_equal("Sky base (after solid)", "vs_sky", "fs_sky_base", &[], None);
        let sunrise_pipeline = self.pipeline(
            "Sunrise fan",
            "vs_sunrise",
            "fs_sunrise",
            &sunrise_buffers,
            tri,
            None,
            false,
            false,
            Some(sunrise_blend),
        );
        let sunrise_after_solid = self.sky_depth_equal(
            "Sunrise fan (after solid)",
            "vs_sunrise_depth",
            "fs_sunrise",
            &sunrise_buffers,
            Some(sunrise_blend),
        );
        let dark_disc = self.pipeline(
            "Dark disc",
            "vs_sky",
            "fs_dark_disc",
            &[],
            tri,
            None,
            false,
            false,
            Some(alpha_blend),
        );
        let dark_disc_after_solid = self.sky_depth_equal(
            "Dark disc (after solid)",
            "vs_sky",
            "fs_dark_disc",
            &[],
            Some(alpha_blend),
        );
        let depth_reset = kept.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Hand depth reset"),
            layout: Some(&self.layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs_sky"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some("fs_depth_reset"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &self.sprite_constants,
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format: frame.format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::empty(),
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let lines = self.pipeline(
            "Block outline",
            "vs_line",
            "fs_line",
            &debug_line_buffers,
            wgpu::PrimitiveTopology::TriangleStrip,
            None,
            true,
            true,
            Some(alpha_blend),
        );
        // LevelRenderer.submitBlockOutline draws the black stroke below a high-contrast outline.
        let lines_secondary = self.pipeline(
            "Block outline secondary",
            "vs_line",
            "fs_line",
            &debug_line_buffers,
            wgpu::PrimitiveTopology::TriangleStrip,
            None,
            false,
            true,
            Some(alpha_blend),
        );
        // RenderPipelines.LINES: DepthStencilState.DEFAULT, so an opaque hitbox or
        // chunk border keeps the water and clouds drawn after it behind it.
        let debug_lines_opaque = self.pipeline(
            "Debug lines opaque",
            "vs_debug_line",
            "fs_debug_line",
            &debug_line_buffers,
            wgpu::PrimitiveTopology::TriangleStrip,
            None,
            true,
            true,
            Some(alpha_blend),
        );
        let debug_lines = self.pipeline(
            "Debug lines",
            "vs_debug_line",
            "fs_debug_line",
            &debug_line_buffers,
            wgpu::PrimitiveTopology::TriangleStrip,
            None,
            false,
            true,
            Some(alpha_blend),
        );
        let debug_lines_on_top = self.pipeline(
            "Debug lines on top",
            "vs_debug_line",
            "fs_debug_line",
            &debug_line_buffers,
            wgpu::PrimitiveTopology::TriangleStrip,
            None,
            false,
            false,
            Some(alpha_blend),
        );
        let debug_crosshair = frame.hud_layer.then(|| crosshair(true));
        let overlay_crosshair =
            (frame.overlay_format != frame.format || frame.linear_light).then(|| crosshair(false));
        let emission_stats = hdr_stats::EmissionStats::new(device, split, self.sprite_arrays);
        let entity_skin = entity_skin::EntitySkin::new(device, compute);
        let particle_expand = particle_expand::ParticleExpand::new(device, compute);
        let world_post = world_post::Post::new(device, frame.format);
        let stars = stars::Stars::new(device, (frame.format, frame.linear_light));
        let custom_sky = custom_sky::CustomSky::new(device, (frame.format, frame.linear_light));
        let panorama = panorama::Panorama::new(
            device,
            frame.format,
            panorama_faces.clone(),
            shown_panorama,
        );
        let world_primitives =
            world_primitives::WorldPrimitives::new(device, (frame.format, frame.linear_light));
        }
        ScenePipelines {
            fluid_pipeline,
            terrain_model_pipelines,
            buffered,
            translucent_flipped,
            translucent,
            sky,
            sky_base,
            sky_base_after_solid,
            sunrise_pipeline,
            sunrise_after_solid,
            dark_disc,
            dark_disc_after_solid,
            depth_reset,
            lines,
            lines_secondary,
            debug_lines_opaque,
            debug_lines,
            debug_lines_on_top,
            debug_crosshair,
            overlay_crosshair,
            emission_stats,
            entity_skin,
            particle_expand,
            world_post,
            stars,
            custom_sky,
            panorama,
            world_primitives,
            flat_wanted,
            compute,
        }
    }
}
