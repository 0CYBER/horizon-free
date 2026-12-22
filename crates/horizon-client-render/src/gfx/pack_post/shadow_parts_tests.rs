//! Solid and cutout shadow terrain through `shadow_solid`, `shadow_cutout`, and Apple
//! tiled-GPU synthetic splitting of `shadow`.
use super::depth_test::{Gpu, SIZE, VERTEX, fixture_frame};
use super::*;
use crate::hud::HudBatch;
use wgpu::{TextureFormat as T, util::DeviceExt};

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const LAVA: u16 = 5;

fn shadow_terrain_inputs() -> horizon_shaders::GbuffersInputs {
    horizon_shaders::GbuffersInputs {
        declarations: "layout(location=0)in vec3 fixture_position;\n\
                       layout(location=2)in uint hz_v_layer;\n\
                       layout(location=3)in vec4 hz_v_color;\n"
            .into(),
        body: "hz_Vertex=vec4(fixture_position,1.0);hz_Color=vec4(1.0);hz_MultiTexCoord0=vec4(0.0);\
               hz_MultiTexCoord1=vec4(240.0);hz_MultiTexCoord2=vec4(240.0);hz_Normal=vec3(0.0,0.0,1.0);\n"
            .into(),
        ..Default::default()
    }
}

struct ShadowStripResult {
    pixels: Vec<[u8; 4]>,
    split: bool,
    passes: Vec<String>,
    seen: Vec<TerrainList>,
}

fn run_shadow_strips(
    programs: Vec<(String, String)>,
    final_fsh: &str,
    split_terrain_parts: bool,
) -> Option<ShadowStripResult> {
    let Some(gpu) = Gpu::new() else {
        eprintln!("SHADOW_PARTS_NO_ADAPTER");
        return None;
    };
    let mut files = vec![
        ("final.vsh".to_owned(), VERTEX.to_owned()),
        ("final.fsh".to_owned(), final_fsh.to_owned()),
    ];
    files.extend(programs);
    let mut inputs = super::super::pack_atlas::game_terrain(
        Some(shadow_terrain_inputs()),
        &[LAVA, LAVA + 1],
        false,
    );
    inputs.split_terrain_parts = split_terrain_parts;
    const ATTRS: [wgpu::VertexAttribute; 3] =
        wgpu::vertex_attr_array![0=>Float32x3,2=>Uint32,3=>Unorm8x4];
    let layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: 20,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRS,
    })];
    let color = gpu.texture(T::Rgba8Unorm);
    let depth = gpu.texture(T::Depth32Float);
    let mut post = gpu.load(
        files,
        World {
            atlas: None,
            material_maps: None,
            lightmap: color.clone(),
            terrain: Some(Geometry {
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
            hand: false,
        },
        inputs,
    );
    assert!(post.has_shadow(), "{:?}", post.notes);
    let opaque = u32::from(crate::mesher::OPAQUE_LAYER);
    let mut vertices: Vec<u32> = Vec::new();
    for (i, layer) in [opaque | 1, 2, u32::from(LAVA)].into_iter().enumerate() {
        let (x0, x1) = (
            -1.0 + i as f32 * 2.0 / 3.0,
            -1.0 + (i + 1) as f32 * 2.0 / 3.0,
        );
        let corners = [[x0, -1.0], [x1, -1.0], [x1, 1.0], [x0, 1.0]];
        for corner in [0, 1, 2, 0, 2, 3] {
            let [x, y] = corners[corner];
            vertices.extend([
                x.to_bits(),
                f32::to_bits(y),
                0f32.to_bits(),
                layer,
                0xFFFF_FFFF,
            ]);
        }
    }
    let buffer = gpu
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Shadow parts fixture"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
    let hud = HudBatch::scratch(SIZE);
    let frame = fixture_frame(&hud);
    let mut seen = Vec::new();
    let pixels = gpu.render(
        &mut post,
        &color,
        &depth,
        &frame,
        &mut |rp, list, _, _, _| match list {
            TerrainList::ShadowSolid => {
                seen.push(list);
                rp.set_vertex_buffer(0, buffer.slice(..));
                rp.draw(0..18, 0..1);
            }
            TerrainList::ShadowSolidOpaque => {
                seen.push(list);
                rp.set_vertex_buffer(0, buffer.slice(..));
                // Opaque strip (0..6) and lava strip (12..18); pass all 18 to verify part clip too.
                rp.draw(0..18, 0..1);
            }
            TerrainList::ShadowSolidCutout => {
                seen.push(list);
                rp.set_vertex_buffer(0, buffer.slice(..));
                rp.draw(0..18, 0..1);
            }
            _ => {}
        },
    );
    Some(ShadowStripResult {
        pixels,
        split: post.split_shadow_terrain(),
        passes: post.recorded_shadow_terrain_passes,
        seen,
    })
}

fn strip_colors(pixels: &[[u8; 4]], rows: std::ops::Range<usize>) -> [Option<[u8; 3]>; 3] {
    let colour = |x: usize, y: usize| {
        let [r, g, b, _] = pixels[y * SIZE[0] as usize + x];
        Some([r, g, b]).filter(|&c| c != [0, 0, 0])
    };
    [0..5, 6..10, 11..16].map(|columns| {
        let first = colour(columns.start, rows.start);
        for x in columns.clone() {
            for y in rows.clone() {
                assert_eq!(colour(x, y), first, "strip {columns:?} at ({x}, {y})");
            }
        }
        first
    })
}

/// With `split_terrain_parts` (Apple tiled GPUs), a one-pass `shadow` shader whose entity-only
/// discards fold away splits into solid (discard-free) and cutout parts inside one shared render
/// pass while producing identical shadowcolor pixels and `alphaTestRef` values to the combined
/// one-pass path.
#[test]
fn synthetic_shadow_split_shares_one_pass_and_matches_combined_semantics() {
    let _gpu = crate::gfx::test_gpu::lock();
    let final_fsh = "#version 120\n\
                     uniform sampler2D shadowcolor0;\n\
                     varying vec2 uv;\n\
                     const int shadowMapResolution = 16;\n\
                     const vec4 shadowcolor0ClearColor = vec4(0.0, 0.0, 0.0, 1.0);\n\
                     void main(){gl_FragColor=vec4(texture2D(shadowcolor0,uv).rgb,1.0);}";

    let shadow_vsh = "#version 120\nvoid main(){gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}";
    let shadow_fsh_low_alpha = "#version 120\n\
        uniform int entityId;\n\
        uniform int currentRenderedItemId;\n\
        uniform bool isElytraFlying;\n\
        /* DRAWBUFFERS:0 */\n\
        void main(){\n\
            if (currentRenderedItemId == 45124 && !isElytraFlying) discard;\n\
            if (entityId > 0) discard;\n\
            gl_FragData[0] = vec4(1.0, 0.0, 0.0, 0.05);\n\
        }";
    let files = vec![
        ("shadow.vsh".to_owned(), shadow_vsh.to_owned()),
        ("shadow.fsh".to_owned(), shadow_fsh_low_alpha.to_owned()),
    ];
    let Some(combined) = run_shadow_strips(files.clone(), final_fsh, false) else {
        return;
    };
    let Some(split) = run_shadow_strips(files, final_fsh, true) else {
        return;
    };
    assert!(!combined.split);
    assert!(split.split);
    assert_eq!(combined.passes, ["shadow"]);
    assert_eq!(combined.seen, [TerrainList::ShadowSolid]);
    assert_eq!(split.passes, ["shadow"]);
    assert_eq!(
        split.seen,
        [
            TerrainList::ShadowSolidOpaque,
            TerrainList::ShadowSolidCutout
        ]
    );
    let combined_strips = strip_colors(&combined.pixels, 0..SIZE[1] as usize);
    let split_strips = strip_colors(&split.pixels, 0..SIZE[1] as usize);
    assert_eq!(split_strips, combined_strips);
    // Opaque + lava keep alpha 0.05; cutout discards at <= 0.1.
    assert_eq!(split_strips, [Some(RED), None, Some(RED)]);

    // `alphaTestRef` reads 0.0 for opaque/lava and 0.1 for cutout in both modes.
    let ref_files = vec![
        (
            "shadow.vsh".to_owned(),
            "#version 120\nuniform float alphaTestRef;\nvarying float ref;\n\
             void main(){ref=alphaTestRef;gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}"
                .to_owned(),
        ),
        (
            "shadow.fsh".to_owned(),
            "#version 120\nvarying float ref;\n/* DRAWBUFFERS:0 */\n\
             void main(){gl_FragData[0]=vec4(1.0,ref*10.0,0.0,1.0);}"
                .to_owned(),
        ),
    ];
    let Some(ref_c) = run_shadow_strips(ref_files.clone(), final_fsh, false) else {
        return;
    };
    let Some(ref_s) = run_shadow_strips(ref_files, final_fsh, true) else {
        return;
    };
    assert_eq!(
        strip_colors(&ref_s.pixels, 0..SIZE[1] as usize),
        strip_colors(&ref_c.pixels, 0..SIZE[1] as usize)
    );
    assert_eq!(
        strip_colors(&ref_s.pixels, 0..SIZE[1] as usize),
        [Some(RED), Some([255, 255, 0]), Some(RED)]
    );
    assert_eq!(ref_s.passes, ["shadow"]);
    assert_eq!(
        ref_s.seen,
        [
            TerrainList::ShadowSolidOpaque,
            TerrainList::ShadowSolidCutout
        ]
    );
}

/// Overlapping equal-depth opaque and cutout shadow quads intentionally resolve in Iris's
/// canonical solid-before-cutout layer order under synthetic splitting (`LessEqual` keeps the
/// later cutout colour), matching the terrain split contract (`#25527`).
#[test]
fn synthetic_shadow_split_draws_solid_before_cutout_on_equal_depth_overlap() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Gpu::new() else {
        return;
    };
    let vsh = "#version 120\n\
        uniform float alphaTestRef;\n\
        varying float is_cutout;\n\
        void main() { is_cutout = alphaTestRef * 10.0; gl_Position = vec4(gl_Vertex.xy, 0.0, 1.0); }\n";
    let fsh = "#version 120\n\
        varying float is_cutout;\n\
        /* DRAWBUFFERS:0 */\n\
        void main() { gl_FragData[0] = vec4(1.0 - is_cutout, is_cutout, 0.0, 1.0); }\n";
    let final_fsh = "#version 120\n\
        const int shadowMapResolution = 16;\n\
        uniform sampler2D shadowcolor0;\n\
        varying vec2 uv;\n\
        void main() { gl_FragColor = vec4(texture2D(shadowcolor0, uv).rgb, 1.0); }\n";
    let files = vec![
        ("final.vsh".to_owned(), VERTEX.to_owned()),
        ("final.fsh".to_owned(), final_fsh.to_owned()),
        ("shadow.vsh".to_owned(), vsh.to_owned()),
        ("shadow.fsh".to_owned(), fsh.to_owned()),
    ];
    let mut inputs = super::super::pack_atlas::game_terrain(
        Some(shadow_terrain_inputs()),
        &[LAVA, LAVA + 1],
        false,
    );
    inputs.split_terrain_parts = true;
    const ATTRS: [wgpu::VertexAttribute; 3] =
        wgpu::vertex_attr_array![0=>Float32x3,2=>Uint32,3=>Unorm8x4];
    let layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: 20,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRS,
    })];
    let color = gpu.texture(T::Rgba8Unorm);
    let depth = gpu.texture(T::Depth32Float);
    let mut post = gpu.load(
        files,
        World {
            atlas: None,
            material_maps: None,
            lightmap: color.clone(),
            terrain: Some(Geometry {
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
            hand: false,
        },
        inputs,
    );
    assert!(post.split_shadow_terrain(), "{:?}", post.notes);
    let opaque = u32::from(crate::mesher::OPAQUE_LAYER);
    let mut vertices: Vec<u32> = Vec::new();
    // Place cutout first and opaque second in the same vertex buffer at identical z = 0.0.
    // Under synthetic splitting, solid draws first (red) and cutout draws second (green),
    // so `LessEqual` retains green (matching Iris's solid-before-cutout layer order).
    let corners = [[-1.0f32, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    for layer in [2u32, opaque | 1] {
        for corner in [0, 1, 2, 0, 2, 3] {
            let [x, y] = corners[corner];
            vertices.extend([x.to_bits(), y.to_bits(), 0f32.to_bits(), layer, 0xFFFF_FFFF]);
        }
    }
    let buffer = gpu
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Shadow overlap fixture"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
    let hud = HudBatch::scratch(SIZE);
    let frame = fixture_frame(&hud);
    let pixels = gpu.render(
        &mut post,
        &color,
        &depth,
        &frame,
        &mut |rp, list, _, _, _| match list {
            TerrainList::ShadowSolidOpaque | TerrainList::ShadowSolidCutout => {
                rp.set_vertex_buffer(0, buffer.slice(..));
                rp.draw(0..12, 0..1);
            }
            _ => {}
        },
    );
    assert_eq!(post.recorded_shadow_terrain_passes, ["shadow"]);
    assert_eq!(
        [pixels[0][0], pixels[0][1], pixels[0][2]],
        GREEN,
        "split shadow pass must draw solid before cutout so equal-depth overlap keeps cutout (Iris order): {:?}",
        pixels[0]
    );
}

/// Authored `shadow_solid` and `shadow_cutout` with different `DRAWBUFFERS` fall back to two
/// separate shadow passes; a `shadowcolor1` buffer written only by `shadow_cutout` must clear on
/// first write and survive `clear_rest`.
#[test]
fn authored_shadow_split_different_drawbuffers_falls_back_and_preserves_second_pass_writes() {
    let _gpu = crate::gfx::test_gpu::lock();
    let final_fsh = "#version 120\n\
        uniform sampler2D shadowcolor0;\n\
        uniform sampler2D shadowcolor1;\n\
        varying vec2 uv;\n\
        const int shadowMapResolution = 16;\n\
        const vec4 shadowcolor0ClearColor = vec4(0.0, 0.0, 0.0, 1.0);\n\
        const vec4 shadowcolor1ClearColor = vec4(0.0, 0.0, 0.0, 1.0);\n\
        void main(){\n\
            vec3 c = uv.y > 0.5 ? texture2D(shadowcolor0, uv).rgb : texture2D(shadowcolor1, uv).rgb;\n\
            gl_FragColor = vec4(c, 1.0);\n\
        }";
    let vsh = "#version 120\nvoid main(){gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}";
    let files = vec![
        ("shadow_solid.vsh".to_owned(), vsh.to_owned()),
        (
            "shadow_solid.fsh".to_owned(),
            "#version 120\n/* DRAWBUFFERS:0 */\n\
             void main(){gl_FragData[0]=vec4(0.0,1.0,0.0,1.0);}"
                .to_owned(),
        ),
        ("shadow_cutout.vsh".to_owned(), vsh.to_owned()),
        (
            "shadow_cutout.fsh".to_owned(),
            "#version 120\n/* DRAWBUFFERS:01 */\n\
             void main(){gl_FragData[0]=vec4(0.0,0.0,1.0,1.0);gl_FragData[1]=vec4(1.0,0.0,0.0,1.0);}"
                .to_owned(),
        ),
    ];
    let Some(res) = run_shadow_strips(files, final_fsh, false) else {
        return;
    };
    assert!(res.split);
    assert_eq!(res.passes, ["shadow_solid", "shadow_cutout"]);
    assert_eq!(
        res.seen,
        [
            TerrainList::ShadowSolidOpaque,
            TerrainList::ShadowSolidCutout
        ]
    );
    // Screen row 0 is GL uv.y = 1.0 (top half shows shadowcolor0); bottom half shows shadowcolor1.
    let top_shadowcolor0 = strip_colors(&res.pixels, 0..7);
    let bottom_shadowcolor1 = strip_colors(&res.pixels, 9..SIZE[1] as usize);
    assert_eq!(top_shadowcolor0, [Some(GREEN), Some(BLUE), Some(GREEN)]);
    assert_eq!(bottom_shadowcolor1, [None, Some(RED), None]);
}

/// Authored `shadow_cutout` uniforms must invalidate the shadow cache hash just like `shadow`.
#[test]
fn shadow_cutout_uniforms_participate_in_shadow_cache_hash() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Gpu::new() else {
        return;
    };
    let files = vec![
        ("final.vsh".to_owned(), VERTEX.to_owned()),
        (
            "final.fsh".to_owned(),
            "#version 120\nuniform sampler2D shadowcolor0;\nvarying vec2 uv;\n\
             const int shadowMapResolution = 16;\n\
             void main(){gl_FragColor=vec4(texture2D(shadowcolor0,uv).rgb,1.0);}"
                .to_owned(),
        ),
        (
            "shadow_solid.vsh".to_owned(),
            "#version 120\nvoid main(){gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}".to_owned(),
        ),
        (
            "shadow_solid.fsh".to_owned(),
            "#version 120\n/* DRAWBUFFERS:0 */\nvoid main(){gl_FragData[0]=vec4(1.0);}".to_owned(),
        ),
        (
            "shadow_cutout.vsh".to_owned(),
            "#version 120\nuniform float frameTimeCounter;\n\
             void main(){gl_Position=vec4(gl_Vertex.xy + vec2(frameTimeCounter * 0.0),0.0,1.0);}"
                .to_owned(),
        ),
        (
            "shadow_cutout.fsh".to_owned(),
            "#version 120\n/* DRAWBUFFERS:0 */\nvoid main(){gl_FragData[0]=vec4(1.0);}".to_owned(),
        ),
    ];
    let inputs = super::super::pack_atlas::game_terrain(
        Some(shadow_terrain_inputs()),
        &[LAVA, LAVA + 1],
        false,
    );
    const ATTRS: [wgpu::VertexAttribute; 3] =
        wgpu::vertex_attr_array![0=>Float32x3,2=>Uint32,3=>Unorm8x4];
    let layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: 20,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRS,
    })];
    let color = gpu.texture(T::Rgba8Unorm);
    let mut post = gpu.load(
        files,
        World {
            atlas: None,
            material_maps: None,
            lightmap: color.clone(),
            terrain: Some(Geometry {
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
            hand: false,
        },
        inputs,
    );
    assert!(post.split_shadow_terrain());
    let hud = HudBatch::scratch(SIZE);
    let mut frame = fixture_frame(&hud);
    frame.shader_game_time = 1.0;
    post.uniforms.update(&frame, &frame.pack, SIZE);
    let h1 = post.shadow_uniforms_hash();
    frame.shader_game_time = 2.5;
    post.uniforms.update(&frame, &frame.pack, SIZE);
    let h2 = post.shadow_uniforms_hash();
    assert_ne!(
        h1, h2,
        "shadow_cutout uniform change must change cache hash"
    );
}

/// When `shadow_cutout` samples an unwritten `shadowcolor1` (which `shadowcomp` dirtied on the
/// previous frame), `ShadowTargets::begin_frame` must clear `shadowcolor1` before `shadow_cutout`
/// runs so the sampler reads the clear colour instead of stale frame-0 data.
#[test]
fn shadow_cutout_sampling_unwritten_shadowcolor_sees_clear_not_stale_frame() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Gpu::new() else {
        return;
    };
    let vsh = "#version 120\nvoid main(){gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}";
    let files = vec![
        ("final.vsh".to_owned(), VERTEX.to_owned()),
        (
            "final.fsh".to_owned(),
            "#version 120\n\
             uniform sampler2D shadowcolor0;\n\
             varying vec2 uv;\n\
             const int shadowMapResolution = 16;\n\
             const vec4 shadowcolor0ClearColor = vec4(0.0, 0.0, 0.0, 1.0);\n\
             const vec4 shadowcolor1ClearColor = vec4(0.0, 1.0, 0.0, 1.0);\n\
             void main(){gl_FragColor=vec4(texture2D(shadowcolor0,uv).rgb,1.0);}"
                .to_owned(),
        ),
        ("shadow_solid.vsh".to_owned(), vsh.to_owned()),
        (
            "shadow_solid.fsh".to_owned(),
            "#version 120\n/* DRAWBUFFERS:0 */\n\
             void main(){gl_FragData[0]=vec4(0.0,0.0,1.0,1.0);}"
                .to_owned(),
        ),
        ("shadow_cutout.vsh".to_owned(), vsh.to_owned()),
        (
            "shadow_cutout.fsh".to_owned(),
            "#version 120\n\
             uniform sampler2D shadowcolor1;\n\
             /* DRAWBUFFERS:0 */\n\
             void main(){gl_FragData[0]=vec4(texture2D(shadowcolor1,vec2(0.5)).rgb,1.0);}"
                .to_owned(),
        ),
        ("shadowcomp.vsh".to_owned(), VERTEX.to_owned()),
        (
            "shadowcomp.fsh".to_owned(),
            "#version 120\n/* DRAWBUFFERS:1 */\n\
             void main(){gl_FragData[0]=vec4(1.0,0.0,0.0,1.0);}"
                .to_owned(),
        ),
    ];
    let inputs = super::super::pack_atlas::game_terrain(
        Some(shadow_terrain_inputs()),
        &[LAVA, LAVA + 1],
        false,
    );
    const ATTRS: [wgpu::VertexAttribute; 3] =
        wgpu::vertex_attr_array![0=>Float32x3,2=>Uint32,3=>Unorm8x4];
    let layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: 20,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRS,
    })];
    let color = gpu.texture(T::Rgba8Unorm);
    let depth = gpu.texture(T::Depth32Float);
    let mut post = gpu.load(
        files,
        World {
            atlas: None,
            material_maps: None,
            lightmap: color.clone(),
            terrain: Some(Geometry {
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
            hand: false,
        },
        inputs,
    );
    let opaque = u32::from(crate::mesher::OPAQUE_LAYER);
    let mut vertices: Vec<u32> = Vec::new();
    for (i, layer) in [opaque | 1, 2, u32::from(LAVA)].into_iter().enumerate() {
        let (x0, x1) = (
            -1.0 + i as f32 * 2.0 / 3.0,
            -1.0 + (i + 1) as f32 * 2.0 / 3.0,
        );
        let corners = [[x0, -1.0], [x1, -1.0], [x1, 1.0], [x0, 1.0]];
        for corner in [0, 1, 2, 0, 2, 3] {
            let [x, y] = corners[corner];
            vertices.extend([
                x.to_bits(),
                f32::to_bits(y),
                0f32.to_bits(),
                layer,
                0xFFFF_FFFF,
            ]);
        }
    }
    let buffer = gpu
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Shadow pre-clear fixture"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
    let hud = HudBatch::scratch(SIZE);
    let frame = fixture_frame(&hud);
    // Run 3 frames: shadowcomp writes RED into shadowcolor1 every frame, flipping sides;
    // shadow_cutout must STILL read GREEN (shadowcolor1ClearColor) on frames 0, 1, and 2.
    for f in 0..3 {
        let pixels = gpu.render(
            &mut post,
            &color,
            &depth,
            &frame,
            &mut |rp, list, _, _, _| {
                if list.shadow_solid() {
                    rp.set_vertex_buffer(0, buffer.slice(..));
                    rp.draw(0..18, 0..1);
                }
            },
        );
        assert_eq!(
            strip_colors(&pixels, 0..SIZE[1] as usize),
            [Some(BLUE), Some(GREEN), Some(BLUE)],
            "frame {f}: shadow_cutout must read fresh shadowcolor1 clear (GREEN), not stale RED"
        );
    }
}

/// `TerrainInput::fits` must account for `post.shadow_cutout` using pack storage buffers.
#[test]
fn terrain_input_fits_accounts_for_shadow_cutout_storage_buffers() {
    use std::io::{Cursor, Write};
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, src: &str| {
        zip.start_file(
            format!("shaders/{name}"),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(src.as_bytes()).unwrap();
    };
    add(
        "shaders.properties",
        "bufferObject.0 = 16\nbufferObject.1 = 16\n",
    );
    add("final.vsh", VERTEX);
    add(
        "final.fsh",
        "#version 120\nuniform sampler2D shadowcolor0;\nvarying vec2 uv;\n\
         void main(){gl_FragColor=texture2D(shadowcolor0,uv);}\n",
    );
    let vsh = "#version 430 compatibility\nvoid main(){gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}\n";
    add("shadow_solid.vsh", vsh);
    add(
        "shadow_solid.fsh",
        "#version 430 compatibility\n/* DRAWBUFFERS:0 */\nvoid main(){gl_FragData[0]=vec4(1.0);}\n",
    );
    add("shadow_cutout.vsh", vsh);
    add(
        "shadow_cutout.fsh",
        "#version 430 compatibility\n\
         layout(std430, binding = 0) buffer Buf0 { float x; };\n\
         /* DRAWBUFFERS:0 */\n\
         void main(){gl_FragData[0]=vec4(x, 0.0, 0.0, 1.0);}\n",
    );
    let pack = horizon_shaders::Pack::from_zip_bytes(
        "shadow-cutout-storage-fit",
        zip.finish().unwrap().into_inner(),
    )
    .unwrap();
    let mut macros = horizon_shaders::Macros::standard();
    let (props, _) = horizon_shaders::read_properties(&pack, &mut macros);
    let inputs = super::super::pack_atlas::game_terrain(
        Some(shadow_terrain_inputs()),
        &[LAVA, LAVA + 1],
        false,
    );
    let post = horizon_shaders::load_post(&pack, "", &props, &macros, &inputs);
    assert!(
        post.shadow_cutout
            .as_ref()
            .and_then(|p| p.program.as_ref())
            .is_some_and(|p| !p.interface.buffers.is_empty()),
        "{:?}",
        post.notes
    );
    assert!(!super::super::pack_atlas::TerrainInput::fits(&post, 4));
    assert!(super::super::pack_atlas::TerrainInput::fits(&post, 5));
}

/// Authored split shadow programs must reject wrong-part vertices BEFORE running pack vertex
/// code so distant tiles (which submit `Quads::All` to both parts) cannot execute vertex storage
/// writes for the wrong terrain part.
#[test]
fn wrong_part_vertices_skip_vertex_storage_writes_in_authored_shadow_split() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Gpu::new() else {
        return;
    };
    let vertex_storage = gpu
        .adapter
        .get_downlevel_capabilities()
        .flags
        .contains(wgpu::DownlevelFlags::VERTEX_STORAGE)
        && gpu
            .device
            .features()
            .contains(wgpu::Features::VERTEX_WRITABLE_STORAGE);
    if !crate::gfx::test_gpu::require_support(vertex_storage, "no vertex writable storage") {
        return;
    }
    let files = vec![
        (
            "shaders.properties".to_owned(),
            "bufferObject.0 = 16\n".to_owned(),
        ),
        ("final.vsh".to_owned(), VERTEX.to_owned()),
        (
            "final.fsh".to_owned(),
            "#version 430 compatibility\n\
             layout(std430, binding = 0) buffer Counter { uint hits; };\n\
             uniform sampler2D shadowcolor0;\n\
             const int shadowMapResolution = 16;\n\
             void main() { gl_FragColor = vec4(float(hits) / 255.0, texture2D(shadowcolor0, vec2(0.5)).g, 0.0, 1.0); }\n"
                .to_owned(),
        ),
        (
            "shadow_solid.vsh".to_owned(),
            "#version 430 compatibility\n\
             layout(std430, binding = 0) buffer Counter { uint hits; };\n\
             void main() {\n\
                 atomicAdd(hits, 1u);\n\
                 gl_Position = vec4(gl_Vertex.xy, 0.0, 1.0);\n\
             }\n"
                .to_owned(),
        ),
        (
            "shadow_solid.fsh".to_owned(),
            "#version 430 compatibility\n\
             /* DRAWBUFFERS:0 */\n\
             void main() { gl_FragData[0] = vec4(0.0, 1.0, 0.0, 1.0); }\n"
                .to_owned(),
        ),
        (
            "shadow_cutout.vsh".to_owned(),
            "#version 430 compatibility\n\
             void main() { gl_Position = vec4(gl_Vertex.xy, 0.0, 1.0); }\n"
                .to_owned(),
        ),
        (
            "shadow_cutout.fsh".to_owned(),
            "#version 430 compatibility\n\
             /* DRAWBUFFERS:0 */\n\
             void main() { gl_FragData[0] = vec4(0.0, 0.0, 1.0, 1.0); }\n"
                .to_owned(),
        ),
    ];
    let inputs = super::super::pack_atlas::game_terrain(
        Some(shadow_terrain_inputs()),
        &[LAVA, LAVA + 1],
        false,
    );
    const ATTRS: [wgpu::VertexAttribute; 3] =
        wgpu::vertex_attr_array![0=>Float32x3,2=>Uint32,3=>Unorm8x4];
    let layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: 20,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRS,
    })];
    let color = gpu.texture(T::Rgba8Unorm);
    let depth = gpu.texture(T::Depth32Float);
    let mut post = gpu.load(
        files,
        World {
            atlas: None,
            material_maps: None,
            lightmap: color.clone(),
            terrain: Some(Geometry {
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
            hand: false,
        },
        inputs,
    );
    assert!(post.split_shadow_terrain(), "{:?}", post.notes);
    let opaque = u32::from(crate::mesher::OPAQUE_LAYER);
    let mut vertices: Vec<u32> = Vec::new();
    // 6 opaque vertices, 6 cutout vertices, 6 lava vertices (12 solid + 6 cutout = 18 total).
    for (i, layer) in [opaque | 1, 2, u32::from(LAVA)].into_iter().enumerate() {
        let (x0, x1) = (
            -1.0 + i as f32 * 2.0 / 3.0,
            -1.0 + (i + 1) as f32 * 2.0 / 3.0,
        );
        let corners = [[x0, -1.0], [x1, -1.0], [x1, 1.0], [x0, 1.0]];
        for corner in [0, 1, 2, 0, 2, 3] {
            let [x, y] = corners[corner];
            vertices.extend([
                x.to_bits(),
                f32::to_bits(y),
                0f32.to_bits(),
                layer,
                0xFFFF_FFFF,
            ]);
        }
    }
    let buffer = gpu
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Shadow vertex storage clip fixture"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
    let hud = HudBatch::scratch(SIZE);
    let frame = fixture_frame(&hud);
    let pixels = gpu.render(
        &mut post,
        &color,
        &depth,
        &frame,
        &mut |rp, list, _, _, _| {
            if list.shadow_solid() {
                rp.set_vertex_buffer(0, buffer.slice(..));
                rp.draw(0..18, 0..1);
            }
        },
    );
    // Only the 12 solid vertices (6 opaque + 6 lava) must run `atomicAdd(hits, 1u)`; the 6 cutout
    // vertices must return before `hz_main()`.
    assert_eq!(
        pixels[0][0], 12,
        "cutout vertices must not execute shadow_solid vertex storage writes: {:?}",
        pixels[0]
    );
}

/// A depth-only authored `shadow_solid` (writing only `gl_FragDepth`, zero colour outputs) paired
/// with a generic `shadow` fallback for cutout must compile and draw both solid and cutout depths
/// into `shadowtex0` without disabling terrain shadows.
#[test]
fn depth_only_shadow_solid_with_generic_cutout_writes_both_depths() {
    let _gpu = crate::gfx::test_gpu::lock();
    let solid_vsh = "#version 120\nvoid main() { gl_Position = vec4(gl_Vertex.xy, 0.5, 1.0); }\n";
    let solid_fsh = "#version 120\nvoid main() { gl_FragDepth = 0.25; }\n";
    let cutout_vsh = "#version 120\nvoid main() { gl_Position = vec4(gl_Vertex.xy, 0.0, 1.0); }\n";
    let cutout_fsh = "#version 120\n\
        /* DRAWBUFFERS:0 */\n\
        void main() { gl_FragData[0] = vec4(0.0, 1.0, 0.0, 1.0); }\n";
    let final_fsh = "#version 120\n\
        const int shadowMapResolution = 16;\n\
        uniform sampler2D shadowtex0;\n\
        uniform sampler2D shadowcolor0;\n\
        varying vec2 uv;\n\
        void main() {\n\
            vec4 sc = texture2D(shadowcolor0, uv);\n\
            gl_FragColor = vec4(texture2D(shadowtex0, uv).r, sc.r, sc.g, 1.0);\n\
        }\n";
    let Some(res) = run_shadow_strips(
        vec![
            ("shadow_solid.vsh".to_owned(), solid_vsh.to_owned()),
            ("shadow_solid.fsh".to_owned(), solid_fsh.to_owned()),
            ("shadow.vsh".to_owned(), cutout_vsh.to_owned()),
            ("shadow.fsh".to_owned(), cutout_fsh.to_owned()),
        ],
        final_fsh,
        false,
    ) else {
        return;
    };
    assert!(res.split);
    assert_eq!(res.passes, ["shadow_solid", "shadow"]);
    let row = (SIZE[1] / 2 * SIZE[0]) as usize;
    let solid_px = res.pixels[row + 2];
    let cutout_px = res.pixels[row + 8];
    let lava_px = res.pixels[row + 13];
    // Solid + lava strips draw via depth-only `shadow_solid` (`gl_FragDepth = 0.25` -> ~64/255)
    // leaving `shadowcolor0` at its default white clear `(255, 255)`; cutout strip falls back to
    // generic `shadow` (`z = 0.5` -> ~128/255, writing green `sc.rg = (0, 255)`).
    assert!(
        (62..=66).contains(&solid_px[0]) && solid_px[1] == 255 && solid_px[2] == 255,
        "solid strip must have depth ~0.25 and untouched white shadowcolor0: {solid_px:?}"
    );
    assert!(
        (126..=130).contains(&cutout_px[0]) && cutout_px[1] == 0 && cutout_px[2] == 255,
        "cutout strip must have depth ~0.5 and green shadowcolor0: {cutout_px:?}"
    );
    assert!(
        (62..=66).contains(&lava_px[0]) && lava_px[1] == 255 && lava_px[2] == 255,
        "lava strip (solid) must have depth ~0.25 and untouched white shadowcolor0: {lava_px:?}"
    );
}

/// A depth-only `shadow_cutout` with no `DRAWBUFFERS` directive (default `buffers = [0, 1]`,
/// zero colour outputs) must sample `shadowcolor0` written by the preceding `shadow_solid` pass
/// rather than replacing it with the white stand-in texture.
#[test]
fn depth_only_shadow_cutout_reads_shadowcolor_written_by_shadow_solid() {
    let _gpu = crate::gfx::test_gpu::lock();
    let vsh = "#version 120\nvoid main() { gl_Position = vec4(gl_Vertex.xy, 0.5, 1.0); }\n";
    let solid_fsh = "#version 120\n\
        /* DRAWBUFFERS:0 */\n\
        void main() { gl_FragData[0] = vec4(0.25, 0.0, 0.0, 1.0); }\n";
    let cutout_fsh = "#version 120\n\
        uniform sampler2D shadowcolor0;\n\
        void main() { gl_FragDepth = texture2D(shadowcolor0, vec2(0.15, 0.5)).r; }\n";
    let final_fsh = "#version 120\n\
        const int shadowMapResolution = 16;\n\
        uniform sampler2D shadowtex0;\n\
        varying vec2 uv;\n\
        void main() { gl_FragColor = vec4(texture2D(shadowtex0, uv).r, 0.0, 0.0, 1.0); }\n";
    let Some(res) = run_shadow_strips(
        vec![
            ("shadow_solid.vsh".to_owned(), vsh.to_owned()),
            ("shadow_solid.fsh".to_owned(), solid_fsh.to_owned()),
            ("shadow_cutout.vsh".to_owned(), vsh.to_owned()),
            ("shadow_cutout.fsh".to_owned(), cutout_fsh.to_owned()),
        ],
        final_fsh,
        false,
    ) else {
        return;
    };
    assert!(res.split);
    assert_eq!(res.passes, ["shadow_solid", "shadow_cutout"]);
    let row = (SIZE[1] / 2 * SIZE[0]) as usize;
    let cutout_px = res.pixels[row + 8];
    assert!(
        (62..=66).contains(&cutout_px[0]),
        "depth-only shadow_cutout must read 0.25 from shadow_solid's shadowcolor0 (not 1.0 white dummy): {cutout_px:?}"
    );
}

/// Invalid `shadow_cutout` passes — sampling an integer `shadowcolor2` without `HIGHER_SHADOWCOLOR`
/// or mapping two outputs to the same writable attachment (`DRAWBUFFERS:00`) — must be rejected
/// cleanly before pipeline/render-pass creation instead of failing wgpu validation at draw time.
#[test]
fn invalid_shadow_cutout_unavailable_int_sampler_and_duplicate_drawbuffers_are_skipped_cleanly() {
    let _gpu = crate::gfx::test_gpu::lock();
    let vsh = "#version 120\nvoid main() { gl_Position = vec4(gl_Vertex.xy, 0.5, 1.0); }\n";
    let solid_fsh =
        "#version 120\n/* DRAWBUFFERS:0 */\nvoid main() { gl_FragData[0] = vec4(1.0); }\n";
    let final_fsh = "#version 120\n\
        const int shadowMapResolution = 16;\n\
        uniform sampler2D shadowcolor0;\n\
        varying vec2 uv;\n\
        void main() { gl_FragColor = texture2D(shadowcolor0, uv); }\n";

    // 1. Unavailable integer `shadowcolor2` without `HIGHER_SHADOWCOLOR`.
    let int_cutout_fsh = "#version 330 compatibility\n\
        /*\nconst int shadowcolor2Format = RGBA32UI;\n*/\n\
        uniform usampler2D shadowcolor2;\n\
        /* DRAWBUFFERS:0 */\n\
        void main() {\n\
            uvec4 v = texelFetch(shadowcolor2, ivec2(0), 0);\n\
            gl_FragData[0] = vec4(float(v.r), 0.0, 0.0, 1.0);\n\
        }\n";
    let Some(gpu) = Gpu::new() else {
        return;
    };
    const ATTRS: [wgpu::VertexAttribute; 3] =
        wgpu::vertex_attr_array![0=>Float32x3,2=>Uint32,3=>Unorm8x4];
    let layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: 20,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRS,
    })];
    let color = gpu.texture(T::Rgba8Unorm);
    let depth = gpu.texture(T::Depth32Float);
    let load = |cutout_fsh: &str| {
        let files = vec![
            ("final.vsh".to_owned(), VERTEX.to_owned()),
            ("final.fsh".to_owned(), final_fsh.to_owned()),
            ("shadow_solid.vsh".to_owned(), vsh.to_owned()),
            ("shadow_solid.fsh".to_owned(), solid_fsh.to_owned()),
            ("shadow_cutout.vsh".to_owned(), vsh.to_owned()),
            ("shadow_cutout.fsh".to_owned(), cutout_fsh.to_owned()),
        ];
        let inputs = super::super::pack_atlas::game_terrain(
            Some(shadow_terrain_inputs()),
            &[LAVA, LAVA + 1],
            false,
        );
        gpu.load(
            files,
            World {
                atlas: None,
                material_maps: None,
                lightmap: color.clone(),
                terrain: Some(Geometry {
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
                hand: false,
            },
            inputs,
        )
    };
    let hud = HudBatch::scratch(SIZE);
    let frame = fixture_frame(&hud);

    let mut post_int = load(int_cutout_fsh);
    assert!(
        post_int
            .notes
            .iter()
            .any(|n| n.contains("HIGHER_SHADOWCOLOR")),
        "unavailable integer shadowcolor2 must be skipped cleanly: {:?}",
        post_int.notes
    );
    assert!(!post_int.split_shadow_terrain());
    let _ = gpu.render(
        &mut post_int,
        &color,
        &depth,
        &frame,
        &mut |_, _, _, _, _| {},
    );

    // 2. Duplicate writable attachment (`DRAWBUFFERS:00` writing locations 0 and 1).
    let dup_cutout_fsh = "#version 120\n\
        /* DRAWBUFFERS:00 */\n\
        void main() {\n\
            gl_FragData[0] = vec4(1.0, 0.0, 0.0, 1.0);\n\
            gl_FragData[1] = vec4(0.0, 1.0, 0.0, 1.0);\n\
        }\n";
    let mut post_dup = load(dup_cutout_fsh);
    assert!(
        post_dup
            .notes
            .iter()
            .any(|n| n.contains("more than one output")),
        "duplicate DRAWBUFFERS:00 attachment must be skipped cleanly: {:?}",
        post_dup.notes
    );
    assert!(!post_dup.split_shadow_terrain());
    let _ = gpu.render(
        &mut post_dup,
        &color,
        &depth,
        &frame,
        &mut |_, _, _, _, _| {},
    );
}
