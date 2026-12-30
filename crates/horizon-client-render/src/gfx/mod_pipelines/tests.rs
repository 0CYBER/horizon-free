use super::*;
use crate::gfx::world_primitives::{self, STAGES, WorldPrimitives};
use glam::Vec3;
use mod_api::{Identifier, RenderPipeline};

const SIZE: u32 = 64;
/// The frame before any quad: a quarter grey, stored as 64 in 8 bits.
const CLEAR: f64 = 64.0 / 255.0;

const PASS: &str =
    "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return input.color; }";
const HALF: &str = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return vec4<f32>(vec3<f32>(0.5), 1.0); }";
const INPUTS: &str = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return vec4<f32>(step(0.5, input.uv.x), frame.time, step(0.5, input.uv.y), 1.0);
}";

fn quad_batch<'a>(
    set: &'a Pipelines,
    vertices: &'a [PipelineVertex],
    runs: &'a [PipelineRun],
) -> Batch<'a> {
    Batch {
        set: Some(set),
        vertices,
        runs,
        ..Default::default()
    }
}

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    crate::gfx::test_gpu::optional_device().map(|(_, device, queue)| (device, queue))
}

/// The load of `generation` with one optional pipeline for each shader, in slot order.
fn load(generation: u64, shaders: &[(&str, PipelineBlend, WorldDepth)]) -> Pipelines {
    let registered: Vec<_> = (0..shaders.len())
        .map(|slot| {
            let id = Identifier::parse(&format!("test:p{slot}")).unwrap();
            RenderPipeline::new(id.clone(), id, shaders[slot].1, shaders[slot].2).optional()
        })
        .collect();
    Pipelines::build(&registered, generation, |file| {
        let slot: usize = file
            .strip_prefix("assets/test/shaders/pipeline/p")
            .and_then(|rest| rest.strip_suffix(".wgsl"))
            .unwrap()
            .parse()
            .unwrap();
        Ok(shaders[slot].0.to_owned())
    })
    .unwrap()
}

thread_local! {
    /// A translation the projection carries, as the view bob's: its rays start there,
    /// off the camera.
    static BOB: std::cell::Cell<Vec3> = const { std::cell::Cell::new(Vec3::ZERO) };
}

fn view_proj() -> Mat4 {
    crate::gfx::world_projection(70.0, 1.0, 512.0) * Mat4::from_translation(BOB.get())
}

/// A quad facing the camera `z` blocks ahead of it, over the pixels `x0..x1`, `y0..y1` of
/// the frame (y down), its texture coordinates spanning 0 to 1 and `color` as stored bytes.
fn quad([x0, y0, x1, y1]: [f32; 4], z: f32, color: [u8; 4]) -> [PipelineVertex; 4] {
    let depth = view_proj().project_point3(Vec3::new(0.0, 0.0, -z)).z;
    let inverse = view_proj().inverse();
    let at = |x: f32, y: f32, uv: [f32; 2]| PipelineVertex {
        pos: inverse
            .project_point3(Vec3::new(
                x / SIZE as f32 * 2.0 - 1.0,
                1.0 - y / SIZE as f32 * 2.0,
                depth,
            ))
            .to_array(),
        uv,
        color: u32::from_le_bytes(color),
    };
    [
        at(x0, y0, [0.0, 0.0]),
        at(x0, y1, [0.0, 1.0]),
        at(x1, y1, [1.0, 1.0]),
        at(x1, y0, [1.0, 0.0]),
    ]
}

/// The depth of a wall 5 blocks ahead, as the frame stores it.
fn wall() -> f32 {
    view_proj().project_point3(Vec3::new(0.0, 0.0, -5.0)).z
}

/// Draws `batch`'s stages up to `last` over the cleared frame of `format`, behind a wall
/// 5 blocks ahead, and reads the frame back as RGBA floats.
fn render(
    gpu: &(wgpu::Device, wgpu::Queue),
    primitives: &mut WorldPrimitives,
    format: wgpu::TextureFormat,
    batch: Batch<'_>,
    last: usize,
) -> impl Fn(u32, u32) -> [f32; 4] + use<> {
    render_over(gpu, primitives, format, batch, last, wall())
}

/// [`render`] over a world whose depth is `ground` everywhere, as a frame draws it: the
/// first stage, then the scene depth's copy where `AfterOpaqueBlocks` draws, then the rest
/// in a pass that loads both targets.
fn render_over(
    (device, queue): &(wgpu::Device, wgpu::Queue),
    primitives: &mut WorldPrimitives,
    format: wgpu::TextureFormat,
    batch: Batch<'_>,
    last: usize,
    ground: f32,
) -> impl Fn(u32, u32) -> [f32; 4] + use<> {
    let texture = |size: u32, format, usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };
    let color = texture(
        SIZE,
        format,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let depth = texture(
        SIZE,
        wgpu::TextureFormat::Depth32Float,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let atlas = texture(
        1,
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureUsages::TEXTURE_BINDING,
    );
    if let Some(set) = batch.set {
        primitives
            .pipelines
            .build(device, set, None)
            .unwrap()
            .publish();
    }
    let drawn = primitives.prepare(
        device,
        &mut |buffer, offset, bytes| queue.write_buffer(buffer, offset, bytes),
        &world_primitives::Batch {
            pipelines: batch,
            ..Default::default()
        },
        view_proj(),
        [SIZE, SIZE],
        &atlas.create_view(&Default::default()),
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    let color_view = color.create_view(&Default::default());
    let depth_view = depth.create_view(&Default::default());
    let pass = |encoder: &mut wgpu::CommandEncoder, clear: bool| {
        encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if clear {
                            wgpu::LoadOp::Clear(wgpu::Color {
                                r: CLEAR,
                                g: CLEAR,
                                b: CLEAR,
                                a: 1.0,
                            })
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: if clear {
                            wgpu::LoadOp::Clear(ground)
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            })
            .forget_lifetime()
    };
    let mut next = 0;
    let mut first = pass(&mut encoder, true);
    if drawn {
        primitives.draw_through(&mut first, &mut next, 0);
    }
    drop(first);
    primitives
        .pipelines
        .copy_scene_depth(device, &mut encoder, &depth);
    let mut rest = pass(&mut encoder, false);
    if drawn {
        primitives.draw_through(&mut rest, &mut next, last);
    }
    drop(rest);
    let float = format == wgpu::TextureFormat::Rgba16Float;
    let texel = if float { 8 } else { 4 };
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(SIZE * SIZE * texel),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        color.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIZE * texel),
                rows_per_image: None,
            },
        },
        color.size(),
    );
    queue.submit([encoder.finish()]);
    readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = readback.slice(..).get_mapped_range().unwrap().to_vec();
    move |x: u32, y: u32| {
        let i = ((y * SIZE + x) * texel) as usize;
        std::array::from_fn(|channel| {
            if float {
                let at = i + channel * 2;
                half::f16::from_le_bytes([bytes[at], bytes[at + 1]]).to_f32()
            } else {
                f32::from(bytes[i + channel])
            }
        })
    }
}

fn assert_near(got: [f32; 4], expected: [f32; 4], tolerance: f32, what: &str) {
    assert!(
        got.iter()
            .zip(expected)
            .all(|(got, expected)| (got - expected).abs() <= tolerance),
        "{what}: got {got:?}, expected {expected:?}"
    );
}

fn optional_pipeline() -> Pipelines {
    load(
        41,
        &[(PASS, PipelineBlend::Translucent, WorldDepth::Tested)],
    )
}

#[test]
fn gpu_validation_failure_is_contained_and_invalidates_handle() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, _)) = device() else {
        return;
    };
    let set = optional_pipeline();
    let id = Identifier::parse("test:p0").unwrap();
    let handle = set.resolve(&id).unwrap();
    let renderer = ModPipelines::new(&device, wgpu::TextureFormat::Rgba8Unorm);
    let mut broken = set.built()[0].clone().unwrap();
    broken.owner = "owning_mod".into();
    assert_eq!(
        gpu_refusal(&broken, "compiler refusal"),
        "render pipeline test:p0 from mod owning_mod refused by the GPU: compiler refusal"
    );
    broken.shader = BuiltShader::Wgsl("not wgsl".into());
    assert!(renderer.pipeline(&device, &broken, &[], None).is_err());
    assert!(set.invalidate(0));
    assert_eq!(set.resolve(&id), Err(mod_api::RenderPipelineError::Invalid));
    assert_eq!(set.slot(handle), Err(mod_api::RenderPipelineError::Invalid));
}

#[test]
fn optional_gpu_refusal_is_published_only_once() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, _)) = device() else {
        return;
    };
    let set = optional_pipeline();
    let id = Identifier::parse("test:p0").unwrap();
    let handle = set.resolve(&id).unwrap();
    let mut renderer = ModPipelines::new(&device, wgpu::TextureFormat::Rgba8Unorm);
    let updates = renderer
        .build_with(&set, |_, _, _| Err("injected refusal".into()))
        .unwrap();
    assert_eq!(set.slot(handle), Ok(0), "the previous renderer still draws");
    updates.publish();
    assert_eq!(renderer.generation, 41);
    assert!(renderer.pipelines[0].is_none());
    assert_eq!(set.slot(handle), Err(mod_api::RenderPipelineError::Invalid));
    assert!(!set.invalidate(0));
    renderer
        .build_with(&set, |_, _, _| panic!("already compiled"))
        .unwrap()
        .publish();
}

#[test]
fn a_later_successful_build_makes_a_refused_slot_usable_again() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, _)) = device() else {
        return;
    };
    let set = optional_pipeline();
    let id = Identifier::parse("test:p0").unwrap();
    let handle = set.resolve(&id).unwrap();
    let mut refusing = ModPipelines::new(&device, wgpu::TextureFormat::Rgba8Unorm);
    refusing
        .build_with(&set, |_, _, _| Err("injected refusal".into()))
        .unwrap()
        .publish();
    assert_eq!(set.slot(handle), Err(mod_api::RenderPipelineError::Invalid));
    let mut recovered = ModPipelines::new(&device, wgpu::TextureFormat::Rgba8Unorm);
    recovered.build(&device, &set, None).unwrap().publish();
    assert!(recovered.pipelines[0].is_some());
    assert_eq!(set.slot(handle), Ok(0));
    assert!(set.resolve(&id).is_ok());
}

#[test]
fn required_gpu_failure_does_not_publish_and_mixed_success_does() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, _)) = device() else {
        return;
    };
    let set = optional_pipeline();
    let mut renderer = ModPipelines::new(&device, wgpu::TextureFormat::Rgba8Unorm);
    renderer.build(&device, &set, None).unwrap().publish();
    let shaders = [
        (PASS, PipelineBlend::Translucent, WorldDepth::Tested),
        (PASS, PipelineBlend::Translucent, WorldDepth::Tested),
    ];
    let mut registered: Vec<_> = (0..shaders.len())
        .map(|slot| {
            let id = Identifier::parse(&format!("test:p{slot}")).unwrap();
            RenderPipeline::new(id.clone(), id, shaders[slot].1, shaders[slot].2).optional()
        })
        .collect();
    registered[0].optional = false;
    let next = Pipelines::build(&registered, 42, |_| Ok(PASS.to_owned())).unwrap();
    let id = Identifier::parse("test:p0").unwrap();
    let handle = next.resolve(&id).unwrap();
    let error = renderer
        .build_with(&next, |_, _, _| Err("injected refusal".into()))
        .unwrap_err();
    assert_eq!(
        error,
        "required render pipeline test:p0 from mod  refused by the GPU: injected refusal"
    );
    assert_eq!(renderer.generation, 41);
    assert_eq!(renderer.pipelines.len(), 1);
    assert_eq!(next.slot(handle), Ok(0));
    assert!(next.resolve(&Identifier::parse("test:p1").unwrap()).is_ok());
    renderer.build(&device, &next, None).unwrap().publish();
    assert_eq!(renderer.generation, 42);
    assert_eq!(renderer.pipelines.len(), 2);
    assert!(renderer.pipelines.iter().all(Option::is_some));
}

#[test]
fn depth_bias_moves_direct_quads_in_reversed_depth_and_reloads_by_slot() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
    // Left to right: just behind the wall, just in front, receding from the wall,
    // and a through-walls draw behind it. The slope term alone can move the ramp.
    let strip = |x, z| quad([x, 0., x + 16., 64.], z, [255; 4]);
    let mut ramp = strip(32., 5.);
    ramp[2..].copy_from_slice(&strip(32., 6.)[2..]);
    let vertices = [
        strip(0., 5.000_01),
        strip(16., 4.999_99),
        ramp,
        strip(48., 6.),
    ]
    .concat();
    let runs = [0, 1, 2, 3].map(|slot| PipelineRun {
        slot,
        stage: 1,
        quads: 1,
        screen: false,
    });
    for (generation, biased) in [(1, true), (2, false)] {
        let registered = [(0., -128), (0., 128), (-1., 0), (0., 128)]
            .into_iter()
            .enumerate()
            .map(|(slot, (factor, units))| {
                let depth = if slot == 3 {
                    WorldDepth::ThroughWalls
                } else {
                    WorldDepth::Tested
                };
                let pipeline = RenderPipeline::new(
                    Identifier::parse(&format!("test:strip{slot}")).unwrap(),
                    Identifier::parse("test:shared").unwrap(),
                    PipelineBlend::Translucent,
                    depth,
                );
                if biased {
                    pipeline.depth_bias(mod_api::PipelineDepthBias::new(factor, units).unwrap())
                } else {
                    pipeline
                }
            })
            .collect::<Vec<_>>();
        let set = Pipelines::build(&registered, generation, |_| Ok(PASS.into())).unwrap();
        let at = render(
            &gpu,
            &mut primitives,
            format,
            quad_batch(&set, &vertices, &runs),
            1,
        );
        let visible = [8, 24, 32, 33, 56].map(|x| at(x, 32)[0] > 128.);
        assert_eq!(visible, [biased, !biased, biased, false, true]);
    }
}

/// One frame with every part of a pipeline's contract in its own corner. Expected bytes
/// are vanilla's 2.2 encoding worked out by hand: linear 0.5 is 0.5^(1/2.2) = 0.7297,
/// stored as 186.
#[test]
fn pipelines_convert_colour_both_ways_and_keep_their_blend_depth_and_stage() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    use PipelineBlend::{Additive, Translucent};
    use WorldDepth::{Tested, ThroughWalls};
    let set = load(
        3,
        &[
            (PASS, Translucent, Tested),
            (HALF, Translucent, ThroughWalls),
            // Refused by the load: the pipelines after it still draw.
            ("fn nothing() {}", Translucent, Tested),
            (HALF, Additive, Tested),
            (INPUTS, Translucent, Tested),
        ],
    );
    assert!(set.built()[2].is_none());
    let grey = [128, 128, 128, 255];
    let white = [255; 4];
    let vertices = [
        // Top left: a grey quad returned as it came, in front of the wall and behind it.
        quad([0.0, 0.0, 16.0, 32.0], 2.0, grey),
        quad([16.0, 0.0, 32.0, 32.0], 10.0, grey),
        // Top right: linear 0.5 through walls, at a later stage.
        quad([32.0, 0.0, 64.0, 32.0], 10.0, white),
        // Bottom left: linear 0.5 added to the frame.
        quad([0.0, 32.0, 32.0, 64.0], 2.0, white),
        // Bottom right: the texture coordinate and the frame's time.
        quad([32.0, 32.0, 64.0, 64.0], 2.0, white),
    ]
    .concat();
    let run = |slot, stage, quads| PipelineRun {
        slot,
        stage,
        quads,
        screen: false,
    };
    let runs = [run(0, 0, 2), run(1, 2, 1), run(3, 0, 1), run(4, 0, 1)];
    let batch = Batch {
        set: Some(&set),
        vertices: &vertices,
        runs: &runs,
        time: 1.0,
        ..Default::default()
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));

    let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
    let clear = [64.0, 64.0, 64.0, 255.0];
    assert_near(
        at(8, 16),
        [128.0, 128.0, 128.0, 255.0],
        1.0,
        "decoded on the way in and encoded on the way out, a colour comes back as it was",
    );
    assert_near(
        at(24, 16),
        clear,
        0.0,
        "depth tested: hidden behind the wall",
    );
    assert_near(
        at(48, 16),
        [186.0, 186.0, 186.0, 255.0],
        1.0,
        "linear 0.5 through walls",
    );
    assert_near(
        at(16, 48),
        [250.0, 250.0, 250.0, 255.0],
        1.0,
        "additive: 186 over the frame's 64",
    );
    assert_near(
        at(40, 40),
        [0.0, 255.0, 0.0, 255.0],
        0.0,
        "the quad's first quarter: uv under 0.5, time 1",
    );
    assert_near(
        at(56, 56),
        [255.0, 255.0, 255.0, 255.0],
        0.0,
        "the quad's last quarter: uv over 0.5",
    );

    // Only the first stage: the later stage's quad is not drawn yet.
    let at = render(&gpu, &mut primitives, format, batch, 0);
    assert_near(
        at(48, 16),
        clear,
        0.0,
        "a later stage's quad waits for its stage",
    );
    assert_near(
        at(8, 16),
        [128.0, 128.0, 128.0, 255.0],
        1.0,
        "the first stage draws",
    );
}

/// In a float frame light above white survives, stored as vanilla encodes it (linear 2.0
/// is 2^(1/2.2) = 1.37035), and a new load's shader replaces the old one's pipeline.
#[test]
fn a_float_frame_keeps_light_above_white_and_a_reload_builds_the_new_shader() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let bright = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return vec4<f32>(2.0, 1.0, 0.0, 1.0); }";
    let green = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return vec4<f32>(0.0, 1.0, 0.0, 1.0); }";
    let state = (PipelineBlend::Translucent, WorldDepth::Tested);
    let vertices = quad([0.0, 0.0, 64.0, 64.0], 2.0, [255; 4]);
    let runs = [PipelineRun {
        slot: 0,
        stage: 4,
        quads: 1,
        screen: false,
    }];
    let format = wgpu::TextureFormat::Rgba16Float;
    let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
    let mut draw = |set: &Pipelines| {
        let batch = quad_batch(set, &vertices, &runs);
        render(&gpu, &mut primitives, format, batch, STAGES - 1)(32, 32)
    };

    let before = load(1, &[(bright, state.0, state.1)]);
    assert_near(
        draw(&before),
        [1.37035, 1.0, 0.0, 1.0],
        0.002,
        "linear 2.0 in a float frame",
    );
    let after = load(2, &[(green, state.0, state.1)]);
    assert_near(
        draw(&after),
        [0.0, 1.0, 0.0, 1.0],
        0.002,
        "the reloaded shader",
    );
}

/// A textured pipeline samples a 2x1 sprite's two texels across its quad, and one naming
/// half the atlas samples only that sprite's part, repeating it past 1. A sprite the
/// atlas lacks refuses the optional pipeline, and an untextured one in the same load still
/// draws as before. Expected bytes: stored red and green stay 255 through decode and encode.
#[test]
fn textured_pipelines_sample_their_file_or_their_sprite() {
    use mod_api::PipelineTexture;
    use wgpu::util::DeviceExt;
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let (device, queue) = (&gpu.0, &gpu.1);
    let sample = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return pipeline_texture(input.uv); }";
    let id = |slot: usize| Identifier::parse(&format!("test:p{slot}")).unwrap();
    let state = (PipelineBlend::Translucent, WorldDepth::Tested);
    let pipeline = |slot| RenderPipeline::new(id(slot), id(slot), state.0, state.1).optional();
    let registered = [
        // A 2x1 sprite, the whole atlas: red on the left, green on the right.
        pipeline(0).textured(PipelineTexture::Sprite(id(0))),
        // The atlas's right half, green.
        pipeline(1).textured(PipelineTexture::Sprite(id(1))),
        pipeline(2).textured(PipelineTexture::Sprite(
            Identifier::parse("test:none").unwrap(),
        )),
        pipeline(3),
        pipeline(4)
            .vertex_shader(id(4))
            .textured(PipelineTexture::Sprite(id(1))),
        pipeline(5).vertex_shader(id(5)),
    ];
    let red_green = vec![255, 0, 0, 255, 0, 255, 0, 255];
    let set = Pipelines::build(&registered, 7, |file| {
        Ok(if file.ends_with(".vsh") {
            "#version 330\n#if 0\nlayout(std140) uniform Extra { vec4 unused; };\n#endif\nlayout(std140) uniform Projection { mat4 ProjMat; };\nlayout(std140) uniform DynamicTransforms { mat4 ModelViewMat; mat4 TextureMat; vec4 ColorModulator; vec3 ModelOffset; };\nin vec3 Position;\nin vec4 Color;\nout vec4 tint;\nvoid main() { tint = Color; gl_Position = ProjMat * ModelViewMat * vec4(Position, 1.0); }"
        } else if file.ends_with("p4.fsh") {
            "#version 330\nuniform sampler2D Sampler0;\n#include <horizon:pipeline_sprite.glsl>\nin vec4 tint;\nout vec4 color;\nvoid main() { color = tint * sampleSprite(vec2(0.1)); }"
        } else if file.ends_with("p5.fsh") {
            "#version 330\nlayout(std140) uniform Globals { ivec3 CameraBlockPos; float GlintAlpha; vec3 CameraOffset; float GameTime; vec2 ScreenSize; int MenuBlurRadius; int UseRgss; };\nlayout(std140) uniform Fog { vec4 FogColor; float FogEnvironmentalStart; };\nin vec4 tint;\nout vec4 color;\nvoid main() { color = vec4(GameTime, tint.g, FogColor.b, 1.0); }"
        } else if file.ends_with("p3.wgsl") {
            PASS
        } else {
            sample
        }
        .to_owned())
    })
    .unwrap();
    let atlas = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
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
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &red_green,
    );
    let atlas = atlas.create_view(&Default::default());
    let sprite = |name: &str| match name {
        "test:p0" => Some([0.0, 0.0, 1.0, 1.0]),
        "test:p1" => Some([0.5, 0.0, 1.0, 1.0]),
        _ => None,
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut primitives = WorldPrimitives::new(device, (format, false));
    let sources = TextureSources {
        atlas: &atlas,
        sprite: &sprite,
    };
    primitives
        .pipelines
        .build(device, &set, Some(sources))
        .unwrap()
        .publish();
    assert_eq!(
        set.resolve(&id(2)),
        Err(mod_api::RenderPipelineError::Invalid),
        "a sprite the atlas lacks"
    );
    assert!(matches!(
        primitives.pipelines.pipelines[0].as_ref().unwrap().binding,
        BindingKind::Wgsl {
            resources: Some(_),
            ..
        }
    ));
    assert!(matches!(
        primitives.pipelines.pipelines[3].as_ref().unwrap().binding,
        BindingKind::Wgsl {
            resources: None,
            ..
        }
    ));
    let mut vertices = Vec::new();
    for (row, slot) in [(0.0, 0), (16.0, 1), (32.0, 3)] {
        let mut quad = quad([0.0, row, 64.0, row + 16.0], 2.0, [255, 255, 255, 255]);
        if slot == 1 {
            // Twice across: the sprite repeats.
            quad.iter_mut().for_each(|v| v.uv[0] *= 2.0);
        }
        vertices.extend(quad);
    }
    let pack = crate::gfx::core_text::PackBlocks {
        globals: crate::post_chain::Globals {
            game_time: 0.5,
            ..Default::default()
        }
        .bytes([SIZE, SIZE], 0),
        fog: [0.0; 6],
        text_frame: [0.0; 3],
    };
    let view = crate::gfx::View {
        view: Mat4::from_translation(Vec3::new(0.0, 0.0, 1.0)),
        projection: crate::gfx::world_projection(70.0, 1.0, 512.0),
        aspect: 1.0,
        tan_half_fov: (70.0f32.to_radians() * 0.5).tan(),
    };
    primitives.set_core_blocks(
        &pack,
        &view,
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        [0.0, 0.0, 0.25, 1.0],
    );
    for left in [0.0, 32.0] {
        let mut glsl = quad([left, 48.0, left + 32.0, 64.0], 2.0, [128, 128, 128, 255]);
        // Offset in world space so only a live `ModelViewMat` (+1 on Z) + `ProjMat` lands on the quad.
        for vertex in &mut glsl {
            vertex.pos[2] -= 1.0;
        }
        vertices.extend(glsl);
    }
    let runs = [0, 1, 3, 4, 5].map(|slot| PipelineRun {
        slot,
        stage: 4,
        quads: 1,
        screen: false,
    });
    let pixel = render(
        &gpu,
        &mut primitives,
        format,
        quad_batch(&set, &vertices, &runs),
        STAGES - 1,
    );
    let (red, green) = ([255.0, 0.0, 0.0, 255.0], [0.0, 255.0, 0.0, 255.0]);
    assert_near(pixel(8, 8), red, 1.0, "the 2x1 sprite's left texel");
    assert_near(pixel(56, 8), green, 1.0, "the 2x1 sprite's right texel");
    assert_near(pixel(8, 24), green, 1.0, "the sprite, not the atlas's red");
    assert_near(pixel(40, 24), green, 1.0, "the sprite repeated");
    assert_near(pixel(8, 40), [255.0; 4], 1.0, "the untextured pipeline");
    assert_near(
        pixel(8, 56),
        [0.0, 128.0, 0.0, 255.0],
        1.0,
        "GLSL sprite after an inactive block",
    );
    assert_near(
        pixel(48, 56),
        [186.0, 128.0, 136.0, 255.0],
        1.0,
        "GLSL core uniforms (Globals/Fog/ProjMat/ModelViewMat) and vertex tint",
    );
}

#[test]
fn pack_clip_matrix_inverts_y_and_reverses_depth_for_shader_packs() {
    let proj = crate::gfx::world_projection(70.0, 16.0 / 9.0, 256.0);
    let adapted = pack_clip_matrix(proj);
    let p = glam::Vec4::new(1.5, 2.25, -5.0, 1.0);
    let world_clip = proj * p;
    let pack_clip = adapted * p;
    assert!((pack_clip.x - world_clip.x).abs() < 1e-5);
    assert!((pack_clip.y + world_clip.y).abs() < 1e-5);
    assert!((pack_clip.w - world_clip.w).abs() < 1e-5);
    let world_z = world_clip.z / world_clip.w;
    let pack_z = pack_clip.z / pack_clip.w;
    assert!(((1.0 - world_z) - pack_z).abs() < 1e-5);
}

/// The frame's light as a float frame stores it: vanilla's 2.2 encoding.
fn stored(linear: f32) -> f32 {
    linear.powf(1.0 / 2.2)
}

include!("depth_and_screen_tests.rs");
