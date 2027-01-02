//! Original offscreen inputs exercise the production blit and post-processing output.
use super::*;
use crate::gfx::pack_uniforms::initial_history_tests::frame;
use crate::{gfx::Frame, hud::HudBatch};
use std::io::{Cursor, Write};
use wgpu::TextureFormat as T;

#[derive(Clone, Copy, Debug)]
enum Change {
    Colour,
    Depth,
    Both,
    Contents,
    Resize,
}

#[test]
fn replacing_only_world_colour_at_the_same_size_reads_the_new_view() {
    let _gpu = crate::gfx::test_gpu::lock();
    replacement(Change::Colour, true);
}

#[test]
fn replacing_only_world_depth_at_the_same_size_reads_the_new_view() {
    let _gpu = crate::gfx::test_gpu::lock();
    replacement(Change::Depth, true);
}

#[test]
fn replacing_both_world_views_at_the_same_size_matches_fresh_bindings() {
    let _gpu = crate::gfx::test_gpu::lock();
    replacement(Change::Both, true);
}

#[test]
fn retained_world_views_read_updated_contents() {
    let _gpu = crate::gfx::test_gpu::lock();
    replacement(Change::Contents, true);
}

#[test]
fn resized_world_views_match_fresh_bindings() {
    let _gpu = crate::gfx::test_gpu::lock();
    replacement(Change::Resize, true);
}

#[test]
fn a_pack_without_final_reads_the_replaced_world_colour() {
    let _gpu = crate::gfx::test_gpu::lock();
    replacement(Change::Colour, false);
}

/// A Resolution Scale leaves the pack's picture smaller than the window. Its `final` draws at
/// the picture's size and one copy upsizes it to the window (#9291), so a final that fetches
/// its pixel by `gl_FragCoord` (as Photon's does) covers every pixel, not a quarter of them.
#[test]
fn a_scaled_picture_fills_the_whole_window() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = crate::gfx::test_gpu::adapter() else {
        return;
    };
    let Some((device, queue)) = crate::gfx::test_gpu::request_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        },
    ) else {
        return;
    };
    eprintln!("scaled picture adapter: {:?}", adapter.get_info());
    let picture = [4, 2];
    let window = [8, 4];
    let colour = texture(&device, picture, T::Rgba8Unorm);
    let depth = texture(&device, picture, T::Depth32Float);
    clear(&device, &queue, &colour, &depth, [32, 64, 16, 255], 0.25);
    let mut post = pack_with(
        &device,
        &queue,
        &adapter,
        &colour,
        &[
            (
                "final.vsh",
                "#version 120\nvoid main(){gl_Position=ftransform();}",
            ),
            (
                "final.fsh",
                "#version 330 compatibility\nuniform sampler2D colortex0;\nvoid main(){gl_FragColor=texelFetch(colortex0,ivec2(gl_FragCoord.xy),0);}",
            ),
        ],
    );
    let hud = HudBatch::scratch(window);
    let pixels = render(
        &device,
        &queue,
        &mut post,
        &colour,
        &depth,
        &frame(&hud),
        picture,
        window,
    );
    // Independently specified: the world's colour at every window pixel.
    let wrong = pixels.iter().filter(|p| **p != [32, 64, 16, 255]).count();
    assert_eq!(
        wrong,
        0,
        "{wrong} of {} pixels are not the picture",
        pixels.len()
    );
}

/// The Upscaling Sharpness setting enlarges a smaller picture with crisper edges: flat parts keep
/// their colour, and the contrast across an edge grows with it. A picture at the window's size
/// stays as it is.
#[test]
fn upscaling_sharpness_raises_the_contrast_of_a_smaller_pictures_edges() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = crate::gfx::test_gpu::adapter() else {
        return;
    };
    let Some((device, queue)) = crate::gfx::test_gpu::request_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        },
    ) else {
        return;
    };
    let window = [24, 12];
    // The red channel of a window row, from a picture dark on its left half and light on its
    // right, both inside 0..1 so that an overshoot shows.
    let row = |picture: [u32; 2], sharpness: f32| -> Vec<i32> {
        let colour = texture(&device, picture, T::Rgba8Unorm);
        let depth = texture(&device, picture, T::Depth32Float);
        clear(&device, &queue, &colour, &depth, [0, 0, 0, 255], 0.25);
        let fsh = format!(
            "#version 120\nvoid main(){{gl_FragColor=vec4(vec3(gl_FragCoord.x<{}.0?0.25:0.75),1.0);}}",
            picture[0] / 2
        );
        let mut post = pack_with(
            &device,
            &queue,
            &adapter,
            &colour,
            &[
                (
                    "final.vsh",
                    "#version 120\nvoid main(){gl_Position=ftransform();}",
                ),
                ("final.fsh", &fsh),
            ],
        );
        assert!(post.enlarges());
        post.set_sharpness(&queue, sharpness);
        let hud = HudBatch::scratch(window);
        let frame = frame(&hud);
        let pixels = render(
            &device, &queue, &mut post, &colour, &depth, &frame, picture, window,
        );
        let start = (window[0] * window[1] / 2) as usize;
        (pixels[start..start + window[0] as usize].iter())
            .map(|p| i32::from(p[0]))
            .collect()
    };
    let [smooth, half, full] = [0.0, 0.5, 1.0].map(|s| row([16, 8], s));
    // The window pixels either side of the edge.
    let contrast = |row: &[i32]| row[13] - row[10];
    assert!(contrast(&smooth) < contrast(&half), "{smooth:?} {half:?}");
    assert!(contrast(&half) < contrast(&full), "{half:?} {full:?}");
    for (sharp, name) in [(&half, "half"), (&full, "full")] {
        for x in [0, 1, 2, 21, 22, 23] {
            assert!((sharp[x] - smooth[x]).abs() <= 1, "{name} {x}: {sharp:?}");
        }
    }
    assert_eq!(row(window, 1.0), row(window, 0.0));
}

fn replacement(change: Change, final_shader: bool) {
    let Some(adapter) = crate::gfx::test_gpu::adapter() else {
        return;
    };
    let Some((device, queue)) = crate::gfx::test_gpu::request_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        },
    ) else {
        return;
    };
    eprintln!("world-target adapter: {:?}", adapter.get_info());
    let mut size = [4, 2];
    let mut colour = texture(&device, size, T::Rgba8Unorm);
    let mut depth = texture(&device, size, T::Depth32Float);
    clear(&device, &queue, &colour, &depth, [32, 64, 16, 255], 0.25);
    let mut post = pack(&device, &queue, &adapter, &colour, final_shader);
    assert_eq!(post.enlarges(), final_shader);
    let hud = HudBatch::scratch(size);
    let frame = frame(&hud);
    let initial = render(
        &device, &queue, &mut post, &colour, &depth, &frame, size, size,
    );
    let expected = if final_shader {
        [32, 64, 191, 255]
    } else {
        [32, 64, 16, 255]
    };
    assert!(
        initial.iter().all(|pixel| *pixel == expected),
        "{initial:?}"
    );

    if matches!(change, Change::Resize) {
        size = [6, 3];
    }
    if matches!(change, Change::Colour | Change::Both | Change::Resize) {
        colour = texture(&device, size, T::Rgba8Unorm);
    }
    if matches!(change, Change::Depth | Change::Both | Change::Resize) {
        depth = texture(&device, size, T::Depth32Float);
    }
    let pixel = if matches!(change, Change::Depth) {
        [32, 64, 16, 255]
    } else {
        [160, 96, 48, 255]
    };
    let reverse_depth = if matches!(change, Change::Colour) {
        0.25
    } else {
        0.75
    };
    clear(&device, &queue, &colour, &depth, pixel, reverse_depth);
    let actual = render(
        &device, &queue, &mut post, &colour, &depth, &frame, size, size,
    );
    let mut fresh = pack(&device, &queue, &adapter, &colour, final_shader);
    let reference = render(
        &device, &queue, &mut fresh, &colour, &depth, &frame, size, size,
    );
    // Independently specified RG channels and GL depth (1 - reverse-Z), in UNORM8.
    let expected = if !final_shader {
        [160, 96, 48, 255]
    } else if matches!(change, Change::Colour) {
        [160, 96, 191, 255]
    } else if matches!(change, Change::Depth) {
        [32, 64, 64, 255]
    } else {
        [160, 96, 64, 255]
    };
    assert!(
        reference.iter().all(|pixel| *pixel == expected),
        "{reference:?}"
    );
    eprintln!("world-target {change:?}, final={final_shader}, size={size:?}: {actual:?}");
    assert_eq!(
        actual, reference,
        "current world inputs must match fresh bindings"
    );
}

fn texture(device: &wgpu::Device, [width, height]: [u32; 2], format: T) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("Original world-target regression input"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default())
}

fn clear(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    colour: &wgpu::TextureView,
    depth: &wgpu::TextureView,
    pixel: [u8; 4],
    reverse_depth: f32,
) {
    let [r, g, b, a] = pixel.map(|n| f64::from(n) / 255.0);
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: colour,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: depth,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(reverse_depth),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    });
    queue.submit([encoder.finish()]);
}

fn pack(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    adapter: &wgpu::Adapter,
    lightmap: &wgpu::TextureView,
    final_shader: bool,
) -> PackPost {
    let programs: &[(&str, &str)] = if final_shader {
        &[
            (
                "final.vsh",
                "#version 120\nvarying vec2 uv;\nvoid main(){gl_Position=ftransform();uv=gl_MultiTexCoord0.xy;}",
            ),
            (
                "final.fsh",
                "#version 120\nvarying vec2 uv;uniform sampler2D colortex0;uniform sampler2D depthtex0;\nvoid main(){gl_FragColor=vec4(texture2D(colortex0,uv).rg,texture2D(depthtex0,uv).r,1.0);}",
            ),
        ]
    } else {
        &[]
    };
    pack_with(device, queue, adapter, lightmap, programs)
}

/// A pack of `programs` (`name`, GLSL source) over `lightmap`.
fn pack_with(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    adapter: &wgpu::Adapter,
    lightmap: &wgpu::TextureView,
    programs: &[(&str, &str)],
) -> PackPost {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("shaders/shaders.properties", options)
        .unwrap();
    zip.write_all(b"oldLighting=false\n").unwrap();
    for (name, source) in programs {
        zip.start_file(format!("shaders/{name}"), options).unwrap();
        zip.write_all(source.as_bytes()).unwrap();
    }
    let pack = horizon_shaders::Pack::from_zip_bytes(
        "original-world-inputs",
        zip.finish().unwrap().into_inner(),
    )
    .unwrap();
    let macros = horizon_shaders::Macros::standard();
    let properties = horizon_shaders::Properties::parse("oldLighting=false", &macros);
    let post = horizon_shaders::load_post(&pack, "", &properties, &macros, &Default::default());
    assert!(post.notes.is_empty(), "{:?}", post.notes);
    let post = PackPost::new(
        device,
        queue,
        adapter,
        post,
        T::Rgba8Unorm,
        World {
            atlas: None,
            material_maps: None,
            lightmap: lightmap.clone(),
            terrain: None,
            block_ids: &[],
            sprite_rects: &[],
            celestial: None,
            gui_size: [1, 1],
            clouds: None,
            weather: false,
            hand: false,
        },
        &Default::default(),
    )
    .expect("the pack runs");
    assert!(post.notes.is_empty(), "{:?}", post.notes);
    post
}

fn render(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    post: &mut PackPost,
    colour: &wgpu::TextureView,
    depth: &wgpu::TextureView,
    frame: &Frame,
    size: [u32; 2],
    window: [u32; 2],
) -> Vec<[u8; 4]> {
    let screen = texture(device, window, T::Rgba8Unorm);
    let stride = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(stride * window[1]),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    post.run(
        device,
        queue,
        &mut encoder,
        colour,
        depth,
        &screen,
        frame,
        &Default::default(),
        size,
        window,
        &[],
        &mut |_, _, _, _, _| {},
    );
    encoder.copy_texture_to_buffer(
        screen.texture().as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        screen.texture().size(),
    );
    queue.submit([encoder.finish()]);
    read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    read.slice(..)
        .get_mapped_range()
        .unwrap()
        .chunks_exact(stride as usize)
        .flat_map(|row| {
            row[..window[0] as usize * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
        })
        .collect()
}
