//! Original GPU probes of the production terrain inputs, without a resource or shader pack.

use super::{Face, PackAtlas, TerrainInput};
use crate::mesher::{TerrainSource, TerrainVertex, UV_STEPS};
use wgpu::util::DeviceExt;

#[test]
fn mid_tex_coord_follows_each_quads_mapped_corners() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = crate::gfx::test_gpu::adapter() else {
        return;
    };
    let Some((device, queue)) = crate::gfx::test_gpu::request_device(&adapter, &Default::default())
    else {
        return;
    };
    eprintln!("midpoint probe adapter: {:?}", adapter.get_info());
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 16,
            height: 16,
            depth_or_array_layers: 5,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    let atlas = PackAtlas::new(&device, &mut encoder, &[texture], 5, 5, 16).unwrap();
    queue.submit([encoder.finish()]);
    // Each row uses a different atlas cell. Expected atlas coordinates are independent
    // numbers, including the existing clamp of a model UV beyond the sprite's edge.
    let cases = [
        (
            "whole",
            [[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
            [1. / 6., 0.25],
            [[0., 0.], [1. / 3., 0.], [1. / 3., 0.5], [0., 0.5]],
        ),
        (
            "half-height",
            [[0., 0.], [1., 0.], [1., 0.5], [0., 0.5]],
            [0.5, 0.125],
            [
                [1. / 3., 0.],
                [2. / 3., 0.],
                [2. / 3., 0.25],
                [1. / 3., 0.25],
            ],
        ),
        (
            "rotated partial",
            [[0.25, 0.75], [0.25, 0.25], [0.5, 0.25], [0.5, 0.75]],
            [19. / 24., 0.25],
            [
                [0.75, 0.375],
                [0.75, 0.125],
                [5. / 6., 0.125],
                [5. / 6., 0.375],
            ],
        ),
        (
            "clamped",
            [[0., 0.], [1.5, 0.], [1.5, 0.5], [0., 0.5]],
            [1. / 6., 0.625],
            [[0., 0.5], [1. / 3., 0.5], [1. / 3., 0.75], [0., 0.75]],
        ),
        (
            "fourth corner",
            [[0., 0.], [1., 0.], [1., 0.5], [0., 1.]],
            [0.5, 0.6875],
            [
                [1. / 3., 0.5],
                [2. / 3., 0.5],
                [2. / 3., 0.75],
                [1. / 3., 1.],
            ],
        ),
    ];
    let positions = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
    let vertices: Vec<_> = cases
        .iter()
        .enumerate()
        .flat_map(|(layer, (_, uv, ..))| {
            (0..4).map(move |k| {
                TerrainVertex::new(positions[k], uv[k], layer as u16 | 0x8000, u32::MAX, 0)
            })
        })
        .collect();
    let mut failures = Vec::new();
    // Positive origins encode fade bits beside the power-of-two scale. Negative origins
    // use the older fractional scale encoding. Both must match the mapped vertex UVs.
    for origin in [
        f32::from_bits((1. / UV_STEPS).to_bits() | 0x12345),
        -3. - 1. / UV_STEPS,
    ] {
        for input in [
            TerrainInput::Flat,
            TerrainInput::Section,
            TerrainInput::Attributes,
        ] {
            for shadow in [false, true] {
                let pixels = sample(&device, &queue, &atlas, &vertices, origin, (input, shadow));
                for (quad, (name, _, centre, mapped)) in cases.iter().enumerate() {
                    for (corner, uv) in mapped.iter().enumerate() {
                        let actual = pixels[4 * quad + corner];
                        let expected = [centre[0], centre[1], uv[0], uv[1]];
                        if actual
                            .iter()
                            .zip(expected)
                            .any(|(a, b)| !a.is_finite() || (a - b).abs() > 1e-6)
                        {
                            failures.push(format!("{name} corner {corner}, input={input:?} shadow={shadow} origin={origin}: {actual:?} != {expected:?}"));
                        }
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A stitched atlas (the one `stitched_sprites_keep_their_own_size_and_padding` works out: 16 by
/// 8, sprites of 2, 4 and 1 px at (9, 1), (1, 1) and (9, 5)): flat draws map a quad's UVs onto its
/// sprite's own pixels, so a corner is half the sprite's own side from `mc_midTexCoord`.
#[test]
fn flat_draws_map_uvs_onto_a_stitched_sprite() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    let array = super::tests::upscaled_array(&device, &queue, &[2, 4, 1]);
    let mut encoder = device.create_command_encoder(&Default::default());
    let atlas =
        PackAtlas::stitched(&device, &mut encoder, &[array], 3, 4, &[2, 4, 1], 0, 0).unwrap();
    queue.submit([encoder.finish()]);
    let whole = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
    let positions = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
    let vertices: Vec<_> = (0..3)
        .flat_map(|layer| {
            (0..4).map(move |k| {
                TerrainVertex::new(positions[k], whole[k], layer as u16 | 0x8000, u32::MAX, 0)
            })
        })
        .collect();
    // Corner and side of each layer's sprite, in atlas pixels.
    let sprites = [([9., 1.], 2.), ([1., 1.], 4.), ([9., 5.], 1.)];
    let origin = f32::from_bits((1. / UV_STEPS).to_bits());
    let pixels = sample(
        &device,
        &queue,
        &atlas,
        &vertices,
        origin,
        (TerrainInput::Flat, false),
    );
    let mut failures = Vec::new();
    for (layer, ([x, y], side)) in sprites.into_iter().enumerate() {
        let mid = [(x + side / 2.) / 16., (y + side / 2.) / 8.];
        for (corner, [u, v]) in whole.iter().enumerate() {
            let expected = [mid[0], mid[1], (x + u * side) / 16., (y + v * side) / 8.];
            let actual = pixels[4 * layer + corner];
            if actual
                .iter()
                .zip(expected)
                .any(|(a, b)| (a - b).abs() > 1e-6)
            {
                failures.push(format!(
                    "layer {layer} corner {corner}: {actual:?} != {expected:?}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// #16758: a small model element samples its own sprite region, not a wider one. The redstone
/// torch's flame is a 2x2-pixel element with UVs [7, 6]-[9, 8] of a 16-pixel sprite. Whatever
/// padding the Mipmap Levels and anisotropy options give the sprite's holder, the element's
/// corners must land on its own [7, 9] x [6, 8] pixels of it, and `mc_midTexCoord` on its middle.
#[test]
fn a_small_elements_flat_uvs_cover_its_own_sprite_region() {
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    // The flame's UVs, as the model asks for them.
    let uv = [
        [7. / 16., 6. / 16.],
        [9. / 16., 6. / 16.],
        [9. / 16., 8. / 16.],
        [7. / 16., 8. / 16.],
    ];
    let positions = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
    let vertices: Vec<_> = (0..4)
        .map(|k| TerrainVertex::new(positions[k], uv[k], 0x8000, u32::MAX, 0))
        .collect();
    let origin = f32::from_bits((1. / UV_STEPS).to_bits());
    // The same quad in the compact layout, as a solid quad on the block grid reaches a pack:
    // one record, padded to a whole quad of slots (`mesher::packed::place`).
    let record = crate::mesher::packed::pack_quad(
        vertices.as_chunks::<4>().0.first().unwrap(),
        crate::mesher::packed::WHITE,
    )
    .expect("the flame's grid position and 1/32-step UVs pack");
    let records = [record, [0; 6], [0; 6], [0; 6]];
    // The game's Mipmap Levels option, and 16x anisotropy with anisotropic filtering on: the
    // padding is vanilla's `1 << level`, times 8 at that bit. One 16 px sprite in a holder of
    // 16 + 2 * padding, rounded up to the mip step, in an atlas of that power of two.
    for (mip, anisotropy) in [(0u32, 0u32), (4, 0), (4, 4)] {
        let padding: u32 = (1 << mip) << anisotropy.saturating_sub(1).min(4);
        let holder = (16 + 2 * padding).div_ceil(1 << mip) << mip;
        let atlas_side = holder.next_power_of_two();
        let array = super::tests::upscaled_array(&device, &queue, &[16]);
        let mut encoder = device.create_command_encoder(&Default::default());
        let atlas = PackAtlas::stitched(
            &device,
            &mut encoder,
            &[array],
            1,
            16,
            &[16],
            mip,
            anisotropy,
        )
        .unwrap();
        queue.submit([encoder.finish()]);
        let corner = padding | padding << 16;
        assert_eq!(
            (atlas.size(), atlas.rects_table()),
            ([atlas_side, atlas_side], vec![corner, 16])
        );
        for shadow in [false, true] {
            let pixels = sample(
                &device,
                &queue,
                &atlas,
                &vertices,
                origin,
                (TerrainInput::Flat, shadow),
            );
            let packed = sample_page(
                &device,
                &queue,
                &atlas,
                bytemuck::cast_slice(&records),
                crate::mesher::packed::PACKED_BASE..crate::mesher::packed::PACKED_BASE + 4,
                origin,
                (TerrainInput::Flat, shadow),
                "vec4(mc_midTexCoord, gl_MultiTexCoord0.xy)",
                &[],
                &[],
            );
            let corner = padding as f32;
            let side = atlas_side as f32;
            for (k, [u, v]) in uv.iter().enumerate() {
                let expected = [
                    (corner + 8.) / side,
                    (corner + 7.) / side,
                    (corner + u * 16.) / side,
                    (corner + v * 16.) / side,
                ];
                for actual in [pixels[k], packed[k]] {
                    assert!(
                        actual
                            .iter()
                            .zip(expected)
                            .all(|(a, b)| (a - b).abs() < 1e-6),
                        "corner {k}, mip={mip} anisotropy={anisotropy}, shadow={shadow}: \
                         {actual:?} != {expected:?}"
                    );
                }
            }
        }
    }
}

/// Read back with a probe pack of ours, Iris 1.11.7's terrain `gl_Vertex` (camera on the block
/// grid) puts a water top, 8/9 - 0.001 of a block up, at 29094/32768, and plants offset by 13/15
/// and 0.1 of a block at 28398/32768 and 3276/32768 (#8464): each 32768th below the position.
/// Whole blocks and sixteenths stay where they are, and so does a place float rounding put a hair
/// below a grid line: Iris reads plants offset by 9/15 exactly on a half block.
#[test]
fn terrain_vertices_go_down_to_the_32768th_below_them() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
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
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    let atlas = PackAtlas::new(&device, &mut encoder, &[texture], 1, 1, 16).unwrap();
    queue.submit([encoder.finish()]);
    let water = 8.0f32 / 9.0 - 0.001;
    let cases = [
        ([0.1, water, 13.0 / 15.0], [3276.0, 29094.0, 28398.0]),
        ([13.0 / 15.0, 0.1, water], [28398.0, 3276.0, 29094.0]),
        ([1.0, 0.5, 15.9375], [32768.0, 16384.0, 522240.0]),
        // One float step below 1, 0.5 and 9.5.
        (
            [
                1.0 - f32::EPSILON / 2.0,
                0.5 - f32::EPSILON / 4.0,
                9.5 - f32::EPSILON * 8.0,
            ],
            [32768.0, 16384.0, 311296.0],
        ),
    ];
    let vertices: Vec<_> = cases
        .iter()
        .map(|&(pos, _)| TerrainVertex::new(pos, [0.0, 0.0], 0x8000, u32::MAX, 0))
        .collect();
    let origin = f32::from_bits((1. / UV_STEPS).to_bits());
    let mut failures = Vec::new();
    for input in [
        TerrainInput::Flat,
        TerrainInput::Section,
        TerrainInput::Attributes,
    ] {
        for shadow in [false, true] {
            let read = sample_probe(
                &device,
                &queue,
                &atlas,
                &vertices,
                origin,
                (input, shadow),
                "gl_Vertex",
            );
            for ((pos, expected), got) in cases.iter().zip(&read) {
                let got = [got[0], got[1], got[2]].map(|v| v * 32768.0);
                if got != *expected {
                    failures.push(format!(
                        "{pos:?}, input={input:?} shadow={shadow}: {got:?} != {expected:?}"
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A shader pack's flat terrain inputs read a compact record (`mesher::packed`) as the four
/// vertices it holds: a whole tinted face with its own ambient occlusion per corner
/// (`separateAo`), two more, and a slab's top kept as its vertices (`packed::FULL`).
#[test]
fn compact_records_feed_a_pack_the_vertices_they_hold() {
    let _gpu = crate::gfx::test_gpu::lock();
    use crate::mesher::packed;
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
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
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut atlas = PackAtlas::new(&device, &mut encoder, &[texture], 1, 1, 16).unwrap();
    queue.submit([encoder.finish()]);
    atlas.separate_ao = true;
    let tint = 0x7F_B238u32;
    let ao = [255u32, 153, 102, 204];
    let face = |x: f32, y: f32| {
        let pos = [
            [x, y, 5.0],
            [x, y, 6.0],
            [x + 1.0, y, 6.0],
            [x + 1.0, y, 5.0],
        ];
        let uv = [[0, 0], [16 << 10, 0], [16 << 10, 16 << 10], [0, 16 << 10]];
        (0..4).map(move |i| {
            let [r, g, b] = [16, 8, 0].map(|s| 200 * (tint >> s & 255) / 255);
            TerrainVertex {
                pos: pos[i],
                uv: uv[i],
                layer: 0x8000,
                light: 0xF0 | 0x40 << 8,
                color: r | g << 8 | b << 16 | ao[i] << 24,
            }
        })
    };
    let solid: Vec<_> = [(3.0, 16.0), (5.0, 16.0), (7.0, 16.0), (3.0, 8.5)]
        .into_iter()
        .flat_map(|(x, y)| face(x, y))
        .collect();
    let records = packed::layout(&solid, &[tint; 4]);
    assert_eq!(
        packed::packed_quads(&records, 4),
        3,
        "whole faces pack, the slab doesn't"
    );
    let page = bytemuck::cast_slice(&records);
    let packed_range = packed::PACKED_BASE..packed::PACKED_BASE + 16;
    let origin = f32::from_bits((1. / UV_STEPS).to_bits());
    let mut failures = Vec::new();
    for expression in [
        "gl_Vertex",
        "gl_Color",
        "vec4(gl_MultiTexCoord0.xy, gl_MultiTexCoord1.xy)",
        "vec4(gl_Normal, 0.0)",
        "at_tangent",
        "at_midBlock",
        "vec4(mc_midTexCoord, mc_Entity.xy)",
    ] {
        for shadow in [false, true] {
            let flags = (TerrainInput::Flat, shadow);
            let wide = sample_probe(&device, &queue, &atlas, &solid, origin, flags, expression);
            let compact = sample_page(
                &device,
                &queue,
                &atlas,
                page,
                packed_range.clone(),
                origin,
                flags,
                expression,
                &[],
                &[],
            );
            let bits = |v: &[[f32; 4]]| v.iter().flatten().map(|f| f.to_bits()).collect::<Vec<_>>();
            if bits(&wide) != bits(&compact) {
                failures.push(format!(
                    "{expression} shadow={shadow}: {wide:?} != {compact:?}"
                ));
            }
            if expression == "gl_Color" {
                for (corner, want) in ao.iter().enumerate() {
                    let got = compact[corner][3];
                    if (got - *want as f32 / 255.0).abs() > 1e-6 {
                        failures.push(format!("corner {corner}'s alpha {got} != {want}/255"));
                    }
                }
            }
        }
    }
    // A pack's frames keep the translucent quads in the section arena after the solid range: three
    // records and no `FULL` quad, then a water quad, whose corners must read as its own.
    let mut page: Vec<[u32; 6]> = packed::layout(&solid[..12], &[tint; 3]);
    let water: Vec<_> = face(9.0, 15.0).collect();
    let at = page.len() as u32;
    page.extend(water.iter().map(|v| bytemuck::cast::<_, [u32; 6]>(*v)));
    for expression in ["vec4(gl_Normal, 0.0)", "at_tangent", "at_midBlock"] {
        let flags = (TerrainInput::Flat, false);
        let wide = sample_probe(&device, &queue, &atlas, &water, origin, flags, expression);
        let page = bytemuck::cast_slice(&page);
        let after = sample_page(
            &device,
            &queue,
            &atlas,
            page,
            at..at + 4,
            origin,
            flags,
            expression,
            &[],
            &[],
        );
        if wide != after {
            failures.push(format!("water {expression}: {wide:?} != {after:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A fluid range after the solid slots, with per-corner light and colour on two faces.
/// The same sprite and tint belong to different states, emissions and fluid flags, and
/// the sloped face starts one block east of its owning cell.
#[test]
fn fluid_records_keep_pack_inputs_in_terrain_and_shadow() {
    use crate::mesher::fluid_records;

    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    let array = super::tests::upscaled_array(&device, &queue, &[2, 2]);
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut atlas = PackAtlas::new(&device, &mut encoder, &[array], 2, 2, 2).unwrap();
    queue.submit([encoder.finish()]);
    atlas.separate_ao = true;
    let owners = [
        (1, 3, false, 731.),
        (1, 13, true, 952.),
        (2, 13, true, 64.),
        (2, 1, true, 64.),
    ];
    let corners = [[0., 0.], [0., 1.], [1., 1.], [1., 0.]];
    let mut vertices = Vec::new();
    let mut sources = Vec::new();
    for q in 0..16 {
        let (state, emission, fluid, _) = owners[q % 4];
        sources.push(TerrainSource::new(state, [q as i32, 8, 5], emission, fluid));
        for [dx, dz] in corners {
            vertices.push(TerrainVertex::new(
                [q as f32 + 1. + dx, 8.75 - 0.75 * dz, 5. + dz],
                [dz, dx * 0.5],
                1,
                0xA149_73B1,
                0xB4C8,
            ));
        }
    }
    vertices[21].light = 0x1428;
    vertices[47].color = 0xFF00_00FF;
    let mut records = Vec::new();
    fluid_records::pack_sourced(&vertices, &sources, &mut records);
    assert!(!records.is_empty() && records.len() < vertices.len());
    let mut page = vec![[0u32; 6]; 12];
    let base = fluid_records::RECORD_BASE + 12 * page.len() as u32;
    page.extend(records);
    for shadow in [false, true] {
        let probe = |expression| {
            sample_page(
                &device,
                &queue,
                &atlas,
                bytemuck::cast_slice(&page),
                base..base + 64,
                1. / UV_STEPS,
                (TerrainInput::Flat, shadow),
                expression,
                &[],
                &[31, 32, 731, 952, 63, 64],
            )
        };
        let pos = probe("gl_Vertex");
        let color = probe("gl_Color");
        let uv_light = probe("vec4(gl_MultiTexCoord0.xy, gl_MultiTexCoord1.xy)");
        let normal = probe("vec4(gl_Normal, mc_chunkFade)");
        let tangent = probe("at_tangent");
        let mid = probe("at_midBlock");
        let material = probe("vec4(mc_midTexCoord, mc_Entity.xy)");
        for i in 0..64 {
            let [dx, dz] = corners[i % 4];
            let (_, emission, fluid, id) = owners[i / 4 % 4];
            let [block, sky] = if i == 21 { [20., 40.] } else { [180., 200.] };
            let rgba = if i == 47 {
                [1., 0., 0., 1.]
            } else {
                [177., 115., 73., 161.].map(|c| c / 255.)
            };
            let owner = [
                -32. - dx * 64.,
                -16. + dz * 48.,
                32. - dz * 64.,
                f32::from(emission),
            ];
            for (got, want) in [
                (
                    pos[i],
                    [(i / 4) as f32 + 1. + dx, 8.75 - 0.75 * dz, 5. + dz, 1.],
                ),
                (color[i], rgba),
                (uv_light[i], [0.5 + 0.5 * dz, dx * 0.5, block, sky]),
                (normal[i], [0., 0.8, 0.6, 1.]),
                (tangent[i], [0., -0.6, 0.8, -1.]),
                (mid[i], owner),
                (material[i], [0.75, 0.25, id, f32::from(u8::from(fluid))]),
            ] {
                assert!(
                    got.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-6),
                    "shadow={shadow} vertex {i}: {got:?} != {want:?}"
                );
            }
        }
    }
}

/// Local indices start at zero but the first drawn quad is not the first in the page.
/// Mirroring V changes handedness, not the sloped frame's normal or tangent direction.
#[test]
fn section_frames_and_owners_reach_pack_pixels() {
    let _gpu = crate::gfx::test_gpu::lock();
    let instance = crate::gfx::test_gpu::instance();
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        eprintln!("SKIP terrain section control: no adapter");
        return;
    };
    eprintln!("section input adapter: {:?}", adapter.get_info());
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let array = super::tests::upscaled_array(&device, &queue, &[2]);
    let mut encoder = device.create_command_encoder(&Default::default());
    let atlas = PackAtlas::new(&device, &mut encoder, &[array], 1, 1, 2).unwrap();
    queue.submit([encoder.finish()]);
    let mut vertices = vec![TerrainVertex::new([0.; 3], [0.; 2], 0, u32::MAX, 0); 4];
    let positions = [[2., 3.25, 4.], [3., 3.25, 4.], [3., 4., 5.], [2., 4., 5.]];
    for v in [0., 1.] {
        for (pos, uv) in positions
            .into_iter()
            .zip([[0., v], [0., 1. - v], [1., 1. - v], [1., v]])
        {
            vertices.push(TerrainVertex::new(pos, uv, 0, u32::MAX, 0));
        }
    }
    let sources = [
        TerrainSource::default(),
        TerrainSource::new(1, [2, 3, 4], 13, false),
        TerrainSource::new(1, [2, 3, 4], 7, true),
    ];
    let materials = [31, 32, 731, 952];
    for input in [
        TerrainInput::Flat,
        TerrainInput::Section,
        TerrainInput::Attributes,
    ] {
        for shadow in [false, true] {
            for (expression, expected) in [
                ("vec4(gl_Normal, 0.0)", [[0., -0.8, 0.6, 0.]; 2]),
                ("at_tangent", [[0., 0.6, 0.8, 1.], [0., 0.6, 0.8, -1.]]),
                ("mc_Entity", [[731., 0., 0., 0.], [952., 1., 0., 0.]]),
                ("at_midBlock", [[32., 16., 32., 13.], [32., 16., 32., 7.]]),
            ] {
                let pixels = sample_page(
                    &device,
                    &queue,
                    &atlas,
                    bytemuck::cast_slice(&vertices),
                    4..12,
                    1. / UV_STEPS,
                    (input, shadow),
                    expression,
                    &sources,
                    &materials,
                );
                for (i, actual) in pixels.iter().enumerate() {
                    let mut want = expected[i / 4];
                    if expression == "at_midBlock" {
                        let [x, y, z] = positions[i % 4];
                        want = [(2.5 - x) * 64., (3.5 - y) * 64., (4.5 - z) * 64., want[3]];
                    }
                    assert!(
                        actual
                            .iter()
                            .zip(want)
                            .all(|(a, b)| (a - b).abs() < 0.00003),
                        "{input:?} shadow={shadow} {expression} corner {i}: {actual:?} != {want:?}"
                    );
                }
            }
        }
        eprintln!(
            "{input:?}: terrain and shadow, 2 quads x 4 corners, frame and ownership matched"
        );
    }
}

fn sample(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    atlas: &PackAtlas,
    vertices: &[TerrainVertex],
    scale: f32,
    flags: (TerrainInput, bool),
) -> Vec<[f32; 4]> {
    sample_probe(
        device,
        queue,
        atlas,
        vertices,
        scale,
        flags,
        "vec4(mc_midTexCoord, gl_MultiTexCoord0.xy)",
    )
}

/// What the pack's vertex stage sets `probe` to (`expression`), for each of `vertices`.
fn sample_probe(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    atlas: &PackAtlas,
    vertices: &[TerrainVertex],
    scale: f32,
    flags: (TerrainInput, bool),
    expression: &str,
) -> Vec<[f32; 4]> {
    let page = bytemuck::cast_slice(vertices);
    let drawn = 0..vertices.len() as u32;
    sample_page(
        device,
        queue,
        atlas,
        page,
        drawn,
        scale,
        flags,
        expression,
        &[],
        &[],
    )
}

/// `sample_probe` of the vertex indices `drawn` of an arena page holding `page`.
fn sample_page(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    atlas: &PackAtlas,
    page: &[u8],
    drawn: std::ops::Range<u32>,
    scale: f32,
    (input, shadow): (TerrainInput, bool),
    expression: &str,
    sources: &[TerrainSource],
    materials: &[i32],
) -> Vec<[f32; 4]> {
    let count = drawn.len() as u32;
    let pp = |code| horizon_shaders::Preprocessed {
        code,
        ..Default::default()
    };
    let vertex = pp(format!(
        "attribute vec2 mc_midTexCoord;\nattribute vec4 at_tangent;\n\
         attribute vec4 at_midBlock;\nattribute vec4 mc_Entity;\nvarying vec4 probe;\nvoid main() {{\n\
         probe = {expression};\n\
         gl_Position = vec4((float(gl_VertexID - {}) + 0.5) * {} - 1.0, 0.0, 0.0, 1.0);\n}}",
        drawn.start,
        2. / count as f32,
    ));
    // Integer attachments retain the float bits without requiring float-render-target
    // capabilities on the adapter that the test runner picks.
    let fragment = pp(
        "varying vec4 probe;\nlayout(location = 0) out uvec4 midpoint_bits;\n\
        void main() { midpoint_bits = floatBitsToUint(probe); }"
            .into(),
    );
    let inputs = atlas.terrain_inputs(input);
    let program = if shadow {
        horizon_shaders::translate_shadow(&vertex, &fragment, &inputs)
    } else {
        horizon_shaders::translate_gbuffers(
            &vertex,
            &fragment,
            horizon_shaders::Target::Buffers,
            &inputs,
        )
    }
    .unwrap();
    let storage = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let entries = [
        vec![wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
        vec![storage(0), storage(1)],
        vec![],
        vec![storage(0), storage(1), storage(2)],
    ];
    let layouts: Vec<_> = entries
        .iter()
        .map(|entries| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: None,
                entries,
            })
        })
        .collect();
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &layouts.iter().map(Some).collect::<Vec<_>>(),
        ..Default::default()
    });
    let module = |module| {
        device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module)),
        })
    };
    let vs = module(program.vertex);
    let fs = module(program.fragment);
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &vs,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            buffers: input.buffers(),
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::PointList,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &fs,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba32Uint,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let buffer = |contents: &[u8], usage| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents,
            usage,
        })
    };
    let uniform = buffer(
        &vec![0; program.interface.uniform_size.max(16) as usize],
        wgpu::BufferUsages::UNIFORM,
    );
    let slots = buffer(bytemuck::bytes_of(&0u32), wgpu::BufferUsages::STORAGE);
    let origin = buffer(
        bytemuck::bytes_of(&[0., 0., 0., scale]),
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::VERTEX,
    );
    // One source a quad, by its first vertex over 4.
    let mut slots_data = sources.to_vec();
    slots_data.resize(sources.len().max(1), TerrainSource::default());
    let ids = buffer(
        bytemuck::cast_slice(&slots_data),
        wgpu::BufferUsages::STORAGE,
    );
    let data = buffer(
        page,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::VERTEX,
    );
    let rects = buffer(
        bytemuck::cast_slice(&super::super::pack_post::terrain_tables(
            materials,
            &atlas.rects_table(),
        )),
        wgpu::BufferUsages::STORAGE,
    );
    let bindings = [
        vec![(0, &uniform)],
        vec![(0, &slots), (1, &origin)],
        vec![],
        vec![(0, &ids), (1, &data), (2, &rects)],
    ];
    let groups: Vec<_> = bindings
        .iter()
        .zip(&layouts)
        .map(|(buffers, layout)| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout,
                entries: &buffers
                    .iter()
                    .map(|&(binding, buffer)| wgpu::BindGroupEntry {
                        binding,
                        resource: buffer.as_entire_binding(),
                    })
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    let output = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: count,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Uint,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(count) * 16,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    let attributes = (input == TerrainInput::Attributes).then(|| {
        let vertices: &[TerrainVertex] = bytemuck::cast_slice(page);
        let mut uploads = crate::gfx::upload::Uploads::new(device);
        let target = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: vertices.len() as u64 * Face::STRIDE,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Face::upload(
            &mut uploads,
            &mut encoder,
            &target,
            0,
            vertices,
            sources,
            materials,
            UV_STEPS as u16,
        );
        uploads.finish(&encoder);
        target
    });
    let local = buffer(
        bytemuck::cast_slice(&(0..count).collect::<Vec<_>>()),
        wgpu::BufferUsages::INDEX,
    );
    {
        let view = output.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        for (k, group) in groups.iter().enumerate() {
            pass.set_bind_group(k as u32, group, &[]);
        }
        if input == TerrainInput::Flat {
            pass.draw(drawn, 0..1);
        } else {
            pass.set_vertex_buffer(0, data.slice(..));
            pass.set_vertex_buffer(1, origin.slice(..));
            if let Some(attributes) = attributes {
                pass.set_vertex_buffer(2, attributes.slice(..));
            }
            pass.set_index_buffer(local.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..count, drawn.start as i32, 0..1);
        }
    }
    encoder.copy_texture_to_buffer(
        output.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout::default(),
        },
        output.size(),
    );
    queue.submit([encoder.finish()]);
    read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let mapped = read.slice(..).get_mapped_range().unwrap();
    bytemuck::cast_slice::<u8, [f32; 4]>(&mapped).to_vec()
}
