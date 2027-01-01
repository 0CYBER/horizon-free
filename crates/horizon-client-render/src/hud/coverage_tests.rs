use super::*;
use crate::gfx::hud_coverage;

#[test]
fn dynamic_texture_repeats_without_glint_after_a_region_write() {
    use dynamic_textures::DynamicTextureCommand;
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(mut gpu) = Gpu::new() else {
        eprintln!("no HUD adapter: skipped");
        return;
    };
    let mut batch = HudBatch::scratch([4, 2]);
    batch.dynamic_store = Some(Default::default());
    let commands = [
        DynamicTextureCommand::Create {
            handle: 1,
            size: [2, 1],
            pixels: [255, 0, 0, 255].repeat(2),
            sampler: mod_api::DynamicTextureSampler::default(),
        },
        DynamicTextureCommand::UpdateRegion {
            handle: 1,
            origin: [1, 0],
            size: [1, 1],
            pixels: vec![0, 255, 0, 255],
        },
    ];
    let mut uploads = crate::gfx::upload::Uploads::new(&gpu.device);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    batch.dynamic_store.as_ref().unwrap().lock().unwrap().apply(
        &gpu.device,
        &mut uploads,
        &mut encoder,
        &commands,
    );
    uploads.finish(&encoder);
    gpu.queue.submit([encoder.finish()]);
    quad(&mut batch, Blend::DynamicTexture(1), u32::MAX, 0.0, 2.25);
    quad(
        &mut batch,
        Blend::DepthDynamicTexture([0, 0, 4, 2], 1, None),
        u32::MAX,
        2.0,
        2.75,
    );
    gpu.prepare(&batch);
    let (pixels, _) = gpu.draw(&batch, 0.0, 0.0, false);
    assert_eq!(&pixels[..4], &[255, 0, 0, 255]);
    assert_eq!(&pixels[8..12], &[0, 255, 0, 255]);
}

#[test]
fn dynamic_texture_sampler_options_filter_and_clamp() {
    use dynamic_textures::DynamicTextureCommand;
    use mod_api::{DynamicTextureAddress, DynamicTextureFilter, DynamicTextureSampler};
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(mut gpu) = Gpu::new() else {
        eprintln!("no HUD adapter: skipped");
        return;
    };
    let mut batch = HudBatch::scratch([4, 2]);
    batch.dynamic_store = Some(Default::default());
    let commands = [
        DynamicTextureCommand::Create {
            handle: 1,
            size: [2, 1],
            pixels: vec![255, 0, 0, 255, 0, 255, 0, 255],
            sampler: DynamicTextureSampler::new(
                DynamicTextureFilter::Nearest,
                DynamicTextureAddress::ClampToEdge,
            ),
        },
        DynamicTextureCommand::Create {
            handle: 2,
            size: [2, 1],
            pixels: vec![255, 0, 0, 255, 0, 255, 0, 255],
            sampler: DynamicTextureSampler::new(
                DynamicTextureFilter::Linear,
                DynamicTextureAddress::Repeat,
            ),
        },
    ];
    let mut uploads = crate::gfx::upload::Uploads::new(&gpu.device);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    batch.dynamic_store.as_ref().unwrap().lock().unwrap().apply(
        &gpu.device,
        &mut uploads,
        &mut encoder,
        &commands,
    );
    uploads.finish(&encoder);
    gpu.queue.submit([encoder.finish()]);
    // u = 2.25 clamps to the last texel (green) instead of repeating to the first (red).
    quad(&mut batch, Blend::DynamicTexture(1), u32::MAX, 0.0, 2.25);
    // u = 0.5 is halfway between the two texels, so linear filtering blends red and green.
    quad(&mut batch, Blend::DynamicTexture(2), u32::MAX, 2.0, 0.5);
    // u = 0.4 with nearest filtering picks the red texel instead of blending with green. Over the
    // inner half of the other two, as the target is four pixels wide.
    quad(&mut batch, Blend::DynamicTexture(1), u32::MAX, 1.0, 0.4);
    gpu.prepare(&batch);
    let (pixels, _) = gpu.draw(&batch, 0.0, 0.0, false);
    assert_eq!(&pixels[..4], &[0, 255, 0, 255], "clamp-to-edge");
    let filtered = &pixels[12..16];
    assert!(
        (100..=155).contains(&filtered[0]) && (100..=155).contains(&filtered[1]),
        "linear filtering blended {filtered:?}"
    );
    assert_eq!(
        &pixels[4..8],
        &[255, 0, 0, 255],
        "nearest filtering keeps the red texel"
    );
}

#[test]
fn standalone_picture_draw_order_and_screen_exit_release() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(mut gpu) = Gpu::new() else { return };
    let image = Arc::new(pictures::Picture {
        id: u64::MAX,
        width: 1,
        height: 1,
        pixels: vec![255, 0, 0, 255],
        pack_only: false,
        flags: TextureFlags::default(),
    });
    let weak = Arc::downgrade(&image);
    let mut batch = HudBatch::scratch([4, 2]);
    batch.pictures.push(image.clone());
    let rect = Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
        w: 1,
        h: 1,
    };
    batch.rect_uv(0.0, 0.0, 4.0, 2.0, rect, u32::MAX);
    batch.blend_since(0, Blend::Picture(image.id));
    batch.rect_uv(
        2.0,
        0.0,
        2.0,
        2.0,
        Rect {
            u0: 0.0,
            u1: 0.5,
            ..rect
        },
        rgba(0, 255, 0, 255),
    );
    let mut uploads = crate::gfx::upload::Uploads::new(&gpu.device);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    gpu.hud
        .prepare_pictures(&gpu.device, &mut uploads, &mut encoder, &batch);
    uploads.finish(&encoder);
    gpu.queue.submit([encoder.finish()]);
    let (pixels, mask) = gpu.draw(&batch, 0.0, 0.0, true);
    for row in pixels.as_chunks::<16>().0 {
        assert_eq!(&row[..8], &[255, 0, 0, 255, 255, 0, 0, 255]);
        assert_eq!(&row[8..], &[0, 255, 0, 255, 0, 255, 0, 255]);
    }
    assert!(mask.iter().all(|v| *v == 255));
    drop(image);
    drop(batch);
    assert!(weak.upgrade().is_some());
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    gpu.hud.prepare_pictures(
        &gpu.device,
        &mut uploads,
        &mut encoder,
        &HudBatch::scratch([4, 2]),
    );
    assert!(gpu.hud.pictures.is_empty());
    assert!(
        weak.upgrade().is_none(),
        "closing the screen releases pixels and the GPU bind group"
    );
    eprintln!("standalone picture GPU rendering and release exercised");
}

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    hud: HudRenderer,
}

impl Gpu {
    fn new() -> Option<Self> {
        Self::with_pixels(2, 1, &[255, 255, 255, 255, 255, 255, 255, 0])
    }

    fn with_pixels(width: u32, height: u32, pixels: &[u8]) -> Option<Self> {
        let adapter = crate::gfx::test_gpu::adapter()?;
        if !hud_coverage::supported(
            adapter.limits().max_color_attachments,
            adapter.get_downlevel_capabilities().flags,
            adapter.get_texture_format_features(hud_coverage::FORMAT),
        ) {
            crate::gfx::test_gpu::skip_or_fail(format_args!(
                "skipping HUD coverage: adapter lacks independent blending or R8 rendering"
            ));
            return None;
        }
        let (device, queue) = crate::gfx::test_gpu::request_device(&adapter, &Default::default())?;
        let atlas = device.create_texture_with_data(
            &queue,
            &wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            pixels,
        );
        let view = atlas.create_view(&Default::default());
        let mut hud = HudRenderer::new(
            &device,
            hud_coverage::HUD_FORMAT,
            &view,
            &view,
            &view,
            &device.create_sampler(&Default::default()),
            true,
        )
        .unwrap();
        hud.atlas_texture = Some(atlas);
        Some(Self { device, queue, hud })
    }

    fn texture(&self, format: wgpu::TextureFormat) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 4,
                height: 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    }

    /// Exercise the production HUD upload path, including standalone pictures and core uniforms.
    fn prepare(&mut self, batch: &HudBatch) {
        let mut uploads = crate::gfx::upload::Uploads::new(&self.device);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.hud
            .prepare(&self.device, &mut uploads, &mut encoder, batch, [4, 2]);
        uploads.finish(&encoder);
        self.queue.submit([encoder.finish()]);
    }

    /// `batch` drawn on the HUD's target cleared to `backdrop`, with coverage cleared to
    /// `initial`: the target's and the coverage's 8-bit texels.
    fn draw(
        &self,
        batch: &HudBatch,
        backdrop: f64,
        initial: f64,
        coverage: bool,
    ) -> (Vec<u8>, Vec<u8>) {
        let frame = self.texture(hud_coverage::HUD_FORMAT);
        let mask = self.texture(hud_coverage::FORMAT);
        let depth = self.texture(wgpu::TextureFormat::Depth32Float);
        let [frame_view, mask_view, depth_view] =
            [&frame, &mask, &depth].map(|t| t.create_view(&Default::default()));
        self.queue
            .write_buffer(&self.hud.buffer, 0, bytemuck::cast_slice(&batch.vertices));
        self.queue.write_buffer(
            &self.hud.uniform,
            0,
            bytemuck::bytes_of(&HudUniform::new([4.0, 2.0, 1.0, 0.75], batch.end_portal, 0)),
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for (view, value) in [(&frame_view, backdrop), (&mask_view, initial)] {
            let mut attachment = hud_coverage::attachment(view);
            attachment.ops.load = wgpu::LoadOp::Clear(wgpu::Color {
                r: value,
                g: value,
                b: value,
                a: value,
            });
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(attachment)],
                ..Default::default()
            });
        }
        self.hud.draw_range(
            &mut encoder,
            &frame_view,
            coverage.then_some(&mask_view),
            &depth_view,
            batch,
            [4, 2],
            0..batch.vertices.len() as u32,
            None,
        );
        let buffers = [&frame, &mask].map(|t| {
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 512,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                t.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(256),
                        rows_per_image: None,
                    },
                },
                t.size(),
            );
            buffer
        });
        self.queue.submit([encoder.finish()]);
        let [color, mask] = buffers.map(|buffer| {
            buffer.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            buffer.get_mapped_range(..).unwrap().to_vec()
        });
        (
            color
                .chunks(256)
                .flat_map(|r| r[..16].iter().copied())
                .collect(),
            mask.chunks(256)
                .flat_map(|r| r[..4].iter().copied())
                .collect(),
        )
    }

    fn check(&self, batch: &HudBatch, initial: f64, expected: [u8; 4]) {
        let (plain, _) = self.draw(batch, 0.3, initial, false);
        let (color, mask) = self.draw(batch, 0.3, initial, true);
        assert_eq!(color, plain, "coverage changed the primary colour or alpha");
        for (got, want) in mask.iter().zip(expected.repeat(2)) {
            assert!(
                got.abs_diff(want) <= 1,
                "coverage {mask:?}, expected {expected:?}"
            );
        }
    }
}

fn quad(batch: &mut HudBatch, blend: Blend, color: u32, x: f32, uv: f32) {
    let start = batch.vertices.len();
    batch.quad(
        [[x, 0.0], [x + 2.0, 0.0], [x + 2.0, 2.0], [x, 2.0]],
        [[uv, 0.5]; 4],
        color,
    );
    batch.blend_since(start, blend);
}

#[test]
fn rejected_hud_growth_keeps_the_previous_buffer_for_smaller_frames() {
    use crate::gfx::frame_targets;

    let _gpu = crate::gfx::test_gpu::lock();
    let Some(mut gpu) = Gpu::new() else {
        return;
    };
    let old = gpu.hud.buffer.clone();
    let capacity = old.size() as usize / std::mem::size_of::<HudVertex>();
    let mut batch = HudBatch::scratch([4, 2]);
    quad(&mut batch, Blend::Alpha, rgba(0, 255, 0, 255), 0.0, 0.25);
    for scaled in [false, true] {
        frame_targets::begin_frame();
        frame_targets::NO_ROOM.set(1);
        let mut grow = || gpu.hud.reserve_vertices(&gpu.device, capacity + 1);
        let grew = if scaled {
            frame_targets::in_screenshot(grow)
        } else {
            grow()
        };
        assert!(!grew);
        assert_eq!(gpu.hud.buffer, old);
        frame_targets::begin_frame();
        gpu.prepare(&batch);
        let (pixels, _) = gpu.draw(&batch, 0.0, 0.0, true);
        assert_eq!(&pixels[..4], &[0, 255, 0, 255]);
    }
    assert!(gpu.hud.reserve_vertices(&gpu.device, capacity + 1));
    assert!(gpu.hud.buffer.size() > old.size());
}

#[test]
fn rejected_scaled_capture_replays_a_one_shot_atlas_patch_before_retry() {
    use crate::gfx::frame_targets::finish_frame;

    let _gpu = crate::gfx::test_gpu::lock();
    let Some(mut gpu) = Gpu::new() else {
        return;
    };
    let mut batch = HudBatch::scratch([4, 2]);
    quad(&mut batch, Blend::Alpha, u32::MAX, 0.0, 0.25);
    batch.patches.push(crate::font::Patch {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
        rgba: vec![255, 0, 0, 255],
    });
    // Record the patch with the capture, but discard that encoder as on rejection.
    let mut uploads = crate::gfx::upload::Uploads::new(&gpu.device);
    let mut capture = gpu.device.create_command_encoder(&Default::default());
    assert!(gpu.hud.reserve_vertices(&gpu.device, batch.vertices.len()));
    gpu.hud
        .prepare(&gpu.device, &mut uploads, &mut capture, &batch, [4, 2]);
    uploads.finish(&capture);
    drop(capture);
    let (presented, replay) = finish_frame(Ok(false), true, &batch.patches);
    assert!(!presented.unwrap());
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    gpu.hud.upload_patches(&mut uploads, &mut encoder, replay);
    uploads.finish(&encoder);
    gpu.queue.submit([encoder.finish()]);

    let (presented, replay) = finish_frame(Ok(true), true, &batch.patches);
    assert!(!presented.unwrap());
    assert!(replay.is_empty());
    batch.patches.clear();
    gpu.prepare(&batch);
    let (pixels, _) = gpu.draw(&batch, 0.0, 0.0, true);
    assert_eq!(&pixels[..4], &[255, 0, 0, 255]);
}

#[test]
fn coverage_follows_hud_blends_discard_scissor_and_depth_without_changing_colour() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Gpu::new() else {
        return;
    };
    for (blend, color, initial, count, expected) in [
        (Blend::Alpha, rgba(255, 255, 255, 128), 0.0, 2, 192),
        (Blend::Additive, rgba(255, 255, 255, 128), 0.3, 1, 77),
        (Blend::Invert, rgba(255, 255, 255, 32), 0.0, 1, 255),
        (Blend::EndPortal, rgba(255, 255, 255, 255), 0.0, 1, 255),
        (Blend::Vignette, rgba(102, 102, 102, 255), 0.0, 1, 102),
        (Blend::SpriteVignette, rgba(102, 102, 102, 255), 0.0, 1, 102),
    ] {
        let mut batch = HudBatch::new(
            [4, 2],
            crate::hud::GuiScale {
                requested: 1,
                unicode: false,
            },
        );
        for _ in 0..count {
            quad(&mut batch, blend, color, 0.0, 0.25);
        }
        // Sprite fragments with zero texture alpha discard; EndPortal has no discard.
        if matches!(blend, Blend::Invert | Blend::SpriteVignette) {
            quad(&mut batch, blend, color, 2.0, 0.75);
        }
        gpu.check(
            &batch,
            initial,
            [
                expected,
                expected,
                (initial * 255.0).round() as u8,
                (initial * 255.0).round() as u8,
            ],
        );
    }
    let mut batch = HudBatch::new(
        [4, 2],
        crate::hud::GuiScale {
            requested: 1,
            unicode: false,
        },
    );
    for depth in [0.25, 0.75] {
        quad(
            &mut batch,
            Blend::Alpha,
            rgba(255, 255, 255, 128),
            0.0,
            0.25,
        );
        let start = batch.vertices.len() - 6;
        for vertex in &mut batch.vertices[start..] {
            vertex.depth = depth;
        }
    }
    batch.blends.push((0..12, Blend::Depth([1, 0, 2, 2])));
    gpu.check(&batch, 0.0, [0, 128, 0, 0]);
}

/// The HUD's target is 8-bit as vanilla's frame is, so each draw clips at white before the
/// next blends over it: a text highlight added over a light backdrop, then a 50% black panel.
#[test]
fn each_hud_draw_clips_at_white_as_on_an_8_bit_frame() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Gpu::new() else {
        return;
    };
    let mut batch = HudBatch::scratch([4, 2]);
    quad(
        &mut batch,
        Blend::Additive,
        rgba(128, 128, 128, 255),
        0.0,
        0.25,
    );
    quad(&mut batch, Blend::Alpha, rgba(0, 0, 0, 128), 0.0, 0.25);
    // Vanilla's frame in integers: 204 + 128 clips at 255, then the panel keeps 127/255 of it.
    let (backdrop, highlight, panel) = (204u32, 128u32, 128u32);
    let clipped = (backdrop + highlight).min(255);
    let want = ((clipped * (255 - panel)) as f64 / 255.0).round() as u8;
    assert_eq!(want, 127);
    // The HUD layer's target, and the 8-bit frame a 0.2 pack finishes on in SDR, where the
    // HUD draws without coverage.
    for coverage in [true, false] {
        let (color, mask) = gpu.draw(&batch, f64::from(backdrop) / 255.0, 0.0, coverage);
        // Unclipped, the panel would have kept 127/255 of 332: 165.
        for pixel in [0, 1, 4, 5] {
            assert_eq!(
                color[pixel * 4..pixel * 4 + 3],
                [want; 3],
                "{coverage}: {color:?}"
            );
        }
        // The highlight hides nothing; the panel hides half of what is under it.
        if coverage {
            assert_eq!(mask[0], 128, "{mask:?}");
        }
    }
}

#[test]
fn coverage_preserves_each_cit_blend_and_its_destination_alpha() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(mut gpu) = Gpu::new() else {
        return;
    };
    use horizon_optifine::cit::parse_blend;
    for (name, expected) in [
        ("alpha", 128),
        ("add", 0),
        ("dodge", 0),
        ("glint", 0),
        ("burn", 102),
        ("multiply", 26),
        ("overlay", 51),
        ("screen", 255),
        ("subtract", 255),
        ("replace", 255),
        ("0 768", 153),
        ("774 0", 153),
        ("770 771 772 773", 128),
    ] {
        let textures = cit_glint::GlintTextures {
            width: 1,
            height: 1,
            pixels: vec![102, 102, 102, 128],
            slots: vec![cit_glint::Slot {
                rgba: [1.0; 4],
                blur: false,
                blend: 0,
            }],
            blends: vec![parse_blend(name).unwrap()],
            ..Default::default()
        };
        gpu.hud
            .set_cit_glints(&gpu.device, &gpu.queue, Some(&textures));
        let mut batch = HudBatch::new(
            [4, 2],
            crate::hud::GuiScale {
                requested: 1,
                unicode: false,
            },
        );
        quad(
            &mut batch,
            Blend::CitGlint(0),
            rgba(0, 0, 0, 255),
            0.0,
            0.25,
        );
        quad(
            &mut batch,
            Blend::CitGlint(0),
            rgba(0, 0, 0, 255),
            2.0,
            0.75,
        );
        gpu.check(&batch, 0.0, [expected, expected, 0, 0]);
    }
}

#[test]
fn coverage_uses_pack_texts_final_alpha_and_discard() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(mut gpu) = Gpu::new() else {
        return;
    };
    // A translated-style struct result and early return; no dependency on game resources.
    let program = crate::core_shader::CoreProgram {
        vertex: naga::front::wgsl::parse_str("@vertex fn main(@location(0) p: vec2<f32>) -> @builtin(position) vec4<f32> { return vec4(p.x / 2.0 - 1.0, 1.0 - p.y, 0.0, 1.0); }").unwrap(),
        fragment: naga::front::wgsl::parse_str("struct Result { @location(0) color: vec4<f32> } @fragment fn main(@builtin(position) p: vec4<f32>) -> Result { if p.x > 2.0 { discard; } return Result(vec4(0.4, 0.2, 0.1, 0.5)); }").unwrap(),
        other: Vec::new(),
    };
    let (_dir, atlas) = crate::font::marker_font_atlas(true);
    let shaders = crate::gfx::core_text::TextShaders {
        gui: Some(Arc::new(program)),
        pages: atlas.text_shaders.pages.clone(),
        ..Default::default()
    };
    gpu.hud.set_text_shaders(&gpu.device, &shaders);
    assert!(gpu.hud.pack_text.is_some());
    let mut batch = HudBatch::new(
        [4, 2],
        crate::hud::GuiScale {
            requested: 1,
            unicode: false,
        },
    );
    for x in [0.0, 2.0, 0.0, 2.0] {
        quad(&mut batch, Blend::Alpha, rgba(255, 255, 255, 255), x, 0.25);
    }
    let style = crate::text::Style {
        font: Some("fixture:one".into()),
        ..Default::default()
    };
    let glyph = atlas.font.page_glyph('A', &style).unwrap();
    shaders
        .pages
        .as_ref()
        .unwrap()
        .upload(&gpu.device, &gpu.queue);
    gpu.hud.prepare_font_groups(&gpu.device);
    for v in &mut batch.vertices {
        v.set_font_page(glyph.page);
    }
    gpu.check(&batch, 0.0, [191, 191, 0, 0]);
}

#[test]
fn a_pack_text_shader_without_a_colour_output_is_dropped_not_wrapped() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(mut gpu) = Gpu::new() else {
        return;
    };
    let program = crate::core_shader::CoreProgram {
        vertex: naga::front::wgsl::parse_str("@vertex fn main(@location(0) p: vec2<f32>) -> @builtin(position) vec4<f32> { return vec4(p, 0.0, 1.0); }").unwrap(),
        fragment: naga::front::wgsl::parse_str("@fragment fn main() -> @location(1) vec4<f32> { return vec4(1.0); }").unwrap(),
        other: Vec::new(),
    };
    let shaders = crate::gfx::core_text::TextShaders {
        gui: Some(Arc::new(program)),
        ..Default::default()
    };
    gpu.hud.set_text_shaders(&gpu.device, &shaders);
    assert!(gpu.hud.pack_text.is_none());
}

#[test]
fn text_modifiers_apply_without_a_post_chain_and_clear_on_menu_frames() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(mut gpu) = Gpu::new() else { return };
    let (dir, _) = crate::font::marker_font_atlas(true);
    let assets = dir.path().join("assets/minecraft");
    let modifiers = assets.join("polytone/shader_modifiers/core");
    std::fs::create_dir_all(&modifiers).unwrap();
    std::fs::write(modifiers.join("text.json"), r#"{"Weather":"1 - g.rain()"}"#).unwrap();
    std::fs::write(
        assets.join("shaders/core/text.fsh"),
        r#"#version 330
#include <polytone_globals.glsl>
uniform Weather { float value; };
#ifdef IS_GRAYSCALE
uniform Unknown { float other; };
#endif
in vec2 uv;
out vec4 fragColor;
void main() {
    fragColor = vec4(value, PolyDayTime / 24000.0, polyPlayerPos().y / 100.0, 1.0);
#ifdef IS_GRAYSCALE
    fragColor.r = other;
#endif
}
"#,
    )
    .unwrap();
    let root = crate::resource_source::ResourceSource::directory(dir.path().to_owned());
    let atlas = HudAtlas::build_over(&root, &Default::default()).unwrap();
    gpu.hud.set_text_shaders(&gpu.device, &atlas.text_shaders);
    assert!(gpu.hud.pack_text.is_some() && gpu.hud.pack_text_grayscale.is_none());
    let mut batch = HudBatch::scratch([4, 2]);
    for world in [true, false] {
        batch.reset(
            [4, 2],
            GuiScale {
                requested: 1,
                unicode: false,
            },
        );
        batch.text_styled(
            &atlas,
            &crate::font::marker_text("one"),
            0.0,
            -5.0,
            u32::MAX,
            false,
        );
        if world {
            atlas.text_shaders.prepare_frame(
                &mut batch,
                &crate::environment::Frame {
                    rain: 1.0,
                    ..Default::default()
                },
                &crate::polytone_post::PolyGlobals {
                    day_time: 6000.0,
                    player: [0.0, 75.0, 0.0],
                    ..Default::default()
                },
            );
        }
        gpu.hud
            .font_pages()
            .unwrap()
            .upload(&gpu.device, &gpu.queue);
        let mut uploads = crate::gfx::upload::Uploads::new(&gpu.device);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        gpu.hud
            .prepare(&gpu.device, &mut uploads, &mut encoder, &batch, [4, 2]);
        uploads.finish(&encoder);
        gpu.queue.submit([encoder.finish()]);
        let (color, mask) = gpu.draw(&batch, 0.0, 0.0, true);
        eprintln!(
            "core/text GUI world={world} pixel={:?} coverage={}",
            &color[..4],
            mask[0]
        );
        if world {
            // UNORM can choose either neighbor of 255 times (0.5, 0.25, 0.75).
            assert!(
                matches!(&color[..4], [127..=128, 63..=64, 191..=192, 255]),
                "text color {:?}",
                &color[..4]
            );
        } else {
            assert_eq!(&color[..4], &[0, 0, 0, 255]);
        }
        assert_eq!(mask[0], 255);
    }
}

#[test]
fn pack_text_global_initializers_see_each_glyph_vertex_uv() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(mut gpu) = Gpu::new() else { return };
    let (dir, _) = crate::font::marker_font_atlas(true);
    write_gui_fixture_shader(
        dir.path(),
        "text",
        "#version 330\n\
         layout(std140) uniform Projection { mat4 ProjMat; };\n\
         in vec3 Position; in vec2 UV0;\n\
         out vec2 fromGlobal; out vec2 fromMain;\n\
         vec2 glyphUV = UV0;\n\
         vec2 shiftedUV = glyphUV + vec2(0.25);\n\
         void main() {\n\
             gl_Position = ProjMat * vec4(Position, 1.0);\n\
             fromGlobal = shiftedUV;\n\
             fromMain = UV0 + vec2(0.25);\n\
         }\n",
        "#version 330\n\
         in vec2 fromGlobal; in vec2 fromMain; out vec4 fragColor;\n\
         vec2 pixel = gl_FragCoord.xy;\n\
         void main() {\n\
             bool matchesUV = distance(fromGlobal, fromMain) < 0.0001;\n\
             fragColor = vec4(pixel * 64.0 / 255.0, matchesUV ? 1.0 : 0.0, 1);\n\
         }\n",
    );
    let root = crate::resource_source::ResourceSource::directory(dir.path().to_owned());
    let atlas = HudAtlas::build_over(&root, &Default::default()).unwrap();
    gpu.hud.set_text_shaders(&gpu.device, &atlas.text_shaders);
    assert!(gpu.hud.pack_text.is_some());
    let mut batch = HudBatch::scratch([4, 2]);
    batch.text_styled(
        &atlas,
        &crate::font::marker_text("one"),
        0.0,
        -5.0,
        u32::MAX,
        false,
    );
    gpu.hud
        .font_pages()
        .unwrap()
        .upload(&gpu.device, &gpu.queue);
    gpu.prepare(&batch);
    let (pixels, _) = gpu.draw(&batch, 0.0, 0.0, true);
    let clear = [0; 4];
    // Red and green hold the global's `gl_FragCoord` in 64ths of a pixel, blue the UV match. GL
    // counts pixel centres from the bottom left, so the top row of the 4x2 target is y = 1.5.
    let at = |x: f32, y: f32| [(x * 64.0) as u8, (y * 64.0) as u8, 255, 255];
    assert_eq!(
        pixels.as_chunks::<4>().0,
        [
            [at(0.5, 1.5), at(1.5, 1.5), clear, clear],
            [at(0.5, 0.5), at(1.5, 0.5), clear, clear],
        ]
        .concat(),
    );
}

#[test]
fn translated_gui_text_uses_each_fonts_page_and_stock_needs_no_page() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(mut gpu) = Gpu::new() else { return };

    let native = [[255, 0, 0, 255], [0, 255, 0, 255]];
    for (pack, refused, expected) in [
        (false, false, native),
        (true, false, [[0, 255, 0, 255], [0, 0, 255, 255]]),
        (true, true, native),
    ] {
        let (dir, mut atlas) = crate::font::marker_font_atlas(pack);
        if refused {
            let path = dir.path().join("assets/minecraft/shaders/core/text.fsh");
            let shader = std::fs::read_to_string(&path)
                .unwrap()
                .replace(
                    "in vec2 uv;",
                    "in vec2 uv;\n#ifndef IS_GRAYSCALE\nuniform Unknown { float other; };\n#endif",
                )
                .replace("marker.brg", "marker.brg * other");
            std::fs::write(path, shader).unwrap();
            let source = crate::resource_source::ResourceSource::directory(dir.path().to_owned());
            atlas = HudAtlas::build_over(&source, &Default::default()).unwrap();
        }
        assert_eq!(atlas.text_shaders.pages.is_some(), pack);
        let image = gpu.device.create_texture_with_data(
            &gpu.queue,
            &wgpu::TextureDescriptor {
                label: Some("Marker fixture native HUD atlas"),
                size: wgpu::Extent3d {
                    width: atlas.width,
                    height: atlas.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &atlas.pixels,
        );
        let view = image.create_view(&Default::default());
        gpu.hud = HudRenderer::new(
            &gpu.device,
            hud_coverage::HUD_FORMAT,
            &view,
            &view,
            &view,
            &gpu.device.create_sampler(&Default::default()),
            true,
        )
        .unwrap();
        gpu.hud.set_text_shaders(&gpu.device, &atlas.text_shaders);
        gpu.hud.atlas_texture = Some(image);
        assert_eq!(gpu.hud.pack_text.is_some(), pack && !refused);

        let mut batch = HudBatch::scratch([4, 2]);
        for (name, x) in [("one", 0.0), ("two", 2.0)] {
            batch.text_styled(
                &atlas,
                &crate::font::marker_text(name),
                x,
                -5.0,
                u32::MAX,
                false,
            );
        }
        if let Some(pages) = gpu.hud.font_pages() {
            pages.upload(&gpu.device, &gpu.queue);
        }
        let mut uploads = crate::gfx::upload::Uploads::new(&gpu.device);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        gpu.hud
            .prepare(&gpu.device, &mut uploads, &mut encoder, &batch, [4, 2]);
        uploads.finish(&encoder);
        gpu.queue.submit([encoder.finish()]);
        let (color, mask) = gpu.draw(&batch, 0.0, 0.0, true);
        let [a, b] = expected;
        assert_eq!(
            color.as_chunks::<4>().0,
            [a, a, b, b, a, a, b, b],
            "pack = {pack}"
        );
        assert_eq!(mask, [255; 8]);
        if pack {
            let mut gray = HudBatch::scratch([4, 2]);
            gray.text_styled(
                &atlas,
                &crate::font::marker_text("gray"),
                3.0,
                4.0,
                u32::MAX,
                false,
            );
            gpu.hud
                .font_pages()
                .unwrap()
                .upload(&gpu.device, &gpu.queue);
            let mut uploads = crate::gfx::upload::Uploads::new(&gpu.device);
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            gpu.hud
                .prepare(&gpu.device, &mut uploads, &mut encoder, &gray, [4, 2]);
            uploads.finish(&encoder);
            gpu.queue.submit([encoder.finish()]);
            let (color, _) = gpu.draw(&gray, 0.0, 0.0, true);
            let pixels = color.as_chunks::<4>().0;
            assert!(
                pixels.iter().any(|p| p[1] > 0),
                "grayscale shader sampled no coverage: {pixels:?}"
            );
            assert!(
                pixels.iter().all(|p| p[0] == 0 && p[2] == 0),
                "non-R8 page color: {pixels:?}"
            );
        }
    }
    eprintln!("translated and native font page control pixels checked");
}

/// A pack's `position_tex_color` draws a `PackBlit` with its picture as `Sampler0`, in place of
/// the native tiles before it (where it discards, nothing shows); without the shader the tiles
/// draw and the quad doesn't.
#[test]
fn a_pack_blit_replaces_its_native_tiles_only_with_the_packs_shader() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(mut gpu) = Gpu::new() else { return };
    let image = Arc::new(pictures::Picture {
        id: u64::MAX - 1,
        width: 1,
        height: 1,
        pixels: vec![255, 0, 0, 255],
        pack_only: false,
        flags: TextureFlags::default(),
    });
    let mut batch = HudBatch::scratch([4, 2]);
    batch.pictures.push(image.clone());
    let rect = Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 0.5,
        v1: 1.0,
        w: 1,
        h: 1,
    };
    batch.rect_uv(0.0, 0.0, 4.0, 2.0, rect, rgba(0, 255, 0, 255));
    batch.blend_since(0, Blend::PackBlitNative(image.id));
    let start = batch.vertices.len();
    batch.core_quad(
        [[0.0, 0.0], [0.0, 2.0], [4.0, 2.0], [4.0, 0.0]],
        [[0.0, 0.0], [0.0, 1.0], [0.5, 1.0], [0.5, 0.0]],
        [u32::MAX; 4],
    );
    batch.blend_since(start, Blend::PackBlit(image.id));
    let draw = |gpu: &mut Gpu| {
        let mut uploads = crate::gfx::upload::Uploads::new(&gpu.device);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        gpu.hud
            .prepare_pictures(&gpu.device, &mut uploads, &mut encoder, &batch);
        uploads.finish(&encoder);
        gpu.queue.submit([encoder.finish()]);
        gpu.draw(&batch, 0.0, 0.0, true).0
    };
    assert!(
        draw(&mut gpu)
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [0, 255, 0, 255])
    );
    let program = crate::core_shader::CoreProgram {
        vertex: naga::front::wgsl::parse_str("@vertex fn main(@location(0) p: vec2<f32>) -> @builtin(position) vec4<f32> { return vec4(p.x / 2.0 - 1.0, 1.0 - p.y, 0.0, 1.0); }").unwrap(),
        fragment: naga::front::wgsl::parse_str("@group(0) @binding(4) var t: texture_2d<f32>; @group(0) @binding(5) var s: sampler; @fragment fn main(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> { if p.x > 2.0 { discard; } return textureSample(t, s, vec2(0.5)); }").unwrap(),
        other: Vec::new(),
    };
    gpu.hud.set_blit_shader(&gpu.device, Some(&program));
    for row in draw(&mut gpu).as_chunks::<16>().0 {
        assert_eq!(&row[..8], &[255, 0, 0, 255, 255, 0, 0, 255]);
        assert_eq!(&row[8..], &[0; 8]);
    }
}

#[test]
fn core_item_draws_the_baked_tint_and_stitched_item_sheet() {
    use crate::gfx::core_models::{Gui, ModelShaders, texture};
    use horizon_assets::resource_source::{Resource, ResourceSource};

    let _gpu = crate::gfx::test_gpu::lock();
    let Some(mut gpu) = Gpu::new() else { return };
    let vertex = r#"
layout(std140) uniform Projection {
    mat4 ProjMat;
};
in vec3 Position;
in vec4 Color;
in vec2 UV0;
in vec3 Normal;
out vec2 uv;
out vec4 tint;
void main() {
    gl_Position = ProjMat * vec4(Position + vec3(Normal.z, 0.0, 0.0), 1.0);
    uv = UV0;
    tint = Color;
}
"#;
    let fragment = r#"
uniform sampler2D Sampler0;
uniform sampler2D Sampler1;
uniform sampler2D Sampler2;
in vec2 uv;
in vec4 tint;
out vec4 fragColor;
void main() {
    if (textureSize(Sampler0, 0) != ivec2(2, 1)) discard;
    vec4 material = texture(Sampler0, uv);
    float overlay = texelFetch(Sampler1, ivec2(0, 10), 0).a;
    float light = texelFetch(Sampler2, ivec2(15), 0).b;
    fragColor = vec4(tint.r, material.g, overlay * light, material.a);
}
"#;
    let pack = ResourceSource::indexed(
        [
            (
                "assets/minecraft/shaders/core/item.vsh".into(),
                Resource::bytes(vertex.as_bytes().to_vec()),
            ),
            (
                "assets/minecraft/shaders/core/item.fsh".into(),
                Resource::bytes(fragment.as_bytes().to_vec()),
            ),
        ]
        .into_iter()
        .collect(),
    );
    let mut atlas = HudAtlas::boot();
    atlas.model_shaders = ModelShaders::load(&pack, &ResourceSource::indexed(Default::default()));
    atlas.width = 4;
    atlas.height = 1;
    let rect = |u0, u1| Rect {
        u0,
        u1,
        v0: 0.0,
        v1: 1.0,
        w: 1,
        h: 1,
    };
    atlas.sprites = [
        (MISSING_SPRITE.to_string(), rect(0.0, 0.25)),
        ("item/test".into(), rect(0.75, 1.0)),
    ]
    .into_iter()
    .collect();
    let layouts = [
        ("missingno".into(), rect(0.0, 0.5)),
        ("item/test".into(), rect(0.5, 1.0)),
    ]
    .into_iter()
    .collect();
    let image = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 4,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let light = texture(&gpu.device, "synthetic lightmap", [16, 16]);
    let write = |texture: &wgpu::Texture, pixels: &[u8]| {
        gpu.queue.write_texture(
            texture.as_image_copy(),
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(texture.width() * 4),
                rows_per_image: None,
            },
            texture.size(),
        );
    };
    write(
        &image,
        &[
            255, 0, 255, 255, 40, 80, 160, 255, 5, 10, 15, 255, 60, 120, 250, 255,
        ],
    );
    write(&light, &[255, 255, 96, 255].repeat(16 * 16));
    let [view, light_view] = [&image, &light].map(|t| t.create_view(&Default::default()));
    let sampler = gpu.device.create_sampler(&Default::default());
    gpu.hud = HudRenderer::new(
        &gpu.device,
        hud_coverage::HUD_FORMAT,
        &view,
        &view,
        &view,
        &sampler,
        true,
    )
    .unwrap();
    let tint = rgba(32, 200, 20, 255);
    let points = [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]];
    let mut stock = HudBatch::scratch([4, 2]);
    stock.quad(points, [[0.875, 0.5]; 4], tint);
    let (control, stock_mask) = gpu.draw(&stock, 0.0, 0.0, true);
    // The stock shader multiplies (60, 120, 250) by (32, 200, 20) / 255.
    // Only these fractional products can round either way on UNORM output.
    assert!(
        matches!(&control[..4], [7..=8, 94..=95, 19..=20, 255]),
        "stock tint {:?}",
        &control[..4]
    );
    assert_eq!(&control[8..12], &[0; 4]);
    assert_eq!(stock_mask, [255, 255, 0, 0].repeat(2));

    let (gui, installed) = Gui::new(
        &gpu.device,
        &gpu.queue,
        hud_coverage::HUD_FORMAT,
        true,
        &image,
        &atlas,
        [&layouts, &HashMap::new()],
        [[glam::Vec3::Z; 2]; 2],
        (&light_view, &sampler),
    )
    .unwrap();
    gpu.hud.pack_item = Some(gui);
    let mut packed = HudBatch::scratch([4, 2]);
    let (r, blocks) = installed["item/test"];
    assert!(!blocks);
    packed.item_model_quad(
        points.map(|[x, y]| [x, y, 0.0]),
        [[(r.u0 + r.u1) * 0.5, 0.5]; 4],
        [0.0, 0.0, 1.0],
        tint,
        Default::default(),
    );
    let mut uploads = crate::gfx::upload::Uploads::new(&gpu.device);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    gpu.hud
        .prepare(&gpu.device, &mut uploads, &mut encoder, &packed, [4, 2]);
    uploads.finish(&encoder);
    gpu.queue.submit([encoder.finish()]);
    let (colors, mask) = gpu.draw(&packed, 0.0, 0.0, true);
    assert_eq!(
        &colors[0..4],
        &[0; 4],
        "the real normal shifts the icon one pixel"
    );
    assert_eq!(
        &colors[8..12],
        &[32, 120, 96, 255],
        "raw tint, item material, overlay and lightmap"
    );
    assert_eq!(mask, [0, 255, 255, 0].repeat(2));
}

fn write_gui_fixture_shader(root: &Path, name: &str, vertex: &str, fragment: &str) {
    let dir = root.join("assets/minecraft/shaders/core");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{name}.vsh")), vertex).unwrap();
    fs::write(dir.join(format!("{name}.fsh")), fragment).unwrap();
}

#[test]
fn oversized_item_blit_moves_a_picture_by_its_gl_origin_marker() {
    use crate::gfx::core_models::{Gui, texture};
    use crate::resource_source::ResourceSource;

    let _gpu = crate::gfx::test_gpu::lock();
    let Some(mut gpu) = Gpu::new() else { return };
    let pack = tempfile::tempdir().unwrap();
    let stock = tempfile::tempdir().unwrap();
    write_gui_fixture_shader(
        pack.path(),
        "item",
        "layout(std140) uniform Projection { mat4 ProjMat; };\n\
         in vec3 Position; in vec2 UV0; out vec2 uv;\n\
         void main() { uv = UV0; gl_Position = ProjMat * vec4(Position, 1.0); }",
        "in vec2 uv; out vec4 fragColor; uniform sampler2D Sampler0;\n\
         void main() {\n\
             if (textureSize(Sampler0, 0) != ivec2(2, 1) || texture(Sampler0, uv).a != 1.0) discard;\n\
             fragColor = ivec2(gl_FragCoord.xy) == ivec2(0, 0) ? vec4(1,0,1,1) : vec4(0,1,1,1);\n\
         }",
    );
    write_gui_fixture_shader(
        pack.path(),
        "position_tex_color",
        "layout(std140) uniform Projection { mat4 ProjMat; };\n\
         layout(std140) uniform DynamicTransforms { mat4 ModelViewMat; };\n\
         in vec3 Position; in vec2 UV0; out vec2 uv; uniform sampler2D Sampler0;\n\
         void main() {\n\
             bool move = textureSize(Sampler0, 0) == ivec2(2) &&\n\
                         texelFetch(Sampler0, ivec2(0), 0).rb == vec2(1);\n\
             gl_Position = ProjMat * ModelViewMat * vec4(Position + vec3(move ? 2.0 : 0.0, 0.0, 0.0), 1.0);\n\
             uv = UV0;\n\
         }",
        "in vec2 uv; out vec4 fragColor; uniform sampler2D Sampler0;\n\
         void main() { fragColor = texture(Sampler0, uv); }",
    );
    let root = ResourceSource::directory(pack.path().into());
    let stock = ResourceSource::directory(stock.path().into());
    let mut atlas = HudAtlas::build_over(&root, &stock).unwrap();
    // `ui/button` is on the blocks atlas alone, as a pack's `atlases/blocks.json` can put it.
    atlas.height = 1;
    let full = Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
        w: 1,
        h: 1,
    };
    let half = Rect { u1: 0.5, ..full };
    atlas.width = 2;
    atlas.sprites.insert(MISSING_SPRITE.into(), half);
    let button = Rect { u0: 0.5, ..full };
    atlas.sprites.insert("test:ui/button".into(), button);
    let image = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 2,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    gpu.queue.write_texture(
        image.as_image_copy(),
        &[255, 0, 0, 0, 0, 255, 0, 255],
        wgpu::TexelCopyBufferLayout {
            bytes_per_row: Some(8),
            ..Default::default()
        },
        image.size(),
    );
    let light = texture(&gpu.device, "fixture lightmap", [16, 16]);
    let light = light.create_view(&Default::default());
    let sampler = gpu.device.create_sampler(&Default::default());
    let (gui, installed) = Gui::new(
        &gpu.device,
        &gpu.queue,
        hud_coverage::HUD_FORMAT,
        true,
        &image,
        &atlas,
        [
            &HashMap::from([("missingno".into(), full)]),
            &HashMap::from([
                ("missingno".into(), half),
                ("test:ui/button".into(), button),
            ]),
        ],
        [[glam::Vec3::Z; 2]; 2],
        (&light, &sampler),
    )
    .expect("item core pipeline");
    gpu.hud.pack_item = Some(gui);
    let mut batch = HudBatch::scratch([4, 2]);
    // Deep enough that four times this is past the pictures' clip planes.
    let points = [
        [0.0, 0.0, 400.0],
        [0.0, 2.0, 400.0],
        [2.0, 2.0, 400.0],
        [2.0, 0.0, 400.0],
    ];
    let (r, blocks) = installed["test:ui/button"];
    assert!(blocks && !installed["missingno"].1);
    let uv = [[(r.u0 + r.u1) * 0.5, 0.5]; 4];
    let normal = [0.0, 0.0, 1.0];
    let material = ItemMaterial {
        block_light: false,
        blocks,
    };
    batch.item_picture(
        [0.0, 0.0, 2.0, 2.0],
        None,
        [(points, uv, normal, u32::MAX, material)].into_iter(),
        |b| {
            b.item_model_quad(points, uv, normal, u32::MAX, material);
        },
    );
    let program = atlas.blit_shader.as_deref().expect("blit core program");
    gpu.hud.set_blit_shader(&gpu.device, Some(program));
    gpu.prepare(&batch);
    let (pixels, mask) = gpu.draw(&batch, 0.0, 0.0, true);
    let cyan = [0, 255, 255, 255];
    let magenta = [255, 0, 255, 255];
    assert_eq!(
        pixels,
        [[0; 4], [0; 4], cyan, cyan, [0; 4], [0; 4], magenta, cyan].concat()
    );
    assert_eq!(mask, [0, 0, 255, 255].repeat(2));

    // A scaled screenshot captures the item at its own resolution.
    assert_eq!(gpu.hud.item_pictures.sizes(), [[2, 2]]);
    gpu.hud.zoom = 2.0;
    gpu.prepare(&batch);
    assert_eq!(gpu.hud.item_pictures.sizes(), [[4, 4]]);
    // At 4x the item is still there: its depth stays inside the clip planes.
    gpu.hud.zoom = 4.0;
    gpu.prepare(&batch);
    assert_eq!(gpu.hud.item_pictures.sizes(), [[8, 8]]);
    let (pixels, _) = gpu.draw(&batch, 0.0, 0.0, true);
    assert!(pixels.chunks(4).all(|pixel| pixel[3] == 255), "{pixels:?}");
    // The capture over, the next window frame starts without its textures.
    gpu.hud.end_capture();
    assert_eq!(gpu.hud.zoom, 1.0);
    assert!(gpu.hud.item_pictures.sizes().is_empty());
    gpu.prepare(&batch);
    assert_eq!(gpu.hud.item_pictures.sizes(), [[2, 2]]);
    // Past the pixel budget at that resolution, the window's keeps the item's shaders.
    gpu.hud.zoom = 2048.0;
    gpu.prepare(&batch);
    assert_eq!(gpu.hud.item_pictures.sizes(), [[2, 2]]);
    // A frame given up gets the textures' memory back.
    gpu.hud.release_item_pictures();
    assert!(gpu.hud.item_pictures.sizes().is_empty());
}

#[test]
fn loaded_core_gui_preserves_gradient_scissor_and_hdr_coverage() {
    let _gpu = crate::gfx::test_gpu::lock();
    let stock = tempfile::tempdir().unwrap();
    let pack = tempfile::tempdir().unwrap();
    let stock_src = crate::resource_source::ResourceSource::directory(stock.path().to_owned());
    let pack_src = crate::resource_source::ResourceSource::directory(pack.path().to_owned());
    write_gui_fixture_shader(
        pack.path(),
        "gui",
        "#version 330\n\
         #extension GL_ARB_separate_shader_objects : require\n\
         layout(std140) uniform Projection { mat4 ProjMat; };\n\
         layout(std140) uniform DynamicTransforms { mat4 ModelViewMat; };\n\
         layout(location = 0) in vec3 Position; layout(location = 1) in vec4 Color; layout(location = 0) out vec4 shade;\n\
         void main() { shade = Color; gl_Position = ProjMat * ModelViewMat * vec4(Position.xy + vec2(1.0, 0.0), 1.0, 1.0); }\n",
        "#version 330\n\
         #extension GL_ARB_separate_shader_objects : require\n\
         layout(location = 0) in vec4 shade; layout(location = 0) out vec4 frag;\n\
         void main() { frag = vec4(shade.bgr, 0.5); }\n",
    );
    let stock = HudAtlas::build(&stock_src).unwrap();
    let atlas = HudAtlas::build_over(&pack_src, &stock_src).unwrap();
    assert!(stock.gui_shader.is_none());
    let shader = atlas
        .gui_shader
        .as_deref()
        .expect("core/gui in the pack is loaded");
    let Some(mut gpu) = Gpu::with_pixels(atlas.width, atlas.height, &atlas.pixels()) else {
        return;
    };
    let draw = |atlas: &HudAtlas, gpu: &mut Gpu| {
        let mut batch = HudBatch::scratch([4, 2]);
        batch.fill_gradient(
            atlas,
            (0.0, 0.0, 3.0, 2.0),
            rgba(255, 0, 0, 255),
            rgba(0, 0, 255, 255),
        );
        batch.clip_since(0, 1.0, 0.0, 3.0, 2.0);
        // An ordinary atlas quad immediately after the clipped draw must not inherit its scissor
        // or be sent to the fill program merely because its UVs sample white.
        batch.rect_uv(3.0, 0.0, 1.0, 2.0, atlas.white, rgba(0, 255, 0, 255));
        gpu.prepare(&batch);
        let (plain, _) = gpu.draw(&batch, 0.0, 0.0, false);
        let (color, mask) = gpu.draw(&batch, 0.0, 0.0, true);
        assert_eq!(color, plain);
        (color, mask)
    };
    let check = |(pixels, mask): (Vec<u8>, Vec<u8>), top: [u8; 4], bottom: [u8; 4]| {
        let px = |c: [u8; 4]| [[0; 4], c, c, [0, 255, 0, 255]];
        let expected = [px(top), px(bottom)].into_iter().flatten().flatten();
        assert_eq!(pixels.len(), 32);
        assert!(
            pixels
                .iter()
                .copied()
                .zip(expected)
                .all(|(p, w)| p.abs_diff(w) <= 1),
            "{pixels:?}"
        );
        let expected = [0, top[3], top[3], 255, 0, bottom[3], bottom[3], 255];
        assert_eq!(mask.len(), 8);
        assert!(
            mask.iter()
                .copied()
                .zip(expected)
                .all(|(p, w)| p.abs_diff(w) <= 1),
            "{mask:?}"
        );
    };
    check(draw(&stock, &mut gpu), [191, 0, 64, 255], [64, 0, 191, 255]);
    gpu.hud.set_gui_shader(&gpu.device, Some(shader));
    assert!(gpu.hud.pack_gui.is_some());
    // At the row centres the original gradient is 3/4 red or 3/4 blue. The shader reverses
    // RGB and halves alpha; alpha blending over clear then halves each channel.
    check(draw(&atlas, &mut gpu), [32, 0, 96, 128], [96, 0, 32, 128]);
}

#[test]
fn special_blend_fills_record_one_run_with_core_gui() {
    let stock = tempfile::tempdir().unwrap();
    let pack = tempfile::tempdir().unwrap();
    write_gui_fixture_shader(
        pack.path(),
        "gui",
        "#version 330\n\
         #extension GL_ARB_separate_shader_objects : require\n\
         layout(std140) uniform Projection { mat4 ProjMat; };\n\
         layout(std140) uniform DynamicTransforms { mat4 ModelViewMat; };\n\
         layout(location = 0) in vec3 Position; layout(location = 1) in vec4 Color; layout(location = 0) out vec4 shade;\n\
         void main() { shade = Color; gl_Position = ProjMat * ModelViewMat * vec4(Position, 1.0); }\n",
        "#version 330\n\
         #extension GL_ARB_separate_shader_objects : require\n\
         layout(location = 0) in vec4 shade; layout(location = 0) out vec4 frag;\n\
         void main() { frag = shade; }\n",
    );
    let atlas = HudAtlas::build_over(
        &crate::resource_source::ResourceSource::directory(pack.path().to_owned()),
        &crate::resource_source::ResourceSource::directory(stock.path().to_owned()),
    )
    .unwrap();
    assert!(atlas.gui_shader.is_some());
    let mut batch = HudBatch::scratch([4, 2]);
    batch.fill(&atlas, 0.0, 0.0, 4.0, 2.0, u32::MAX);
    // The End poem's portal background, then an inverting crosshair run.
    batch.fill_native(&atlas, [0.0, 0.0, 4.0, 2.0], u32::MAX, Blend::EndPortal);
    batch.fill_native(&atlas, [1.0, 0.0, 2.0, 1.0], u32::MAX, Blend::Invert);
    assert_eq!(
        batch.runs(),
        vec![
            (0..6, Blend::GuiFill(GuiFill::Alpha, None)),
            (6..12, Blend::EndPortal),
            (12..18, Blend::Invert),
        ]
    );
    assert_eq!(batch.blends.len(), 3, "no vertex is under two blends");
}

#[test]
fn loaded_gui_textured_blit_samples_and_rescales_the_original_inventory_texture() {
    let _gpu = crate::gfx::test_gpu::lock();
    let root = tempfile::tempdir().unwrap();
    let source = crate::resource_source::ResourceSource::directory(root.path().to_owned());
    let texture = "gui/container/inventory";
    let image = root
        .path()
        .join(format!("assets/minecraft/textures/{texture}.png"));
    fs::create_dir_all(image.parent().unwrap()).unwrap();
    let mut png = png::Encoder::new(fs::File::create(image).unwrap(), 8, 2);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    let colors = [
        [255, 0, 255, 255],
        [0, 255, 255, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    ];
    let row = [
        colors[0], colors[0], colors[1], colors[1], colors[2], colors[2], colors[3], colors[3],
    ];
    png.write_header()
        .unwrap()
        .write_image_data([row, row].as_flattened().as_flattened())
        .unwrap();
    let stock = HudAtlas::build(&source).unwrap();
    let pack = tempfile::tempdir().unwrap();
    write_gui_fixture_shader(
        pack.path(),
        "position_tex_color",
        "#version 330\n\
         layout(std140) uniform Projection { mat4 ProjMat; };\n\
         layout(std140) uniform DynamicTransforms { mat4 ModelViewMat; };\n\
         uniform sampler2D Sampler0;\n\
         in vec3 Position; in vec4 Color; in vec2 UV0; out vec2 uv;\n\
         void main() {\n\
             uv = UV0 * 2.0; vec2 p = Position.xy * 2.0;\n\
             if (textureSize(Sampler0, 0) != ivec2(8, 2) || texelFetch(Sampler0, ivec2(0, 1), 0).rb != vec2(1.0)) { p.x += 16.0; }\n\
             gl_Position = ProjMat * ModelViewMat * vec4(p, 1.0, 1.0);\n\
         }\n",
        "#version 330\n\
         uniform sampler2D Sampler0; in vec2 uv; out vec4 frag;\n\
         void main() { frag = texture(Sampler0, uv); }\n",
    );
    let atlas = HudAtlas::build_over(
        &crate::resource_source::ResourceSource::directory(pack.path().to_owned()),
        &source,
    )
    .unwrap();
    let shader = atlas
        .blit_shader
        .as_deref()
        .expect("core/position_tex_color in the pack is loaded");
    let Some(mut gpu) = Gpu::with_pixels(stock.width, stock.height, &stock.pixels()) else {
        return;
    };
    let batch = |atlas: &HudAtlas| {
        let mut batch = HudBatch::scratch([4, 2]);
        // Same extraction as InventoryScreen and AbstractMountInventoryScreen: the source
        // uses nominal GUI units (here 4x2), not the PNG's physical dimensions (8x2).
        batch.texture_blit(atlas, texture, [0.0, 0.0, 2.0, 1.0], [0.0; 2], [4.0, 2.0]);
        batch
    };
    let native = batch(&stock);
    assert!(native.blends.is_empty() && native.pictures.is_empty());
    gpu.prepare(&native);
    assert_eq!(
        gpu.draw(&native, 0.0, 0.0, true),
        (
            [
                colors[0], colors[1], [0; 4], [0; 4], [0; 4], [0; 4], [0; 4], [0; 4]
            ]
            .concat(),
            vec![255, 255, 0, 0, 0, 0, 0, 0]
        ),
    );
    gpu.hud.set_blit_shader(&gpu.device, Some(shader));
    assert!(gpu.hud.pack_blit.is_some());
    let replaced = batch(&atlas);
    assert_eq!(replaced.pictures.len(), 1);
    gpu.prepare(&replaced);
    // The two-pixel native crop is replaced, not painted over another time: the vertex stage
    // expands it to four pixels; the source's UVs now read all four colors on both rows.
    assert_eq!(
        gpu.draw(&replaced, 0.0, 0.0, true),
        ([colors, colors].as_flattened().concat(), vec![255; 8]),
    );

    // The draw-list path also supports a source extent independent of the output rectangle.
    // Source x = 1..2 in a nominal width of 4; the shader doubles those UVs to 0.5..1.
    let mut stretched = HudBatch::scratch([4, 2]);
    crate::screen_draw::paint(
        &mut stretched,
        &atlas,
        &[crate::screen_draw::Draw::Blit {
            texture: format!("textures/{texture}.png"),
            x: 0,
            y: 0,
            w: 2,
            h: 1,
            u: 1.0,
            v: 0.0,
            src: [1, 1],
            tex: [4, 2],
            color: -1,
        }],
    );
    gpu.prepare(&stretched);
    assert_eq!(
        gpu.draw(&stretched, 0.0, 0.0, true),
        (
            [colors[2], colors[2], colors[3], colors[3]]
                .repeat(2)
                .concat(),
            vec![255; 8]
        ),
    );
}

#[test]
fn gui_atlas_sprite_runs_the_pack_shader_with_stitched_uvs_and_corner_texels() {
    let _gpu = crate::gfx::test_gpu::lock();
    let stock = tempfile::tempdir().unwrap();
    let pack = tempfile::tempdir().unwrap();
    let atlases = pack.path().join("assets/minecraft/atlases");
    fs::create_dir_all(&atlases).unwrap();
    fs::write(
        atlases.join("gui.json"),
        r#"{"sources":[{"type":"directory","source":"gui/sprites","prefix":""}]}"#,
    )
    .unwrap();
    let gui = pack
        .path()
        .join("assets/minecraft/textures/gui/sprites/hud");
    fs::create_dir_all(&gui).unwrap();
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let blue = [0, 0, 255, 255];
    let yellow = [255, 255, 0, 255];
    let row = [red, red, green, green, blue, blue, yellow, yellow];
    let mut png = png::Encoder::new(fs::File::create(gui.join("hotbar.png")).unwrap(), 8, 2);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()
        .unwrap()
        .write_image_data([row, row].as_flattened().as_flattened())
        .unwrap();
    write_gui_fixture_shader(
        pack.path(),
        "position_tex_color",
        "#version 330\n\
         layout(std140) uniform Projection { mat4 ProjMat; };\n\
         layout(std140) uniform DynamicTransforms { mat4 ModelViewMat; };\n\
         uniform sampler2D Sampler0;\n\
         in vec3 Position; in vec4 Color; in vec2 UV0; out vec2 uv;\n\
         void main() {\n\
             int id = gl_VertexID % 4;\n\
             vec2 corner = vec2(id >= 2 ? 1 : -1, id == 1 || id == 2 ? 1 : -1);\n\
             ivec2 size = textureSize(Sampler0, 0);\n\
             vec4 marker = texelFetch(Sampler0, ivec2(UV0 * vec2(size) - 0.25 * corner), 0);\n\
             vec4 expected = vec4(1, id >= 2 ? 1 : 0, 0, 1);\n\
             if (Color.r < 0.5 && id >= 2) { expected = vec4(0, 1, 0, 1); }\n\
             vec2 p = Position.xy * 2.0;\n\
             if (size != ivec2(32) || marker != expected) { p.x += 16.0; }\n\
             uv = UV0; gl_Position = ProjMat * ModelViewMat * vec4(p, 0.0, 1.0);\n\
         }\n",
        "#version 330\n\
         uniform sampler2D Sampler0; in vec2 uv; out vec4 frag;\n\
         void main() { frag = texture(Sampler0, uv); }\n",
    );
    let atlas = HudAtlas::build_over(
        &crate::resource_source::ResourceSource::directory(pack.path().to_owned()),
        &crate::resource_source::ResourceSource::directory(stock.path().to_owned()),
    )
    .unwrap();
    assert!(atlas.blit_shader.is_some());
    let Some(mut gpu) = Gpu::with_pixels(atlas.width, atlas.height, &atlas.pixels()) else {
        return;
    };
    gpu.hud.install_atlas(&gpu.device, &atlas);
    assert!(gpu.hud.pack_blit.is_some());
    let batch = |region, color| {
        let mut batch = HudBatch::scratch([4, 2]);
        crate::hud_layout::paint(
            &mut batch,
            &atlas,
            &[crate::hud_layout::GuiDraw::Sprite {
                sprite: "hud/hotbar".into(),
                x: 0,
                y: 0,
                w: 2,
                h: 1,
                region,
                color,
                blend: crate::hud_layout::Blend::Textured,
            }],
        );
        batch
    };
    let full = batch(None, u32::MAX);
    gpu.prepare(&full);
    assert_eq!(
        gpu.draw(&full, 0.0, 0.0, true),
        ([red, green, blue, yellow].repeat(2).concat(), vec![255; 8]),
    );
    let partial = batch(Some([4, 1, 0, 0]), 0xff00_ffff);
    gpu.prepare(&partial);
    assert_eq!(
        gpu.draw(&partial, 0.0, 0.0, true),
        ([red, red, green, green].repeat(2).concat(), vec![255; 8]),
    );

    // The same extracted batch must still draw natively when the atlas finds no video memory (and
    // it isn't tried again each frame), or if compiling/installing the GPU program fails.
    gpu.hud.install_atlas(&gpu.device, &atlas);
    crate::gfx::frame_targets::NO_ROOM.set(1);
    for shader in [true, true, false] {
        if !shader {
            gpu.hud.set_blit_shader(&gpu.device, None);
        }
        gpu.prepare(&full);
        assert_eq!(crate::gfx::frame_targets::NO_ROOM.get(), 0);
        let (rgba, mask) = gpu.draw(&full, 0.0, 0.0, true);
        assert_eq!(mask, [255, 255, 0, 0, 0, 0, 0, 0]);
        assert!(rgba[..8].iter().any(|&component| component != 0));
    }
}

/// The shader's GUI atlas is uploaded when a sprite first draws, after the frame's animation
/// step: that first frame must show the sprite's current animation frame, padding included.
#[test]
fn an_animated_gui_sprite_shows_its_current_frame_when_the_pack_atlas_first_draws() {
    let _gpu = crate::gfx::test_gpu::lock();
    let stock = tempfile::tempdir().unwrap();
    let pack = tempfile::tempdir().unwrap();
    let atlases = pack.path().join("assets/minecraft/atlases");
    fs::create_dir_all(&atlases).unwrap();
    fs::write(
        atlases.join("gui.json"),
        r#"{"sources":[{"type":"directory","source":"gui/sprites","prefix":""}]}"#,
    )
    .unwrap();
    let gui = pack
        .path()
        .join("assets/minecraft/textures/gui/sprites/hud");
    fs::create_dir_all(&gui).unwrap();
    let (red, green) = ([255u8, 0, 0, 255], [0u8, 255, 0, 255]);
    let mut png = png::Encoder::new(fs::File::create(gui.join("hotbar.png")).unwrap(), 4, 4);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()
        .unwrap()
        .write_image_data(&[[red; 8], [green; 8]].concat().concat())
        .unwrap();
    fs::write(
        gui.join("hotbar.png.mcmeta"),
        r#"{"animation":{"frametime":1,"width":4,"height":2}}"#,
    )
    .unwrap();
    write_gui_fixture_shader(
        pack.path(),
        "position_tex_color",
        "#version 330\n\
         layout(std140) uniform Projection { mat4 ProjMat; };\n\
         layout(std140) uniform DynamicTransforms { mat4 ModelViewMat; };\n\
         in vec3 Position; in vec4 Color; in vec2 UV0; out vec2 uv;\n\
         void main() { uv = UV0; gl_Position = ProjMat * ModelViewMat * vec4(Position, 1.0); }\n",
        // One texel left of the sprite too: the padding must follow the animation.
        "#version 330\n\
         uniform sampler2D Sampler0; in vec2 uv; out vec4 frag;\n\
         void main() {\n\
             vec2 texel = 1.0 / vec2(textureSize(Sampler0, 0));\n\
             frag = 0.5 * (texture(Sampler0, uv) + texture(Sampler0, uv - vec2(texel.x, 0.0)));\n\
         }\n",
    );
    let atlas = HudAtlas::build_over(
        &crate::resource_source::ResourceSource::directory(pack.path().to_owned()),
        &crate::resource_source::ResourceSource::directory(stock.path().to_owned()),
    )
    .unwrap();
    let Some(mut gpu) = Gpu::with_pixels(atlas.width, atlas.height, &atlas.pixels()) else {
        return;
    };
    gpu.hud.install_atlas(&gpu.device, &atlas);
    let mut batch = HudBatch::scratch([4, 2]);
    crate::hud_layout::paint(
        &mut batch,
        &atlas,
        &[crate::hud_layout::GuiDraw::Sprite {
            sprite: "hud/hotbar".into(),
            x: 0,
            y: 0,
            w: 4,
            h: 2,
            region: None,
            color: u32::MAX,
            blend: crate::hud_layout::Blend::Textured,
        }],
    );
    // The frame keeps its own shape, which the shared atlas squares.
    let (rect, _) = &atlas.pack_sprite_atlas.as_ref().unwrap().animated[0];
    assert_eq!(rect.texels((32, 32)), (4, 2));
    for (tick, want) in [(1, green), (2, red), (3, green)] {
        gpu.hud.pack_sprite_animation.as_mut().unwrap().clock = Some(pack_sprites::Clock {
            tick,
            day_time: 0,
            screen_time: 0,
            weather: 0.0,
        });
        gpu.prepare(&batch);
        let (rgba, _) = gpu.draw(&batch, 0.0, 0.0, true);
        assert_eq!(rgba, want.repeat(8), "tick {tick}");
    }
}

/// #29971: vanilla can't compile a `core/gui` in an older version's style, one stage of it or both,
/// so the boxes draw natively. `core/text` in the same style still runs.
#[test]
fn a_core_gui_vanilla_refuses_leaves_the_boxes_native() {
    const OLD_VERTEX: &str = "#version 330\n\
         in vec3 Position; in vec4 Color; out vec4 shade;\n\
         void main() { shade = Color; gl_Position = vec4(Position, 1.0); }\n";
    const OLD_FRAGMENT: &str = "#version 330\n\
         in vec4 shade; out vec4 frag;\n\
         void main() { frag = shade; }\n";
    let stock = tempfile::tempdir().unwrap();
    write_gui_fixture_shader(
        stock.path(),
        "gui",
        "#version 330\n\
         #extension GL_ARB_separate_shader_objects : require\n\
         layout(location = 0) in vec3 Position; layout(location = 1) in vec4 Color;\n\
         layout(location = 0) out vec4 shade;\n\
         void main() { shade = Color; gl_Position = vec4(Position, 1.0); }\n",
        "",
    );
    for both in [false, true] {
        let pack = tempfile::tempdir().unwrap();
        for name in ["gui", "text"] {
            write_gui_fixture_shader(pack.path(), name, OLD_VERTEX, OLD_FRAGMENT);
        }
        if !both {
            let vertex = "assets/minecraft/shaders/core/gui.vsh";
            fs::remove_file(pack.path().join(vertex)).unwrap();
        }
        let atlas = HudAtlas::build_over(
            &crate::resource_source::ResourceSource::directory(pack.path().to_owned()),
            &crate::resource_source::ResourceSource::directory(stock.path().to_owned()),
        )
        .unwrap();
        assert!(atlas.gui_shader.is_none(), "both stages: {both}");
        assert!(atlas.text_shaders.gui.is_some());
    }
}

/// Installing a `HudAtlas` wires its pack core GUI shaders (`position_tex_color`, `gui`, `text`)
/// alongside its sprite animations so startup menus draw with the pack's shaders before the world
/// renderer handoff.
#[test]
fn installing_a_hud_atlas_enables_its_pack_core_gui_shaders() {
    let _gpu = crate::gfx::test_gpu::lock();
    let base = tempfile::tempdir().unwrap();
    let bg_path = base
        .path()
        .join("assets/minecraft/textures/gui/menu_background.png");
    std::fs::create_dir_all(bg_path.parent().unwrap()).unwrap();
    let mut bg = png::Encoder::new(std::fs::File::create(&bg_path).unwrap(), 1, 1);
    bg.set_color(png::ColorType::Rgba);
    bg.set_depth(png::BitDepth::Eight);
    bg.write_header()
        .unwrap()
        .write_image_data(&[0, 255, 0, 255])
        .unwrap();
    let source = crate::resource_source::ResourceSource::directory(base.path().to_owned());

    let pack = tempfile::tempdir().unwrap();
    let pack_bg_path = pack
        .path()
        .join("assets/minecraft/textures/gui/menu_background.png");
    std::fs::create_dir_all(pack_bg_path.parent().unwrap()).unwrap();
    std::fs::copy(&bg_path, &pack_bg_path).unwrap();
    write_gui_fixture_shader(
        pack.path(),
        "position_tex_color",
        "#version 330\n\
         layout(std140) uniform Projection { mat4 ProjMat; };\n\
         layout(std140) uniform DynamicTransforms { mat4 ModelViewMat; };\n\
         in vec3 Position; in vec4 Color; in vec2 UV0;\n\
         void main() { gl_Position = ProjMat * ModelViewMat * vec4(Position, 1.0); }\n",
        "#version 330\n\
         uniform sampler2D Sampler0; out vec4 frag;\n\
         void main() { vec4 s = texture(Sampler0, vec2(0.5)); frag = vec4(s.g, 0.0, s.a, 1.0); }\n",
    );
    write_gui_fixture_shader(
        pack.path(),
        "gui",
        "#version 330\n\
         #extension GL_ARB_separate_shader_objects : require\n\
         layout(std140) uniform Projection { mat4 ProjMat; };\n\
         layout(std140) uniform DynamicTransforms { mat4 ModelViewMat; };\n\
         layout(location = 0) in vec3 Position; layout(location = 1) in vec4 Color;\n\
         void main() { gl_Position = ProjMat * ModelViewMat * vec4(Position, 1.0); }\n",
        "#version 330\n\
         #extension GL_ARB_separate_shader_objects : require\n\
         layout(location = 0) out vec4 frag;\n\
         void main() { frag = vec4(0.0, 0.0, 1.0, 1.0); }\n",
    );
    write_gui_fixture_shader(
        pack.path(),
        "text",
        "#version 330\n\
         layout(std140) uniform Projection { mat4 ProjMat; };\n\
         layout(std140) uniform DynamicTransforms { mat4 ModelViewMat; };\n\
         in vec3 Position; in vec4 Color; in vec2 UV0;\n\
         void main() { gl_Position = ProjMat * ModelViewMat * vec4(Position, 1.0); }\n",
        "#version 330\n\
         uniform sampler2D Sampler0; out vec4 frag;\n\
         void main() { frag = texture(Sampler0, vec2(0.5)); }\n",
    );

    let atlas = HudAtlas::build_over(
        &crate::resource_source::ResourceSource::directory(pack.path().to_owned()),
        &source,
    )
    .unwrap();
    assert!(atlas.blit_shader.is_some());
    assert!(atlas.gui_shader.is_some());
    assert!(atlas.text_shaders.gui.is_some());

    let Some(mut gpu) = Gpu::with_pixels(atlas.width, atlas.height, &atlas.pixels()) else {
        return;
    };
    gpu.hud.install_atlas(&gpu.device, &atlas);

    // Menu background must use the pack's `position_tex_color` shader (magenta), not native tiles (green).
    let mut bg_batch = HudBatch::scratch([4, 2]);
    crate::ui::menu_background(&mut bg_batch, &atlas, 0.0, 0.0, 4.0, 2.0, false);
    gpu.prepare(&bg_batch);
    let (bg_pixels, _) = gpu.draw(&bg_batch, 0.0, 0.0, true);
    assert!(
        bg_pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [255, 0, 255, 255]),
        "expected pack position_tex_color output, got {bg_pixels:?}"
    );

    // GUI fills must use the pack's `core/gui` shader (blue), not the native fill (red).
    let mut fill_batch = HudBatch::scratch([4, 2]);
    fill_batch.fill(&atlas, 0.0, 0.0, 4.0, 2.0, rgba(255, 0, 0, 255));
    gpu.prepare(&fill_batch);
    let (fill_pixels, _) = gpu.draw(&fill_batch, 0.0, 0.0, true);
    assert!(
        fill_pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [0, 0, 255, 255]),
        "expected pack core/gui output, got {fill_pixels:?}"
    );

    assert!(gpu.hud.pack_text.is_some());
    assert!(gpu.hud.font_pages().is_some());
}
