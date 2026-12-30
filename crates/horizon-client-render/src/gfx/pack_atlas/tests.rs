use super::*;

#[test]
fn partial_terrain_record_decodes_to_the_original_vertices_on_gpu() {
    use crate::mesher::{TerrainVertex, packed};

    let positions = [
        [4.25, 11.5, 16.0],
        [3.25, 11.5, 16.0],
        [3.25, 11.0, 16.0],
        [4.25, 11.0, 16.0],
    ];
    let vertices: [_; 4] = std::array::from_fn(|i| TerrainVertex {
        pos: positions[i],
        uv: [[0, 32768], [32768, 32768], [32768, 16384], [0, 16384]][i],
        color: 0xFA1E_8073,
        light: [0x0109, 0x0823, 0x83EF, 0x19C1][i],
        layer: 0x8134,
    });
    let [a, b, c, d, e, f] = packed::pack_quad(&vertices, packed::UNKNOWN_TINT).unwrap();
    // The same face bent and lit unevenly: a box quad, with its own grey levels.
    let mut boxed = vertices;
    boxed[0].pos[1] = 11.57;
    boxed[1].pos[1] = 11.57;
    for (v, (g, light)) in
        boxed
            .iter_mut()
            .zip([(200, 0x00F0), (150, 0x40FC), (90, 0xF000), (255, 0xA4A4)])
    {
        v.color = (g * 0x01_0101) | 0xFF00_0000;
        v.light = light;
    }
    let (words, ends) = packed::pack_box(&boxed, packed::WHITE).unwrap();
    let list = |w: [u32; 6]| w.map(|w| format!("{w}u")).join(", ");
    let (words, ends) = (list(words), list(ends));
    let vertices: Vec<TerrainVertex> = vertices.into_iter().chain(boxed).collect();
    let wgsl = super::super::terrain_shader()
        + &format!(
            r#"
@group(0) @binding(29) var<storage, read_write> decoded: array<u32>;
@compute @workgroup_size(8)
fn main(@builtin(local_invocation_index) i: u32) {{
    var v = packed_corner(vec3({a}u, {b}u, {c}u), vec3({d}u, {e}u, {f}u), i & 3u);
    if i >= 4u {{
        let w = array<u32, 6>({words});
        let e = array<u32, 6>({ends});
        v = box_corner(vec3(w[0], w[1], w[2]), vec3(w[3], w[4], w[5]), vec3(e[0], e[1], e[2]),
            vec3(e[3], e[4], e[5]), i & 3u);
    }}
    let j = 6u * i;
    decoded[j] = v.p.x;
    decoded[j + 1u] = v.p.y;
    decoded[j + 2u] = v.p.z;
    decoded[j + 3u] = v.r.x;
    decoded[j + 4u] = v.r.y;
    decoded[j + 5u] = v.r.z;
}}"#,
        );
    let glsl = format!(
        r#"#version 450
layout(local_size_x = 8) in;
layout(set = 0, binding = 29, std430) buffer Decoded {{ uint hz_vertices[]; }};
{CORNER_FN}
void main() {{
    uint i = gl_LocalInvocationIndex;
    uvec3 lo = uvec3({a}u, {b}u, {c}u), hi = uvec3({d}u, {e}u, {f}u);
    uvec3 pos;
    uint uv;
    hz_record_corner(lo, hi, i & 3u, pos, uv);
    uvec2 rest = hz_record_rest(lo, hi, i & 3u);
    if (i >= 4u) {{
        uint w[6] = uint[6]({words});
        uint e[6] = uint[6]({ends});
        uvec3 blo = uvec3(w[0], w[1], w[2]), bhi = uvec3(w[3], w[4], w[5]);
        hz_box_corner(blo, bhi, uvec3(e[0], e[1], e[2]), uvec3(e[3], e[4], e[5]), i & 3u, pos, uv);
        rest = hz_box_rest(blo, bhi, i & 3u);
    }}
    uint j = 6u * i;
    hz_vertices[j] = pos.x;
    hz_vertices[j + 1u] = pos.y;
    hz_vertices[j + 2u] = pos.z;
    hz_vertices[j + 3u] = uv;
    hz_vertices[j + 4u] = rest.x;
    hz_vertices[j + 5u] = rest.y;
}}"#,
    );
    let glsl = naga::front::glsl::Frontend::default()
        .parse(
            &naga::front::glsl::Options::from(naga::ShaderStage::Compute),
            &glsl,
        )
        .expect("GLSL decoder parses");
    check_corner_outputs(
        &vertices,
        None,
        [
            wgpu::ShaderSource::Wgsl(wgsl.into()),
            wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(glsl)),
        ],
    );
}

#[test]
fn narrow_corners_match_the_full_records_on_gpu() {
    use crate::mesher::{TerrainVertex, narrow, packed};

    // Every start, winding, axis and side. Vary the UV selectors, shade
    // and light by corner. Two alpha-coded faces take the indirect path.
    let mut records: Vec<_> = (0..96u32)
        .map(|i| {
            let orient = 0x325 | ((i / 8 % 3) << 12) | ((i / 24 % 2) << 14) | (i % 8) << 15;
            let uv = if i < 48 { 0xe4 } else { 0x1b };
            let alpha = if matches!(i, 4 | 83) { 1 << 28 } else { 0 };
            [
                0xff48_aac3,
                0x7f99_3319 + i % 7,
                (uv << 24) | (32 << 18) | (32 << 6),
                0x0456_8155 | alpha,
                0x00de_fabc,
                (orient << 12) | 0x321,
            ]
        })
        .collect();
    let mut vertices: Vec<_> = records
        .iter()
        .flat_map(|w| (0..4).map(move |c| packed::packed_vertex(w, c)))
        .collect();
    // Boxes sharing materials in both halves of a slot, with different positions and
    // all four light values. The last two also have per-corner shades.
    let mut boxes = Vec::new();
    for i in 0..4 {
        for (c, [u, v]) in [[0., 0.], [1., 0.], [1., 1.], [0., 1.]]
            .into_iter()
            .enumerate()
        {
            let color = if i < 2 {
                0xFA1E_8073
            } else {
                0xFF00_0000 | ([200, 150, 90, 255][c] * 0x01_0101)
            };
            boxes.push(TerrainVertex::new(
                [i as f32 + u, 3.51 + v, 2.0 + u],
                [u, v],
                0x8134,
                color,
                [0x00F0, 0x40FC, 0xF000, 0xA4A4][c],
            ));
        }
    }
    records.extend(packed::layout(&boxes, &[packed::WHITE; 4]));
    vertices.extend(boxes);
    assert!(narrow::narrow(&mut records, vertices.len() / 4, &[]));
    let source = super::super::terrain_shader()
        + include_str!("../flat/shadow_cull.wgsl")
        + "
@group(0) @binding(29) var<storage, read_write> decoded: array<u32>;
@compute @workgroup_size(8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let vertex = NARROW_BASE + id.x;
    let corner = id.x & 3u;
    let v = section_corner(vertex).c;
    let q = slot_corner(vertex_record(vertex), corner).c;
    let shadow = shadow_corner(shadow_record(vertex), corner);
    // Leave the output zero if the camera, whole-quad and shadow readers disagree.
    if any(v.p != q.p) || any(v.r != q.r) || any(bitcast<vec3<u32>>(shadow) != v.p) {
        return;
    }
    let j = 6u * id.x;
    decoded[j] = v.p.x;
    decoded[j + 1u] = v.p.y;
    decoded[j + 2u] = v.p.z;
    decoded[j + 3u] = v.r.x;
    decoded[j + 4u] = v.r.y;
    decoded[j + 5u] = v.r.z;
}";
    check_corner_outputs(
        &vertices,
        Some(&records),
        [wgpu::ShaderSource::Wgsl(source.into())],
    );
}

fn check_corner_outputs<const N: usize>(
    vertices: &[crate::mesher::TerrainVertex],
    records: Option<&[[u32; 6]]>,
    sources: [wgpu::ShaderSource<'_>; N],
) {
    use crate::gfx::test_gpu;
    use wgpu::util::DeviceExt;

    let _gpu = test_gpu::lock();
    let Some((_, device, queue)) = test_gpu::optional_device() else {
        return;
    };
    let size = std::mem::size_of_val(vertices) as u64;
    let buffer = |usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let output = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
    let read = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
    for source in sources {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 29,
                resource: output.as_entire_binding(),
            }],
        });
        let page = records.map(|records| {
            let arena = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                usage: wgpu::BufferUsages::STORAGE,
                contents: bytemuck::cast_slice(records),
            });
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(1),
                entries: &[wgpu::BindGroupEntry {
                    binding: 19,
                    resource: arena.as_entire_binding(),
                }],
            })
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            if let Some(page) = &page {
                pass.set_bind_group(1, page, &[]);
            }
            pass.dispatch_workgroups(vertices.len() as u32 / 8, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &read, 0, size);
        queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        read.map_async(wgpu::MapMode::Read, .., move |result| {
            tx.send(result).unwrap()
        });
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        assert_eq!(
            &*read.get_mapped_range(..).unwrap(),
            bytemuck::cast_slice::<_, u8>(vertices)
        );
        read.unmap();
    }
}

/// Two arrays of 2x2 sprites, one layer split; each layer a colour of its own.
#[test]
fn layers_land_in_their_cells() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    let (split, layers, sprite) = (3u32, 5u32, 2u32);
    let arrays: Vec<wgpu::Texture> = (0..2)
        .map(|a| {
            let count = (layers - a * split).min(split);
            let pixels: Vec<u8> = (0..count)
                .flat_map(|l| [(a * split + l) as u8 * 40, 0, 0, 255].repeat(4))
                .collect();
            wgpu::util::DeviceExt::create_texture_with_data(
                &device,
                &queue,
                &wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d {
                        width: sprite,
                        height: sprite,
                        depth_or_array_layers: count,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &pixels,
            )
        })
        .collect();
    let mut encoder = device.create_command_encoder(&Default::default());
    let atlas = PackAtlas::new(&device, &mut encoder, &arrays, split, layers, sprite).unwrap();
    assert_eq!((atlas.columns, atlas.size()), (3, [6, 4]));
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256 * 4,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        atlas.texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width: 6,
            height: 4,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = read.slice(..).get_mapped_range().unwrap();
    let red = |x: usize, y: usize| data[y * 256 + x * 4];
    // Layer 4 (second array, its second layer) is in row 1, column 1.
    assert_eq!([red(0, 0), red(2, 0), red(4, 0)], [0, 40, 80]);
    assert_eq!([red(1, 3), red(3, 2), red(5, 2)], [120, 160, 0]);
}

/// An array of `sprite`-pixel layers (`sprite` the largest of `native`), as the game builds
/// them: each layer scaled up by whole pixels at level 0, its own pixels from the level where
/// it has its own size. Every pixel of a layer's own image differs: (layer, x, y, 255).
pub(super) fn upscaled_array(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    native: &[u32],
) -> wgpu::Texture {
    let sprite = native.iter().copied().max().unwrap();
    let levels = sprite.ilog2() + 1;
    let mut data = Vec::new();
    for (layer, &side) in native.iter().enumerate() {
        for level in 0..levels {
            let edge = sprite >> level;
            // Above its own size a level repeats each pixel; below, it shrinks to the first.
            let scale = (edge / side).max(1);
            for y in 0..edge {
                for x in 0..edge {
                    let (x, y) = if edge >= side {
                        (x / scale, y / scale)
                    } else {
                        (0, 0)
                    };
                    data.extend([layer as u8 * 50, x as u8 * 16, y as u8 * 16, 255]);
                }
            }
        }
    }
    wgpu::util::DeviceExt::create_texture_with_data(
        device,
        queue,
        &wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: sprite,
                height: sprite,
                depth_or_array_layers: native.len() as u32,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &data,
    )
}

/// Sprites of 2, 4 and 1 px in a 4 px array, no mipmaps (one pixel of padding). Worked through
/// vanilla's `Stitcher` by hand: holders of 6, 4 and 3 px at (0, 0), (8, 0) and (8, 4) in a 16
/// by 8 atlas. Each sprite has its own pixels, and its padding repeats its edge.
#[test]
fn stitched_sprites_keep_their_own_size_and_padding() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    let array = upscaled_array(&device, &queue, &[2, 4, 1]);
    let mut encoder = device.create_command_encoder(&Default::default());
    let atlas =
        PackAtlas::stitched(&device, &mut encoder, &[array], 3, 4, &[2, 4, 1], 0, 0).unwrap();
    assert_eq!(atlas.size(), [16, 8]);
    assert_eq!(
        atlas.rects_table(),
        [9 | 1 << 16, 2, 1 | 1 << 16, 4, 9 | 5 << 16, 1]
    );
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256 * 8,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        atlas.texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width: 16,
            height: 8,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = read.slice(..).get_mapped_range().unwrap();
    let at = |x: usize, y: usize| {
        let i = y * 256 + x * 4;
        [data[i], data[i + 1], data[i + 2], data[i + 3]]
    };
    // Layer 0's own 2 px: (layer 0, x, y); its padding repeats the nearest edge pixel.
    assert_eq!(
        [at(9, 1), at(10, 1), at(10, 2)],
        [[0, 0, 0, 255], [0, 16, 0, 255], [0, 16, 16, 255]]
    );
    assert_eq!(
        [at(8, 0), at(11, 3), at(11, 1)],
        [[0, 0, 0, 255], [0, 16, 16, 255], [0, 16, 0, 255]]
    );
    // Layer 1 fills its 4 px, padded; layer 2 is one pixel in the middle of its padding.
    assert_eq!(
        [at(1, 1), at(4, 4), at(0, 5), at(5, 0)],
        [
            [50, 0, 0, 255],
            [50, 48, 48, 255],
            [50, 0, 48, 255],
            [50, 48, 0, 255]
        ]
    );
    assert_eq!([at(9, 5), at(8, 4), at(10, 6)], [[100, 0, 0, 255]; 3]);
}

fn material_fixture(animated: bool) {
    // No adapter (a CI runner without a GPU): skip, as the module's other readback tests do.
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    let colour_array = upscaled_array(&device, &queue, &[2, 4, 1]);
    let mut encoder = device.create_command_encoder(&Default::default());
    let colour = PackAtlas::stitched(
        &device,
        &mut encoder,
        &[colour_array],
        3,
        4,
        &[2, 4, 1],
        0,
        0,
    )
    .unwrap();
    for kind in 0..2 {
        // Different source resolution, with encoded channel boundaries and defaults.
        let markers = if kind == 0 {
            [
                [128, 126, 255, 19],
                crate::sprites::FLAT_NORMAL,
                [130, 125, 254, 21],
            ]
        } else {
            [
                [17, 240, 65, 255],
                [18, 0, 66, 0],
                crate::sprites::NO_SPECULAR,
            ]
        };
        let pixels: Vec<_> = markers.iter().flat_map(|m| m.repeat(4)).collect();
        let array = wgpu::util::DeviceExt::create_texture_with_data(
            &device,
            &queue,
            &wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 2,
                    height: 2,
                    depth_or_array_layers: 3,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &pixels,
        );
        let arrays = [array];
        let material = colour
            .material_for(&device, &mut encoder, &arrays, 3)
            .unwrap();
        assert_eq!(material.size(), [16, 8]);
        assert_eq!(material.rects_table(), colour.rects_table());
        assert_eq!(material.texture.mip_level_count(), 1);
        queue.submit([encoder.finish()]);
        encoder = device.create_command_encoder(&Default::default());
        let changed = [243, 1, 229, 0];
        if animated {
            // Alter every source layer, but copy only the animated layer.
            queue.write_texture(
                arrays[0].as_image_copy(),
                &changed.repeat(12),
                wgpu::TexelCopyBufferLayout {
                    bytes_per_row: Some(8),
                    rows_per_image: Some(2),
                    offset: 0,
                },
                arrays[0].size(),
            );
            material.copy(&device, &mut encoder, &arrays, [0]);
        }
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256 * 8,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            material.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: wgpu::TexelCopyBufferLayout {
                    bytes_per_row: Some(256),
                    ..Default::default()
                },
            },
            material.texture.size(),
        );
        queue.submit([encoder.finish()]);
        encoder = device.create_command_encoder(&Default::default());
        read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = read.slice(..).get_mapped_range().unwrap();
        // Independent, hand-worked colour rectangles, including all padding pixels.
        for (layer, [x, y, side]) in [[9usize, 1, 2], [1, 1, 4], [9, 5, 1]]
            .into_iter()
            .enumerate()
        {
            let expected = if animated && layer == 0 {
                changed
            } else {
                markers[layer]
            };
            for py in y - 1..=y + side {
                for px in x - 1..=x + side {
                    let at = py * 256 + px * 4;
                    assert_eq!(
                        &data[at..at + 4],
                        &expected,
                        "kind={kind}, layer={layer}, ({px},{py})"
                    );
                }
            }
        }
    }
    queue.submit([encoder.finish()]);
}

#[test]
fn stitched_material_maps_share_colour_rectangles() {
    let _gpu = crate::gfx::test_gpu::lock();
    material_fixture(false);
}

#[test]
fn animated_stitched_material_updates_only_its_rectangle() {
    let _gpu = crate::gfx::test_gpu::lock();
    material_fixture(true);
}

#[test]
fn terrain_inputs_respects_separate_ao() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, _)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 16,
            height: 16,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    let mut atlas = PackAtlas {
        texture,
        view,
        columns: 1,
        sprite: 16,
        split: 1,
        separate_ao: false,
        stitched: None,
    };
    let inputs_default = atlas.terrain_inputs(TerrainInput::Attributes);
    assert!(
        inputs_default
            .body
            .contains("hz_Color = vec4(hz_v_color.rgb, 1.0);")
    );

    atlas.separate_ao = true;
    let inputs_separate = atlas.terrain_inputs(TerrainInput::Attributes);
    assert!(
        inputs_separate
            .body
            .contains("hz_Color = vec4(hz_v_color.rgb, hz_v_color.a);")
    );
}
