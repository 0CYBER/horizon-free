//! GPU regression tests for kill-sliced terrain depth pre-passes.

use super::depth_test::{Gpu, SIZE, VERTEX, fixture_frame};
use super::*;
use crate::hud::HudBatch;
use wgpu::{TextureFormat as T, util::DeviceExt};

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vert {
    pos: [f32; 3],
    col: [f32; 4],
}

fn gpu_early_depth() -> Option<Gpu> {
    let adapter = crate::gfx::test_gpu::adapter()?;
    let wanted = wgpu::Features::FLOAT32_FILTERABLE | wgpu::Features::SHADER_EARLY_DEPTH_TEST;
    let desc = wgpu::DeviceDescriptor {
        required_limits: adapter.limits(),
        required_features: adapter.features() & wanted,
        ..Default::default()
    };
    let (device, queue) = crate::gfx::test_gpu::request_device(&adapter, &desc)?;
    Some(Gpu {
        adapter,
        device,
        queue,
    })
}

fn expect_prepass(gpu: &Gpu) -> bool {
    gpu.device
        .features()
        .contains(wgpu::Features::SHADER_EARLY_DEPTH_TEST)
}

fn quad(x0: f32, y0: f32, x1: f32, y1: f32, z: f32, col: [f32; 4]) -> [Vert; 6] {
    let v = |x, y| Vert {
        pos: [x, y, z],
        col,
    };
    [
        v(x0, y0),
        v(x1, y0),
        v(x1, y1),
        v(x0, y0),
        v(x1, y1),
        v(x0, y1),
    ]
}

const TERRAIN_VSH: &str = "#version 120\nvarying vec4 vCol;varying vec2 vUv;void main(){vCol=gl_Color;vUv=gl_Vertex.xy*0.5+0.5;gl_Position=vec4(gl_Vertex.xyz,1.0);}";
const HEAVY_CUTOUT_FSH: &str = "#version 120
uniform sampler2D noisetex;varying vec4 vCol;varying vec2 vUv;
void DoLighting(inout vec4 color,vec2 uv){vec3 acc=vec3(0.0);for(int i=0;i<8;i++){vec2 o=vec2(float(i)*0.03,float(i)*0.02);acc+=texture2D(noisetex,uv+o).rgb+texture2D(noisetex,uv-o).rgb+texture2D(noisetex,uv+o.yx).rgb+texture2D(noisetex,uv-o.yx).rgb+texture2D(noisetex,uv+o*2.0).rgb+texture2D(noisetex,uv-o*2.0).rgb;}color.rgb=clamp(color.rgb+acc*0.0001,vec3(0.0),vec3(1.0));}
void main(){vec4 color=vCol;if(color.a>0.2&&color.a<0.8){int s=int(floor(gl_FragCoord.x))+int(floor(gl_FragCoord.y));color.a=((s-(s/2)*2)==0)?0.0:1.0;}if(color.a<=0.5)discard;DoLighting(color,vUv);/* DRAWBUFFERS:0 */\ngl_FragData[0]=color;}";
const SIMPLE_SOLID_FSH: &str = "#version 120\nvarying vec4 vCol;void main(){/* DRAWBUFFERS:0 */\ngl_FragData[0]=vec4(vCol.rgb,1.0);}";
const FINAL_COLOR: &str = "#version 120\nuniform sampler2D colortex0;varying vec2 uv;void main(){gl_FragColor=texture2D(colortex0,uv);}";
const FINAL_VSH_330: &str = "#version 330 compatibility\nout vec2 uv;void main(){uv=gl_MultiTexCoord0.xy;gl_Position=ftransform();}";
const FINAL_DEPTH_BITS: &str = "#version 330 compatibility\nuniform sampler2D depthtex0;in vec2 uv;out vec4 outColor;void main(){uint b=floatBitsToUint(texture(depthtex0,uv).r);outColor=vec4(float(b&255u),float((b>>8u)&255u),float((b>>16u)&255u),float((b>>24u)&255u))/255.0;}";

fn pack_files(entries: &[(&str, &str)]) -> Vec<(String, String)> {
    entries
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect()
}

fn terrain_pack(props: &str, fsh: &str, read_depth: bool) -> Vec<(String, String)> {
    let (fv, ff) = if read_depth {
        (FINAL_VSH_330, FINAL_DEPTH_BITS)
    } else {
        (VERTEX, FINAL_COLOR)
    };
    pack_files(&[
        ("shaders.properties", props),
        ("gbuffers_terrain.vsh", TERRAIN_VSH),
        ("gbuffers_terrain.fsh", fsh),
        ("final.vsh", fv),
        ("final.fsh", ff),
    ])
}

fn load_pack(
    gpu: &Gpu,
    color: &wgpu::TextureView,
    files: Vec<(String, String)>,
    split: bool,
) -> PackPost {
    const ATTRS: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4];
    let layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vert>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRS,
    })];
    let gbuf = horizon_shaders::GbuffersInputs {
        declarations: "layout(location=0) in vec3 p;\nlayout(location=1) in vec4 c;\n".into(),
        body: "hz_Vertex=vec4(p,1.0);hz_Color=c;hz_MultiTexCoord0=vec4(0.0);hz_MultiTexCoord1=vec4(240.0);hz_MultiTexCoord2=vec4(240.0);hz_Normal=vec3(0.0,0.0,1.0);\n".into(),
        ..Default::default()
    };
    let inputs = horizon_shaders::GameInputs {
        terrain: Some(gbuf.clone()),
        terrain_one_pass: Some(gbuf.clone()),
        terrain_parts: split.then(|| [gbuf.clone(), gbuf]),
        ..Default::default()
    };
    let terrain = Some(Geometry {
        buffers: &layouts,
        table: None,
        depth_write: true,
        atlas: None,
        material_maps: false,
        ids: None,
        cull: false,
    });
    gpu.load(
        files,
        World {
            atlas: None,
            material_maps: None,
            lightmap: color.clone(),
            terrain,
            block_ids: &[],
            sprite_rects: &[],
            celestial: None,
            gui_size: SIZE,
            clouds: None,
            weather: false,
            hand: false,
        },
        inputs,
    )
}

fn cleared_targets(gpu: &Gpu) -> (wgpu::TextureView, wgpu::TextureView) {
    let (color, depth) = (gpu.texture(T::Rgba8Unorm), gpu.texture(T::Depth32Float));
    gpu.clear(&color, &depth, 0.35);
    (color, depth)
}

fn layered_verts() -> Vec<Vert> {
    [
        quad(-1.0, -1.0, 1.0, 1.0, 0.60, [1.0, 0.0, 0.0, 1.0]), // behind world depth (GL 0.65)
        quad(-1.0, -1.0, 1.0, 1.0, 0.00, [0.0, 1.0, 0.0, 1.0]), // mid opaque green (GL 0.50)
        quad(-1.0, -1.0, 0.0, 1.0, -0.50, [0.0, 0.0, 1.0, 1.0]), // near opaque blue (GL 0.25)
        quad(-1.0, -1.0, 0.0, 0.0, -0.50, [1.0, 1.0, 0.0, 0.0]), // coplanar discard -> keeps blue
        quad(-1.0, 0.0, 0.0, 1.0, -0.50, [1.0, 0.0, 1.0, 1.0]), // coplanar opaque -> magenta wins
        quad(0.0, -1.0, 1.0, 1.0, -0.70, [0.0, 1.0, 1.0, 0.5]), // nearest checkerboard cutout cyan
    ]
    .concat()
}

fn vbuf(gpu: &Gpu, verts: &[Vert]) -> wgpu::Buffer {
    gpu.device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Depth pre-pass verts"),
            contents: bytemuck::cast_slice(verts),
            usage: wgpu::BufferUsages::VERTEX,
        })
}

fn run_scene(
    gpu: &Gpu,
    read_depth: bool,
    mutate: impl FnOnce(&mut PackPost),
) -> ((bool, bool), usize, Vec<[u8; 4]>) {
    let (color, depth) = cleared_targets(gpu);
    let files = terrain_pack("blend.gbuffers_terrain=off\n", HEAVY_CUTOUT_FSH, read_depth);
    let mut post = load_pack(gpu, &color, files, false);
    post.prepass_tune = None;
    mutate(&mut post);
    let (active, verts) = (post.terrain_depth_prepass_active(), layered_verts());
    let (vb, hud) = (vbuf(gpu, &verts), HudBatch::scratch(SIZE));
    let (frame, mut calls) = (fixture_frame(&hud), 0usize);
    let px = gpu.render(&mut post, &color, &depth, &frame, &mut |rp, l, _, _, _| {
        if l == TerrainList::Solid {
            calls += 1;
            rp.set_vertex_buffer(0, vb.slice(..));
            rp.draw(0..verts.len() as u32, 0..1);
        }
    });
    (active, calls, px)
}

#[test]
fn depth_prepass_matches_single_pass_color_and_depth_across_overlaps_and_coplanar_discards() {
    let _gpu = crate::gfx::test_gpu::lock();
    let (Some(pre_gpu), Some(ref_gpu)) = (gpu_early_depth(), Gpu::new()) else {
        return;
    };
    let expect = expect_prepass(&pre_gpu);

    for read_depth in [false, true] {
        let (pa, pc, px) = run_scene(&pre_gpu, read_depth, |_| {});
        let (ra, rc, rx) = run_scene(&ref_gpu, read_depth, |_| {});
        assert_eq!((ra, rc), ((false, false), 1));
        assert_eq!((pa, pc), ((expect, false), if expect { 2 } else { 1 }));
        assert_eq!(px, rx, "mismatch (read_depth={read_depth})");
        // Measured GPUs draw it once until a trial finds the pre-pass faster.
        let untimed = |post: &mut PackPost| {
            post.prepass_tune = Some(crate::gfx::tune::Tune::new(&crate::gfx::tune::PACK_PREPASS));
        };
        let (ta, tc, tx) = run_scene(&pre_gpu, read_depth, untimed);
        assert_eq!((ta, tc), ((expect, false), 1));
        assert_eq!(tx, rx, "mismatch before a trial (read_depth={read_depth})");
        if !read_depth {
            let has = |f: fn(&[u8; 4]) -> bool| px.iter().any(f);
            assert!(has(|p| p[2] > 200 && p[0] < 30 && p[1] < 30));
            assert!(has(|p| p[0] > 200 && p[2] > 200 && p[1] < 30));
            assert!(has(|p| p[1] > 200 && p[0] < 30 && p[2] < 30));
            assert!(has(|p| p[1] > 200 && p[2] > 200 && p[0] < 30));
            assert!(!has(|p| p[0] > 200 && p[1] < 30 && p[2] < 30));
        } else {
            let ds = px.iter().map(|p| f32::from_bits(u32::from_le_bytes(*p)));
            assert!(
                [0.15_f32, 0.25, 0.50]
                    .iter()
                    .all(|&t| ds.clone().any(|d| (d - t).abs() < 1e-4))
            );
        }
    }
}

#[test]
fn depth_prepass_split_runs_per_part_and_excludes_blend_and_frag_depth() {
    let _gpu = crate::gfx::test_gpu::lock();
    let (Some(pre_gpu), Some(ref_gpu)) = (gpu_early_depth(), Gpu::new()) else {
        return;
    };
    let expect = expect_prepass(&pre_gpu);
    use TerrainList as L;

    let run_split = |gpu: &Gpu, solid_fsh: &str| {
        let props = "blend.gbuffers_terrain_solid=off\nblend.gbuffers_terrain_cutout=off\n";
        let files = pack_files(&[
            ("shaders.properties", props),
            ("gbuffers_terrain_solid.vsh", TERRAIN_VSH),
            ("gbuffers_terrain_solid.fsh", solid_fsh),
            ("gbuffers_terrain_cutout.vsh", TERRAIN_VSH),
            ("gbuffers_terrain_cutout.fsh", HEAVY_CUTOUT_FSH),
            ("final.vsh", VERTEX),
            ("final.fsh", FINAL_COLOR),
        ]);
        let (color, depth) = cleared_targets(gpu);
        let mut post = load_pack(gpu, &color, files, true);
        post.prepass_tune = None;
        let active = post.terrain_depth_prepass_active();
        let vs = vbuf(gpu, &quad(-1.0, -1.0, 1.0, 1.0, 0.0, [0.0, 1.0, 0.0, 1.0]));
        let vc = vbuf(gpu, &quad(-1.0, -1.0, 1.0, 1.0, -0.5, [0.0, 1.0, 1.0, 0.5]));
        let (hud, mut lists) = (HudBatch::scratch(SIZE), Vec::new());
        let frame = fixture_frame(&hud);
        let px = gpu.render(&mut post, &color, &depth, &frame, &mut |rp, l, _, _, _| {
            lists.push(l);
            let vb = match l {
                L::SolidOpaque => &vs,
                L::SolidCutout => &vc,
                _ => return,
            };
            rp.set_vertex_buffer(0, vb.slice(..));
            rp.draw(0..6, 0..1);
        });
        (active, lists, px)
    };
    let (pa, pl, px) = run_split(&pre_gpu, SIMPLE_SOLID_FSH);
    let (ra, rl, rx) = run_split(&ref_gpu, SIMPLE_SOLID_FSH);
    assert_eq!(
        (ra, rl),
        ((false, false), vec![L::SolidOpaque, L::SolidCutout])
    );
    assert_eq!(pa, (false, expect));
    if expect {
        assert_eq!(pl, vec![L::SolidOpaque, L::SolidCutout, L::SolidCutout]);
    }
    assert_eq!(px, rx);
    let (ba, bl, bx) = run_split(&pre_gpu, HEAVY_CUTOUT_FSH);
    assert_eq!(
        (ba, bx),
        ((expect, expect), run_split(&ref_gpu, HEAVY_CUTOUT_FSH).2)
    );
    if expect {
        assert_eq!(
            bl,
            vec![
                L::SolidOpaque,
                L::SolidCutout,
                L::SolidOpaque,
                L::SolidCutout
            ]
        );
    }

    let color = pre_gpu.texture(T::Rgba8Unorm);
    let off = |props, fsh| {
        let p = load_pack(&pre_gpu, &color, terrain_pack(props, fsh, false), false);
        assert_eq!(p.terrain_depth_prepass_active(), (false, false));
    };
    off(
        "blend.gbuffers_terrain=SRC_ALPHA ONE_MINUS_SRC_ALPHA ONE ZERO\n",
        HEAVY_CUTOUT_FSH,
    );
    let fd = HEAVY_CUTOUT_FSH.replace(
        "gl_FragData[0]=color;",
        "gl_FragDepth=gl_FragCoord.z;gl_FragData[0]=color;",
    );
    assert!(fd.contains("gl_FragDepth"));
    off("blend.gbuffers_terrain=off\n", &fd);
}

#[test]
fn depth_prepass_refused_optional_job_leaves_slot_empty_and_falls_back() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(g) = gpu_early_depth() else { return };
    let wgsl = |s: &str| {
        let source = wgpu::ShaderSource::Wgsl(s.into());
        g.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source,
        })
    };
    let bad = RenderJob {
        label: "bad optional".into(),
        layout: g.device.create_pipeline_layout(&Default::default()),
        vs: wgsl(
            "@vertex fn main() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0,0.0,0.0,1.0); }",
        ),
        fs: wgsl("@fragment fn main() -> @location(0) vec4<u32> { return vec4<u32>(0u); }"),
        buffers: vec![],
        primitive: Default::default(),
        depth_stencil: None,
        targets: vec![Some(wgpu::ColorTargetState {
            format: T::Rgba8Unorm,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        })],
    };
    let (sp, ss) = (Slot::default(), Slot::default());
    let jobs = [Job::OptionalRender(sp.clone(), bad.clone())];
    let progress = CompileProgress::default();
    let refused = compile(&g.device, &jobs, &Default::default(), &progress);
    assert!(refused.is_none() && sp.get().is_none());
    assert_eq!(progress.counts(), Some((1, 1)));
    assert!(
        Job::OptionalRender(ss.clone(), bad)
            .create_checked(&g.device)
            .is_err()
    );
    assert!(ss.get().is_none());
    let (active, calls, px) = run_scene(&g, false, |post| {
        if let Some(pair) = post.terrain.as_mut().and_then(|t| t.depth_prepass.as_mut()) {
            pair[1] = sp;
        }
    });
    assert_eq!(
        (active, calls, px),
        ((false, false), 1, run_scene(&g, false, |_| {}).2)
    );
}
