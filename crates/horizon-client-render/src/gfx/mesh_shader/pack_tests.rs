use super::tests::*;
use super::*;
use crate::mesher::{
    OPAQUE_LAYER, TerrainVertex, UV_STEPS,
    meshlet::build_section_meshlets,
    packed::{PACKED_BASE, layout},
};

#[test]
fn deterministic_cutout_intra_band_order_across_phase1_and_scrambled_phase2() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = mesh_shader_adapter() else {
        return;
    };
    let Some((device, queue)) =
        open_mesh_device(&adapter, "Deterministic cutout intra-band order test")
    else {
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
        MeshShaderConfig::new(MESH_SLICE_QUADS),
    )
    .expect("MeshTerrain initialized");
    assert!(terrain.uses_hiz());

    let camera = downward_camera(&device, &queue, "Cutout order test globals");

    let sprite_view = white_view(&device, &queue, "sprites", 2);
    let sprite_views: [wgpu::TextureView; 8] = std::array::from_fn(|_| sprite_view.clone());
    let lightmap_view = white_view(&device, &queue, "lightmap", 1);
    let emission_view = white_view(&device, &queue, "emission", 1);
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
    let group0 = crate::gfx::terrain_group(
        &device,
        "Cutout order test group0",
        &g0_layout,
        &camera.globals,
        &sprite_views,
        &sampler,
        &lightmap_view,
        &sampler,
        &emission_view,
    );

    // Build 4 coplanar full-screen cutout walls (256 quads = 4 meshlets each = 1,024 quads
    // total, well over 64 quads) at identical world y = -8.0, plus 260 opaque spacer meshlets
    // between layers 2 and 3 so resident_count > 256 (exercising both cs_scan_cutout_blocks
    // and cs_scan_cutout_block_sums across multiple 256-resident blocks, and non-zero
    // opaque_total in indirect_state[29]).
    let make_wall = |layer: u16, color: u32, tint: u32| -> (Vec<[u32; 6]>, Vec<MeshletDesc>) {
        let mut verts = Vec::with_capacity(256 * 4);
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
        let mut tints = vec![tint; 256];
        let sides = crate::mesher::sort_tinted(&mut verts, &mut tints);
        let packed = layout(&verts, &tints);
        let meshlets = build_section_meshlets(&sides, &verts, &packed);
        (packed, meshlets)
    };

    let (red_packed, red_meshlets) = make_wall(1, 0xFF00_00FF, 0xFF_0000);
    let (green_packed, green_meshlets) = make_wall(1, 0xFF00_FF00, 0x00_FF00);
    let (yellow_packed, yellow_meshlets) = make_wall(1, 0xFF00_FFFF, 0xFF_FF00);
    let (blue_packed, blue_meshlets) = make_wall(1, 0xFFFF_0000, 0x00_00FF);
    let (opaque_packed, _) = make_wall(OPAQUE_LAYER, 0xFF40_4040, 0x40_4040);

    // 260 single-quad opaque meshlets referencing the opaque section at origin 2 (behind the
    // cutout plane at y = -20) to push the final BLUE cutout layer past resident_idx = 256.
    let opaque_spacers: Vec<MeshletDesc> = (0..260u32)
        .map(|i| {
            MeshletDesc::new(
                i % 64,
                1,
                3, // +Y facing
                0, // opaque
                2,
                [0, 2, 0, 16, 2, 16],
            )
        })
        .collect();

    let slot_red = 0u32;
    let slot_green = 256u32;
    let slot_yellow = 512u32;
    let slot_opaque = 768u32;
    let slot_blue = 1024u32;
    let total_slots = (slot_blue as usize) + blue_packed.len().max(64);
    let mut arena_words = vec![[0u32; 6]; total_slots];
    for (slot, packed) in [
        (slot_red, &red_packed),
        (slot_green, &green_packed),
        (slot_yellow, &yellow_packed),
        (slot_opaque, &opaque_packed),
        (slot_blue, &blue_packed),
    ] {
        arena_words[slot as usize..slot as usize + packed.len()].copy_from_slice(packed);
    }
    let arena_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Cutout order test arena"),
        size: (arena_words.len() * 24) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&arena_buf, 0, bytemuck::cast_slice(&arena_words));

    let mut block_slots = vec![1u32; total_slots.div_ceil(64).max(16)];
    let op_blk_start = slot_opaque as usize / 64;
    let op_blk_end = (slot_opaque as usize + opaque_packed.len()).div_ceil(64);
    for slot in &mut block_slots[op_blk_start..op_blk_end] {
        *slot = 2;
    }
    let origins: [[f32; 4]; 3] = [
        [0.0, 0.0, 0.0, 0.0],
        [-8.0, -10.0, -8.0, 1.0 / UV_STEPS], // y = -8.0 coplanar cutout plane
        [-8.0, -22.0, -8.0, 1.0 / UV_STEPS], // y = -20.0 behind cutout plane
    ];
    let block_slots_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Cutout order test block_slots"),
        size: (block_slots.len() * 4) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&block_slots_buf, 0, bytemuck::cast_slice(&block_slots));
    let origins_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Cutout order test slot_origins"),
        size: std::mem::size_of_val(&origins) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&origins_buf, 0, bytemuck::cast_slice(&origins));
    let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Cutout order test group1"),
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

    // Insert in ascending solid_base order: RED (0..4), GREEN (4..8), YELLOW (8..12),
    // 260 opaque spacers (12..272), BLUE (272..276, in block 1).
    terrain
        .store
        .insert_section(0, PACKED_BASE + slot_red * 4, &red_meshlets);
    terrain
        .store
        .insert_section(0, PACKED_BASE + slot_green * 4, &green_meshlets);
    terrain
        .store
        .insert_section(0, PACKED_BASE + slot_yellow * 4, &yellow_meshlets);
    terrain
        .store
        .insert_section(0, PACKED_BASE + slot_opaque * 4, &opaque_spacers);
    terrain
        .store
        .insert_section(0, PACKED_BASE + slot_blue * 4, &blue_meshlets);

    let expected_res_count = red_meshlets.len()
        + green_meshlets.len()
        + yellow_meshlets.len()
        + opaque_spacers.len()
        + blue_meshlets.len();
    assert!(
        expected_res_count > 256,
        "test must span >1 scan block (got {expected_res_count})"
    );
    let expected_opaque_slices = opaque_spacers.len() as u32;
    let expected_cutout_slices: u32 = [
        &red_meshlets,
        &green_meshlets,
        &yellow_meshlets,
        &blue_meshlets,
    ]
    .into_iter()
    .flat_map(|ms| ms.iter())
    .map(|m| u32::from(m.quad_count).div_ceil(MESH_SLICE_QUADS))
    .sum();
    assert!(
        expected_cutout_slices > 4,
        "test must emit >64 cutout quads (>4 slices at SLICE_QUADS=16)"
    );

    let size = wgpu::Extent3d {
        width: 64,
        height: 64,
        depth_or_array_layers: 1,
    };
    let color_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Cutout order color"),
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
    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Cutout order depth"),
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

    let color_readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Cutout order color readback"),
        size: 64 * 256,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let read_color = |device: &wgpu::Device, queue: &wgpu::Queue| -> Vec<u8> {
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            color_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &color_readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(64),
                },
            },
            size,
        );
        queue.submit([enc.finish()]);
        let slice = color_readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let bytes = slice.get_mapped_range().unwrap().to_vec();
        color_readback.unmap();
        bytes
    };

    // --- Phase 1: run full compute cull + deterministic cutout scan + scatter + render ---
    let mut uploads = crate::gfx::upload::Uploads::new(&device);
    {
        let mut enc = device.create_command_encoder(&Default::default());
        let calls = terrain.store.prepare_gpu_cull_pages(
            &device,
            &mut uploads,
            &mut enc,
            |p| (p == 0).then_some(&group1),
            glam::DVec3::ZERO,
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
                "Phase 1 cutout order render",
                &[clear_target(&color_view, wgpu::Color::BLACK)],
                &depth_view,
            );
            draw_plain_page_zero(&terrain, &mut rpass, &group0, &group1);
        }
        uploads.finish(&enc);
        queue.submit([enc.finish()]);
    }

    let pg = &terrain.store.gpu_pages[&0];
    let p1_state = read_buffer_u32(&device, &queue, &pg.state, INDIRECT_STATE_WORDS);
    assert_eq!(p1_state[3], expected_opaque_slices, "Phase 1 opaque slices");
    assert_eq!(p1_state[7], expected_cutout_slices, "Phase 1 cutout slices");
    assert_eq!(p1_state[10], expected_opaque_slices, "Phase 1 cutout base");

    let total_slices = (expected_opaque_slices + expected_cutout_slices) as usize;
    let p1_slices = read_buffer_u32(&device, &queue, &pg.active_slices, total_slices * 4);
    let p1_cutout_slices = &p1_slices[(expected_opaque_slices as usize) * 4..];

    // Compute exact expected (vertex_base, quad_count) sequence in strict (resident_idx, sub_slice) order.
    let mut expected_vbase_quads = Vec::with_capacity(expected_cutout_slices as usize);
    for (slot, meshlets) in [
        (slot_red, &red_meshlets),
        (slot_green, &green_meshlets),
        (slot_yellow, &yellow_meshlets),
        (slot_blue, &blue_meshlets),
    ] {
        let base = PACKED_BASE + slot * 4;
        for m in meshlets {
            let qcount = u32::from(m.quad_count);
            let num_slices = qcount.div_ceil(MESH_SLICE_QUADS);
            for s in 0..num_slices {
                let s_quads = (qcount - s * MESH_SLICE_QUADS).min(MESH_SLICE_QUADS);
                let s_vbase = base + m.quad_offset * 4 + s * MESH_SLICE_QUADS * 4;
                expected_vbase_quads.push((s_vbase, s_quads));
            }
        }
    }
    let p1_vbase_quads: Vec<(u32, u32)> = p1_cutout_slices
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| (c[0], c[1]))
        .collect();
    assert_eq!(
        p1_vbase_quads, expected_vbase_quads,
        "Phase 1 band-4 cutout slices must be strictly ordered by (resident_idx, sub_slice)"
    );

    let p1_color = read_color(&device, &queue);
    let center_p1 = &p1_color[32 * 256 + 32 * 4..32 * 256 + 32 * 4 + 4];
    assert_eq!(
        center_p1,
        &[0, 0, 255, 255],
        "Phase 1 coplanar cutout tie must deterministically resolve to last layer (BLUE)"
    );

    // --- Phase 2: inject scrambled occl_candidates order and verify identical output ---
    let res_count = pg.resident_count;
    // Scramble resident indices with a coprime stride + reversal so BLUE (block 1) appears
    // early and RED/GREEN/YELLOW/opaque are interleaved arbitrarily.
    let scrambled: Vec<u32> = (0..res_count)
        .map(|i| {
            let rev = res_count - 1 - i;
            (rev * 97 + 13) % res_count
        })
        .collect();
    // Verify it is a valid bijection of 0..res_count.
    {
        let mut sorted = scrambled.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..res_count).collect::<Vec<_>>());
    }
    // Ensure BLUE's highest resident_idx is NOT at the end of occl_candidates.
    assert_ne!(scrambled.last().copied(), Some(res_count - 1));

    queue.write_buffer(&pg.occl_candidates, 0, bytemuck::cast_slice(&scrambled));
    queue.write_buffer(&pg.state, 15 * 4, bytemuck::bytes_of(&res_count));
    let hiz_dispatch = [res_count.div_ceil(64), 1u32, 1u32];
    queue.write_buffer(
        &pg.indirect,
        HIZ_INDIRECT_OFFSET,
        bytemuck::cast_slice(&hiz_dispatch),
    );

    {
        let mut enc = device.create_command_encoder(&Default::default());
        // Clear Phase 1 slice descriptors so Phase 2 scatter must repopulate `active_slices`.
        enc.clear_buffer(&pg.active_slices, 0, None);
        // Clear depth to 0.0 (reversed-Z far plane) so Hi-Z reports all candidates visible.
        {
            let _rpass = clear_pass(&mut enc, "Clear depth for empty Hi-Z", &[], &depth_view);
        }
        cull.build_hiz(&mut enc, None);
        let hiz = cull.hiz_read_group().expect("hiz read group");
        terrain
            .store
            .run_phase2_hiz(&mut enc, |p| (p == 0).then_some(&group1), hiz, None);
        {
            let mut rpass = clear_pass(
                &mut enc,
                "Phase 2 cutout order render",
                &[clear_target(&color_view, wgpu::Color::BLACK)],
                &depth_view,
            );
            draw_plain_page_zero(&terrain, &mut rpass, &group0, &group1);
        }
        queue.submit([enc.finish()]);
    }

    let p2_state = read_buffer_u32(&device, &queue, &pg.state, INDIRECT_STATE_WORDS);
    assert_eq!(p2_state[3], expected_opaque_slices, "Phase 2 opaque slices");
    assert_eq!(p2_state[7], expected_cutout_slices, "Phase 2 cutout slices");
    assert_eq!(p2_state[10], expected_opaque_slices, "Phase 2 cutout base");

    let p2_slices = read_buffer_u32(&device, &queue, &pg.active_slices, total_slices * 4);
    let p2_cutout_slices = &p2_slices[(expected_opaque_slices as usize) * 4..];
    assert_eq!(
        p2_cutout_slices, p1_cutout_slices,
        "Phase 2 cutout active_slices must match Phase 1 bit-for-bit despite scrambled occl_candidates"
    );

    let p2_color = read_color(&device, &queue);
    assert_eq!(
        p2_color, p1_color,
        "Phase 2 rendered coplanar cutout framebuffer must match Phase 1 bit-for-bit"
    );
}

#[test]
fn pack_material_mesh_hardware_parity() {
    use crate::gfx::native_material::{SURFACE_FORMAT, TerrainShape};
    use crate::gfx::native_pack::NativePack;
    use crate::mesher::packed::FULL;
    use horizon_shader_api::{Pack, check};
    use std::collections::BTreeMap;

    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = mesh_shader_adapter() else {
        return;
    };
    let info = adapter.get_info();
    let Some((device, queue)) = open_mesh_device(&adapter, "Pack material mesh parity test") else {
        return;
    };
    let color_format = wgpu::TextureFormat::Rgba8Unorm;
    let depth_format = wgpu::TextureFormat::Depth32Float;
    let g0_layout = group0_layout(&device);
    let g1_layout = group1_layout(&device);
    let empty_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Pack parity empty layout"),
        entries: &[],
    });

    let cfg = MeshShaderConfig::new(16);
    let sprite_consts: &[(&str, f64)] = &[("SPRITE_ARRAYS", 1.0), ("SPRITE_SPLIT", 2048.0)];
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
    .expect("MeshTerrain::new_with_config must succeed");
    let mesh_shape = terrain.mesh_shape(&device);
    let store = &mut terrain.store;

    // Build a real v0.2 [material] pack that writes both color and surface (Rgba32Uint)
    // and exercises frame.resolution, albedo, tint, lightmap, and normal.
    let mut files = BTreeMap::new();
    files.insert(
        horizon_shader_api::MANIFEST.to_owned(),
        b"schema = 1\nid = \"mesh_parity\"\nname = \"Mesh Parity\"\nversion = \"1.0.0\"\napi = \"0.2\"\n[material]\nfile = \"mat.wgsl\"\n".to_vec(),
    );
    files.insert(
        "mat.wgsl".to_owned(),
        b"fn material(input: MaterialInput) -> Surface {\n    let screen = input.screen;\n    let c = input.albedo.rgb * input.tint.rgb * input.lightmap * vec3(0.5 + 0.5 * screen.x, 0.5 + 0.5 * screen.y, 1.0);\n    set_surface(input.normal, 0.35, 0.75);\n    return Surface(vec4(c, input.albedo.a));\n}\n"
            .to_vec(),
    );
    let report = check(&Pack::from_files(files).unwrap()).unwrap();

    // 2x2 sprite array: layer 0 solid white, layer 1 alpha checkerboard for cutout discard.
    let sprite_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Pack parity sprites"),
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

    let terrain_shape = TerrainShape {
        globals: &g0_layout,
        flat: Some(&g1_layout),
        sprites: [1.0, 2048.0],
        sprite_views: &sprite_views,
        format: color_format,
        linear: false,
        overlay: color_format,
        msaa: false,
        sprite_tags: &[],
        sprite_materials: &[],
        sprite_textures: &[],
        entities: &empty_layout,
        retained_entities: &empty_layout,
        weather_groups: [&empty_layout, &empty_layout],
        pbr: None,
        entity_maps: [None, None],
        looks: None,
        mesh: Some(&mesh_shape),
        indirect: true,
    };
    let (mut pack, _) = NativePack::new(
        &device,
        &queue,
        &terrain_shape,
        report,
        &[],
        Default::default(),
    )
    .expect("NativePack::new must succeed for minimal [material] pack");
    let hud = crate::hud::HudBatch::scratch([128, 128]);
    let frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    pack.write(
        &queue,
        &frame,
        [128, 128],
        crate::gfx::output::DisplayValues::SDR,
        None,
    );

    let caps = pack.capabilities();
    assert!(caps.material, "pack must report material capability");
    assert!(
        caps.mesh_terrain,
        "pack must build mesh_terrain pipelines for 16-quad slice shape"
    );
    let layers = pack
        .terrain_layers()
        .expect("pack must provide terrain_layers");
    let pack_mesh = layers.mesh.expect("pack must provide MeshLayers");
    let ref_flat_solid = &layers.flat.expect("pack must provide flat layers").0;
    let ref_flat_depth = layers.depth.and_then(|d| d.flat);
    eprintln!(
        "pack_material_mesh_hardware_parity on {} ({:?}): uses_prepass={} (@invariant mesh={})",
        info.name, info.backend, pack_mesh.uses_prepass, pack_mesh.uses_prepass
    );

    // Shared quad index buffer for the vertex-shader reference pass.
    let mut quad_indices = Vec::with_capacity(256 * 6);
    for q in 0..256u32 {
        let b = q * 4;
        quad_indices.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
    }
    let index_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Pack parity quad indices"),
        size: (quad_indices.len() * 4) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&index_buf, 0, bytemuck::cast_slice(&quad_indices));

    let camera = downward_camera(&device, &queue, "Pack parity globals");

    let lightmap_view =
        white_texture(&device, &queue, "Pack parity lightmap", 1).create_view(&Default::default());
    let emission_view =
        white_texture(&device, &queue, "Pack parity emission", 1).create_view(&Default::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
    let group0 = crate::gfx::terrain_group(
        &device,
        "Pack parity group0",
        &g0_layout,
        &camera.globals,
        &sprite_views,
        &sampler,
        &lightmap_view,
        &sampler,
        &emission_view,
    );

    let uv_max = UV_STEPS as u16;
    let make_tile_quads = |layer: u16, color: u32| -> Vec<TerrainVertex> {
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
                verts.extend_from_slice(&[
                    v(0.0, 0.0, 0, 0),
                    v(0.0, 1.0, 0, uv_max),
                    v(1.0, 1.0, uv_max, uv_max),
                    v(1.0, 0.0, uv_max, 0),
                ]);
            }
        }
        verts
    };

    // Tile A: packed opaque cube quads (slot 0)
    let mut tile_a_solid = make_tile_quads(OPAQUE_LAYER, 0xFF33_66CC);
    let mut tile_a_tints = vec![0xCC_6633; 16];
    let tile_a_sides = crate::mesher::sort_tinted(&mut tile_a_solid, &mut tile_a_tints);
    let tile_a_packed = layout(&tile_a_solid, &tile_a_tints);
    let tile_a_meshlets = build_section_meshlets(&tile_a_sides, &tile_a_solid, &tile_a_packed);

    // Tile B: packed cutout quads with RECT (slot 64)
    let mut tile_b_solid = make_tile_quads(1, 0xFF22_CC55);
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
    let mut tile_b_tints = vec![0x55_CC22; 16];
    let tile_b_sides = crate::mesher::sort_tinted(&mut tile_b_solid, &mut tile_b_tints);
    let tile_b_packed = layout(&tile_b_solid, &tile_b_tints);
    let tile_b_meshlets = build_section_meshlets(&tile_b_sides, &tile_b_solid, &tile_b_packed);

    // Tile C: packed cube + RECT + FULL spilled quad (slot 128)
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
                color: 0xFFEE_4422,
            };
            tile_c_solid.extend_from_slice(&[v(0.0, 0.0), v(0.0, 1.0), v(1.0, 1.0), v(1.0, 0.0)]);
        }
    }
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
    let mut tile_c_tints = vec![0x22_44EE; 10];
    let tile_c_sides = crate::mesher::sort_tinted(&mut tile_c_solid, &mut tile_c_tints);
    let tile_c_packed = layout(&tile_c_solid, &tile_c_tints);
    assert!(
        tile_c_packed.iter().any(|w| w[5] == FULL),
        "tile C must contain a FULL spilled packed quad"
    );
    let tile_c_meshlets = build_section_meshlets(&tile_c_sides, &tile_c_solid, &tile_c_packed);

    // Tile D: unpacked / wide `TerrainVertex` quads (vertex_base = 256, block 4)
    let mut tile_d_solid = make_tile_quads(OPAQUE_LAYER, 0xFF44_DDDD);
    let mut tile_d_tints = vec![0xDD_DD44; 16];
    let tile_d_sides = crate::mesher::sort_tinted(&mut tile_d_solid, &mut tile_d_tints);
    let tile_d_meshlets = build_section_meshlets(&tile_d_sides, &tile_d_solid, &[]);

    let mut p0_arena = vec![[0u32; 6]; 384];
    p0_arena[..tile_a_packed.len()].copy_from_slice(&tile_a_packed);
    p0_arena[64..64 + tile_b_packed.len()].copy_from_slice(&tile_b_packed);
    p0_arena[128..128 + tile_c_packed.len()].copy_from_slice(&tile_c_packed);
    let tile_d_words: &[[u32; 6]] = bytemuck::cast_slice(&tile_d_solid);
    p0_arena[256..256 + tile_d_words.len()].copy_from_slice(tile_d_words);

    let p0_block_slots: [u32; 16] = [1, 2, 3, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let step = 1.0 / UV_STEPS;
    let origins: [[f32; 4]; 5] = [
        [0.0, 0.0, 0.0, 0.0],
        [-8.0, -10.0, -8.0, step],
        [-4.0, -10.0, -8.0, step],
        [0.0, -10.0, -8.0, step],
        [4.0, -10.0, -8.0, step],
    ];
    let origins_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Pack parity origins"),
        size: std::mem::size_of_val(&origins) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&origins_buf, 0, bytemuck::cast_slice(&origins));

    let arena_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Pack parity arena"),
        size: (p0_arena.len() * 24) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&arena_buf, 0, bytemuck::cast_slice(&p0_arena));
    let blocks_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Pack parity blocks"),
        size: (p0_block_slots.len() * 4) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&blocks_buf, 0, bytemuck::cast_slice(&p0_block_slots));
    let page0_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Pack parity page 0"),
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
    });

    // Register all 4 sections into the MeshSectionStore.
    store.insert_section(0, PACKED_BASE, &tile_a_meshlets);
    store.insert_section(0, PACKED_BASE + 64 * 4, &tile_b_meshlets);
    store.insert_section(0, PACKED_BASE + 128 * 4, &tile_c_meshlets);
    store.insert_section(0, 256, &tile_d_meshlets);

    const W: u32 = 128;
    const H: u32 = 128;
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
    let (color_tex, color_view) = make_rt("Pack parity color", color_format);
    let (surface_tex, surface_view) = make_rt("Pack parity surface", SURFACE_FORMAT);
    let (depth_tex, depth_view) = make_rt("Pack parity depth", depth_format);

    let read_tex_bytes = |tex: &wgpu::Texture, bytes_per_pixel: u32| -> Vec<u8> {
        let row_bytes = W * bytes_per_pixel;
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Pack parity readback"),
            size: u64::from(row_bytes * H),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: Some(H),
                },
            },
            size,
        );
        queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let out = slice.get_mapped_range().unwrap().to_vec();
        buf.unmap();
        out
    };

    // 1. Render reference via `horizon_material_vs_section_flat` (+ depth pre-pass).
    let ref_draws: [(u32, u32); 4] = [
        (PACKED_BASE, 16),
        (PACKED_BASE + 64 * 4, 16),
        (PACKED_BASE + 128 * 4, 10),
        (256, 16),
    ];
    {
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut rpass = clear_pass(
                &mut enc,
                "Pack parity ref",
                &[
                    clear_target(&color_view, wgpu::Color::BLACK),
                    clear_target(&surface_view, wgpu::Color::TRANSPARENT),
                ],
                &depth_view,
            );
            rpass.set_bind_group(0, &group0, &[]);
            rpass.set_bind_group(1, &page0_group, &[]);
            layers.bind(&mut rpass);
            rpass.set_index_buffer(index_buf.slice(..), wgpu::IndexFormat::Uint32);
            if let Some(depth_pipe) = ref_flat_depth {
                rpass.set_pipeline(depth_pipe);
                for &(vbase, quads) in &ref_draws {
                    rpass.draw_indexed(0..quads * 6, vbase as i32, 0..1);
                }
            }
            rpass.set_pipeline(ref_flat_solid);
            for &(vbase, quads) in &ref_draws {
                rpass.draw_indexed(0..quads * 6, vbase as i32, 0..1);
            }
        }
        queue.submit([enc.finish()]);
    }
    let ref_color = read_tex_bytes(&color_tex, 4);
    let ref_depth = read_tex_bytes(&depth_tex, 4);
    let ref_surface = read_tex_bytes(&surface_tex, 16);
    let lit_pixels = ref_depth
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|bytes| f32::from_le_bytes(**bytes) != 0.0)
        .count();
    assert!(
        lit_pixels > 500,
        "reference pack render must cover substantial pixels (got {lit_pixels})"
    );

    // 2. Render synthesized `@mesh` via `MeshSectionStore` + `pack_mesh`.
    let mut uploads = crate::gfx::upload::Uploads::new(&device);
    {
        let mut enc = device.create_command_encoder(&Default::default());
        let calls = store
            .prepare_gpu_cull_pages(
                &device,
                &mut uploads,
                &mut enc,
                |p| (p == 0).then_some(&page0_group),
                glam::DVec3::ZERO,
                camera.planes,
                camera.view_proj,
                [0.0, 0.0, 0.0, 0.0],
                [W as f32, H as f32],
                camera.merged_spread,
                false,
                false,
                None,
            )
            .expect("prepare_gpu_cull_frame must succeed");
        assert!(calls > 0, "expected active mesh pages");
        {
            let mut rpass = clear_pass(
                &mut enc,
                "Pack parity mesh",
                &[
                    clear_target(&color_view, wgpu::Color::BLACK),
                    clear_target(&surface_view, wgpu::Color::TRANSPARENT),
                ],
                &depth_view,
            );
            rpass.set_bind_group(0, &group0, &[]);
            layers.bind(&mut rpass);
            let draw_pipe = |pass: &mut wgpu::RenderPass<'_>, pipe: &wgpu::RenderPipeline| {
                pass.set_pipeline(pipe);
                for pass_kind in [PASS_OPAQUE, PASS_CUTOUT] {
                    let Some(draw) = store.page_draw(0, pass_kind) else {
                        continue;
                    };
                    pass.set_bind_group(1, &page0_group, &[]);
                    pass.set_bind_group(2, draw.bind_group, &[draw.uniform_offset]);
                    pass.draw_mesh_tasks_indirect(draw.indirect_buffer, draw.indirect_offset);
                }
            };
            if pack_mesh.uses_prepass
                && let Some(depth_pipe) = pack_mesh.depth
            {
                draw_pipe(&mut rpass, depth_pipe);
            }
            draw_pipe(&mut rpass, pack_mesh.solid);
        }
        uploads.finish(&enc);
        queue.submit([enc.finish()]);
    }
    let mesh_color = read_tex_bytes(&color_tex, 4);
    let mesh_depth = read_tex_bytes(&depth_tex, 4);
    let mesh_surface = read_tex_bytes(&surface_tex, 16);

    assert_eq!(
        mesh_color, ref_color,
        "pack material @mesh color target must match flat vertex reference pixel-for-pixel"
    );
    assert_eq!(
        mesh_depth, ref_depth,
        "pack material @mesh depth target must match flat vertex reference pixel-for-pixel"
    );
    assert_eq!(
        mesh_surface, ref_surface,
        "pack material @mesh surface (Rgba32Uint) target must match flat vertex reference pixel-for-pixel"
    );
}
