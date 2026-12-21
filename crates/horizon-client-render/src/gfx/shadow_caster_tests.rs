use super::*;

#[test]
fn the_shadow_pass_takes_the_block_entities_of_its_sections_within_64_blocks() {
    // Sections 64 to 79 high (the world from -64): a chest in each of three. The shadow
    // pass drew `near` and `far`; `left_out` lies as near but the pass didn't draw it, and
    // `far`'s nearest block is 78.5 blocks away.
    let (near, left_out, far) = ((0, 8, 0), (1, 8, 0), (5, 8, 0));
    let mut block_entities = FxHashMap::default();
    block_entities.insert(near, vec![([3, 70, 3], 7)]);
    block_entities.insert(left_out, vec![([20, 70, 3], 7)]);
    block_entities.insert(far, vec![([85, 70, 3], 7)]);
    let camera = DVec3::new(0.5, 70.0, 0.5);
    let drawn = [near, far].into_iter();
    let taken: Vec<_> = block_entities_within_reach(drawn, &block_entities, camera, -64)
        .copied()
        .collect();
    assert_eq!(taken, vec![([3, 70, 3], 7)]);
}

/// The shadow pass draws its sections nearest the light first: highest along the light,
/// those level with each other by key, whatever order they were listed in.
#[test]
fn the_shadow_pass_draws_its_sections_nearest_the_light_first() {
    // A light toward +Y and +Z (0.8, 0.6): the heights are 12.8, 12.8, 9.6, -19.2, -25.6.
    let light = Vec3::new(0.0, 0.8, 0.6);
    let section = |key: SectionKey, origin: [f32; 3]| resident::Visible {
        distance: 0,
        key,
        slot: 0,
        origin,
    };
    let mut sections = vec![
        section((0, 0, 0), [0.0, -32.0, 0.0]),
        section((1, 0, 0), [16.0, 16.0, 0.0]),
        section((2, 0, 0), [-16.0, 0.0, -32.0]),
        section((0, 1, 0), [0.0, 16.0, 0.0]),
        section((0, 0, 1), [0.0, 0.0, 16.0]),
    ];
    sort_shadow_sections(&mut sections, light);
    let keys: Vec<SectionKey> = sections.iter().map(|s| s.key).collect();
    assert_eq!(
        keys,
        [(0, 1, 0), (1, 0, 0), (0, 0, 1), (2, 0, 0), (0, 0, 0)]
    );
    // The order is `total_cmp`'s, highest first, past zero and at the extremes too.
    let heights = [-2.5, 3.0e20, f32::NEG_INFINITY, 0.0, -1.0e30, 1.5];
    let mut sections: Vec<_> = (heights.iter().enumerate())
        .map(|(k, &h)| section((k as i32, 0, 0), [0.0, h, 0.0]))
        .collect();
    sort_shadow_sections(&mut sections, Vec3::Y);
    let sorted: Vec<f32> = sections.iter().map(|s| s.origin[1]).collect();
    assert_eq!(sorted, [3.0e20, 1.5, 0.0, -2.5, -1.0e30, f32::NEG_INFINITY]);
}

/// A `shaders/` pack's shadow pass draws its solid list with indirect multi-draws where
/// frames without a pack do, where the device runs each of them as one command, for a
/// program without a geometry stage, while the flat list keeps another draw; from the flat
/// list everywhere else.
#[test]
fn the_pack_shadow_draws_its_solid_list_indirectly_where_vanilla_frames_do() {
    // The camera's solid draw, then the shadow camera's two solid ones and its water.
    let draws = [
        [6, 1, 0, 0, 0],
        [12, 1, 0, 40, 1],
        [6, 1, 0, 64, 2],
        [6, 1, 6, 80, 2],
    ];
    // (switch, vanilla frames flat, program without a geometry stage), and the most draws a
    // multi-draw holds as one command.
    let indirect = |[wanted, vanilla_flat, program]: [bool; 3], limit| {
        pack_shadow_indirect(wanted, limit, vanilla_flat, program, &draws, 1..3)
    };
    // DirectX 12; Vulkan with `multiDrawIndirect`, the two draws within its
    // `maxDrawIndirectCount`.
    assert!(indirect([true, false, true], u32::MAX));
    assert!(indirect([true, false, true], 2));
    // Where a multi-draw of the two would be replayed draw by draw: past that count; Vulkan
    // without `multiDrawIndirect`, OpenGL, Metal.
    assert!(!indirect([true, false, true], 1));
    assert!(!indirect([true, false, true], 0));
    // `HORIZON_PACK_SHADOW_INDIRECT=0`; frames that draw flat anyway (Metal, Intel Gen11 and
    // Gen12 on Vulkan); a geometry stage.
    assert!(!indirect([false, false, true], u32::MAX));
    assert!(!indirect([true, true, true], u32::MAX));
    assert!(!indirect([true, false, false], u32::MAX));
    // No shadow solid draws; or none left for the flat list, without which the frame would
    // not be drawn flat.
    let listed =
        |draws: &[[u32; 5]], solid| pack_shadow_indirect(true, u32::MAX, false, true, draws, solid);
    assert!(!listed(&draws[..], 1..1));
    assert!(!listed(&draws[1..3], 0..2));
}

/// A flat frame's indirect buffer holds the shadow camera's solid draws a `shaders/` pack
/// draws indirectly, at their own place, where the draws read them, each at its base vertex
/// as instance 0; a frame drawn section by section, all of its draws as listed.
#[test]
fn the_indirect_buffer_holds_the_pack_shadow_draws_at_their_place_as_instance_0() {
    // The camera's solid draw, then the shadow camera's two solid ones and its water.
    let listed = [
        [6, 1, 0, 0, 0],
        [12, 1, 0, 40, 1],
        [6, 1, 0, 64, 2],
        [6, 1, 6, 80, 2],
    ];
    let mut draws = listed;
    let upload = indirect_upload(&mut draws, true, Some(1..3), true);
    // Draw 1's arguments 20 bytes in, where `SectionLists::draw_paged` reads draw 1's.
    assert_eq!(upload, Some((20, 1..3)));
    assert_eq!(indirect_offset(1, 0), 20);
    assert_eq!(draws[1..3], [[12, 1, 0, 40, 0], [6, 1, 0, 64, 0]]);
    assert_eq!([draws[0], draws[3]], [listed[0], listed[3]]);
    // A flat frame with no shadow draws drawn indirectly writes none.
    let mut draws = listed;
    assert_eq!(indirect_upload(&mut draws, true, None, true), None);
    // Section by section: every draw from the start, keeping its instance (its section's
    // origin); without indirect multi-draws, none.
    assert_eq!(
        indirect_upload(&mut draws, false, Some(1..3), true),
        Some((0, 0..4))
    );
    assert_eq!(draws, listed);
    assert_eq!(indirect_upload(&mut draws, false, None, false), None);
}

#[test]
fn mesh_vis_frame_disables_only_when_mesh_frame_has_lods() {
    assert!(mesh_vis_frame_allowed(false, true));
    assert!(mesh_vis_frame_allowed(false, false));
    assert!(mesh_vis_frame_allowed(true, true));
    assert!(!mesh_vis_frame_allowed(true, false));
}

#[test]
fn mesh_lod_solid_ranges_and_indirect_upload_match_mesh_frame_layout() {
    // Empty draws: no LOD solid range and no indirect upload.
    assert_eq!(mesh_lod_solid_ranges(false, 0, 0, 0), (0..0, 0..0));
    assert_eq!(mesh_lod_solid_ranges(true, 0, 0, 0), (0..0, 0..0));
    let mut empty: [[u32; 5]; 0] = [];
    assert_eq!(indirect_upload(&mut empty, false, None, true), None);

    // Translucent-only mesh frame: LOD solid ranges stay empty while translucent draws upload.
    let mut translucent_only = [[6, 1, 0, 12, 5]];
    assert_eq!(mesh_lod_solid_ranges(false, 0, 0, 0), (0..0, 0..0));
    assert_eq!(
        indirect_upload(&mut translucent_only, false, None, true),
        Some((0, 0..1))
    );

    // Mesh frame with 3 LOD solid draws (2 opaque, 1 cutout) followed by 1 translucent draw.
    let listed = [
        [6, 1, 0, 0, 10],
        [12, 1, 0, 16, 11],
        [6, 1, 0, 32, 12],
        [6, 1, 6, 48, 12],
    ];
    let mut draws = listed;
    assert_eq!(mesh_lod_solid_ranges(false, 3, 0, 3), (0..3, 0..0));
    assert_eq!(mesh_lod_solid_ranges(true, 2, 2, 3), (0..2, 2..3));
    assert_eq!(
        indirect_upload(&mut draws, false, None, true),
        Some((0, 0..4))
    );
    // Instance indices (`visible.len() + lod_i`) remain intact for `self.instances`.
    assert_eq!(draws, listed);
    assert_eq!(indirect_offset(0, 0), 0);
    assert_eq!(indirect_offset(2, 0), 40);
}

/// On the GPU, a `shaders/` pack's shadow solid draws drawn indirectly
/// (`SectionLists::draw_paged` over the arguments `indirect_upload` gives a flat frame) reach
/// the vertices the flat list's call reaches, each draw's base vertex plus its quad's corner
/// (the indices `flatten_writes_the_indices_of_the_per_section_draws` pins), as instance 0
/// as that call does: what a pack's vertex stage reads as `gl_VertexIndex` and
/// `gl_InstanceID`. Each vertex is a point on the texel of its index, which keeps the index
/// and instance it was drawn with. On each adapter this machine has (Vulkan, DirectX 12 with
/// each compiler, whose indirect draws get the base vertex through wgpu's indirect
/// validation); skipped without one.
#[test]
fn the_pack_shadow_s_indirect_draws_reach_the_flat_list_s_vertices_as_instance_0() {
    use wgpu::util::DeviceExt;
    let _gpu = crate::gfx::test_gpu::lock();
    const WIDTH: u32 = 16;
    const ROWS: u32 = 4;
    // The camera's two solid draws, then the shadow camera's three solid ones, listed with
    // their sections' instances, and its water.
    let listed: [[u32; 5]; 6] = [
        [6, 1, 0, 0, 0],
        [6, 1, 0, 4, 1],
        [12, 1, 0, 8, 2],
        [6, 1, 0, 20, 3],
        [6, 1, 0, 40, 4],
        [6, 1, 6, 48, 4],
    ];
    let shadow = 2..5;
    let source = format!(
        "struct Drawn {{
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) drawn: vec2<u32>,
}}

@vertex
fn vs(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> Drawn {{
    let at = (vec2(f32(vertex % {WIDTH}u), f32(vertex / {WIDTH}u)) + 0.5)
        / vec2({WIDTH}.0, {ROWS}.0);
    return Drawn(vec4(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.5, 1.0), vec2(vertex, instance));
}}

@fragment
fn fs(v: Drawn) -> @location(0) vec4<f32> {{
    return vec4(vec2<f32>(v.drawn), 0.0, 1.0);
}}
"
    );
    let mut tested = Vec::new();
    for (adapter, backend) in crate::gfx::test_gpu::each_adapter() {
        let flags = adapter.get_downlevel_capabilities().flags;
        if !flags.contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION) {
            eprintln!("{backend}: no indirect draws, skipped");
            continue;
        }
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&Default::default()))
        else {
            continue;
        };
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(source.as_str().into()),
        });
        let format = wgpu::TextureFormat::Rgba32Float;
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::PointList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        // What `draw` leaves on a target cleared to -1: a texel per vertex index.
        let points = |draw: &dyn Fn(&mut wgpu::RenderPass<'_>)| -> Vec<[f32; 4]> {
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: WIDTH,
                    height: ROWS,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let view = target.create_view(&Default::default());
            let read = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(256 * ROWS),
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: -1.0,
                            g: -1.0,
                            b: -1.0,
                            a: -1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            draw(&mut pass);
            drop(pass);
            encoder.copy_texture_to_buffer(
                target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &read,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(256),
                        rows_per_image: None,
                    },
                },
                target.size(),
            );
            queue.submit([encoder.finish()]);
            read.slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            bytemuck::pod_collect_to_vec(&read.slice(..).get_mapped_range().unwrap())
        };
        // The section arena's page the draws name, and the quad indices.
        let mut arena = arena::Arena::new(&device, 16, 64, false);
        let mut encoder = device.create_command_encoder(&Default::default());
        let (page, _) = arena
            .alloc(&device, &mut encoder, 64)
            .expect("an arena page");
        queue.submit([encoder.finish()]);
        let sorted_indices = arena::Arena::indices(&device, 64, false);
        let indices = Renderer::quad_indices(&device, 8).expect("quad indices");
        let pages: Vec<(u32, Option<u32>)> = vec![(page, None); listed.len()];
        // Indirectly, from the arguments a flat frame uploads.
        let mut draws = listed;
        let (offset, range) = indirect_upload(&mut draws, true, Some(shadow.clone()), true)
            .expect("the shadow draws' arguments");
        let indirect = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: listed.len() as u64 * 20,
            usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&indirect, offset, bytemuck::cast_slice(&draws[range]));
        let lists = SectionLists {
            draws: &draws,
            pages: &pages,
            arena: &arena,
            translucent_arena: None,
            sorted_indices: &sorted_indices,
            indices: &indices,
            flat: None,
            multi_draw: true,
            looks: None,
        };
        let (first, count) = (shadow.start as u32, shadow.len() as u32);
        let indirectly = points(&|pass| {
            lists.draw_paged(pass, &indirect, 0, first, count, true, &|_, _| {});
        });
        // From the flat list: one call over the draws' base vertices plus their quads'
        // corners, as instance 0.
        let flat: Vec<u32> = (listed[shadow.clone()].iter())
            .flat_map(|d| {
                (0..d[0]).map(move |k| d[3] + k / 6 * 4 + [0, 1, 2, 0, 2, 3][k as usize % 6])
            })
            .collect();
        let flat_indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&flat),
            usage: wgpu::BufferUsages::INDEX,
        });
        let from_flat = points(&|pass| {
            pass.set_index_buffer(flat_indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..flat.len() as u32, 0, 0..1);
        });
        assert_eq!(indirectly, from_flat, "{backend}");
        // Those are the shadow draws' vertices, 8 to 15, 20 to 23 and 40 to 43, as
        // instance 0, and nothing else.
        for (v, &texel) in indirectly.iter().enumerate() {
            let want = if matches!(v, 8..16 | 20..24 | 40..44) {
                [v as f32, 0.0, 0.0, 1.0]
            } else {
                [-1.0; 4]
            };
            assert_eq!(texel, want, "{backend}: vertex {v}");
        }
        tested.push(backend);
    }
    test_gpu::require_any_tested(!tested.is_empty(), "no adapter with INDIRECT_EXECUTION");
    eprintln!("the pack shadow's indirect draws ran on {tested:?}");
}

/// What the shadow pass keeps of a camera-relative section at `min`, the camera at the
/// origin looking along -X (yaw 90) with the scenes' 70 degree, 16:9 view, and the light in
/// direction `light`; the light's own box takes in everything.
fn kept(light: Vec3, min: [f32; 3]) -> bool {
    kept_looking(Vec3::NEG_X, light, min)
}

/// `kept` with the camera looking along `forward`.
fn kept_looking(forward: Vec3, light: Vec3, min: [f32; 3]) -> bool {
    let camera =
        world_projection(70.0, 16.0 / 9.0, 192.0) * Mat4::look_to_rh(Vec3::ZERO, forward, Vec3::Y);
    let cull = ShadowCull {
        light: Frustum::new([Vec4::W; 6]),
        casters: Some(shadow_casters(camera, light)),
        reach: None,
    };
    let min = Vec3::from(min);
    cull.intersects(min, min + 16.0)
}

/// Our probes' Iris 1.11.7 shadow maps fit keeping only the terrain whose shadow can fall
/// into the camera's view (#8464).
#[test]
fn the_shadow_pass_keeps_what_can_shade_the_view() {
    // A noon sun: a treetop high above the ground ahead shades it, though the camera doesn't
    // see it; behind the camera, or far off to the side, nothing does.
    assert!(kept(Vec3::Y, [-48.0, 64.0, -8.0]));
    assert!(!kept(Vec3::Y, [32.0, 0.0, -8.0]));
    assert!(!kept(Vec3::Y, [-32.0, 0.0, 96.0]));
    // Nor does what lies under the ground the camera looks along.
    assert!(!kept(Vec3::Y, [-48.0, -96.0, -8.0]));
    // A low sun ahead (west, -X) throws shadows toward the camera: what is behind it can't
    // reach the view.
    let west = Vec3::new(-1.0, 0.1, 0.0).normalize();
    assert!(kept(west, [-48.0, 0.0, -8.0]));
    assert!(!kept(west, [32.0, 0.0, -8.0]));
    // The same sun behind the camera throws the terrain behind it forward, into the view.
    let east = Vec3::new(1.0, 0.1, 0.0).normalize();
    assert!(kept(east, [32.0, 0.0, -8.0]));
    assert!(kept(east, [96.0, 0.0, -8.0]));
    // Looking 20 degrees down under a noon sun, the view's sides lean out below the camera:
    // a treetop above the ground ahead still shades it, one off to the side doesn't, though
    // it lies inside each of the view's planes that faces the light.
    let down = Vec3::new(-20f32.to_radians().cos(), -20f32.to_radians().sin(), 0.0);
    assert!(kept_looking(down, Vec3::Y, [-48.0, 16.0, -8.0]));
    assert!(!kept_looking(down, Vec3::Y, [-32.0, 16.0, -96.0]));
}

/// Our probes' Iris 1.11.7 maps keep the sections whose box, grown by a margin of 1.1224 to
/// 1.1252 blocks, meets the shape (#8464): a camera at (13.5, 69.62, -13.5) under a noon sun with the scenes' flying
/// field of view (77°).
#[test]
fn the_shadow_pass_keeps_a_margin_around_the_view() {
    let kept = |yaw: f32, column: [f32; 2]| {
        let camera =
            world_projection(77.0, 16.0 / 9.0, 1024.0) * crate::camera::view_matrix(yaw, 0.0);
        let cull = ShadowCull {
            light: Frustum::new([Vec4::W; 6]),
            casters: Some(shadow_casters(camera, Vec3::Y)),
            reach: None,
        };
        let min = Vec3::new(
            column[0] * 16.0 - 13.5,
            64.0 - 69.62,
            column[1] * 16.0 + 13.5,
        );
        cull.intersects(min, min + 16.0)
    };
    // Looking west, the column at chunk (-2, -6) needs a margin of 0.9 blocks: Iris keeps it.
    assert!(kept(90.0, [-2.0, -6.0]));
    // Looking south (yaw 7.5), the one at (3, 0) needs a margin of 1.3 blocks: Iris drops it.
    assert!(!kept(7.5, [3.0, 0.0]));
}

/// With `shadowDistanceRenderMul`, our probe's Iris 1.11.7 maps keep the sections within
/// `shadowDistance × mul` of the camera along each axis, out to the cube's corners, and with
/// some slack (the camera at (13.5, 69.62, -13.5)):
/// - at 100 blocks, the column at chunk (7, 5), 98.5 and 93.5 blocks out (136 diagonally), and
///   the one at (-6, -7) are kept; the one at (8, -4), 114.5 out on x, is not;
/// - at 49.5 blocks, the column at (-2, -5), 50.5 out on z, is kept; at 49 it is not;
/// - at 50 blocks from a camera at y 151.62, the ground's sections 70 blocks below are not.
#[test]
fn the_shadow_distance_render_mul_keeps_a_cube() {
    let kept = |camera: DVec3, reach: f32, keys: &[(i32, i32)]| {
        let y = (64 - crate::chunk::MIN_Y) / 16;
        let mut sections = resident::Resident::<()>::default();
        for &(x, z) in keys {
            sections.insert_with_bounds((x, y, z), (), None);
        }
        let cull = ShadowCull {
            light: Frustum::new([Vec4::W; 6]),
            casters: None,
            reach: Some(reach),
        };
        let mut out = Vec::new();
        sections.visible(camera, 12, &cull, |_| true, |_, _| false, &mut out);
        let mut kept: Vec<_> = out.iter().map(|v| (v.key.0, v.key.2)).collect();
        kept.sort_unstable();
        kept
    };
    let ground = DVec3::new(13.5, 69.62, -13.5);
    let columns = [(7, 5), (8, -4), (-6, -7)];
    assert_eq!(kept(ground, 100.0, &columns), [(-6, -7), (7, 5)]);
    assert_eq!(kept(ground, 49.5, &[(-2, -5)]), [(-2, -5)]);
    assert_eq!(kept(ground, 49.0, &[(-2, -5)]), []);
    assert_eq!(kept(DVec3::new(13.5, 151.62, -13.5), 50.0, &[(0, 0)]), []);
}

/// With the camera looking straight up under a noon sun, our probe's Iris 1.11.7 map holds
/// 7 columns there, which testing whole sections reproduces (a guess): the sections beside
/// the camera whose 16 blocks reach above it are kept, even where their terrain lies below
/// the camera.
#[test]
fn the_shadow_pass_tests_whole_sections() {
    let camera = DVec3::new(8.0, 6.0, 8.0);
    let up =
        world_projection(70.0, 16.0 / 9.0, 192.0) * Mat4::look_to_rh(Vec3::ZERO, Vec3::Y, Vec3::Z);
    let view = Frustum::new(frustum(up));
    // The section east of the camera's, y 0..16, with ground only in its lowest 2 blocks.
    let mut sections = resident::Resident::<()>::default();
    let key = (1, -crate::chunk::MIN_Y / 16, 0);
    sections.insert_with_bounds(key, (), Some([Vec3::ZERO, Vec3::new(16.0, 2.0, 16.0)]));
    let drawn = |cull: &dyn Fn(&mut Vec<resident::Visible>)| {
        let mut out = Vec::new();
        cull(&mut out);
        out.iter().map(|v| v.key).collect::<Vec<_>>()
    };
    let all = Frustum::new([Vec4::W; 6]);
    let shadow = ShadowCull {
        light: all,
        casters: Some(shadow_casters(up, Vec3::Y)),
        reach: None,
    };
    assert_eq!(
        drawn(&|out| sections.visible(camera, 4, &shadow, |_| true, |_, _| false, out)),
        [key]
    );
    // The camera's own view goes by the terrain's box, which lies below it.
    assert!(
        drawn(&|out| sections.visible(camera, 4, &view, |_| true, |_, _| false, out)).is_empty()
    );
}

/// Our probe pack's Iris 1.11.7 shadow maps, under a noon sun with `shadowDistance` 128, hold
/// the terrain at every depth along the light whatever planes the pack gives (#10403): from
/// a cave at y -7, the surface's sections ~70 blocks toward the light with `shadowNearPlane`
/// 0.05 and `shadowFarPlane` 256; from y 600, the ground ~535 blocks away with no planes set;
/// and both with the planes at 200 and 210. Only the box's sides cull.
#[test]
fn the_shadow_pass_draws_terrain_outside_the_pack_s_planes() {
    let kept = |near: Option<f32>, far: Option<f32>, y: f64, min: [f32; 3], depth: bool| {
        let shadow = horizon_shaders::Shadow {
            distance: 128.0,
            near,
            far,
            ..horizon_shaders::Shadow::default()
        };
        let camera = DVec3::new(13.5, y + 1.62, -13.5);
        let view = external::ShadowView {
            cull: pack_uniforms::shadow_culling_at(Vec3::Y, camera, &shadow),
            light: Vec3::Y,
            distance: None,
            unculled: None,
            every_face: true,
            view_casters: false,
            depth_planes: depth,
        };
        let cull = ShadowCull {
            light: shadow_box(&view),
            casters: None,
            reach: None,
        };
        let min = Vec3::from(min);
        cull.intersects(min, min + 16.0)
    };
    // The section holding the surface (y 64..80) above the cave, and the ground under y 600.
    let above = [-8.0, 64.0 - (-7.0 + 1.62), -8.0];
    let below = [-8.0, 64.0 - (600.0 + 1.62), -8.0];
    assert!(kept(Some(0.05), Some(256.0), -7.0, above, false));
    assert!(kept(None, None, 600.0, below, false));
    assert!(kept(Some(200.0), Some(210.0), -7.0, above, false));
    assert!(kept(Some(200.0), Some(210.0), 600.0, below, false));
    // A section 200 blocks off to the side is still outside the box.
    let side = [200.0, 0.0, -8.0];
    assert!(!kept(Some(0.05), Some(256.0), -7.0, side, false));
    // Horizon's own packs keep culling by their planes.
    assert!(!kept(Some(0.05), Some(256.0), -7.0, above, true));
}

/// The margin doesn't follow the field of view: from the same camera under a noon sun, our
/// probe's Iris 1.11.7 maps keep a section that needs a growth of 1.1224 blocks at a field of
/// view of 70 (77° flying) and drop ones that need 1.1252 to 1.1422 at 50 (55° flying) and
/// 70 (#8464).
#[test]
fn the_shadow_pass_keeps_the_same_margin_at_every_field_of_view() {
    let kept = |fov: f32, yaw: f32, pitch: f32, section: [f32; 3]| {
        let camera = world_projection(fov * 1.1, 16.0 / 9.0, 1024.0)
            * crate::camera::view_matrix(yaw, pitch);
        let cull = ShadowCull {
            light: Frustum::new([Vec4::W; 6]),
            casters: Some(shadow_casters(camera, Vec3::Y)),
            reach: None,
        };
        let min = Vec3::new(
            section[0] * 16.0 - 13.5,
            section[1] * 16.0 - 69.62,
            section[2] * 16.0 + 13.5,
        );
        cull.intersects(min, min + 16.0)
    };
    // fov 70, yaw 159, pitch 20: (4, 4, -4) needs 1.1224 blocks; Iris keeps it.
    assert!(kept(70.0, 159.0, 20.0, [4.0, 4.0, -4.0]));
    // fov 70, yaw 247.5: (1, 4, 0) needs 1.1253; Iris drops it.
    assert!(!kept(70.0, 247.5, 0.0, [1.0, 4.0, 0.0]));
    // fov 50, yaw 339, pitch -20: (3, 4, -1) needs 1.1252; looking south, (-2, 3, 0) needs
    // 1.1422. Iris drops both.
    assert!(!kept(50.0, 339.0, -20.0, [3.0, 4.0, -1.0]));
    assert!(!kept(50.0, 0.0, 0.0, [-2.0, 3.0, 0.0]));
}
