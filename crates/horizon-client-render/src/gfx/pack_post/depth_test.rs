//! Original depth-buffer GPU regressions from public format documentation; no pack assets.
use super::*;
use crate::{gfx::Frame, hud::HudBatch};
use wgpu::{TextureFormat as T, util::DeviceExt};

pub(super) const SIZE: [u32; 2] = [16, 16];

pub(super) struct Gpu {
    pub(super) adapter: wgpu::Adapter,
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
}
impl Gpu {
    pub(super) fn new() -> Option<Self> {
        let adapter = crate::gfx::test_gpu::adapter()?;
        let (device, queue) = crate::gfx::test_gpu::request_device(
            &adapter,
            &wgpu::DeviceDescriptor {
                required_limits: adapter.limits(),
                required_features: adapter.features()
                    & (wgpu::Features::FLOAT32_FILTERABLE
                        | wgpu::Features::VERTEX_WRITABLE_STORAGE),
                ..Default::default()
            },
        )?;
        eprintln!("DEPTH_FIXTURE_ADAPTER {:?}", adapter.get_info());
        Some(Self {
            adapter,
            device,
            queue,
        })
    }
    pub(super) fn texture(&self, format: T) -> wgpu::TextureView {
        self.device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Original depth fixture input"),
                size: wgpu::Extent3d {
                    width: SIZE[0],
                    height: SIZE[1],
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
    pub(super) fn load(
        &self,
        files: Vec<(String, String)>,
        world: World<'_>,
        inputs: horizon_shaders::GameInputs,
    ) -> PackPost {
        use std::io::{Cursor, Write};
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in files {
            zip.start_file(
                format!("shaders/{name}"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(contents.as_bytes()).unwrap();
        }
        let pack = horizon_shaders::Pack::from_zip_bytes(
            "original-depth-fixture",
            zip.finish().unwrap().into_inner(),
        )
        .unwrap();
        let mut macros = horizon_shaders::Macros::standard();
        let (properties, _) = horizon_shaders::read_properties(&pack, &mut macros);
        let post = horizon_shaders::load_post(&pack, "", &properties, &macros, &inputs);
        assert!(
            post.programs.iter().any(|p| p.name == "final"),
            "{:?}",
            post.notes
        );
        let built = PackPost::new(
            &self.device,
            &self.queue,
            &self.adapter,
            post,
            T::Rgba8Unorm,
            world,
            &Default::default(),
        )
        .expect("the pack runs");
        assert!(
            built.passes.iter().any(|p| p.group == Group::Final),
            "{:?}",
            built.notes
        );
        built
    }
    pub(super) fn clear(
        &self,
        color: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        reverse_depth: f32,
    ) {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Independent original fixture clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.0625,
                        g: 0.0625,
                        b: 0.0625,
                        a: 1.0,
                    }),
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
        self.queue.submit([encoder.finish()]);
    }
    pub(super) fn render(
        &self,
        post: &mut PackPost,
        color: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        frame: &Frame<'_>,
        terrain: &mut TerrainDraw<'_>,
    ) -> Vec<[u8; 4]> {
        self.render_with_mods(post, (color, depth), frame, terrain, ModFrame::default())
    }
    fn render_with_mods(
        &self,
        post: &mut PackPost,
        (color, depth): (&wgpu::TextureView, &wgpu::TextureView),
        frame: &Frame<'_>,
        terrain: &mut TerrainDraw<'_>,
        mods: ModFrame<'_>,
    ) -> Vec<[u8; 4]> {
        let screen = self.texture(T::Rgba8Unorm);
        let stride = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let read = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Original fixture readback"),
            size: u64::from(stride * SIZE[1]),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        assert!(post.run_with_mod_geometry(
            (&self.device, &self.queue, &mut encoder),
            (color, depth, &screen),
            (frame, &Default::default()),
            (SIZE, SIZE),
            (&[], terrain),
            mods,
        ));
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
        self.queue.submit([encoder.finish()]);
        read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        read.slice(..)
            .get_mapped_range()
            .unwrap()
            .chunks_exact(stride as usize)
            .flat_map(|row| {
                row[..SIZE[0] as usize * 4]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
            })
            .collect()
    }
}

fn all_pixels(pixels: &[[u8; 4]], expected: [u8; 4], name: &str) {
    let wrong = pixels
        .iter()
        .filter(|p| p.iter().zip(expected).any(|(a, b)| a.abs_diff(b) > 1))
        .count();
    eprintln!(
        "DEPTH_FIXTURE_RESULT {name} expected={expected:?} actual_first={:?} wrong={wrong}/{}",
        pixels[0],
        pixels.len()
    );
    assert_eq!(wrong, 0, "{name}: independent expected pixels {expected:?}");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Fragment,
    Deferred,
    Attached,
    ComputeOnly,
    EarlierCompute,
}
#[derive(Clone, Copy, Debug)]
enum Scene {
    World,
    Terrain { hand: bool, water: bool },
    WaterOnly,
}

pub(super) const VERTEX: &str =
    "#version 120\nvarying vec2 uv;void main(){uv=gl_MultiTexCoord0.xy;gl_Position=ftransform();}";

fn shaders(sampler: &str, stage: Stage, scene: Scene) -> Vec<(String, String)> {
    let names = if sampler == "all" {
        vec!["depthtex0", "depthtex1", "depthtex2"]
    } else {
        vec![sampler]
    };
    let declarations = names
        .iter()
        .map(|s| format!("uniform sampler2D {s};\n"))
        .collect::<String>();
    let sample = |s| {
        if matches!(stage, Stage::Fragment | Stage::Deferred) {
            format!("texture2D({s},uv).r")
        } else {
            format!("texelFetch({s},p,0).r")
        }
    };
    let result = if sampler == "all" {
        format!(
            "vec4({},{},{},1.0)",
            sample(names[0]),
            sample(names[1]),
            sample(names[2])
        )
    } else {
        format!("vec4({},0.25,0.5,1.0)", sample(names[0]))
    };
    let mut files = vec![
        ("final.vsh".into(), VERTEX.into()),
        (
            "shaders.properties".into(),
            "blend.gbuffers_terrain=off\nblend.gbuffers_water=off\nblend.gbuffers_hand=off\n"
                .into(),
        ),
    ];
    if stage == Stage::Fragment {
        files.push((
            "final.fsh".into(),
            format!(
                "#version 120\n{declarations}varying vec2 uv;void main(){{gl_FragColor={result};}}"
            ),
        ));
    } else if stage == Stage::Deferred {
        files.push(("final.fsh".into(), "#version 120\nuniform sampler2D colortex1;varying vec2 uv;void main(){gl_FragColor=texture2D(colortex1,uv);}".into()));
        files.push(("deferred.vsh".into(), VERTEX.into()));
        files.push(("deferred.fsh".into(), format!("#version 120\n/* DRAWBUFFERS:1 */\n{declarations}varying vec2 uv;void main(){{gl_FragData[0]={result};}}")));
    } else {
        files.push(("final.fsh".into(),"#version 120\nuniform sampler2D colortex1;varying vec2 uv;void main(){gl_FragColor=texture2D(colortex1,uv);}".into()));
        files.push(("composite.csh".into(),format!("#version 430\nlayout(local_size_x=1,local_size_y=1)in;const ivec3 workGroups=ivec3(16,16,1);layout(rgba8) writeonly uniform image2D colorimg1;\n{declarations}\nvoid main(){{ivec2 p=ivec2(gl_GlobalInvocationID.xy);imageStore(colorimg1,p,{result});}}")));
        match stage {
            Stage::Attached => {
                files.push(("composite.vsh".into(),VERTEX.into()));
                files.push(("composite.fsh".into(),"#version 120\n/* DRAWBUFFERS:0 */\nvoid main(){gl_FragData[0]=vec4(0.0);}".into()));
            }
            Stage::EarlierCompute => files.push(("composite_a.csh".into(),"#version 430\nlayout(local_size_x=1)in;const ivec3 workGroups=ivec3(1);layout(rgba8) writeonly uniform image2D colorimg2;void main(){imageStore(colorimg2,ivec2(0),vec4(0.125));}".into())),
            _ => {}
        }
    }
    if !matches!(scene, Scene::World) {
        let hand = matches!(scene, Scene::Terrain { hand: true, .. });
        for (name, clip) in [
            ("gbuffers_terrain", 0.4),
            ("gbuffers_water", -0.2),
            ("gbuffers_hand", -0.6),
        ] {
            if name == "gbuffers_hand" && !hand {
                continue;
            }
            if name == "gbuffers_terrain" && matches!(scene, Scene::WaterOnly) {
                continue;
            }
            files.push((
                format!("{name}.vsh"),
                format!("#version 120\nvoid main(){{gl_Position=vec4(gl_Vertex.xy,{clip},1.0);}}"),
            ));
            files.push((format!("{name}.fsh"),"#version 120\n/* DRAWBUFFERS:0 */\nvoid main(){gl_FragData[0]=vec4(0.0,0.0,0.0,1.0);}".into()));
        }
    }
    files
}

fn check(sampler: &str, stage: Stage, scene: Scene, expected: [u8; 4]) {
    let Some(gpu) = Gpu::new() else {
        eprintln!("DEPTH_FIXTURE_NO_ADAPTER");
        return;
    };
    let color = gpu.texture(T::Rgba8Unorm);
    let depth = gpu.texture(T::Depth32Float);
    // A seeded world depth of reverse-Z .3 is GL window depth .7.
    gpu.clear(&color, &depth, 0.3);
    const ATTRS: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![0=>Float32x3];
    let layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: 12,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRS,
    })];
    let terrain = !matches!(scene, Scene::World);
    let hand = matches!(scene, Scene::Terrain { hand: true, .. });
    let water = matches!(scene, Scene::Terrain { water: true, .. } | Scene::WaterOnly);
    let inputs=horizon_shaders::GameInputs {
        terrain:terrain.then(|| horizon_shaders::GbuffersInputs { declarations:"layout(location=0)in vec3 fixture_position;\n".into(),body:"hz_Vertex=vec4(fixture_position,1.0);hz_Color=vec4(1.0);hz_MultiTexCoord0=vec4(0.0);hz_MultiTexCoord1=vec4(240.0);hz_MultiTexCoord2=vec4(240.0);hz_Normal=vec3(0.0,0.0,1.0);\n".into(),attributes:vec![],after:String::new(),alpha_test:None,parts:None,item_id_declared:false,far_depth:false,paged_maps:false,water_mask:false,water_patches:false,part_clip:None,const_draw_stage:None }),
        hand:hand.then(crate::gfx::pack_hand::inputs),..Default::default()
    };
    let mut post = gpu.load(
        shaders(sampler, stage, scene),
        World {
            atlas: None,
            material_maps: None,
            lightmap: color.clone(),
            terrain: terrain.then_some(Geometry {
                buffers: &layouts,
                table: None,
                depth_write: true,
                atlas: None,
                material_maps: false,
                ids: None,
                cull: false,
            }),
            block_ids: &[],
            sprite_rects: &[],
            celestial: None,
            gui_size: SIZE,
            clouds: None,
            weather: false,
            hand,
        },
        inputs,
    );
    if terrain {
        assert!(
            post.terrain.is_some() != matches!(scene, Scene::WaterOnly) && post.water.is_some(),
            "{:?}",
            post.notes
        );
    }
    if hand {
        assert!(post.hand.is_some(), "{:?}", post.notes);
    }
    if stage == Stage::Deferred {
        assert!(
            post.passes.iter().any(|p| p.group == Group::Deferred),
            "{:?}",
            post.notes
        );
    } else if stage != Stage::Fragment {
        let count = post
            .passes
            .iter()
            .flat_map(|p| std::iter::once(p).chain(&p.compute))
            .filter(|p| p.name.starts_with("composite"))
            .count();
        let expected = if matches!(stage, Stage::Attached | Stage::EarlierCompute) {
            2
        } else {
            1
        };
        assert_eq!(
            count, expected,
            "all original compute/draw stages must build: {:?}",
            post.notes
        );
    }
    let positions: [[f32; 3]; 6] = [
        [-1., -1., 0.],
        [1., -1., 0.],
        [1., 1., 0.],
        [-1., -1., 0.],
        [1., 1., 0.],
        [-1., 1., 0.],
    ];
    let vertices = gpu
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Original fixed depth geometry"),
            contents: bytemuck::cast_slice(&positions),
            usage: wgpu::BufferUsages::VERTEX,
        });
    let quad = [[-1., -1., 0.], [1., -1., 0.], [1., 1., 0.], [-1., 1., 0.]].map(|pos| {
        crate::mesher::Vertex {
            pos,
            uv: [0.; 2],
            layer: 0,
            color: u32::MAX,
            light: 0,
            normal: [0, 0, 127, 0],
            glint_uv: [0.; 2],
        }
    });
    let hud = HudBatch::scratch(SIZE);
    let mut frame = fixture_frame(&hud);
    if hand {
        frame.hand = &quad;
    }
    let draw: &mut TerrainDraw<'_> = &mut |rp, list, _, _, _| {
        if list == TerrainList::Solid || (water && list == TerrainList::Translucent) {
            rp.set_vertex_buffer(0, vertices.slice(..));
            rp.draw(0..6, 0..1);
        }
    };
    let copies = wgpu::DownlevelFlags::DEPTH_TEXTURE_AND_BUFFER_COPIES;
    let read_depth = || {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let buf = super::weather_depth_tests::readback(&gpu.device, &mut encoder, depth.texture());
        gpu.queue.submit([encoder.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let bytes = buf.slice(..).get_mapped_range().unwrap();
        f32::from_le_bytes(bytes[..4].try_into().unwrap())
    };
    let skipped = (hand
        && stage == Stage::Fragment
        && gpu
            .adapter
            .get_downlevel_capabilities()
            .flags
            .contains(copies))
    .then(|| {
        let pixels = gpu.render_with_mods(
            &mut post,
            (&color, &depth),
            &frame,
            draw,
            ModFrame {
                skip_depth_export: true,
                ..Default::default()
            },
        );
        assert!((read_depth() - 0.3).abs() < 1e-6, "seeded world depth");
        pixels
    });
    let actual = gpu.render(&mut post, &color, &depth, &frame, draw);
    if let Some(skipped) = skipped {
        // A reader joining after a skipped export sees the hand (GL depth .2).
        assert!((read_depth() - 0.8).abs() < 1e-6, "exported hand depth");
        assert_eq!(skipped, actual);
    }
    all_pixels(&actual, expected, &format!("{sampler} {stage:?} {scene:?}"));
}

#[test]
fn depth_bias_overrides_linked_programs_and_reaches_the_wgsl_pack_fallback() {
    use crate::gfx::{mod_pipelines as draws, world_primitives};
    use crate::mod_pipelines::{Pipelines, pack_program_requests_of};
    use glam::Mat4;
    use mod_api::{
        Identifier, PackBinding, PipelineBlend, PipelineDepthBias, RenderPipeline, WorldDepth,
    };

    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Gpu::new() else {
        eprintln!("DEPTH_FIXTURE_NO_ADAPTER");
        return;
    };
    let color = gpu.texture(T::Rgba8Unorm);
    let depth = gpu.texture(T::Depth32Float);
    let hud = HudBatch::scratch(SIZE);
    let ordinary = "gbuffers_mod";
    let damage = "gbuffers_damagedblock";
    let missing = "gbuffers_missing";
    let pull = PipelineDepthBias::new(0., -10).unwrap();
    // Eight two-pixel strips. A missing program falls back to the mod's red WGSL shader.
    // The two programs in the pack both paint green, mapping our reversed z to GL clip z.
    let mut registered = [
        (ordinary, None),
        (ordinary, Some(pull)),
        (damage, None),
        (damage, Some(PipelineDepthBias::default())),
        (damage, PipelineDepthBias::new(0., 10)),
        (ordinary, PipelineDepthBias::new(-1., 0)),
        (missing, Some(pull)),
        (missing, None),
    ]
    .into_iter()
    .enumerate()
    .map(|(slot, (program, bias))| {
        let mut p = RenderPipeline::new(
            Identifier::parse(&format!("test:strip{slot}")).unwrap(),
            Identifier::parse("test:red").unwrap(),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .pack_binding(PackBinding::new().programs(vec![program.into()]));
        p.depth_bias = bias;
        p
    })
    .collect::<Vec<_>>();
    let mut files = vec![
        ("final.vsh".into(), VERTEX.into()),
        ("final.fsh".into(), "#version 120\nuniform sampler2D colortex0; varying vec2 uv; void main(){gl_FragColor=texture2D(colortex0,uv);}".into()),
    ];
    for name in [ordinary, damage] {
        files.push((
            format!("{name}.vsh"),
            "#version 120\nvoid main(){gl_Position=vec4(gl_Vertex.xy,1.0-2.0*gl_Vertex.z,1.0);}"
                .into(),
        ));
        files.push((
            format!("{name}.fsh"),
            "#version 120\n/* DRAWBUFFERS:0 */\nvoid main(){gl_FragData[0]=vec4(0,1,0,1);}".into(),
        ));
    }
    let mut post = gpu.load(
        files,
        World {
            atlas: None,
            material_maps: None,
            lightmap: color.clone(),
            terrain: None,
            block_ids: &[],
            sprite_rects: &[],
            celestial: None,
            gui_size: SIZE,
            clouds: None,
            weather: false,
            hand: false,
        },
        horizon_shaders::GameInputs {
            mod_programs: pack_program_requests_of(&registered),
            ..Default::default()
        },
    );
    assert_eq!(
        post.bound_mod_slots(),
        &[0, 1, 2, 3, 4, 5],
        "{:?}",
        post.notes
    );
    assert!(post.colortex0_blendable() && post.writes_depth());
    let mut vertices = Vec::new();
    let mut runs = Vec::new();
    for slot in 0..8 {
        for [u, y] in [[0., 1.], [0., -1.], [1., -1.], [1., 1.]] {
            let z = match slot {
                4 => 0.5,                // Coplanar: positive offset must lose.
                5 => 0.5 - u * 0.125,    // A slope factor of -1 rescues only the first pixel.
                _ => 0.5 - f32::EPSILON, // Just behind the wall, within the damage offset.
            };
            vertices.push(draws::PipelineVertex {
                pos: [(slot as f32 + u) * 0.25 - 1., y, z],
                uv: [0.; 2],
                color: u32::MAX,
            });
        }
        runs.push(draws::PipelineRun {
            slot,
            stage: 1,
            quads: 1,
            screen: false,
        });
    }
    let mut primitives =
        world_primitives::WorldPrimitives::new(&gpu.device, (T::Rgba8Unorm, false));
    let mut upload = |buffer: &wgpu::Buffer, offset, bytes: &[u8]| {
        gpu.queue.write_buffer(buffer, offset, bytes);
    };
    for generation in 1..=2 {
        // Reload just the fallback offsets, keeping the ids, shader, slot count and format.
        if generation == 2 {
            registered[6].depth_bias = None;
            registered[7].depth_bias = Some(pull);
        }
        let set = Pipelines::build(&registered, generation, |_| {
            Ok("fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return vec4<f32>(1.,0.,0.,1.); }".into())
        })
        .unwrap();
        primitives
            .pipelines
            .build(&gpu.device, &set, None)
            .unwrap()
            .publish();
        let batch = world_primitives::Batch {
            pipelines: draws::Batch {
                set: Some(&set),
                vertices: &vertices,
                runs: &runs,
                ..Default::default()
            },
            ..Default::default()
        };
        primitives.prepare(
            &gpu.device,
            &mut upload,
            &batch,
            Mat4::IDENTITY,
            SIZE,
            &color,
        );
        primitives.prepare_pack_pass(
            &gpu.device,
            &mut upload,
            post.colortex0_format(),
            Mat4::IDENTITY,
            SIZE,
            &color,
        );
        gpu.clear(&color, &depth, 0.5);
        let pixels = gpu.render_with_mods(
            &mut post,
            (&color, &depth),
            &fixture_frame(&hud),
            &mut |_, _, _, _, _| {},
            ModFrame {
                primitives: Some(&primitives),
                ..Default::default()
            },
        );
        let clear = [16, 16, 16, 255];
        let green = [0, 255, 0, 255];
        let red = [255, 0, 0, 255];
        let mut expected = [
            clear, clear, green, green, green, green, clear, clear, clear, clear, green, clear,
            red, red, clear, clear,
        ];
        if generation == 2 {
            expected[12..].rotate_left(2);
        }
        for row in pixels.as_chunks::<16>().0 {
            assert_eq!(row, &expected, "generation {generation}");
        }
    }
}

#[test]
fn hand_is_in_depth1_and_excluded_from_depth2() {
    let _gpu = crate::gfx::test_gpu::lock();
    check(
        "all",
        Stage::Fragment,
        Scene::Terrain {
            hand: true,
            water: true,
        },
        [51, 51, 179, 255],
    );
}
#[test]
fn depth2_only_without_hand_excludes_water() {
    let _gpu = crate::gfx::test_gpu::lock();
    check(
        "depthtex2",
        Stage::Fragment,
        Scene::Terrain {
            hand: false,
            water: true,
        },
        [179, 64, 128, 255],
    );
}
#[test]
fn depth1_only_without_hand_excludes_water_control() {
    let _gpu = crate::gfx::test_gpu::lock();
    check(
        "depthtex1",
        Stage::Fragment,
        Scene::Terrain {
            hand: false,
            water: true,
        },
        [179, 64, 128, 255],
    );
}
#[test]
fn water_only_program_populates_both_opaque_snapshots() {
    let _gpu = crate::gfx::test_gpu::lock();
    check(
        "all",
        Stage::Fragment,
        Scene::WaterOnly,
        [102, 179, 179, 255],
    );
}
#[test]
fn deferred_depth2_only_excludes_hand() {
    let _gpu = crate::gfx::test_gpu::lock();
    check(
        "depthtex2",
        Stage::Deferred,
        Scene::Terrain {
            hand: true,
            water: false,
        },
        [179, 64, 128, 255],
    );
}
#[test]
fn deferred_depth1_contains_hand_control() {
    let _gpu = crate::gfx::test_gpu::lock();
    check(
        "depthtex1",
        Stage::Deferred,
        Scene::Terrain {
            hand: true,
            water: false,
        },
        [51, 64, 128, 255],
    );
}
#[test]
fn direct_fragment_gets_world_depth_control() {
    let _gpu = crate::gfx::test_gpu::lock();
    check(
        "depthtex0",
        Stage::Fragment,
        Scene::World,
        [179, 64, 128, 255],
    );
}
#[test]
fn attached_compute_gets_world_depth() {
    let _gpu = crate::gfx::test_gpu::lock();
    check(
        "depthtex0",
        Stage::Attached,
        Scene::World,
        [179, 64, 128, 255],
    );
}
#[test]
fn compute_only_gets_world_depth_control() {
    let _gpu = crate::gfx::test_gpu::lock();
    check(
        "depthtex0",
        Stage::ComputeOnly,
        Scene::World,
        [179, 64, 128, 255],
    );
}
#[test]
fn earlier_compute_child_gets_world_depth() {
    let _gpu = crate::gfx::test_gpu::lock();
    check(
        "depthtex0",
        Stage::EarlierCompute,
        Scene::World,
        [179, 64, 128, 255],
    );
}
#[test]
fn attached_compute_depth1_without_hand_excludes_water() {
    let _gpu = crate::gfx::test_gpu::lock();
    check(
        "depthtex1",
        Stage::Attached,
        Scene::Terrain {
            hand: false,
            water: true,
        },
        [179, 64, 128, 255],
    );
}
#[test]
fn attached_compute_depth2_without_hand_excludes_water() {
    let _gpu = crate::gfx::test_gpu::lock();
    check(
        "depthtex2",
        Stage::Attached,
        Scene::Terrain {
            hand: false,
            water: true,
        },
        [179, 64, 128, 255],
    );
}
#[test]
fn attached_compute_preserves_distinct_hand_snapshots() {
    let _gpu = crate::gfx::test_gpu::lock();
    check(
        "all",
        Stage::Attached,
        Scene::Terrain {
            hand: true,
            water: true,
        },
        [51, 51, 179, 255],
    );
}

// Frame literal adapted from MIT Horizon f700231 pack_uniforms.rs test API setup.
pub(super) fn fixture_frame(hud: &HudBatch) -> Frame<'_> {
    Frame {
        eye: glam::DVec3::ZERO,
        eye_rotation: [0.0; 2],
        first_person: true,
        shadow_scene_revision: (0, 0),
        shadow_cache: false,
        water_plane: None,
        weather: &[],
        weather_time: crate::weather::Time::new(0, 0.0),
        camera: glam::DVec3::new(0.5, 100.0, 0.5),
        yaw: 0.0,
        pitch: 0.0,
        fov_degrees: 90.0,
        bob: glam::Mat4::IDENTITY,
        spin: glam::Mat4::IDENTITY,
        sky: crate::environment::Sky::default(),
        celestial_visibility: Default::default(),
        distance: 12.0,
        detail_distance: 12.0,
        world_warp: None,
        depth_far: 1000.0,
        underwater: false,
        cave_culling: false,
        title: true,
        gui_only: false,
        sky_blocked: false,
        skybox: false,
        end_sky: false,
        end_sky_sprite: None,
        boss_world_fog: false,
        environment_fog: None,
        water_fog: [0.0; 3],
        fog: None,
        dark_disc: false,
        outline: Vec::new(),
        outline_after_terrain: false,
        outline_high_contrast: false,
        look: Default::default(),
        debug_lines: &[],
        debug_lines_on_top: &[],
        debug_crosshair: &[],
        hud,
        glint_alpha: 0.75,
        glint_ticks: 0.0,
        nether_lighting: false,
        entities: &[],
        static_block_entities: &[],
        visible_static_block_entity_sections: &[],
        static_block_entity_stats: crate::block_entity_render::StaticCacheFrameStats::default(),
        still_skulls: None,
        entity_motion: &[],
        entity_motion_posed: &[],
        colored_lights: &[],
        emissive_layers: &[],
        shadow_only: &[],
        entity_spans: &[],
        skin: None,
        glowing: &[],
        dynamic_lights: &[],
        clouds: None,
        lightning: Default::default(),
        additive: &[],
        see_through: &[],
        world_primitives: Default::default(),
        celestial: &[],
        stars: None,
        hand: &[],
        hand_items: &[],
        hand_fov_degrees: 70.0,
        screen: &[],
        pack: Default::default(),
        border: None,
        game_time: 0.0,
        shader_game_time: 0.0,
        end_portal_sprites: [[0.0; 4]; 2],
        crumbling_sprite: [0.0; 4],
        ticks: 0,
        darkness: (0.0, 0.0),
        night_vision: 0.0,
        block_flicker: 0.0,
        boss_darken: 0.0,
        menu_blur: None,
        chunk_fade: 0.0,
        post_effects: crate::post_chain::Request::none(),
    }
}

/// shadowtex0 and shadowtex1 read through a plain sampler a quarter texel past a texel's centre,
/// over a shadow map whose depth rises a sixteenth a texel: red and green are how far each
/// moved toward the next texel, times four (0 nearest, 255 linear). `nearest` is a line for
/// both stage files.
fn shadow_depth_filtering(nearest: &str) -> Option<Vec<[u8; 4]>> {
    shadow_depth_reads(
        nearest,
        "float moved(sampler2D s, ivec2 t) {\n\
             float a = texelFetch(s, t, 0).r;\n\
             return (texture(s, (vec2(t) + vec2(0.75, 0.5)) / 16.0).r - a) * 16.0;\n\
         }\n\
         void main() {\n\
             ivec2 t = ivec2(int(gl_FragCoord.x) % 15, 8);\n\
             gl_FragColor = vec4(moved(shadowtex0, t) * 4.0, moved(shadowtex1, t) * 4.0, 0.0, 1.0);\n\
         }\n",
    )
}

/// `shadow_depth_filtering`'s shadow map read by `reads`: `final`'s code after its declarations
/// of shadowtex0 and shadowtex1.
fn shadow_depth_reads(nearest: &str, reads: &str) -> Option<Vec<[u8; 4]>> {
    // The shadow map's depth runs from 0 at its left edge to 1 at its right.
    let ramp = [
        [-1., -1., 0.],
        [1., -1., 0.],
        [1., 1., 0.],
        [-1., -1., 0.],
        [1., 1., 0.],
        [-1., 1., 0.],
    ];
    shadow_depth_map_reads(
        nearest,
        reads,
        "#version 120\nvoid main(){gl_Position=vec4(gl_Vertex.xy,gl_Vertex.x,1.0);}",
        ramp,
    )
}

/// A shadow map drawn by `shadow_vsh` from the two triangles `positions` (the rest keeps its
/// clear depth, the far plane), read by `reads` as in `shadow_depth_reads`.
fn shadow_depth_map_reads(
    nearest: &str,
    reads: &str,
    shadow_vsh: &str,
    positions: [[f32; 3]; 6],
) -> Option<Vec<[u8; 4]>> {
    let gpu = Gpu::new()?;
    let color = gpu.texture(T::Rgba8Unorm);
    let depth = gpu.texture(T::Depth32Float);
    gpu.clear(&color, &depth, 0.0);
    const ATTRS: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![0=>Float32x3];
    let layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: 12,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRS,
    })];
    let inputs = horizon_shaders::GameInputs {
        terrain: Some(horizon_shaders::GbuffersInputs {
            declarations: "layout(location=0)in vec3 fixture_position;\n".into(),
            body: "hz_Vertex=vec4(fixture_position,1.0);hz_Color=vec4(1.0);\
                   hz_MultiTexCoord0=vec4(0.0);hz_MultiTexCoord1=vec4(240.0);\
                   hz_MultiTexCoord2=vec4(240.0);hz_Normal=vec3(0.0,0.0,1.0);\n"
                .into(),
            attributes: vec![],
            after: String::new(),
            alpha_test: None,
            parts: None,
            item_id_declared: false,
            far_depth: false,
            paged_maps: false,
            water_mask: false,
            water_patches: false,
            part_clip: None,
            const_draw_stage: None,
        }),
        ..Default::default()
    };
    let settings = format!("const int shadowMapResolution = 16;\n{nearest}\n");
    let files = vec![
        ("final.vsh".to_string(), VERTEX.to_string()),
        (
            "final.fsh".into(),
            format!(
                "#version 330 compatibility\n{settings}\
                 uniform sampler2D shadowtex0;\nuniform sampler2D shadowtex1;\n{reads}"
            ),
        ),
        ("shadow.vsh".into(), shadow_vsh.into()),
        (
            "shadow.fsh".into(),
            format!("#version 120\n{settings}void main(){{gl_FragData[0]=vec4(1.0);}}"),
        ),
    ];
    let mut post = gpu.load(
        files,
        World {
            sprite_rects: &[],
            atlas: None,
            material_maps: None,
            lightmap: color.clone(),
            terrain: Some(Geometry {
                buffers: &layouts,
                table: None,
                depth_write: true,
                atlas: None,
                ids: None,
                cull: false,
                material_maps: false,
            }),
            block_ids: &[],
            celestial: None,
            gui_size: SIZE,
            clouds: None,
            weather: false,
            hand: false,
        },
        inputs,
    );
    assert!(post.has_shadow(), "{:?}", post.notes);
    let vertices = gpu
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Original shadow depth ramp"),
            contents: bytemuck::cast_slice(&positions),
            usage: wgpu::BufferUsages::VERTEX,
        });
    let hud = HudBatch::scratch(SIZE);
    let frame = fixture_frame(&hud);
    Some(gpu.render(
        &mut post,
        &color,
        &depth,
        &frame,
        &mut |rp, list, _, _, _| {
            if list == TerrainList::ShadowSolid {
                rp.set_vertex_buffer(0, vertices.slice(..));
                rp.draw(0..6, 0..1);
            }
        },
    ))
}

#[test]
fn shadow_depth_is_read_linearly_through_a_plain_sampler() {
    let _gpu = crate::gfx::test_gpu::lock();
    // Iris 1.11.7 filters both (probe packs of our own; the PR has the readings).
    if let Some(pixels) = shadow_depth_filtering("") {
        all_pixels(&pixels, [255, 255, 0, 255], "shadowtex linear");
    }
}

#[test]
fn shadow_depth_reads_filter_directly_and_with_a_texel_offset() {
    let _gpu = crate::gfx::test_gpu::lock();
    // texture2D on the sampler itself, and textureOffset one texel to the right: both a quarter
    // texel past a centre, so each moves a quarter of the way to the next texel.
    let reads = "void main() {\n\
             ivec2 t = ivec2(int(gl_FragCoord.x) % 14, 8);\n\
             vec2 p = (vec2(t) + vec2(0.75, 0.5)) / 16.0;\n\
             float a = texelFetch(shadowtex0, t, 0).r;\n\
             float b = texelFetch(shadowtex1, t + ivec2(1, 0), 0).r;\n\
             float r = (texture2D(shadowtex0, p).r - a) * 64.0;\n\
             float g = (textureOffset(shadowtex1, p, ivec2(1, 0)).r - b) * 64.0;\n\
             gl_FragColor = vec4(r, g, 0.0, 1.0);\n\
         }\n";
    if let Some(pixels) = shadow_depth_reads("", reads) {
        all_pixels(&pixels, [255, 255, 0, 255], "shadowtex direct and offset");
    }
}

#[test]
fn shadow_depth_filter_weights_are_256ths_as_in_our_iris_readings() {
    let _gpu = crate::gfx::test_gpu::lock();
    // The map is at the far plane but for texel (8, 8), which is nearer. Reads between texels
    // (7, 7) and (8, 8) give (8, 8)'s weight: Iris 1.11.7's filtered reads on our NVIDIA GPU
    // fit weights of 1/256 along each axis, rounded half up, and a corner's product weight
    // rounded half up to 1/256 (#8464). Red: a read a + 0.25/256 of the way along x only
    // moves a/256 (77). Green: at (77.25, 77.25)/256 along both, (8, 8) weighs 23/256
    // (77 × 77 / 256 = 23.16; exact weights would give 23.31).
    let reads = "void main() {\n\
             float far = texelFetch(shadowtex0, ivec2(7, 7), 0).r;\n\
             float near = texelFetch(shadowtex0, ivec2(8, 8), 0).r;\n\
             float f = 77.25 / 256.0;\n\
             float along = texture(shadowtex0, vec2(7.5 + f, 8.5) / 16.0).r;\n\
             float corner = texture(shadowtex0, vec2(7.5 + f, 7.5 + f) / 16.0).r;\n\
             float x = (far - along) / (far - near) * 256.0;\n\
             float w = (far - corner) / (far - near) * 256.0;\n\
             gl_FragColor = vec4(abs(x - 77.0) < 0.01 ? 1.0 : 0.0,\n\
                 abs(w - 23.0) < 0.01 ? 1.0 : 0.0, 0.0, 1.0);\n\
         }\n";
    // Texel (8, 8) of the 16² map: x and y from 0 to 1/8 in clip space, depth 0.
    let bump = [
        [0., 0., -1.],
        [0.125, 0., -1.],
        [0.125, 0.125, -1.],
        [0., 0., -1.],
        [0.125, 0.125, -1.],
        [0., 0.125, -1.],
    ];
    let vsh = "#version 120\nvoid main(){gl_Position=vec4(gl_Vertex.xyz,1.0);}";
    if let Some(pixels) = shadow_depth_map_reads("", reads, vsh, bump) {
        all_pixels(&pixels, [255, 255, 0, 255], "shadowtex filter weights");
    }
}

#[test]
fn shadowtex_nearest_settings_read_the_nearest_texel() {
    let _gpu = crate::gfx::test_gpu::lock();
    for (line, expected) in [
        ("const bool shadowtex0Nearest = true;", [0, 255, 0, 255]),
        ("const bool shadowtexNearest = true;", [0, 255, 0, 255]),
        ("const bool shadow0MinMagNearest = true;", [0, 255, 0, 255]),
        ("const bool shadowtex1Nearest = true;", [255, 0, 0, 255]),
        ("const bool shadow1MinMagNearest = true;", [255, 0, 0, 255]),
    ] {
        if let Some(pixels) = shadow_depth_filtering(line) {
            all_pixels(&pixels, expected, line);
        }
    }
}

/// The sky program covers the horizon and downward viewing directions too.
/// This original probe reports sky colour in RGB and window depth in alpha.
#[test]
#[ignore = "daily"]
fn sky_covers_the_horizon_without_writing_depth_or_overpainting_terrain() {
    let _gpu = crate::gfx::test_gpu::lock();
    let gpu = Gpu::new().expect("graphics adapter required for the sky coverage regression");
    let color = gpu.texture(T::Rgba8Unorm);
    let depth = gpu.texture(T::Depth32Float);
    let files = vec![
        ("gbuffers_skybasic.vsh".into(), "#version 120\nvoid main(){gl_Position=ftransform();}".into()),
        ("gbuffers_skybasic.fsh".into(), "#version 120\n/* DRAWBUFFERS:0 */\nvoid main(){gl_FragData[0]=vec4(1.0,0.0,0.0,1.0);}".into()),
        ("final.vsh".into(), VERTEX.into()),
        ("final.fsh".into(), "#version 120\nuniform sampler2D colortex0;uniform sampler2D depthtex0;varying vec2 uv;\nconst vec4 colortex0ClearColor=vec4(0.0,1.0,0.0,1.0);\nvoid main(){gl_FragColor=vec4(texture2D(colortex0,uv).rgb,texture2D(depthtex0,uv).r);}".into()),
    ];
    let mut post = gpu.load(
        files,
        World {
            atlas: None,
            material_maps: None,
            lightmap: color.clone(),
            terrain: None,
            block_ids: &[],
            sprite_rects: &[],
            celestial: None,
            gui_size: SIZE,
            clouds: None,
            weather: false,
            hand: false,
        },
        horizon_shaders::GameInputs {
            sky: Some(crate::gfx::pack_sky::inputs()),
            ..Default::default()
        },
    );
    let hud = HudBatch::scratch(SIZE);
    let mut frame = fixture_frame(&hud);
    frame.title = false;
    frame.skybox = true;
    frame.distance = 512.0;
    frame.detail_distance = 512.0;
    frame.depth_far = 2048.0;
    for yaw in [0.0, 45.0, 90.0, 180.0, 270.0] {
        for pitch in [-60.0, 0.0, 21.1, 60.0] {
            frame.yaw = yaw;
            frame.pitch = pitch;
            gpu.clear(&color, &depth, 0.0);
            let pixels = gpu.render(&mut post, &color, &depth, &frame, &mut |_, _, _, _, _| {});
            all_pixels(
                &pixels,
                [255, 0, 0, 255],
                &format!("sky yaw={yaw} pitch={pitch}"),
            );
        }
    }
    // A pre-existing foreground depth must survive the sky, as must its colour.
    gpu.clear(&color, &depth, 0.5);
    let pixels = gpu.render(&mut post, &color, &depth, &frame, &mut |_, _, _, _, _| {});
    all_pixels(
        &pixels,
        [16, 16, 16, 128],
        "foreground colour and depth survive sky",
    );
}
