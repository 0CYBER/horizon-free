use super::*;
use crate::gfx::oit;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let adapter = crate::gfx::test_gpu::adapter()?;
    crate::gfx::test_gpu::request_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_features: crate::gfx::oit::features(&adapter)
                | (adapter.features() & wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES),
            ..Default::default()
        },
    )
}

#[test]
fn a_pack_text_shader_reads_the_light_as_vanilla_does() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device() else {
        eprintln!("no GPU: skipping");
        return;
    };
    let vsh = "#version 330\n#extension GL_ARB_separate_shader_objects : require\n\
        layout(location = 0) in vec3 Position;\nlayout(location = 1) in vec4 Color;\n\
        layout(location = 2) in vec2 UV0;\nlayout(location = 3) in ivec2 UV2;\n\
        layout(location = 0) flat out ivec2 light;\n\
        void main() { gl_Position = vec4(Position, 1.0); light = UV2; }\n";
    let fsh = "#version 330\n#extension GL_ARB_separate_shader_objects : require\n\
        layout(location = 0) flat in ivec2 light;\nlayout(location = 0) out vec4 fragColor;\n\
        void main() { fragColor = vec4(vec2(light) / 255.0, 0.0, 1.0); }\n";
    let program =
        crate::core_shader::translate_core(vsh, fsh, &[], &|_| None, &WORLD_GLUE).unwrap();
    const SIZE: u32 = 64;
    let texture = |format, usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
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
    let binding = wgpu::TextureUsages::TEXTURE_BINDING;
    let atlas = texture(wgpu::TextureFormat::Rgba8Unorm, binding).create_view(&Default::default());
    let sampler = device.create_sampler(&Default::default());
    let text = CoreText::new(
        &device,
        wgpu::TextureFormat::Rgba8Unorm,
        &TextShaders {
            world: Some(Arc::new(program)),
            ..Default::default()
        },
    )
    .expect("the pack's pipeline");
    let group = CoreText::group(
        &device,
        &text.layout,
        &text.uniform,
        (&atlas, &text.sampler),
        (&atlas, &sampler),
    );
    let target = wgpu::TextureUsages::RENDER_ATTACHMENT;
    let color = texture(
        wgpu::TextureFormat::Rgba8Unorm,
        target | wgpu::TextureUsages::COPY_SRC,
    );
    let depth = texture(wgpu::TextureFormat::Depth32Float, target);
    let light = 0x30 | (0xC0 << 8);
    let corner = |x: f32, y: f32| crate::mesher::Vertex {
        pos: [x, y, 0.5],
        uv: [0.0; 2],
        layer: 0,
        color: u32::MAX,
        light,
        normal: [0; 4],
        glint_uv: [0.0; 2],
    };
    let quad = [
        corner(-1.0, -1.0),
        corner(1.0, -1.0),
        corner(1.0, 1.0),
        corner(-1.0, -1.0),
        corner(1.0, 1.0),
        corner(-1.0, 1.0),
    ];
    let vertices = wgpu::util::DeviceExt::create_buffer_init(
        &device,
        &wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&quad),
            usage: wgpu::BufferUsages::VERTEX,
        },
    );
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(SIZE * SIZE * 4),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let color_view = color.create_view(&Default::default());
        let depth_view = depth.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&text.polygon_offset[0].as_ref().unwrap().render);
        pass.set_bind_group(0, &group, &[0]);
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.draw(0..6, 0..1);
    }
    encoder.copy_texture_to_buffer(
        color.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIZE * 4),
                rows_per_image: Some(SIZE),
            },
        },
        color.size(),
    );
    queue.submit([encoder.finish()]);
    read.slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let pixels = read.slice(..).get_mapped_range().unwrap().to_vec();
    let middle = ((SIZE / 2 * SIZE + SIZE / 2) * 4) as usize;
    assert_eq!(
        &pixels[middle..middle + 4],
        &[0xC0, 0x30, 0, 0xFF],
        "UV2 is (block, sky)"
    );
}

#[test]
#[ignore = "daily"]
fn vanillas_text_shader_makes_both_world_text_pipelines() {
    let _gpu = crate::gfx::test_gpu::lock();
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        });
    let read = |path: &str| std::fs::read_to_string(root.join(path)).ok();
    let vertex = read("assets/minecraft/shaders/core/text.vsh").expect("vanilla's text.vsh");
    let fragment = read("assets/minecraft/shaders/core/text.fsh").expect("vanilla's text.fsh");
    let include = |id: &str| {
        let (namespace, path) = id.split_once(':')?;
        read(&format!("assets/{namespace}/{path}"))
    };
    let translate = |defines: &[&str], glue: &Glue| {
        let program = translate(&vertex, &fragment, defines, &include, glue);
        Arc::new(program.unwrap_or_else(|e| panic!("vanilla {defines:?}: {e}")))
    };
    const LIT: &str = "AFFECTED_BY_FOG_AND_LIGHT";
    let world = translate(&[LIT], &WORLD_GLUE);
    let stages = STAGE_DEFINES.map(|stage| translate(&[LIT, stage], &WORLD_GLUE));
    let see_through = translate(&["IS_SEE_THROUGH"], &SEE_THROUGH_GLUE);
    let (device, _) = device().expect("a GPU");
    let text = CoreText::new(
        &device,
        wgpu::TextureFormat::Rgba8Unorm,
        &TextShaders {
            world: Some(world),
            see_through: Some(see_through),
            oit: [Some(stages), None],
            ..Default::default()
        },
    )
    .expect("the pack's world text pipelines");
    assert!(text.polygon_offset[0].is_some() && text.see_through[0].is_some());
    assert!(text.oit[1][0].is_some() || !oit::supported(&device));
}

fn translate(
    vertex: &str,
    fragment: &str,
    defines: &[&str],
    include: &dyn Fn(&str) -> Option<String>,
    glue: &Glue,
) -> Result<CoreProgram, String> {
    crate::core_shader::translate_core_mapped(
        vertex,
        fragment,
        defines,
        include,
        glue,
        &|_| false,
        Some(&WORLD_COLOR),
    )
}

/// `Font.prepareBackground` and `BakedSheetGlyph.buildEffect`: an effect glyph of the text's own
/// pipeline, from the bottom left corner round. A pack's `core/gui` has no part in it.
#[test]
fn a_text_background_reaches_the_packs_text_in_vanillas_corner_order() {
    let (dir, plain) = crate::font::marker_font_atlas(true);
    let shaders = dir.path().join("assets/minecraft/shaders/core");
    std::fs::write(
        shaders.join("gui.vsh"),
        "#version 330\n#extension GL_ARB_separate_shader_objects : require\n\
         layout(location = 0) in vec3 Position;\nlayout(location = 1) in vec4 Color;\n\
         layout(location = 0) out vec4 vertexColor;\n\
         void main() { gl_Position = vec4(Position, 1.0); vertexColor = Color; }\n",
    )
    .unwrap();
    std::fs::write(
        shaders.join("gui.fsh"),
        "#version 330\n#extension GL_ARB_separate_shader_objects : require\n\
         layout(location = 0) in vec4 vertexColor;\nlayout(location = 0) out vec4 fragColor;\n\
         void main() { fragColor = vertexColor; }\n",
    )
    .unwrap();
    let with_gui = rebuild(&dir);
    assert!(plain.gui_shader.is_none() && with_gui.gui_shader.is_some());
    for atlas in [plain, with_gui] {
        let white = atlas.font.page_white().unwrap();
        let r = white.glyph.rect.unwrap();
        let mut batch = crate::hud::HudBatch::scratch([1, 1]);
        batch.text_background(&atlas, [-1.0, -2.0, 10.0, 9.0], 0x4000_0000);
        assert_eq!(batch.vertices.len(), 6);
        // The world draws corners 5, 2, 1, 0 of a quad, and `WORLD_GLUE` numbers them from 1.
        let vanilla = [0, 5, 2, 1].map(|i| {
            let v = batch.vertices[i];
            assert_eq!(v.world_text_vertex([0.0; 3], 0, 0).light >> 16, white.page);
            (v.pos, v.glint_uv)
        });
        assert_eq!(
            vanilla,
            [
                ([-1.0, 7.0], [r.u0, r.v0]),
                ([9.0, 7.0], [r.u0, r.v1]),
                ([9.0, -2.0], [r.u1, r.v1]),
                ([-1.0, -2.0], [r.u1, r.v0]),
            ]
        );
    }
}

fn rebuild(dir: &tempfile::TempDir) -> crate::hud::HudAtlas {
    use crate::resource_source::ResourceSource;
    let root = ResourceSource::directory(dir.path().to_owned());
    crate::hud::HudAtlas::build_over(&root, &ResourceSource::default()).unwrap()
}

#[test]
fn translated_world_text_binds_real_pages_in_normal_offset_and_see_through_runs() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device() else {
        return;
    };
    let (_dir, atlas) = crate::font::marker_font_atlas(true);
    assert!(
        atlas.text_shaders.oit.iter().all(Option::is_some),
        "a shader without transparency code still has its stages"
    );
    render_pages(&device, &queue, &atlas, false, |_| {
        [[0., 1., 0., 1.], [0., 0., 1., 1.]]
    });
}

/// `TextRenderPipelineVariant.affectedByFogAndLight`: every world variant but see-through.
#[test]
fn only_text_in_the_world_is_affected_by_fog_and_light() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device() else {
        return;
    };
    let (dir, _) = crate::font::marker_font_atlas(true);
    std::fs::write(
        dir.path().join("assets/minecraft/shaders/core/text.fsh"),
        "#version 330\nout vec4 fragColor;\nvoid main() {\n\
         #ifdef AFFECTED_BY_FOG_AND_LIGHT\n    fragColor = vec4(0.0, 1.0, 0.0, 1.0);\n\
         #else\n    fragColor = vec4(1.0, 0.0, 0.0, 1.0);\n#endif\n}\n",
    )
    .unwrap();
    render_pages(&device, &queue, &rebuild(&dir), false, |mode| {
        [if mode == "through" {
            [1., 0., 0., 1.]
        } else {
            [0., 1., 0., 1.]
        }; 2]
    });
}

/// `oit.glsl` holds `oit.wgsl`'s maths a second time: whoever draws a layer, the others see the
/// same absorbance in front of them.
#[test]
fn a_packs_text_shares_the_transparency_targets_with_native_layers() {
    const SIDE: u32 = 64;
    // Each layer's distance at the left and at the right edge, and its colour: some cross, some
    // reach past the ten finely sorted blocks, one is opaque.
    const LAYERS: [([f32; 2], u32); 6] = [
        ([2.0, 2.0], 0x66_20_30_E0),
        ([2.5, 12.0], 0x80_30_E0_40),
        ([4.0, 3.0], 0x4D_F0_50_20),
        ([6.0, 40.0], 0x99_80_C0_F0),
        ([9.0, 80.0], 0x40_FF_FF_FF),
        ([10.0, 85.0], 0xFF_10_90_70),
    ];
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device().filter(|(device, _)| oit::supported(device)) else {
        return;
    };
    let vsh = "#version 330\nin vec3 Position;\nin vec4 Color;\nout vec4 vertexColor;\n\
        void main() { gl_Position = vec4(Position, 1.0); vertexColor = Color; }\n";
    let fsh = "#version 330\nin vec4 vertexColor;\nout vec4 fragColor;\n\
        void main() { fragColor = vertexColor; }\n";
    let stages = STAGE_DEFINES
        .map(|stage| Arc::new(translate(vsh, fsh, &[stage], &|_| None, &WORLD_GLUE).unwrap()));
    let core = CoreText::new(
        &device,
        wgpu::TextureFormat::Rgba16Float,
        &TextShaders {
            oit: [Some(stages), None],
            ..Default::default()
        },
    )
    .expect("the pack's pipelines");
    let pack = core.oit[0][0].as_ref().unwrap();
    let layouts = oit::stage_layouts(&device);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(
            (include_str!("../../../oit.wgsl").to_owned()
                + "struct Layer { @builtin(position) clip: vec4<f32>, @location(0) color: vec4<f32> }
@vertex fn vertex(@location(0) at: vec3<f32>, @location(3) color: vec4<f32>) -> Layer {
    return Layer(vec4(at, 1.0), color);
}
@fragment fn bounds(in: Layer) -> @location(0) vec2<f32> {
    return oit_bounds_fragment(in.color.a, in.clip);
}
@fragment fn transmittance(in: Layer) -> OitCoefficients {
    return oit_transmittance_fragment(in.color.a, in.clip);
}
@fragment fn accumulate(in: Layer) -> @location(0) vec4<f32> {
    return oit_accumulate_fragment(in.color, in.clip);
}")
            .into(),
        ),
    });
    let attributes = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x2,2=>Uint32,3=>Unorm8x4];
    let stages = [Stage::DepthBounds, Stage::Transmittance, Stage::Accumulate];
    let native = stages.map(|stage| {
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            bind_group_layouts: &[None, None, Some(&layouts[stage as usize])],
            ..Default::default()
        });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<crate::mesher::Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attributes,
                })],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(["bounds", "transmittance", "accumulate"][stage as usize]),
                compilation_options: Default::default(),
                targets: &oit::stage_targets(stage),
            }),
            multiview_mask: None,
            cache: None,
        })
    });

    let projection = glam::Mat4::perspective_rh(1.0, 1.0, 100.0, 0.05);
    let vertices: Vec<_> = LAYERS
        .iter()
        .flat_map(|&([left, right], color)| {
            let depth = |distance: f32| projection.w_axis.z / distance - projection.z_axis.z;
            [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(x, y)| {
                crate::mesher::Vertex {
                    pos: [x, y, depth(if x < 0.0 { left } else { right })],
                    uv: [0.0; 2],
                    layer: 0,
                    color,
                    light: 0,
                    normal: [0; 4],
                    glint_uv: [0.0; 2],
                }
            })
        })
        .collect();
    let init = |contents: &[u8], usage| {
        wgpu::util::DeviceExt::create_buffer_init(
            &device,
            &wgpu::util::BufferInitDescriptor {
                label: None,
                contents,
                usage,
            },
        )
    };
    let buffer = init(bytemuck::cast_slice(&vertices), wgpu::BufferUsages::VERTEX);
    let indices = init(
        bytemuck::cast_slice(&[0_u32, 1, 2, 0, 2, 3]),
        wgpu::BufferUsages::INDEX,
    );
    let terms = init(
        bytemuck::cast_slice(&[projection.z_axis.z, projection.w_axis.z, 0.0, 0.0]),
        wgpu::BufferUsages::UNIFORM,
    );
    let texture = |format, usage| target(&device, SIDE, format, usage);
    let sampled = wgpu::TextureUsages::TEXTURE_BINDING;
    let drawn = wgpu::TextureUsages::RENDER_ATTACHMENT;
    let glyphs = texture(wgpu::TextureFormat::Rgba8Unorm, sampled).create_view(&Default::default());
    let page = CoreText::group(
        &device,
        &core.layout,
        &core.uniform,
        (&glyphs, &core.sampler),
        (&glyphs, &core.sampler),
    );
    let depth = texture(wgpu::TextureFormat::Depth32Float, drawn).create_view(&Default::default());
    let [bounds, first, second] = [
        oit::BOUNDS_FORMAT,
        wgpu::TextureFormat::Rgba16Float,
        wgpu::TextureFormat::Rgba16Float,
    ]
    .map(|format| texture(format, drawn | sampled).create_view(&Default::default()));
    let sum = texture(
        wgpu::TextureFormat::Rgba16Float,
        drawn | wgpu::TextureUsages::COPY_SRC,
    );
    let sum_view = sum.create_view(&Default::default());
    let accumulated = |by_pack: fn(usize) -> bool| {
        let mut encoder = device.create_command_encoder(&Default::default());
        for (stage, targets, inputs) in [
            (stages[0], vec![&bounds], vec![]),
            (stages[1], vec![&first, &second], vec![&bounds]),
            (stages[2], vec![&sum_view], vec![&bounds, &first, &second]),
        ] {
            let group = stage_group(&device, &layouts[stage as usize], &terms, &inputs);
            let mut pass = begin(&mut encoder, &targets, &depth, 0.0, stage == stages[0]);
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_bind_group(2, &group, &[]);
            for layer in 0..LAYERS.len() {
                if by_pack(layer) {
                    let binding = (&pack[stage as usize], &page, 0);
                    CoreText::draw_bound(
                        &mut pass,
                        &buffer,
                        binding,
                        layer as u32..layer as u32 + 1,
                    );
                } else {
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.set_pipeline(&native[stage as usize]);
                    pass.draw_indexed(0..6, layer as i32 * 4, 0..1);
                }
            }
        }
        read_half_floats(&device, &queue, encoder, &sum)
    };
    let expected = accumulated(|_| false);
    // Something to compare: the picture changes along the slopes.
    assert_ne!(expected[..4], expected[(SIDE as usize - 1) * 4..][..4]);
    for (name, by_pack) in [
        ("every other layer", (|i| i % 2 == 1) as fn(usize) -> bool),
        ("all of them", |_| true),
    ] {
        for (i, (got, want)) in accumulated(by_pack).iter().zip(&expected).enumerate() {
            assert!(
                (got - want).abs() < 0.004,
                "{name}: column {}: {got} instead of {want}",
                i / 4 % SIDE as usize
            );
        }
    }
}

#[test]
#[ignore = "daily"]
fn text_modifiers_discard_and_glow_follow_world_and_oit_fragments() {
    use crate::resource_source::ResourceSource;
    let _gpu = crate::gfx::test_gpu::lock();
    let (device, queue) = device().expect("a GPU");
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
uniform sampler2D Sampler0;
in vec2 uv;
layout(location = 0) out vec4 fragColor;
void main() {
    if (texture(Sampler0, uv).g > 0.5) discard;
    fragColor = vec4(value, PolyDayTime / 24000.0, polyPlayerPos().y / 100.0, 1.0);
}
"#,
    )
    .unwrap();
    let root = ResourceSource::directory(dir.path().to_owned());
    let defaults = ResourceSource::directory(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/horizon-client")
                    .join(horizon_core::VANILLA_VERSION)
            }),
    );
    let atlas = crate::hud::HudAtlas::build_over(&root, &defaults).unwrap();
    assert!(
        atlas.text_shaders.oit.iter().all(Option::is_some),
        "all six OIT variants"
    );
    render_pages(&device, &queue, &atlas, true, |mode| {
        let gain = 1.6f32.powf(1.0 / 2.2);
        let rgb = match mode {
            "linear" => [0.5f32.powf(2.2), 0.25f32.powf(2.2), 1.0, 1.0],
            "through" => [0.5, 0.25, 1., 1.],
            _ => [gain * 0.5, gain * 0.25, gain, 1.],
        };
        [rgb, [0.; 4]]
    });
}

pub(in crate::gfx) fn target(
    device: &wgpu::Device,
    side: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: side,
            height: side,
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
}

/// A pass over cleared targets: `bounds` for the stage that keeps the greatest depths, `far` for
/// what the world drew before.
pub(in crate::gfx) fn begin<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    targets: &[&wgpu::TextureView],
    depth: &wgpu::TextureView,
    far: f32,
    bounds: bool,
) -> wgpu::RenderPass<'a> {
    let clear = wgpu::Color {
        r: if bounds { -1e20 } else { 0.0 },
        ..wgpu::Color::TRANSPARENT
    };
    let colors: Vec<_> = targets
        .iter()
        .map(|view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Store,
                },
            })
        })
        .collect();
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &colors,
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: depth,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(far),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    })
}

/// A stage's group 2: the projection's terms and the targets of the stages before it.
pub(in crate::gfx) fn stage_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    terms: &wgpu::Buffer,
    inputs: &[&wgpu::TextureView],
) -> wgpu::BindGroup {
    let mut entries = vec![wgpu::BindGroupEntry {
        binding: 0,
        resource: terms.as_entire_binding(),
    }];
    entries.extend(
        inputs
            .iter()
            .enumerate()
            .map(|(i, view)| wgpu::BindGroupEntry {
                binding: i as u32 + 1,
                resource: wgpu::BindingResource::TextureView(view),
            }),
    );
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &entries,
    })
}

/// Submits `encoder` and reads an `Rgba16Float` texture back, four channels a pixel.
pub(in crate::gfx) fn read_half_floats(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mut encoder: wgpu::CommandEncoder,
    texture: &wgpu::Texture,
) -> Vec<f32> {
    let row = texture.width() * 8;
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(row * texture.height()),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    read.slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = read.slice(..).get_mapped_range().unwrap();
    data.as_chunks::<2>()
        .0
        .iter()
        .map(|&half| half::f16::from_le_bytes(half).to_f32())
        .collect()
}

/// Draws the two marker glyphs in every world mode; `expected` names their colours in each.
fn render_pages(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    atlas: &crate::hud::HudAtlas,
    modified: bool,
    expected: impl Fn(&str) -> [[f32; 4]; 2],
) {
    use wgpu::TextureFormat::Rgba16Float;
    let mut core =
        CoreText::new(device, Rgba16Float, &atlas.text_shaders).expect("pack world text programs");
    let mut batch = crate::hud::HudBatch::scratch([4, 2]);
    for (name, x) in [("one", 0.0), ("two", 2.0)] {
        batch.text_styled_world(
            atlas,
            &crate::font::marker_text(name),
            x,
            -5.0,
            u32::MAX,
            false,
        );
    }
    let vertices: Vec<_> = batch
        .vertices
        .as_chunks::<6>()
        .0
        .iter()
        .flat_map(|quad| {
            [5, 2, 1, 0].map(|i| {
                let v = quad[i];
                v.world_text_vertex(
                    [v.pos[0] * 0.5 - 1.0, 1.0 - v.pos[1], 0.5],
                    u32::from(modified) << 16,
                    0,
                )
            })
        })
        .collect();
    let pages = atlas.text_shaders.pages.as_ref().unwrap();
    pages.upload(device, queue);
    atlas.text_shaders.prepare_frame(
        &mut batch,
        &crate::environment::Frame {
            rain: 1.0,
            ..Default::default()
        },
        &crate::polytone_post::PolyGlobals {
            day_time: 6000.0,
            player: [0.0, 100.0, 0.0],
            ..Default::default()
        },
    );
    uniforms::upload(&batch, &core.uniform, |offset, bytes| {
        queue.write_buffer(&core.uniform, offset, bytes)
    });

    const SIDE: u32 = 64;
    let texture = |format, usage| target(device, SIDE, format, usage);
    let light = texture(
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureUsages::TEXTURE_BINDING,
    )
    .create_view(&Default::default());
    core.prepare(
        device,
        (&light, &device.create_sampler(&Default::default())),
        None,
    );
    let color = texture(
        Rgba16Float,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let depth = texture(
        wgpu::TextureFormat::Depth32Float,
        wgpu::TextureUsages::RENDER_ATTACHMENT,
    )
    .create_view(&Default::default());
    let color_view = color.create_view(&Default::default());
    let buffer = wgpu::util::DeviceExt::create_buffer_init(
        device,
        &wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        },
    );
    let indices = wgpu::util::DeviceExt::create_buffer_init(
        device,
        &wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&[0_u32, 1, 2, 0, 2, 3]),
            usage: wgpu::BufferUsages::INDEX,
        },
    );
    let projection = glam::Mat4::perspective_rh(1.0, 1.0, 100.0, 0.05);
    let terms = wgpu::util::DeviceExt::create_buffer_init(
        device,
        &wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&[projection.z_axis.z, projection.w_axis.z, 0.0, 0.0]),
            usage: wgpu::BufferUsages::UNIFORM,
        },
    );
    let layouts = oit::stage_layouts(device);
    let mut modes = vec![
        ("normal", Mode::Normal),
        ("offset", Mode::PolygonOffset),
        ("through", Mode::SeeThrough),
    ];
    if modified {
        modes.push(("linear", Mode::Normal));
    }
    let oit_targets = oit::supported(device).then(|| {
        modes.push(("OIT normal", Mode::Oit(Stage::Accumulate, false)));
        modes.push(("OIT offset", Mode::Oit(Stage::Accumulate, true)));
        [oit::BOUNDS_FORMAT, Rgba16Float, Rgba16Float].map(|format| {
            texture(
                format,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            )
            .create_view(&Default::default())
        })
    });
    for (name, mode) in modes {
        let frame = match name {
            "linear" => [1.0, 0.0, 0.0],
            "through" => [0.0; 3],
            _ => [0.0, f32::from(modified), 0.0],
        };
        let mut data = [0; 1024];
        write_frame(&mut data, frame);
        data[256..320].copy_from_slice(bytemuck::bytes_of(&projection.to_cols_array()));
        queue.write_buffer(&core.uniform, 0, &data);
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut draw =
            |mode: Mode, targets: &[&wgpu::TextureView], inputs: &[&wgpu::TextureView]| {
                // A depth that only SEE_THROUGH can pass.
                let far = f32::from(u8::from(matches!(mode, Mode::SeeThrough)));
                let bounds = matches!(mode, Mode::Oit(Stage::DepthBounds, _));
                let mut pass = begin(&mut encoder, targets, &depth, far, bounds);
                if let Mode::Oit(stage, _) = mode {
                    let group = stage_group(device, &layouts[stage as usize], &terms, inputs);
                    pass.set_bind_group(2, &group, &[]);
                }
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                core.draw_runs(mode, &vertices, |range, binding| {
                    let binding = binding.expect("each world run has its own font page");
                    assert_eq!(range.end - range.start, 1);
                    CoreText::draw_bound(&mut pass, &buffer, binding, range);
                });
            };
        if let Mode::Oit(_, offset) = mode {
            let [bounds, a, b] = oit_targets.as_ref().unwrap();
            draw(Mode::Oit(Stage::DepthBounds, offset), &[bounds], &[]);
            draw(Mode::Oit(Stage::Transmittance, offset), &[a, b], &[bounds]);
            draw(mode, &[&color_view], &[bounds, a, b]);
        } else {
            draw(mode, &[&color_view], &[]);
        }
        let pixels = read_half_floats(device, queue, encoder, &color);
        for (x, expected) in [SIDE / 4, SIDE * 3 / 4].into_iter().zip(expected(name)) {
            let at = ((SIDE / 2 * SIDE + x) * 4) as usize;
            let pixel = &pixels[at..at + 4];
            eprintln!("world text {name} modified={modified} x={x} rgba={pixel:?}");
            assert!(
                pixel
                    .iter()
                    .zip(expected)
                    .all(|(a, b)| (a - b).abs() < 0.005),
                "{name}: expected {expected:?}"
            );
        }
    }
    eprintln!("normal, polygon-offset and see-through page pixels checked");
}
