// Direct mesh shader terrain pipelines and per-frame draw coordinator.

/// Builds a direct mesh-only (`task: None`) terrain pipeline pairing `ms_terrain`
/// with the requested fragment entry point (`fs_opaque` or `fs_solid`).
pub(in crate::gfx) fn create_mesh_terrain_pipeline(
    device: &wgpu::Device,
    layout: Option<&wgpu::PipelineLayout>,
    module: &wgpu::ShaderModule,
    fragment_entry: &str,
    color_format: wgpu::TextureFormat,
    depth_format: Option<wgpu::TextureFormat>,
    constants: &[(&str, f64)],
) -> wgpu::RenderPipeline {
    create_mesh_terrain_pipeline_cached(
        device,
        layout,
        module,
        fragment_entry,
        color_format,
        depth_format,
        constants,
        None,
    )
}

pub(in crate::gfx) fn create_mesh_terrain_pipeline_cached(
    device: &wgpu::Device,
    layout: Option<&wgpu::PipelineLayout>,
    module: &wgpu::ShaderModule,
    fragment_entry: &str,
    color_format: wgpu::TextureFormat,
    depth_format: Option<wgpu::TextureFormat>,
    constants: &[(&str, f64)],
    cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    create_mesh_terrain_pipeline_with(
        device,
        Some("Terrain direct mesh pipeline"),
        layout,
        module,
        "ms_terrain",
        fragment_entry,
        &[Some(wgpu::ColorTargetState {
            format: color_format,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        })],
        depth_format,
        wgpu::CompareFunction::GreaterEqual,
        true,
        Default::default(),
        constants,
        cache,
    )
}

/// Builds a direct mesh-only (`task: None`) pipeline with caller-specified color targets,
/// depth compare/write state, and multisample state (shared by vanilla terrain, visbuffer,
/// and future MRT / MSAA / v0.2 material pipelines).
pub(in crate::gfx) fn create_mesh_terrain_pipeline_with(
    device: &wgpu::Device,
    label: Option<&str>,
    layout: Option<&wgpu::PipelineLayout>,
    module: &wgpu::ShaderModule,
    mesh_entry: &str,
    fragment_entry: &str,
    targets: &[Option<wgpu::ColorTargetState>],
    depth_format: Option<wgpu::TextureFormat>,
    depth_compare: wgpu::CompareFunction,
    depth_write_enabled: bool,
    multisample: wgpu::MultisampleState,
    constants: &[(&str, f64)],
    cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    device.create_mesh_pipeline(&wgpu::MeshPipelineDescriptor {
        label,
        layout,
        task: None,
        mesh: wgpu::MeshState {
            module,
            entry_point: Some(mesh_entry),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants,
                ..Default::default()
            },
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: Some(wgpu::Face::Back),
            ..Default::default()
        },
        depth_stencil: depth_format.map(|format| wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(depth_write_enabled),
            depth_compare: Some(depth_compare),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample,
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fragment_entry),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants,
                ..Default::default()
            },
            targets,
        }),
        multiview: None,
        cache,
    })
}

fn create_vis_mesh_pipeline(
    device: &wgpu::Device,
    layout: Option<&wgpu::PipelineLayout>,
    module: &wgpu::ShaderModule,
    mesh_entry: &str,
    fragment_entry: &str,
    constants: &[(&str, f64)],
) -> wgpu::RenderPipeline {
    create_mesh_terrain_pipeline_with(
        device,
        Some("Terrain visbuffer direct mesh pipeline"),
        layout,
        module,
        mesh_entry,
        fragment_entry,
        &[Some(wgpu::ColorTargetState {
            format: crate::gfx::visbuffer::IDS,
            blend: None,
            write_mask: wgpu::ColorWrites::RED,
        })],
        Some(wgpu::TextureFormat::Depth32Float),
        wgpu::CompareFunction::GreaterEqual,
        true,
        Default::default(),
        constants,
        None,
    )
}

/// Renderer-owned hardware direct mesh-shader terrain store and pipelines.
pub(in crate::gfx) struct MeshTerrain {
    pub(in crate::gfx) store: MeshSectionStore,
    opaque_plain: wgpu::RenderPipeline,
    opaque_hdr: Option<wgpu::RenderPipeline>,
    cutout_plain: wgpu::RenderPipeline,
    cutout_hdr: Option<wgpu::RenderPipeline>,
    vis_opaque: wgpu::RenderPipeline,
    vis_cutout: wgpu::RenderPipeline,
}

impl MeshTerrain {
    /// Initializes the mesh section store using the Triton-style device/cache-aware autotuner
    /// (loading from `<game_home>/cache/mesh-shader-tune.json` or calibrating on cache miss).
    /// Also returns the measured [`TerrainBackend`] recommendation so `Renderer::new` can apply
    /// `Auto (Flat)` / `Auto (MDI)` on the default path even when mesh shaders are not chosen
    /// or not offered by the adapter.
    pub fn new_autotuned(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        info: &wgpu::AdapterInfo,
        group0: &wgpu::BindGroupLayout,
        group1: &wgpu::BindGroupLayout,
        mdi_pipeline: Option<&wgpu::RenderPipeline>,
        multi_draw: bool,
        mut cull: Option<&mut crate::gfx::cull::Cull>,
        color_cfg: (wgpu::TextureFormat, bool),
        sprite_constants: &[(&str, f64)],
        has_hdr: bool,
        mode: Switch,
    ) -> (Option<Self>, Option<super::mesh_autotune::TerrainBackend>) {
        if mode == Switch::Off {
            return (None, None);
        }
        let cache_path = super::mesh_autotune::default_cache_path();
        let Some(outcome) = super::mesh_autotune::resolve_mesh_tune(
            device,
            queue,
            info,
            group0,
            group1,
            mdi_pipeline,
            multi_draw,
            cull.as_deref_mut(),
            color_cfg,
            sprite_constants,
            &cache_path,
            super::mesh_autotune::TuneDirective::from_env(),
        ) else {
            return (None, None);
        };
        if mode == Switch::Auto
            && outcome.recommended_backend != super::mesh_autotune::TerrainBackend::Mesh
        {
            log::info!(
                "Horizon terrain autotune: Auto selected {} for {} ({:?}; mdi={:?}ns); \
                 keeping non-mesh terrain pipeline",
                outcome.recommended_backend.as_str(),
                info.name,
                info.backend,
                outcome.mdi_baseline_ns,
            );
            return (None, Some(outcome.recommended_backend));
        }
        let hiz_read_layout = cull.as_deref().and_then(|c| c.hiz_read_layout());
        let terrain = Self::new_with_config(
            device,
            group0,
            group1,
            hiz_read_layout,
            color_cfg,
            sprite_constants,
            has_hdr,
            outcome.config,
        );
        (terrain, Some(outcome.recommended_backend))
    }

    pub(in crate::gfx) fn new_with_config(
        device: &wgpu::Device,
        group0: &wgpu::BindGroupLayout,
        group1: &wgpu::BindGroupLayout,
        hiz_read_layout: Option<&wgpu::BindGroupLayout>,
        (color_format, linear_light): (wgpu::TextureFormat, bool),
        sprite_constants: &[(&str, f64)],
        has_hdr: bool,
        config: MeshShaderConfig,
    ) -> Option<Self> {
        let store = new_store(device, hiz_read_layout, config)?;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon terrain direct mesh shader"),
            source: wgpu::ShaderSource::Wgsl(shader_with(config).into()),
        });
        let layout = pipeline_layout(device, group0, group1, store.bind_group_layout());
        let frame_consts = crate::gfx::linear_blend::frame_constants(color_format, linear_light);
        let mut hdr_constants = Vec::with_capacity(sprite_constants.len() + frame_consts.len());
        hdr_constants.extend_from_slice(sprite_constants);
        hdr_constants.extend_from_slice(&frame_consts);

        let mut plain_constants = Vec::with_capacity(hdr_constants.len() + 1);
        plain_constants.extend_from_slice(sprite_constants);
        plain_constants.push(("HDR_LIGHTING", 0.0));
        plain_constants.extend_from_slice(&frame_consts);

        let depth = Some(wgpu::TextureFormat::Depth32Float);
        let opaque_plain = create_mesh_terrain_pipeline(
            device,
            Some(&layout),
            &module,
            "fs_opaque",
            color_format,
            depth,
            &plain_constants,
        );
        let cutout_plain = create_mesh_terrain_pipeline(
            device,
            Some(&layout),
            &module,
            "fs_solid",
            color_format,
            depth,
            &plain_constants,
        );
        let (opaque_hdr, cutout_hdr) = if has_hdr {
            (
                Some(create_mesh_terrain_pipeline(
                    device,
                    Some(&layout),
                    &module,
                    "fs_opaque",
                    color_format,
                    depth,
                    &hdr_constants,
                )),
                Some(create_mesh_terrain_pipeline(
                    device,
                    Some(&layout),
                    &module,
                    "fs_solid",
                    color_format,
                    depth,
                    &hdr_constants,
                )),
            )
        } else {
            (None, None)
        };
        let vis_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon terrain visbuffer direct mesh shader"),
            source: wgpu::ShaderSource::Wgsl(vis_shader_with(config).into()),
        });
        let vis_opaque = create_vis_mesh_pipeline(
            device,
            Some(&layout),
            &vis_module,
            "ms_vis_opaque",
            "fs_vis_mesh_id",
            &plain_constants,
        );
        let vis_cutout = create_vis_mesh_pipeline(
            device,
            Some(&layout),
            &vis_module,
            "ms_vis_cutout",
            "fs_vis_mesh_cutout",
            &plain_constants,
        );
        Some(Self {
            store,
            opaque_plain,
            opaque_hdr,
            cutout_plain,
            cutout_hdr,
            vis_opaque,
            vis_cutout,
        })
    }

    pub fn uses_hiz(&self) -> bool {
        self.store.uses_hiz()
    }

    /// Swaps the retained mesh section store during renderer replacement on the same device.
    pub fn take_store(&mut self, device: &wgpu::Device, from: &mut Self) {
        std::mem::swap(&mut self.store.table, &mut from.store.table);
        std::mem::swap(&mut self.store.gpu_pages, &mut from.store.gpu_pages);
        for store in [&mut self.store, &mut from.store] {
            for pg in store.gpu_pages.values_mut() {
                pg.bind_group = create_page_bind_group(
                    device,
                    &store.bind_group_layout,
                    &pg.active_slices,
                    &pg.draw_uniform,
                    &pg.state,
                );
                pg.cull_bind_group = create_cull_bind_group(
                    device,
                    &store.cull_bind_group_layout,
                    &pg.resident_storage,
                    &pg.active_slices,
                    &pg.temp_slices,
                    &pg.state,
                    &pg.occl_candidates,
                    &pg.seen_bits,
                    &pg.cull_uniform,
                    &pg.cutout_offsets,
                    &pg.cutout_block_sums,
                );
                pg.finalize_bind_group = create_finalize_bind_group(
                    device,
                    &store.finalize_bind_group_layout,
                    &pg.indirect,
                );
                pg.prepared_revision = 0;
                pg.seen_needs_reset = true;
            }
            store.active_pages.clear();
            store.last_camera = None;
        }
    }

    pub fn insert_section_mesh(
        &mut self,
        page: u32,
        solid_base: u32,
        section_pos: [i32; 3],
        packed: bool,
        sides: &crate::mesher::Sides,
        mesh: &crate::mesher::SectionMesh,
    ) {
        if !mesh.meshlets.is_empty() && (packed == !mesh.packed.is_empty()) {
            self.store
                .insert_section_at(page, solid_base, section_pos, &mesh.meshlets);
        } else {
            let meshlets = crate::mesher::meshlet::build_section_meshlets(
                sides,
                &mesh.solid,
                if packed { &mesh.packed } else { &[] },
            );
            self.store
                .insert_section_at(page, solid_base, section_pos, &meshlets);
        }
    }

    pub fn prepare_gpu_cull_frame(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        flat: &crate::gfx::flat::Flat,
        camera: glam::DVec3,
        planes: [[f32; 4]; 6],
        view_proj: [[f32; 4]; 4],
        eye: [f32; 4],
        viewport: [f32; 2],
        merged_spread: f32,
        no_eye: bool,
        occlude: bool,
        timing: Option<&mut crate::gfx::pack_timing::PassTiming>,
    ) -> Option<usize> {
        self.store.prepare_gpu_cull_pages(
            device,
            uploads,
            encoder,
            |p| flat.page_group(p),
            camera,
            planes,
            view_proj,
            eye,
            viewport,
            merged_spread,
            no_eye,
            occlude,
            timing,
        )
    }

    pub fn run_phase2_hiz(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        flat: &crate::gfx::flat::Flat,
        hiz_read_group: &wgpu::BindGroup,
        timing: Option<&mut crate::gfx::pack_timing::PassTiming>,
    ) {
        self.store
            .run_phase2_hiz(encoder, |p| flat.page_group(p), hiz_read_group, timing);
    }

    pub fn forget_uploads(&mut self) {
        self.store.forget_uploads();
    }

    pub fn active_pages(&self) -> &[u32] {
        self.store.active_pages()
    }

    pub fn mesh_shape(&self, device: &wgpu::Device) -> crate::gfx::native_material::MeshShape {
        // Conservative cap at the EXT_mesh_shader guaranteed minimum (32 KiB) so 32-quad slices
        // don't exceed hardware maxMeshOutputMemorySize on devices whose compute shared memory is
        // larger than their mesh output memory.
        const MIN_EXT_MESH_OUTPUT_MEMORY_BYTES: u32 = 32 * 1024;
        crate::gfx::native_material::MeshShape {
            config: self.store.config(),
            max_mesh_output_memory_size: device
                .limits()
                .max_compute_workgroup_storage_size
                .min(MIN_EXT_MESH_OUTPUT_MEMORY_BYTES),
            page_bind_group_layout: self.store.bind_group_layout().clone(),
        }
    }

    pub fn draw_pack_solid<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        flat: &'a crate::gfx::flat::Flat,
        layers: crate::gfx::external::MeshLayers<'a>,
    ) {
        if layers.uses_prepass
            && let Some(depth) = layers.depth
        {
            self.draw_passes(pass, |p| flat.page_group(p), depth, depth);
        }
        self.draw_passes(pass, |p| flat.page_group(p), layers.solid, layers.solid);
    }

    pub fn draw_solid<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        flat: &'a crate::gfx::flat::Flat,
        hdr: bool,
    ) {
        let opaque_pipe = if hdr {
            self.opaque_hdr.as_ref().unwrap_or(&self.opaque_plain)
        } else {
            &self.opaque_plain
        };
        let cutout_pipe = if hdr {
            self.cutout_hdr.as_ref().unwrap_or(&self.cutout_plain)
        } else {
            &self.cutout_plain
        };
        self.draw_passes(pass, |p| flat.page_group(p), opaque_pipe, cutout_pipe);
    }

    pub fn draw_vis_ids<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        flat: &'a crate::gfx::flat::Flat,
    ) {
        self.draw_passes(
            pass,
            |p| flat.page_group(p),
            &self.vis_opaque,
            &self.vis_cutout,
        );
    }

    fn draw_passes<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        page_group: impl Fn(u32) -> Option<&'a wgpu::BindGroup>,
        opaque_pipe: &'a wgpu::RenderPipeline,
        cutout_pipe: &'a wgpu::RenderPipeline,
    ) {
        for (pass_kind, pipeline) in [(PASS_OPAQUE, opaque_pipe), (PASS_CUTOUT, cutout_pipe)] {
            pass.set_pipeline(pipeline);
            for &page in self.store.active_pages() {
                let Some(group1) = page_group(page) else {
                    continue;
                };
                let Some(draw) = self.store.page_draw(page, pass_kind) else {
                    continue;
                };
                pass.set_bind_group(1, group1, &[]);
                pass.set_bind_group(2, draw.bind_group, &[draw.uniform_offset]);
                pass.draw_mesh_tasks_indirect(draw.indirect_buffer, draw.indirect_offset);
            }
        }
    }
}
