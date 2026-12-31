use super::tests::*;
use super::*;
use crate::mesher::{
    OPAQUE_LAYER, TerrainVertex, UV_STEPS,
    meshlet::build_section_meshlets,
    packed::{PACKED_BASE, layout},
};

#[test]
fn direct_mesh_pipeline_and_hiz_occlusion_hardware_parity() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = mesh_shader_adapter() else {
        return;
    };
    let Some((device, queue)) = open_mesh_device(&adapter, "Direct mesh + Hi-Z parity test") else {
        return;
    };
    let color_format = wgpu::TextureFormat::Rgba8Unorm;
    let depth_format = wgpu::TextureFormat::Depth32Float;
    let mut cull =
        crate::gfx::cull::Cull::new(&device, color_format, crate::gfx::cull::DepthTest::Compute)
            .expect("compute Hi-Z cull available on mesh shader adapter");
    let hiz_layout = cull.hiz_read_layout().expect("Hi-Z read layout");

    let g0_layout = group0_layout(&device);
    let g1_layout = group1_layout(&device);
    let mut terrain = MeshTerrain::new_with_config(
        &device,
        &g0_layout,
        &g1_layout,
        Some(hiz_layout),
        (color_format, false),
        &[("SPRITE_ARRAYS", 1.0), ("SPRITE_SPLIT", 2048.0)],
        false,
        MeshShaderConfig::default().with_hiz(true),
    )
    .expect("MeshTerrain initialized");
    assert!(terrain.uses_hiz());

    let camera = downward_camera(&device, &queue, "Mesh test globals");

    let sprite_view = white_view(&device, &queue, "sprites", 2);
    let sprite_views: [wgpu::TextureView; 8] = std::array::from_fn(|_| sprite_view.clone());
    let lightmap_view = white_view(&device, &queue, "lightmap", 1);
    let emission_view = white_view(&device, &queue, "emission", 1);
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
    let group0 = crate::gfx::terrain_group(
        &device,
        "Mesh test group0",
        &g0_layout,
        &camera.globals,
        &sprite_views,
        &sampler,
        &lightmap_view,
        &sampler,
        &emission_view,
    );

    // Two sections on page 0:
    // - Near occluder section at origin [-8, -10, -8] (y=-8, dist=8 < 24 -> always Phase 1)
    //   filling the full screen with opaque RED.
    // - Far occluded section at origin [-8, -60, -8] (y=-58, dist=58 > 24) behind the red wall
    //   with opaque GREEN.
    let make_wall = |layer: u16, color: u32| -> Vec<TerrainVertex> {
        let mut verts = Vec::new();
        for gx in 0..16 {
            for gz in 0..16 {
                let x = gx as f32;
                let z = gz as f32;
                let v = |dx, dz| TerrainVertex {
                    pos: [x + dx, 2.0, z + dz],
                    uv: [0, 0],
                    layer,
                    light: 0xF0F0,
                    color,
                };
                verts.extend_from_slice(&[v(0.0, 0.0), v(0.0, 1.0), v(1.0, 1.0), v(1.0, 0.0)]);
            }
        }
        verts
    };

    let mut near_solid = make_wall(OPAQUE_LAYER, 0xFF00_00FF); // RED
    let mut near_tints = vec![0xFF_0000; 256];
    let near_sides = crate::mesher::sort_tinted(&mut near_solid, &mut near_tints);
    let near_packed = layout(&near_solid, &near_tints);
    let near_meshlets = build_section_meshlets(&near_sides, &near_solid, &near_packed);

    let mut far_solid = make_wall(OPAQUE_LAYER, 0xFF00_FF00); // GREEN
    let mut far_tints = vec![0x00_FF00; 256];
    let far_sides = crate::mesher::sort_tinted(&mut far_solid, &mut far_tints);
    let far_packed = layout(&far_solid, &far_tints);
    let far_meshlets = build_section_meshlets(&far_sides, &far_solid, &far_packed);

    // Place near at slot 0 (block 0..), far at slot 512 (block 8..).
    let near_slot = 0u32;
    let far_slot = 512u32;
    let total_slots = (far_slot as usize) + far_packed.len().max(64);
    let mut arena_words = vec![[0u32; 6]; total_slots];
    arena_words[..near_packed.len()].copy_from_slice(&near_packed);
    arena_words[far_slot as usize..far_slot as usize + far_packed.len()]
        .copy_from_slice(&far_packed);
    let arena_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Test arena page 0"),
        size: (arena_words.len() * 24) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&arena_buf, 0, bytemuck::cast_slice(&arena_words));

    let mut block_slots = vec![0u32; total_slots.div_ceil(64).max(16)];
    for slot in block_slots.iter_mut().take(near_packed.len().div_ceil(64)) {
        *slot = 1;
    }
    let far_start_blk = far_slot as usize / 64;
    let far_end_blk = (far_slot as usize + far_packed.len()).div_ceil(64);
    for slot in &mut block_slots[far_start_blk..far_end_blk] {
        *slot = 2;
    }
    let origins: [[f32; 4]; 3] = [
        [0.0, 0.0, 0.0, 0.0],
        [-8.0, -10.0, -8.0, 1.0 / UV_STEPS],
        [-8.0, -60.0, -8.0, 1.0 / UV_STEPS],
    ];
    let block_slots_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Test block_slots"),
        size: (block_slots.len() * 4) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&block_slots_buf, 0, bytemuck::cast_slice(&block_slots));
    let origins_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Test slot_origins"),
        size: std::mem::size_of_val(&origins) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&origins_buf, 0, bytemuck::cast_slice(&origins));
    let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Test group1"),
        layout: &g1_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: block_slots_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: origins_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: crate::gfx::flat::ARENA_BINDING,
                resource: arena_buf.as_entire_binding(),
            },
        ],
    });
    let mut uploads = crate::gfx::upload::Uploads::new(&device);

    terrain
        .store
        .insert_section(0, PACKED_BASE + near_slot * 4, &near_meshlets);
    terrain
        .store
        .insert_section(0, PACKED_BASE + far_slot * 4, &far_meshlets);

    let size = wgpu::Extent3d {
        width: 64,
        height: 64,
        depth_or_array_layers: 1,
    };
    let color_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Test color"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: color_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let color_view = color_tex.create_view(&Default::default());
    let vis_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Test vis IDs"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: crate::gfx::visbuffer::IDS,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let vis_view = vis_tex.create_view(&Default::default());
    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Test depth"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: depth_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let depth_view = depth_tex.create_view(&Default::default());
    cull.bind_depth(&device, &depth_view);

    // Run 9 frames so the 1/8th periodic retest retires all occluded far meshlets in `seen_bits`.
    let cam = glam::DVec3::ZERO;
    for _ in 0..9 {
        let mut enc = device.create_command_encoder(&Default::default());
        let calls = terrain.store.prepare_gpu_cull_pages(
            &device,
            &mut uploads,
            &mut enc,
            |p| (p == 0).then_some(&group1),
            cam,
            camera.planes,
            camera.view_proj,
            [0.0; 4],
            [64.0, 64.0],
            camera.merged_spread,
            false,
            true,
            None,
        );
        assert_eq!(calls, Some(2));
        {
            let mut rpass = clear_pass(
                &mut enc,
                "Phase 1 color",
                &[clear_target(&color_view, wgpu::Color::BLACK)],
                &depth_view,
            );
            draw_plain_page_zero(&terrain, &mut rpass, &group0, &group1);
        }
        cull.build_hiz(&mut enc, None);
        let hiz = cull.hiz_read_group().expect("hiz read group");
        terrain
            .store
            .run_phase2_hiz(&mut enc, |p| (p == 0).then_some(&group1), hiz, None);
        {
            let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Phase 2 color"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            draw_plain_page_zero(&terrain, &mut rpass, &group0, &group1);
        }
        uploads.finish(&enc);
        queue.submit([enc.finish()]);
    }

    // Verify Phase 2 state drew 0 slices (far wall completely occluded by near wall!).
    let pg = &terrain.store.gpu_pages[&0];
    let state = read_buffer_u32(&device, &queue, &pg.state, INDIRECT_STATE_WORDS);
    assert_eq!(
        state[3], 0,
        "far wall behind full-screen near wall must be 100% Hi-Z occluded (state={state:?})"
    );
    // Verify far meshlets were retired (bit = 0) in `seen_bits`.
    let seen = read_buffer_u32(&device, &queue, &pg.seen_bits, pg.seen_words);
    let far_start = near_meshlets.len();
    for idx in far_start..far_start + far_meshlets.len() {
        let bit = (seen[idx >> 5] >> (idx & 31)) & 1;
        assert_eq!(
            bit, 0,
            "occluded far meshlet {idx} must be retired in seen_bits"
        );
    }

    // Verify color output is solid RED (near wall) and visbuffer IDs with @per_primitive match!
    let mut enc = device.create_command_encoder(&Default::default());
    let calls = terrain.store.prepare_gpu_cull_pages(
        &device,
        &mut uploads,
        &mut enc,
        |p| (p == 0).then_some(&group1),
        cam,
        camera.planes,
        camera.view_proj,
        [0.0; 4],
        [64.0, 64.0],
        camera.merged_spread,
        false,
        false,
        None,
    );
    assert_eq!(calls, Some(2));
    {
        let mut rpass = clear_pass(
            &mut enc,
            "Visbuffer ID pass",
            &[clear_target(&vis_view, wgpu::Color::TRANSPARENT)],
            &depth_view,
        );
        rpass.set_bind_group(0, &group0, &[]);
        terrain.draw_passes(
            &mut rpass,
            |p| (p == 0).then_some(&group1),
            &terrain.vis_opaque,
            &terrain.vis_cutout,
        );
    }
    let vis_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Vis readback"),
        size: 64 * 256,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let color_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Color readback"),
        size: 64 * 256,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    enc.copy_texture_to_buffer(
        vis_tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &vis_buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(64),
            },
        },
        size,
    );
    enc.copy_texture_to_buffer(
        color_tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &color_buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(64),
            },
        },
        size,
    );
    uploads.finish(&enc);
    queue.submit([enc.finish()]);

    let read_tex = |buf: &wgpu::Buffer| {
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let bytes = slice.get_mapped_range().unwrap().to_vec();
        buf.unmap();
        bytes
    };
    let color_bytes = read_tex(&color_buf);
    let center_px = &color_bytes[32 * 256 + 32 * 4..32 * 256 + 32 * 4 + 4];
    assert_eq!(
        center_px,
        &[255, 0, 0, 255],
        "center pixel must be near RED wall"
    );

    let vis_bytes = read_tex(&vis_buf);
    let vis_id = u32::from_le_bytes(
        vis_bytes[32 * 256 + 32 * 4..32 * 256 + 32 * 4 + 4]
            .try_into()
            .unwrap(),
    );
    assert_ne!(
        vis_id, 0,
        "visbuffer center pixel must have a valid @per_primitive quad ID"
    );
    assert_eq!(
        vis_id & 0xC000_0000,
        0xC000_0000,
        "packed page-0 visbuffer ID flag bits"
    );
    assert!(
        (vis_id & 0x00FF_FFFF) < near_packed.len() as u32,
        "visbuffer ID must belong to near wall"
    );
}

#[test]
fn direct_mesh_full_framebuffer_and_visbuffer_hardware_parity() {
    use crate::mesher::packed::{FULL, GREEDY};

    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = mesh_shader_adapter() else {
        return;
    };
    let Some((device, queue)) = open_mesh_device(&adapter, "Direct mesh full parity test") else {
        return;
    };
    let color_format = wgpu::TextureFormat::Rgba8Unorm;
    let depth_format = wgpu::TextureFormat::Depth32Float;
    let g0_layout = group0_layout(&device);
    let g1_layout = group1_layout(&device);
    let sprite_consts: &[(&str, f64)] = &[("SPRITE_ARRAYS", 1.0), ("SPRITE_SPLIT", 2048.0)];
    let frame_consts = crate::gfx::linear_blend::frame_constants(color_format, false);
    let mut plain_consts = Vec::with_capacity(sprite_consts.len() + frame_consts.len() + 1);
    plain_consts.extend_from_slice(sprite_consts);
    plain_consts.push(("HDR_LIGHTING", 0.0));
    plain_consts.extend_from_slice(&frame_consts);

    // Reference vertex-shader terrain & visbuffer pipelines for exact full-framebuffer parity.
    let ref_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Mesh parity reference layout"),
        bind_group_layouts: &[Some(&g0_layout), Some(&g1_layout)],
        ..Default::default()
    });
    let terrain_ref_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Terrain vertex reference shader"),
        source: wgpu::ShaderSource::Wgsl(crate::gfx::terrain_shader().into()),
    });
    let vis_ref_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Visbuffer vertex reference shader"),
        source: wgpu::ShaderSource::Wgsl(
            (crate::gfx::terrain_shader() + include_str!("../../visbuffer.wgsl")).into(),
        ),
    });
    let make_ref_pipe =
        |module: &wgpu::ShaderModule, vs: &str, fs: &str, target_format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(&ref_layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: Some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: depth_format,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fs),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &plain_consts,
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
    let ref_opaque = make_ref_pipe(
        &terrain_ref_mod,
        "vs_section_flat_opaque",
        "fs_opaque",
        color_format,
    );
    let ref_cutout = make_ref_pipe(
        &terrain_ref_mod,
        "vs_section_flat_cutout",
        "fs_solid",
        color_format,
    );
    let ref_vis_opaque = make_ref_pipe(
        &vis_ref_mod,
        "vs_vis_opaque",
        "fs_vis_id",
        crate::gfx::visbuffer::IDS,
    );
    let ref_vis_cutout = make_ref_pipe(
        &vis_ref_mod,
        "vs_vis_cutout",
        "fs_vis_cutout",
        crate::gfx::visbuffer::IDS,
    );

    // Shared quad index buffer for the vertex-shader reference passes.
    let mut quad_indices = Vec::with_capacity(256 * 6);
    for q in 0..256u32 {
        let b = q * 4;
        quad_indices.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
    }
    let index_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh parity quad indices"),
        size: (quad_indices.len() * 4) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&index_buf, 0, bytemuck::cast_slice(&quad_indices));

    // Camera at origin looking -Y with -Z up (FOV 90 deg, aspect 1.0):
    // at world y = -8.0, visible frustum covers x in [-8, +8], z in [-8, +8].
    let camera = downward_camera(&device, &queue, "Mesh parity globals");

    // 2x2 sprite array with 2 layers:
    // - layer 0: solid white (alpha = 255)
    // - layer 1: 2x2 alpha checkerboard (50% opaque, 50% alpha = 0 for cutout discard parity)
    let sprite_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Mesh parity sprites"),
        size: wgpu::Extent3d {
            width: 2,
            height: 2,
            depth_or_array_layers: 2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let solid_2x2: [u8; 16] = [255; 16];
    #[rustfmt::skip]
    let checker_2x2: [u8; 16] = [
        255, 255, 255, 255,   0,   0,   0,   0,
          0,   0,   0,   0, 255, 255, 255, 255,
    ];
    for (z, pixels) in [(0u32, &solid_2x2), (1u32, &checker_2x2)] {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &sprite_tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: 0, z },
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(8),
                rows_per_image: Some(2),
            },
            wgpu::Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 1,
            },
        );
    }
    let sprite_view = sprite_tex.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let sprite_views: [wgpu::TextureView; 8] = std::array::from_fn(|_| sprite_view.clone());

    let lightmap_view =
        white_texture(&device, &queue, "Mesh parity lightmap", 1).create_view(&Default::default());
    let emission_view =
        white_texture(&device, &queue, "Mesh parity emission", 1).create_view(&Default::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
    let group0 = crate::gfx::terrain_group(
        &device,
        "Mesh parity group0",
        &g0_layout,
        &camera.globals,
        &sprite_views,
        &sampler,
        &lightmap_view,
        &sampler,
        &emission_view,
    );

    let uv_max = UV_STEPS as u16;
    let make_tile_quads = |layer: u16, color: u32, flip_winding: bool| -> Vec<TerrainVertex> {
        let mut verts = Vec::with_capacity(16 * 4);
        for gx in 0..4 {
            for gz in 0..4 {
                let x = gx as f32;
                let z = gz as f32;
                let v = |dx, dz, u, vv| TerrainVertex {
                    pos: [x + dx, 2.0, z + dz],
                    uv: [u, vv],
                    layer,
                    light: 0xF0F0,
                    color,
                };
                if flip_winding {
                    // -Y facing (bucket 6): back-facing to camera at y = 0.
                    verts.extend_from_slice(&[
                        v(0.0, 0.0, 0, 0),
                        v(1.0, 0.0, uv_max, 0),
                        v(1.0, 1.0, uv_max, uv_max),
                        v(0.0, 1.0, 0, uv_max),
                    ]);
                } else {
                    // +Y facing (bucket 3): front-facing to camera at y = 0.
                    verts.extend_from_slice(&[
                        v(0.0, 0.0, 0, 0),
                        v(0.0, 1.0, 0, uv_max),
                        v(1.0, 1.0, uv_max, uv_max),
                        v(1.0, 0.0, uv_max, 0),
                    ]);
                }
            }
        }
        verts
    };

    // The tile's last quad raised a block and drawn as a merged 2x2 (`packed::GREEDY`): the
    // compact records with it.
    let merge_last = |solid: &mut Vec<TerrainVertex>, tints: &mut Vec<u32>| {
        let last = solid.len() - 4;
        for v in &mut solid[last..] {
            v.pos = [v.pos[0] * 2.0 - 4.0, 3.0, v.pos[2] * 2.0 - 4.0];
        }
        let sides = crate::mesher::sort_tinted(solid, tints);
        let sizes: Vec<[u8; 2]> = solid
            .as_chunks::<4>()
            .0
            .iter()
            .map(|q| if q[0].pos[1] == 3.0 { [2, 2] } else { [1, 1] })
            .collect();
        let mut packed = Vec::new();
        crate::mesher::packed::layout_into_with_greedy(solid, tints, &sizes, &mut packed);
        let merged = |w: &&[u32; 6]| w[5] & FULL == 0 && w[5] & GREEDY != 0;
        assert_eq!(packed.iter().filter(merged).count(), 1);
        (sides, packed)
    };

    // --- Page 0 sections (non-overlapping 4x4 tiles at world y = -8.0) ---
    // A: Opaque packed at slot 0 (block 0), world x in [-8..-4], z in [-8..-4].
    let mut tile_a_solid = make_tile_quads(OPAQUE_LAYER, 0xFF00_00FF, false);
    let mut tile_a_tints = vec![0xFF_0000; 16];
    let tile_a_sides = crate::mesher::sort_tinted(&mut tile_a_solid, &mut tile_a_tints);
    let tile_a_packed = layout(&tile_a_solid, &tile_a_tints);
    let tile_a_meshlets = build_section_meshlets(&tile_a_sides, &tile_a_solid, &tile_a_packed);

    // B: Cutout packed (layer 1 checkerboard) at slot 64 (block 1: non-zero GRAIN=64),
    //    world x in [-4..0], z in [-8..-4], including a partial-block `RECT` cutout quad
    //    (replacing the last cube quad so tile B stays 16 quads = 1 slice at slice_quads=16).
    let mut tile_b_solid = make_tile_quads(1, 0xFF00_FF00, false);
    tile_b_solid.truncate(15 * 4);
    let rect_cutout = |x, z, u, vv, light| TerrainVertex {
        pos: [x, 2.5, z],
        uv: [u, vv],
        layer: 1,
        light,
        color: 0xFF88_EE44,
    };
    tile_b_solid.extend_from_slice(&[
        rect_cutout(0.25, 0.125, 0, 0, 0xF4D8),
        rect_cutout(0.25, 0.875, 0, uv_max, 0xE4C8),
        rect_cutout(0.75, 0.875, uv_max, uv_max, 0xD4B8),
        rect_cutout(0.75, 0.125, uv_max, 0, 0xC4A8),
    ]);
    let mut tile_b_tints = vec![0x00_FF00; 16];
    let tile_b_sides = crate::mesher::sort_tinted(&mut tile_b_solid, &mut tile_b_tints);
    let tile_b_packed = layout(&tile_b_solid, &tile_b_tints);
    assert!(
        tile_b_packed
            .iter()
            .any(|w| (w[5] & 0x4000_0000) != 0 && (w[5] & 0x8000_0000) == 0),
        "tile B must contain a RECT packed cutout quad"
    );
    let tile_b_meshlets = build_section_meshlets(&tile_b_sides, &tile_b_solid, &tile_b_packed);

    // C: Packed section containing compact cube quads, a partial-block `RECT` quad
    //    (1/16-grid slab face with shared colour and 16-bit light), AND a `FULL` spilled quad
    //    at slot 128 (block 2: non-zero GRAIN=64), world x in [0..4], z in [-8..-4].
    let mut tile_c_solid = Vec::with_capacity(10 * 4);
    for gx in 0..2 {
        for gz in 0..4 {
            let x = gx as f32;
            let z = gz as f32;
            let v = |dx, dz| TerrainVertex {
                pos: [x + dx, 2.0, z + dz],
                uv: [0, 0],
                layer: OPAQUE_LAYER,
                light: 0xF0F0,
                color: 0xFFFF_0000,
            };
            tile_c_solid.extend_from_slice(&[v(0.0, 0.0), v(0.0, 1.0), v(1.0, 1.0), v(1.0, 0.0)]);
        }
    }
    // Partial-block 1/16-grid slab top packs as a `RECT` record (`hi.z & 0x40000000 != 0`).
    let rect_opaque = |x, z, u, vv, light| TerrainVertex {
        pos: [x, 2.5, z],
        uv: [u, vv],
        layer: OPAQUE_LAYER,
        light,
        color: 0xFF33_99CC,
    };
    tile_c_solid.extend_from_slice(&[
        rect_opaque(0.25, 0.125, 0, 0, 0xF4D8),
        rect_opaque(0.25, 0.875, 0, uv_max, 0xE4C8),
        rect_opaque(0.75, 0.875, uv_max, uv_max, 0xD4B8),
        rect_opaque(0.75, 0.125, uv_max, 0, 0xC4A8),
    ]);
    // 2x4-block extent exceeds 1 block, forcing `pack_quad` to return `None` -> `FULL` spilled record.
    // A flat top, still in the up slice, but with more than two x positions: neither a
    // record nor a box quad fits it.
    let spill_v = |x: f32, z: f32| TerrainVertex {
        pos: [x - x * z * 1.2e-7, 2.25, z],
        uv: [0, 0],
        layer: OPAQUE_LAYER,
        light: 0xF0F0,
        color: 0xFFFF_4040,
    };
    tile_c_solid.extend_from_slice(&[
        spill_v(2.0, 0.0),
        spill_v(2.0, 4.0),
        spill_v(4.0, 4.0),
        spill_v(4.0, 0.0),
    ]);
    let mut tile_c_tints = vec![0x00_00FF; 10];
    let tile_c_sides = crate::mesher::sort_tinted(&mut tile_c_solid, &mut tile_c_tints);
    let tile_c_packed = layout(&tile_c_solid, &tile_c_tints);
    assert!(
        tile_c_packed
            .iter()
            .any(|w| (w[5] & 0x4000_0000) != 0 && (w[5] & 0x8000_0000) == 0),
        "tile C must contain a RECT packed opaque quad"
    );
    let spill_local_idx = tile_c_packed
        .iter()
        .position(|w| w[5] == FULL)
        .expect("tile C must contain a FULL spilled packed quad");
    let tile_c_meshlets = build_section_meshlets(&tile_c_sides, &tile_c_solid, &tile_c_packed);

    // D: Unpacked / raw `TerrainVertex` opaque quads at vertex_base = 256 (< PACKED_BASE, block 4),
    //    world x in [4..8], z in [-8..-4].
    let mut tile_d_solid = make_tile_quads(OPAQUE_LAYER, 0xFF00_FFFF, false);
    let mut tile_d_tints = vec![0xFF_FF00; 16];
    let tile_d_sides = crate::mesher::sort_tinted(&mut tile_d_solid, &mut tile_d_tints);
    let tile_d_meshlets = build_section_meshlets(&tile_d_sides, &tile_d_solid, &[]);

    // E: Fading opaque-layer section (`fade_code(origin.w) == 4 != 0`) routed to cutout pass,
    //    at slot 384 (block 6), world x in [-8..-4], z in [0..4].
    let mut tile_e_solid = make_tile_quads(OPAQUE_LAYER, 0xFFFF_FF00, false);
    let mut tile_e_tints = vec![0x00_FFFF; 16];
    let (tile_e_sides, tile_e_packed) = merge_last(&mut tile_e_solid, &mut tile_e_tints);
    let tile_e_meshlets = build_section_meshlets(&tile_e_sides, &tile_e_solid, &tile_e_packed);

    // Culled 1: Backface (-Y, bucket 6) culled by `meshlet_facing`, at slot 448 (block 7),
    //           world x in [-4..0], z in [0..4] (empty background region).
    let mut culled_bf_solid = make_tile_quads(OPAQUE_LAYER, 0xFFFF_00FF, true);
    let mut culled_bf_tints = vec![0xFF_00FF; 16];
    let culled_bf_sides = crate::mesher::sort_tinted(&mut culled_bf_solid, &mut culled_bf_tints);
    let culled_bf_packed = layout(&culled_bf_solid, &culled_bf_tints);
    let culled_bf_meshlets =
        build_section_meshlets(&culled_bf_sides, &culled_bf_solid, &culled_bf_packed);
    assert!(
        culled_bf_meshlets.iter().all(|m| m.bucket == 6),
        "backface section must be in -Y bucket 6"
    );

    // Culled 2: Inactive origin (`origin.w == 0.0`) front-facing section at slot 512 (block 8),
    //           world x in [0..4], z in [0..4] (empty background region).
    let mut culled_inact_solid = make_tile_quads(OPAQUE_LAYER, 0xFFFF_00FF, false);
    let mut culled_inact_tints = vec![0xFF_00FF; 16];
    let culled_inact_sides =
        crate::mesher::sort_tinted(&mut culled_inact_solid, &mut culled_inact_tints);
    let culled_inact_packed = layout(&culled_inact_solid, &culled_inact_tints);
    let culled_inact_meshlets = build_section_meshlets(
        &culled_inact_sides,
        &culled_inact_solid,
        &culled_inact_packed,
    );

    // --- Page 1 sections (multi-page rendering in the SAME frame) ---
    // F: Page 1 opaque packed at slot 128 (block 2: non-zero GRAIN=64), world x in [4..8], z in [0..4].
    let mut tile_f_solid = make_tile_quads(OPAQUE_LAYER, 0xFF00_80FF, false);
    let mut tile_f_tints = vec![0xFF_8000; 16];
    let (tile_f_sides, tile_f_packed) = merge_last(&mut tile_f_solid, &mut tile_f_tints);
    let tile_f_meshlets = build_section_meshlets(&tile_f_sides, &tile_f_solid, &tile_f_packed);

    // G: Page 1 cutout unpacked (`vertex_base = 192 < PACKED_BASE`, block 3, layer 1 checkerboard),
    //    world x in [-8..-4], z in [4..8].
    let mut tile_g_solid = make_tile_quads(1, 0xFFFF_80FF, false);
    let mut tile_g_tints = vec![0xFF_80FF; 16];
    let tile_g_sides = crate::mesher::sort_tinted(&mut tile_g_solid, &mut tile_g_tints);
    let tile_g_meshlets = build_section_meshlets(&tile_g_sides, &tile_g_solid, &[]);

    // Build Page 0 arena (576 slots = 9 GRAIN=64 blocks).
    let mut p0_arena = vec![[0u32; 6]; 576];
    p0_arena[..tile_a_packed.len()].copy_from_slice(&tile_a_packed);
    p0_arena[64..64 + tile_b_packed.len()].copy_from_slice(&tile_b_packed);
    p0_arena[128..128 + tile_c_packed.len()].copy_from_slice(&tile_c_packed);
    let tile_d_words: &[[u32; 6]] = bytemuck::cast_slice(&tile_d_solid);
    p0_arena[256..256 + tile_d_words.len()].copy_from_slice(tile_d_words);
    p0_arena[384..384 + tile_e_packed.len()].copy_from_slice(&tile_e_packed);
    p0_arena[448..448 + culled_bf_packed.len()].copy_from_slice(&culled_bf_packed);
    p0_arena[512..512 + culled_inact_packed.len()].copy_from_slice(&culled_inact_packed);

    let p0_block_slots: [u32; 16] = [1, 2, 3, 0, 4, 0, 5, 6, 7, 0, 0, 0, 0, 0, 0, 0];
    let step = 1.0 / UV_STEPS;
    let origins: [[f32; 4]; 10] = [
        [0.0, 0.0, 0.0, 0.0],              // 0: unused
        [-8.0, -10.0, -8.0, step],         // 1: Page 0 tile A (opaque packed)
        [-4.0, -10.0, -8.0, step],         // 2: Page 0 tile B (cutout packed)
        [0.0, -10.0, -8.0, step],          // 3: Page 0 tile C (FULL spilled packed)
        [4.0, -10.0, -8.0, step],          // 4: Page 0 tile D (unpacked opaque)
        [-8.0, -10.0, 0.0, -(4.0 + step)], // 5: Page 0 tile E (fading -> cutout pass)
        [-4.0, -10.0, 0.0, step],          // 6: Page 0 backface-culled (-Y)
        [0.0, -10.0, 0.0, 0.0],            // 7: Page 0 inactive origin (origin.w == 0)
        [4.0, -10.0, 0.0, step],           // 8: Page 1 tile F (opaque packed)
        [-8.0, -10.0, 4.0, step],          // 9: Page 1 tile G (cutout unpacked)
    ];

    // Build Page 1 arena (256 slots = 4 GRAIN=64 blocks).
    let mut p1_arena = vec![[0u32; 6]; 256];
    p1_arena[128..128 + tile_f_packed.len()].copy_from_slice(&tile_f_packed);
    let tile_g_words: &[[u32; 6]] = bytemuck::cast_slice(&tile_g_solid);
    p1_arena[192..192 + tile_g_words.len()].copy_from_slice(tile_g_words);
    let p1_block_slots: [u32; 16] = [0, 0, 8, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

    let origins_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh parity origins"),
        size: std::mem::size_of_val(&origins) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&origins_buf, 0, bytemuck::cast_slice(&origins));

    let make_page_group = |label: &str, arena: &[[u32; 6]], blocks: &[u32]| {
        let arena_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (arena.len() * 24) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&arena_buf, 0, bytemuck::cast_slice(arena));
        let blocks_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (blocks.len() * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&blocks_buf, 0, bytemuck::cast_slice(blocks));
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &g1_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: blocks_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: origins_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: crate::gfx::flat::ARENA_BINDING,
                    resource: arena_buf.as_entire_binding(),
                },
            ],
        })
    };
    let page_groups = [
        make_page_group("Mesh parity page 0", &p0_arena, &p0_block_slots),
        make_page_group("Mesh parity page 1", &p1_arena, &p1_block_slots),
    ];

    const W: u32 = 128;
    const H: u32 = 128;
    const ROW_BYTES: u32 = W * 4;
    let size = wgpu::Extent3d {
        width: W,
        height: H,
        depth_or_array_layers: 1,
    };
    let make_rt = |label: &str, format: wgpu::TextureFormat| {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = tex.create_view(&Default::default());
        (tex, view)
    };
    let (color_tex, color_view) = make_rt("Parity color", color_format);
    let (vis_tex, vis_view) = make_rt("Parity vis", crate::gfx::visbuffer::IDS);
    let (_depth_tex, depth_view) = make_rt("Parity depth", depth_format);
    let readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Parity texture readback"),
        size: u64::from(ROW_BYTES * H),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let read_texture_u32 = |tex: &wgpu::Texture| -> Vec<u32> {
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback_buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(ROW_BYTES),
                    rows_per_image: Some(H),
                },
            },
            size,
        );
        queue.submit([enc.finish()]);
        let slice = readback_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let out: Vec<u32> = bytemuck::cast_slice(&slice.get_mapped_range().unwrap()).to_vec();
        readback_buf.unmap();
        out
    };

    // Visible draws for the vertex-shader ground truth (culled backface & inactive-origin omitted).
    let visible_ref_draws: [(u32, u32, u32); 7] = [
        (0, PACKED_BASE, 16),           // Tile A: Page 0 opaque packed
        (0, PACKED_BASE + 64 * 4, 16),  // Tile B: Page 0 cutout packed
        (0, PACKED_BASE + 128 * 4, 10), // Tile C: Page 0 cube + RECT + FULL spilled packed
        (0, 256, 16),                   // Tile D: Page 0 unpacked opaque
        (0, PACKED_BASE + 384 * 4, 16), // Tile E: Page 0 fading -> cutout
        (1, PACKED_BASE + 128 * 4, 16), // Tile F: Page 1 opaque packed
        (1, 192, 16),                   // Tile G: Page 1 cutout unpacked
    ];

    // Render vertex-shader reference color & visbuffer IDs once.
    let (ref_color, ref_vis) = {
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut rpass = clear_pass(
                &mut enc,
                "Ref color",
                &[clear_target(&color_view, wgpu::Color::BLACK)],
                &depth_view,
            );
            rpass.set_bind_group(0, &group0, &[]);
            rpass.set_index_buffer(index_buf.slice(..), wgpu::IndexFormat::Uint32);
            for pipe in [&ref_opaque, &ref_cutout] {
                rpass.set_pipeline(pipe);
                for &(page, vbase, quads) in &visible_ref_draws {
                    rpass.set_bind_group(1, &page_groups[page as usize], &[]);
                    rpass.draw_indexed(0..quads * 6, vbase as i32, page..page + 1);
                }
            }
        }
        {
            let mut rpass = clear_pass(
                &mut enc,
                "Ref vis",
                &[clear_target(&vis_view, wgpu::Color::TRANSPARENT)],
                &depth_view,
            );
            rpass.set_bind_group(0, &group0, &[]);
            rpass.set_index_buffer(index_buf.slice(..), wgpu::IndexFormat::Uint32);
            for pipe in [&ref_vis_opaque, &ref_vis_cutout] {
                rpass.set_pipeline(pipe);
                for &(page, vbase, quads) in &visible_ref_draws {
                    rpass.set_bind_group(1, &page_groups[page as usize], &[]);
                    rpass.draw_indexed(0..quads * 6, vbase as i32, page..page + 1);
                }
            }
        }
        queue.submit([enc.finish()]);
        (read_texture_u32(&color_tex), read_texture_u32(&vis_tex))
    };

    // Helper to sample a 32x32 screen tile interior (avoiding 1px tile borders).
    let tile_pixels = |buf: &[u32], tx: u32, tz: u32| -> Vec<u32> {
        let x0 = tx * 32 + 2;
        let x1 = (tx + 1) * 32 - 2;
        let y0 = tz * 32 + 2;
        let y1 = (tz + 1) * 32 - 2;
        let mut out = Vec::with_capacity(((x1 - x0) * (y1 - y0)) as usize);
        for y in y0..y1 {
            for x in x0..x1 {
                out.push(buf[(y * W + x) as usize]);
            }
        }
        out
    };

    let mut uploads = crate::gfx::upload::Uploads::new(&device);
    let test_configs = [
        MeshShaderConfig::with_params(8, 16, true),
        MeshShaderConfig::with_params(16, 32, true),
        MeshShaderConfig::with_params(16, 32, false),
        MeshShaderConfig::with_params(32, 32, true),
        MeshShaderConfig::with_params(32, 64, false),
    ];
    for cfg in test_configs {
        let slice_quads = cfg.slice_quads;
        let mut terrain = MeshTerrain::new_with_config(
            &device,
            &g0_layout,
            &g1_layout,
            None,
            (color_format, false),
            sprite_consts,
            false,
            cfg,
        )
        .expect("MeshTerrain initialized");

        // Insert all 9 sections (7 visible + 2 culled) across Page 0 and Page 1.
        terrain
            .store
            .insert_section(0, PACKED_BASE, &tile_a_meshlets);
        terrain
            .store
            .insert_section(0, PACKED_BASE + 64 * 4, &tile_b_meshlets);
        terrain
            .store
            .insert_section(0, PACKED_BASE + 128 * 4, &tile_c_meshlets);
        terrain.store.insert_section(0, 256, &tile_d_meshlets);
        terrain
            .store
            .insert_section(0, PACKED_BASE + 384 * 4, &tile_e_meshlets);
        terrain
            .store
            .insert_section(0, PACKED_BASE + 448 * 4, &culled_bf_meshlets);
        terrain
            .store
            .insert_section(0, PACKED_BASE + 512 * 4, &culled_inact_meshlets);
        terrain
            .store
            .insert_section(1, PACKED_BASE + 128 * 4, &tile_f_meshlets);
        terrain.store.insert_section(1, 192, &tile_g_meshlets);

        // 1. Run GPU compute cull + opaque-only pass to prove cutout & fading sections
        //    are strictly routed to PASS_CUTOUT (0 pixels in opaque pass).
        {
            let mut enc = device.create_command_encoder(&Default::default());
            let active = terrain.store.prepare_gpu_cull_pages(
                &device,
                &mut uploads,
                &mut enc,
                |p| page_groups.get(p as usize),
                glam::DVec3::ZERO,
                camera.planes,
                camera.view_proj,
                [0.0; 4],
                [W as f32, H as f32],
                camera.merged_spread,
                false,
                false,
                None,
            );
            assert_eq!(
                active,
                Some(4),
                "2 active pages * 2 passes (opaque + cutout)"
            );
            assert_eq!(
                terrain.active_pages(),
                &[0, 1],
                "both page 0 and page 1 must be active"
            );
            {
                let mut rpass = clear_pass(
                    &mut enc,
                    "Mesh opaque-only vis",
                    &[clear_target(&vis_view, wgpu::Color::TRANSPARENT)],
                    &depth_view,
                );
                rpass.set_bind_group(0, &group0, &[]);
                rpass.set_pipeline(&terrain.vis_opaque);
                for &page in terrain.active_pages() {
                    let draw = terrain.store.page_draw(page, PASS_OPAQUE).unwrap();
                    rpass.set_bind_group(1, &page_groups[page as usize], &[]);
                    rpass.set_bind_group(2, draw.bind_group, &[draw.uniform_offset]);
                    rpass.draw_mesh_tasks_indirect(draw.indirect_buffer, draw.indirect_offset);
                }
            }
            uploads.finish(&enc);
            queue.submit([enc.finish()]);
        }
        let opaque_only_vis = read_texture_u32(&vis_tex);
        // Cutout tiles B (tx=1,tz=0), G (tx=0,tz=3) and fading tile E (tx=0,tz=2) must have 0 vis IDs in opaque pass!
        for (name, tx, tz) in [
            ("cutout tile B", 1, 0),
            ("fading tile E", 0, 2),
            ("page-1 cutout tile G", 0, 3),
        ] {
            assert!(
                tile_pixels(&opaque_only_vis, tx, tz)
                    .iter()
                    .all(|&id| id == 0),
                "slice_quads={slice_quads}: {name} must not draw in opaque pass"
            );
        }

        // Verify exact emitted slice counts in `pg.state` (proving backface & inactive-origin emitted 0 slices).
        let p0_state = read_buffer_u32(
            &device,
            &queue,
            &terrain.store.gpu_pages[&0].state,
            INDIRECT_STATE_WORDS,
        );
        let p1_state = read_buffer_u32(
            &device,
            &queue,
            &terrain.store.gpu_pages[&1].state,
            INDIRECT_STATE_WORDS,
        );
        // Page 0 visible opaque: A(16q) + C(9q) + D(16q).
        // Page 0 visible cutout: B(16q) + E(16q). Backface & inactive-origin contribute 0!
        let expected_p0_opaque =
            16u32.div_ceil(slice_quads) + 9u32.div_ceil(slice_quads) + 16u32.div_ceil(slice_quads);
        let expected_p0_cutout = 16u32.div_ceil(slice_quads) + 16u32.div_ceil(slice_quads);
        assert_eq!(
            (p0_state[3], p0_state[7]),
            (expected_p0_opaque, expected_p0_cutout),
            "cfg={}: page 0 must emit exact opaque + cutout slices (culled sections = 0)",
            cfg.tag()
        );
        // Page 1 visible opaque: F(16q); cutout: G(16q).
        let expected_p1_each = 16u32.div_ceil(slice_quads);
        assert_eq!(
            (p1_state[3], p1_state[7]),
            (expected_p1_each, expected_p1_each),
            "cfg={}: page 1 must emit exact opaque + cutout slices",
            cfg.tag()
        );

        // 2. Render full mesh color (opaque + cutout) and full mesh visbuffer (opaque + cutout).
        {
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut rpass = clear_pass(
                    &mut enc,
                    "Mesh full color",
                    &[clear_target(&color_view, wgpu::Color::BLACK)],
                    &depth_view,
                );
                rpass.set_bind_group(0, &group0, &[]);
                terrain.draw_passes(
                    &mut rpass,
                    |p| page_groups.get(p as usize),
                    &terrain.opaque_plain,
                    &terrain.cutout_plain,
                );
            }
            {
                let mut rpass = clear_pass(
                    &mut enc,
                    "Mesh full vis",
                    &[clear_target(&vis_view, wgpu::Color::TRANSPARENT)],
                    &depth_view,
                );
                rpass.set_bind_group(0, &group0, &[]);
                terrain.draw_passes(
                    &mut rpass,
                    |p| page_groups.get(p as usize),
                    &terrain.vis_opaque,
                    &terrain.vis_cutout,
                );
            }
            queue.submit([enc.finish()]);
        }
        let mesh_color = read_texture_u32(&color_tex);
        let mesh_vis = read_texture_u32(&vis_tex);

        // Exact full-framebuffer pixel parity (all 128*128 = 16,384 Rgba8Unorm pixels).
        let color_mismatches = mesh_color
            .iter()
            .zip(&ref_color)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .count();
        assert_eq!(
            color_mismatches, 0,
            "slice_quads={slice_quads}: full-framebuffer color must match vertex shader bit-for-bit"
        );

        // Exact full-framebuffer R32Uint visbuffer ID parity (all 128*128 = 16,384 pixels).
        let vis_mismatches = mesh_vis
            .iter()
            .zip(&ref_vis)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .count();
        assert_eq!(
            vis_mismatches, 0,
            "slice_quads={slice_quads}: full-framebuffer visbuffer IDs must match vertex shader bit-for-bit"
        );

        // Explicit bit-exact visbuffer ID verification for every feature region:
        // - Tile A (page 0, packed, slots 0..16)
        let vis_a = tile_pixels(&mesh_vis, 0, 0);
        assert!(
            vis_a
                .iter()
                .all(|&id| (id & 0xFF00_0000) == 0xC000_0000 && (id & 0x00FF_FFFF) < 16),
            "slice_quads={slice_quads}: Tile A packed page-0 vis IDs mismatch"
        );
        // - Tile B (page 0, cutout packed, GRAIN=64 slot 64..80, ~50% alpha-discarded == 0)
        let vis_b = tile_pixels(&mesh_vis, 1, 0);
        let b_kept = vis_b.iter().filter(|&&id| id != 0).count();
        let b_disc = vis_b.len() - b_kept;
        assert!(
            b_kept > 0 && b_disc > 0,
            "slice_quads={slice_quads}: Tile B cutout must have both kept ({b_kept}) and alpha-discarded ({b_disc}) pixels"
        );
        assert!(
            vis_b.iter().filter(|&&id| id != 0).all(|&id| {
                (id & 0xFF00_0000) == 0xC000_0000 && (64..80).contains(&(id & 0x00FF_FFFF))
            }),
            "slice_quads={slice_quads}: Tile B cutout page-0 GRAIN=64 vis IDs mismatch"
        );
        // - Tile C (page 0, FULL spilled packed quad on right half of tile C: x in [80..94], y in [2..30])
        let expected_spill_id = 0xC000_0000u32 | (128 + spill_local_idx as u32);
        let mut spill_hits = 0usize;
        for y in 4..28u32 {
            for x in 82..94u32 {
                let id = mesh_vis[(y * W + x) as usize];
                assert_eq!(
                    id, expected_spill_id,
                    "slice_quads={slice_quads}: Tile C FULL spilled quad exact vis ID mismatch at ({x},{y})"
                );
                spill_hits += 1;
            }
        }
        assert!(spill_hits > 0);
        // - Tile D (page 0, unpacked TerrainVertex: bit 30 == 0, vertex_base = 256 -> quad slots 64..80)
        let vis_d = tile_pixels(&mesh_vis, 3, 0);
        assert!(
            vis_d.iter().all(|&id| {
                (id & 0xFF00_0000) == 0x8000_0000 && (64..80).contains(&(id & 0x00FF_FFFF))
            }),
            "slice_quads={slice_quads}: Tile D unpacked page-0 vis IDs mismatch"
        );
        // - Tile E (page 0, fading opaque-layer routed to cutout pass: slot 384..400, dithered)
        let vis_e = tile_pixels(&mesh_vis, 0, 2);
        let e_kept = vis_e.iter().filter(|&&id| id != 0).count();
        let e_disc = vis_e.len() - e_kept;
        assert!(
            e_kept > 0 && e_disc > 0,
            "slice_quads={slice_quads}: Tile E fading section must have dithered kept ({e_kept}) and discarded ({e_disc}) pixels"
        );
        assert!(
            vis_e.iter().filter(|&&id| id != 0).all(|&id| {
                (id & 0xFF00_0000) == 0xC000_0000 && (384..400).contains(&(id & 0x00FF_FFFF))
            }),
            "slice_quads={slice_quads}: Tile E fading page-0 vis IDs mismatch"
        );
        // - Culled regions (backface at tx=1,tz=2 and inactive-origin at tx=2,tz=2): 0 vis IDs & black color!
        for (name, tx, tz) in [("backface culled", 1, 2), ("inactive-origin culled", 2, 2)] {
            assert!(
                tile_pixels(&mesh_vis, tx, tz).iter().all(|&id| id == 0),
                "slice_quads={slice_quads}: {name} region must have zero visbuffer IDs"
            );
            assert!(
                tile_pixels(&mesh_color, tx, tz)
                    .iter()
                    .all(|&px| px == 0xFF00_0000),
                "slice_quads={slice_quads}: {name} region must remain cleared black"
            );
        }
        // - Tile F (page 1, opaque packed, GRAIN=64 slot 128..144 -> page bit 1 = 0xC100_0000)
        let vis_f = tile_pixels(&mesh_vis, 3, 2);
        assert!(
            vis_f.iter().all(|&id| {
                (id & 0xFF00_0000) == 0xC100_0000 && (128..144).contains(&(id & 0x00FF_FFFF))
            }),
            "slice_quads={slice_quads}: Tile F page-1 packed vis IDs mismatch"
        );
        // - Tile G (page 1, cutout unpacked: bit 30 == 0, page bit 1 = 0x8100_0000, vertex_base = 192 -> 48..64)
        let vis_g = tile_pixels(&mesh_vis, 0, 3);
        let g_kept = vis_g.iter().filter(|&&id| id != 0).count();
        let g_disc = vis_g.len() - g_kept;
        assert!(
            g_kept > 0 && g_disc > 0,
            "slice_quads={slice_quads}: Tile G page-1 unpacked cutout must have both kept ({g_kept}) and discarded ({g_disc}) pixels"
        );
        assert!(
            vis_g.iter().filter(|&&id| id != 0).all(|&id| {
                (id & 0xFF00_0000) == 0x8100_0000 && (48..64).contains(&(id & 0x00FF_FFFF))
            }),
            "slice_quads={slice_quads}: Tile G page-1 unpacked cutout vis IDs mismatch"
        );
    }
}
