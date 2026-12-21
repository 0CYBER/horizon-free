//! Solid and cutout terrain through `gbuffers_terrain_solid` and `gbuffers_terrain_cutout`
//! (#9137). The expected programs are what Iris 1.11.7 drew with our probe packs (the PR has
//! the numbers): with either program the pack draws solid terrain (quads over opaque texels, and
//! lava) through `gbuffers_terrain_solid` and cutout terrain through `gbuffers_terrain_cutout`,
//! the missing one falling back to `gbuffers_terrain`; solid terrain keeps a fragment written
//! with alpha 0.05, cutout terrain loses it. Each quad draws whole with one of them, whatever
//! its vertices' alphas (with `separateAo`, their own ambient occlusion). The programs here are
//! the probes', cut down.
use super::depth_test::{Gpu, SIZE, VERTEX, fixture_frame};
use super::*;
use crate::hud::HudBatch;
use wgpu::{TextureFormat as T, util::DeviceExt};

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];

/// A program writing `rgb` with `alpha` into colortex0.
fn program(name: &str, rgb: [u8; 3], alpha: f32) -> [(String, String); 2] {
    let [r, g, b] = rgb.map(|c| f32::from(c) / 255.0);
    [
        (
            format!("{name}.vsh"),
            "#version 120\nvoid main(){gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}".into(),
        ),
        (
            format!("{name}.fsh"),
            format!(
                "#version 120\n/* DRAWBUFFERS:0 */\nvoid main(){{gl_FragData[0]=vec4({r:?},{g:?},{b:?},{alpha:?});}}"
            ),
        ),
    ]
}

/// Lava's sprite layer in the fixture.
const LAVA: u16 = 5;

/// The pack (`final` shows colortex0, cleared to black) drawn over three strips of terrain, left
/// to right: a quad over opaque texels, a cutout quad, a lava quad, all with opaque vertex
/// colours. Each strip's colour, `None` where nothing drew; `None` overall without a GPU.
fn strips(programs: &[(&str, [u8; 3], f32)]) -> Option<[Option<[u8; 3]>; 3]> {
    strips_with_alphas(programs, [255; 4])
}

/// `strips` with the quads' corners' vertex alphas (bottom left, bottom right, top right, top
/// left). Fails unless each strip is one colour.
fn strips_with_alphas(
    programs: &[(&str, [u8; 3], f32)],
    alphas: [u8; 4],
) -> Option<[Option<[u8; 3]>; 3]> {
    let files = programs
        .iter()
        .flat_map(|&(name, rgb, alpha)| program(name, rgb, alpha))
        .collect();
    let (strips, _) = strips_of(files, alphas)?;
    Some(strips)
}

/// `strips_with_alphas` with the pack's terrain programs' `files`, and the built pack's notes
/// when it draws no terrain itself (`None` when it does).
#[allow(clippy::type_complexity)]
fn strips_of(
    programs: Vec<(String, String)>,
    alphas: [u8; 4],
) -> Option<([Option<[u8; 3]>; 3], Option<Vec<String>>)> {
    strips_with_origin(programs, alphas, None)
}

fn strips_with_origin(
    programs: Vec<(String, String)>,
    alphas: [u8; 4],
    origin: Option<f32>,
) -> Option<([Option<[u8; 3]>; 3], Option<Vec<String>>)> {
    let (strips, undrawn, _, _) = strips_with_options(programs, alphas, origin, false)?;
    Some((strips, undrawn))
}

#[allow(clippy::type_complexity)]
fn strips_with_options(
    programs: Vec<(String, String)>,
    alphas: [u8; 4],
    origin: Option<f32>,
    split_terrain_parts: bool,
) -> Option<(
    [Option<[u8; 3]>; 3],
    Option<Vec<String>>,
    Vec<String>,
    Vec<TerrainList>,
)> {
    let Some(gpu) = Gpu::new() else {
        eprintln!("TERRAIN_PARTS_NO_ADAPTER");
        return None;
    };
    let mut files = vec![
        ("final.vsh".to_owned(), VERTEX.to_owned()),
        (
            "final.fsh".to_owned(),
            "#version 120\nuniform sampler2D colortex0;varying vec2 uv;\
             const vec4 colortex0ClearColor = vec4(0.0, 0.0, 0.0, 1.0);\
             void main(){gl_FragColor=vec4(texture2D(colortex0,uv).rgb,1.0);}"
                .to_owned(),
        ),
    ];
    files.extend(programs);
    // The game's terrain inputs as far as the parts read them: the sprite layer and the colour.
    let mut terrain = horizon_shaders::GbuffersInputs {
        declarations: "layout(location=0)in vec3 fixture_position;\n\
                       layout(location=2)in uint hz_v_layer;\n\
                       layout(location=3)in vec4 hz_v_color;\n"
            .into(),
        body: "hz_Vertex=vec4(fixture_position,1.0);hz_Color=vec4(1.0);hz_MultiTexCoord0=vec4(0.0);\
               hz_MultiTexCoord1=vec4(240.0);hz_MultiTexCoord2=vec4(240.0);hz_Normal=vec3(0.0,0.0,1.0);\n"
            .into(),
        ..Default::default()
    };
    if let Some(origin) = origin {
        terrain.body.insert_str(
            0,
            &format!(
                "vec4 hz_origin=vec4(0.0,0.0,0.0,{origin:?});\n\
                 float hz_uv_scale=hz_origin.w>0.0?uintBitsToFloat(floatBitsToUint(hz_origin.w)&0xff800000u):fract(abs(hz_origin.w));\n"
            ),
        );
    }
    let mut inputs =
        super::super::pack_atlas::game_terrain(Some(terrain), &[LAVA, LAVA + 1], origin.is_some());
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
            let color = u32::from(alphas[corner]) << 24 | 0x00FF_FFFF;
            vertices.extend([x.to_bits(), f32::to_bits(y), 0f32.to_bits(), layer, color]);
        }
    }
    let buffer = gpu
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Terrain parts fixture"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
    let undrawn = (!post.has_terrain()).then(|| post.notes.clone());
    let hud = HudBatch::scratch(SIZE);
    let frame = fixture_frame(&hud);
    let mut seen = Vec::new();
    let pixels = gpu.render(
        &mut post,
        &color,
        &depth,
        &frame,
        &mut |rp, list, _, _, _| {
            // Every solid quad to each part's program, which leaves out the other part's.
            if list.solid() {
                seen.push(list);
                rp.set_vertex_buffer(0, buffer.slice(..));
                rp.draw(0..18, 0..1);
            }
        },
    );
    // Every pixel of each strip (columns 0-4, 6-9 and 11-15; 5 and 10 straddle two strips).
    let colour = |x: usize, y: usize| {
        let [r, g, b, _] = pixels[y * SIZE[0] as usize + x];
        Some([r, g, b]).filter(|&c| c != [0, 0, 0])
    };
    let strips = [0..5, 6..10, 11..16].map(|columns| {
        let first = colour(columns.start, 0);
        for x in columns.clone() {
            for y in 0..SIZE[1] as usize {
                assert_eq!(colour(x, y), first, "strip {columns:?} at ({x}, {y})");
            }
        }
        first
    });
    Some((strips, undrawn, post.recorded_solid_terrain_passes, seen))
}

#[test]
fn solid_and_cutout_programs_draw_their_own_terrain() {
    let _gpu = crate::gfx::test_gpu::lock();
    let programs = [
        ("gbuffers_terrain", RED, 1.0),
        ("gbuffers_terrain_solid", GREEN, 1.0),
        ("gbuffers_terrain_cutout", BLUE, 1.0),
    ];
    let Some(got) = strips(&programs) else { return };
    assert_eq!(got, [Some(GREEN), Some(BLUE), Some(GREEN)]);
}

#[test]
fn without_a_cutout_program_cutout_terrain_falls_back_to_gbuffers_terrain() {
    let _gpu = crate::gfx::test_gpu::lock();
    let programs = [
        ("gbuffers_terrain", RED, 1.0),
        ("gbuffers_terrain_solid", GREEN, 1.0),
    ];
    let Some(got) = strips(&programs) else { return };
    assert_eq!(got, [Some(GREEN), Some(RED), Some(GREEN)]);
}

#[test]
fn without_a_solid_program_solid_terrain_falls_back_to_gbuffers_terrain() {
    let _gpu = crate::gfx::test_gpu::lock();
    let programs = [
        ("gbuffers_terrain", RED, 1.0),
        ("gbuffers_terrain_cutout", BLUE, 1.0),
    ];
    let Some(got) = strips(&programs) else { return };
    assert_eq!(got, [Some(RED), Some(BLUE), Some(RED)]);
}

#[test]
fn solid_terrain_keeps_alpha_0_05_and_cutout_loses_it() {
    let _gpu = crate::gfx::test_gpu::lock();
    let programs = [
        ("gbuffers_terrain", RED, 1.0),
        ("gbuffers_terrain_solid", GREEN, 0.05),
        ("gbuffers_terrain_cutout", BLUE, 0.05),
    ];
    let Some(got) = strips(&programs) else { return };
    assert_eq!(got, [Some(GREEN), None, Some(GREEN)]);
    // The solid part through its fallback, as the probe's `gbuffers_terrain` writing 0.05.
    let programs = [
        ("gbuffers_terrain", RED, 0.05),
        ("gbuffers_terrain_cutout", BLUE, 1.0),
    ];
    let Some(got) = strips(&programs) else { return };
    assert_eq!(got, [Some(RED), Some(BLUE), Some(RED)]);
}

/// With `separateAo` a vertex's alpha is its own ambient occlusion, so the corners of one quad
/// differ; the quad still draws whole, with its part's program.
#[test]
fn a_quad_draws_whole_whatever_its_vertex_alphas() {
    let _gpu = crate::gfx::test_gpu::lock();
    let programs = [
        ("gbuffers_terrain", RED, 1.0),
        ("gbuffers_terrain_solid", GREEN, 1.0),
        ("gbuffers_terrain_cutout", BLUE, 1.0),
    ];
    for alphas in [[255, 160, 255, 160], [128, 255, 200, 64], [160; 4]] {
        let Some(got) = strips_with_alphas(&programs, alphas) else {
            return;
        };
        assert_eq!(got, [Some(GREEN), Some(BLUE), Some(GREEN)], "{alphas:?}");
    }
}

#[test]
fn a_pack_with_neither_draws_all_terrain_with_gbuffers_terrain() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(got) = strips(&[("gbuffers_terrain", RED, 1.0)]) else {
        return;
    };
    assert_eq!(got, [Some(RED); 3]);
}

/// A pack whose only terrain program is `gbuffers_terrain_solid` (or `_cutout`) draws that part,
/// and nothing draws the other: Iris 1.11.7 left it undrawn with our probes `tsc-solidonly` and
/// `tsc-cutoutonly`.
#[test]
fn a_lone_split_program_draws_only_its_own_terrain() {
    let _gpu = crate::gfx::test_gpu::lock();
    let solid = strips(&[("gbuffers_terrain_solid", GREEN, 1.0)]);
    let Some(solid) = solid else { return };
    assert_eq!(solid, [Some(GREEN), None, Some(GREEN)]);
    let cutout = strips(&[("gbuffers_terrain_cutout", BLUE, 1.0)]);
    assert_eq!(cutout, Some([None, Some(BLUE), None]));
}

/// When one part's pipeline can't be built (here a cutout program writing no buffer, which
/// Horizon skips), the other part doesn't draw alone either: the game draws all terrain.
#[test]
fn a_part_that_fails_to_build_takes_the_other_with_it() {
    let _gpu = crate::gfx::test_gpu::lock();
    let mut files: Vec<(String, String)> = [
        program("gbuffers_terrain", RED, 1.0),
        program("gbuffers_terrain_solid", GREEN, 1.0),
    ]
    .concat();
    files.push((
        "gbuffers_terrain_cutout.vsh".into(),
        "#version 120\nvoid main(){gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}".into(),
    ));
    files.push((
        "gbuffers_terrain_cutout.fsh".into(),
        "#version 120\nvoid main(){}".into(),
    ));
    let Some((got, undrawn)) = strips_of(files, [255; 4]) else {
        return;
    };
    assert_eq!(got, [None; 3]);
    let notes = undrawn.expect("the game draws terrain");
    for note in [
        "gbuffers_terrain_cutout: writes no buffer; skipped",
        "gbuffers_terrain_solid: the other part of terrain can't draw",
    ] {
        assert!(notes.iter().any(|n| n.starts_with(note)), "{notes:?}");
    }
}

/// Iris 1.11.7 with our probe packs pe4u (only `gbuffers_terrain`) and pe4s (only
/// `gbuffers_terrain_solid` and `gbuffers_terrain_cutout`), each writing one alpha per screen
/// strip (#9307): solid terrain kept every fragment, alpha 0.0 included, and cutout terrain
/// kept those above 0.5 (0.51 kept; 0.5, 0.49 and lower discarded), whichever program drew it.
#[test]
fn cutout_terrain_keeps_alphas_above_0_5_and_solid_terrain_keeps_all() {
    let _gpu = crate::gfx::test_gpu::lock();
    for (alpha, cutout) in [(0.0, false), (0.49, false), (0.5, false), (0.51, true)] {
        let Some(got) = strips(&[("gbuffers_terrain", RED, alpha)]) else {
            return;
        };
        let want = [Some(RED), cutout.then_some(RED), Some(RED)];
        assert_eq!(got, want, "gbuffers_terrain writing alpha {alpha}");
        let programs = [
            ("gbuffers_terrain_solid", GREEN, alpha),
            ("gbuffers_terrain_cutout", BLUE, alpha),
        ];
        let Some(got) = strips(&programs) else { return };
        let want = [Some(GREEN), cutout.then_some(BLUE), Some(GREEN)];
        assert_eq!(got, want, "split programs writing alpha {alpha}");
    }
}

/// `alphaTestRef` in the same probes: 0 for solid terrain and 0.5 for cutout terrain, through
/// `gbuffers_terrain` alone or through the split programs.
#[test]
fn alpha_test_ref_is_0_for_solid_terrain_and_0_5_for_cutout() {
    let _gpu = crate::gfx::test_gpu::lock();
    let program = |name: &str| {
        [
            (
                format!("{name}.vsh"),
                "#version 120\nvoid main(){gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}".to_owned(),
            ),
            (
                format!("{name}.fsh"),
                "#version 120\nuniform float alphaTestRef;\n/* DRAWBUFFERS:0 */\n\
                 void main(){gl_FragData[0]=vec4(1.0,alphaTestRef*2.0,0.0,1.0);}"
                    .to_owned(),
            ),
        ]
    };
    const YELLOW: [u8; 3] = [255, 255, 0];
    for names in [
        &["gbuffers_terrain"][..],
        &["gbuffers_terrain_solid", "gbuffers_terrain_cutout"],
    ] {
        let files = names.iter().flat_map(|n| program(n)).collect();
        let Some((got, _)) = strips_of(files, [255; 4]) else {
            return;
        };
        assert_eq!(got, [Some(RED), Some(YELLOW), Some(RED)], "{names:?}");
    }
}

/// `alphaTest.gbuffers_terrain` replaces both parts' tests when one program draws them, as it
/// did when they drew in two passes: over `GREATER 0.25`, alpha 0.3 keeps cutout terrain too
/// and 0.2 loses solid terrain too, and `alphaTestRef` reads 0.25 in both.
#[test]
fn a_packs_terrain_alpha_test_applies_to_both_parts() {
    let _gpu = crate::gfx::test_gpu::lock();
    let properties = || {
        (
            "shaders.properties".to_owned(),
            "alphaTest.gbuffers_terrain=GREATER 0.25\n".to_owned(),
        )
    };
    for (alpha, kept) in [(0.3, true), (0.2, false)] {
        let mut files = program("gbuffers_terrain", RED, alpha).to_vec();
        files.push(properties());
        let Some((got, _)) = strips_of(files, [255; 4]) else {
            return;
        };
        assert_eq!(got, [kept.then_some(RED); 3], "alpha {alpha}");
    }
    let files = vec![
        (
            "gbuffers_terrain.vsh".to_owned(),
            "#version 120\nvoid main(){gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}".to_owned(),
        ),
        (
            "gbuffers_terrain.fsh".to_owned(),
            "#version 120\nuniform float alphaTestRef;\n/* DRAWBUFFERS:0 */\n\
             void main(){gl_FragData[0]=vec4(1.0,alphaTestRef*4.0,0.0,1.0);}"
                .to_owned(),
        ),
        properties(),
    ];
    let Some((got, _)) = strips_of(files, [255; 4]) else {
        return;
    };
    assert_eq!(got, [Some([255, 255, 0]); 3]);
}

/// The vertex stage reads its own quad's `alphaTestRef` too: 0 for solid, 0.5 for cutout.
#[test]
fn the_vertex_stage_reads_its_parts_alpha_test_ref() {
    let _gpu = crate::gfx::test_gpu::lock();
    let files = vec![
        (
            "gbuffers_terrain.vsh".to_owned(),
            "#version 120\nuniform float alphaTestRef;\nvarying float ref;\n\
             void main(){ref=alphaTestRef;gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}"
                .to_owned(),
        ),
        (
            "gbuffers_terrain.fsh".to_owned(),
            "#version 120\nvarying float ref;\n/* DRAWBUFFERS:0 */\n\
             void main(){gl_FragData[0]=vec4(1.0,ref*2.0,0.0,1.0);}"
                .to_owned(),
        ),
    ];
    let Some((got, _)) = strips_of(files, [255; 4]) else {
        return;
    };
    assert_eq!(got, [Some(RED), Some([255, 255, 0]), Some(RED)]);
}

/// With state layers, lava keeps its sprite default only on distant tiles. A regular section's
/// layer flag decides alone, so an explicit cutout on lava stays cutout, whole or fading in over
/// far terrain. Origins as `section_instance` and `lod::instance` build them (UV steps 1/32768
/// and 1/32).
#[test]
fn state_layer_lava_routing_keeps_defaults_for_distant_tiles_only() {
    let section_step = 1.0 / crate::mesher::UV_STEPS;
    let tile_step = 1.0 / crate::mesher::TILED_UV_STEPS;
    let cutout = [Some(GREEN), Some(BLUE), Some(BLUE)];
    let solid = [Some(GREEN), Some(BLUE), Some(GREEN)];
    for (name, origin, expected) in [
        ("whole section", section_step, cutout),
        (
            "section fading in over far terrain",
            -(7.0 + section_step),
            cutout,
        ),
        ("whole distant tile", tile_step, solid),
        ("fading distant tile", -(7.0 + tile_step), solid),
    ] {
        let files = [
            ("gbuffers_terrain", RED, 1.0),
            ("gbuffers_terrain_solid", GREEN, 1.0),
            ("gbuffers_terrain_cutout", BLUE, 1.0),
        ]
        .iter()
        .flat_map(|&(name, rgb, alpha)| program(name, rgb, alpha))
        .collect();
        let Some((pixels, notes)) = strips_with_origin(files, [255; 4], Some(origin)) else {
            eprintln!("LAYER_CLASSIFIER_SETUP_SKIP: no adapter");
            return;
        };
        assert!(notes.is_none(), "{notes:?}");
        assert_eq!(pixels, expected, "{name}: origin.w={origin}");
    }
}

/// With `split_terrain_parts` (Apple's tiled GPUs), a one-pass `gbuffers_terrain` pack produces
/// identical pixels and `alphaTestRef` values to the combined pass while drawing both parts
/// inside one shared render pass.
#[test]
fn one_pass_split_matches_combined_terrain_semantics_on_gpu() {
    let _gpu = crate::gfx::test_gpu::lock();
    let files = program("gbuffers_terrain", RED, 0.25).to_vec();
    let Some((combined, notes_c, combined_passes, combined_seen)) =
        strips_with_options(files.clone(), [255; 4], None, false)
    else {
        return;
    };
    let Some((split, notes_s, split_passes, split_seen)) =
        strips_with_options(files, [255; 4], None, true)
    else {
        return;
    };
    assert!(notes_c.is_none(), "{notes_c:?}");
    assert!(notes_s.is_none(), "{notes_s:?}");
    assert_eq!(split, combined);
    assert_eq!(split, [Some(RED), None, Some(RED)]);
    assert_eq!(combined_passes, ["gbuffers_terrain"]);
    assert_eq!(combined_seen, [TerrainList::Solid]);
    assert_eq!(split_passes, ["gbuffers_terrain"]);
    assert_eq!(
        split_seen,
        [TerrainList::SolidOpaque, TerrainList::SolidCutout]
    );

    let ref_files = vec![
        (
            "gbuffers_terrain.vsh".to_owned(),
            "#version 120\nuniform float alphaTestRef;\nvarying float ref;\n\
             void main(){ref=alphaTestRef;gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}"
                .to_owned(),
        ),
        (
            "gbuffers_terrain.fsh".to_owned(),
            "#version 120\nvarying float ref;\n/* DRAWBUFFERS:0 */\n\
             void main(){gl_FragData[0]=vec4(1.0,ref*2.0,0.0,1.0);}"
                .to_owned(),
        ),
    ];
    let Some((ref_combined, _, _, _)) =
        strips_with_options(ref_files.clone(), [255; 4], None, false)
    else {
        return;
    };
    let Some((ref_split, _, ref_split_passes, ref_split_seen)) =
        strips_with_options(ref_files, [255; 4], None, true)
    else {
        return;
    };
    assert_eq!(ref_split, ref_combined);
    assert_eq!(ref_split, [Some(RED), Some([255, 255, 0]), Some(RED)]);
    assert_eq!(ref_split_passes, ["gbuffers_terrain"]);
    assert_eq!(
        ref_split_seen,
        [TerrainList::SolidOpaque, TerrainList::SolidCutout]
    );
}

/// Split solid and cutout programs that write different `DRAWBUFFERS` cannot share one render
/// pass (`can_share_terrain_pass` returns false) and must fall back cleanly to separate passes.
#[test]
fn split_programs_with_different_drawbuffers_fall_back_to_separate_passes() {
    let _gpu = crate::gfx::test_gpu::lock();
    let files = vec![
        (
            "gbuffers_terrain_solid.vsh".to_owned(),
            "#version 120\nvoid main(){gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}".to_owned(),
        ),
        (
            "gbuffers_terrain_solid.fsh".to_owned(),
            "#version 120\n/* DRAWBUFFERS:01 */\n\
             void main(){gl_FragData[0]=vec4(0.0,1.0,0.0,1.0);gl_FragData[1]=vec4(1.0);}"
                .to_owned(),
        ),
        (
            "gbuffers_terrain_cutout.vsh".to_owned(),
            "#version 120\nvoid main(){gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}".to_owned(),
        ),
        (
            "gbuffers_terrain_cutout.fsh".to_owned(),
            "#version 120\n/* DRAWBUFFERS:0 */\n\
             void main(){gl_FragData[0]=vec4(0.0,0.0,1.0,1.0);}"
                .to_owned(),
        ),
    ];
    let Some((got, notes, passes, seen)) = strips_with_options(files, [255; 4], None, true) else {
        return;
    };
    assert!(notes.is_none(), "{notes:?}");
    assert_eq!(got, [Some(GREEN), Some(BLUE), Some(GREEN)]);
    assert_eq!(
        passes,
        ["gbuffers_terrain_solid", "gbuffers_terrain_cutout"]
    );
    assert_eq!(seen, [TerrainList::SolidOpaque, TerrainList::SolidCutout]);
}

/// Production-style list routing and pass sharing:
/// - Synthetic one-pass splits draw `SolidOpaque` and `SolidCutout` inside one shared render pass
///   labelled `gbuffers_terrain` (including empty-opaque and empty-cutout frames).
/// - Authored split packs with a storage image keep upstream per-part routing (`SolidOpaque`,
///   `SolidCutout`) while falling back to two separate render passes.
/// - Authored split packs with blending keep upstream per-part routing and share one render pass
///   labelled `gbuffers_terrain_solid+gbuffers_terrain_cutout` when outputs match.
#[test]
fn shared_terrain_pass_routes_opaque_and_cutout_lists_independently() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Gpu::new() else {
        return;
    };
    let files = vec![
        ("final.vsh".to_owned(), VERTEX.to_owned()),
        (
            "final.fsh".to_owned(),
            "#version 120\nuniform sampler2D colortex0;varying vec2 uv;\
             const vec4 colortex0ClearColor = vec4(0.0, 0.0, 0.0, 1.0);\
             void main(){gl_FragColor=vec4(texture2D(colortex0,uv).rgb,1.0);}"
                .to_owned(),
        ),
        (
            "gbuffers_terrain.vsh".to_owned(),
            "#version 120\nvarying vec4 col;\n\
             void main(){gl_Position=vec4(gl_Vertex.xy,0.0,1.0);col=gl_Color;}"
                .to_owned(),
        ),
        (
            "gbuffers_terrain.fsh".to_owned(),
            "#version 120\nvarying vec4 col;\n\
             /* DRAWBUFFERS:0 */\nvoid main(){gl_FragData[0]=col;}"
                .to_owned(),
        ),
    ];
    let terrain = horizon_shaders::GbuffersInputs {
        declarations: "layout(location=0)in vec3 fixture_position;\n\
                       layout(location=2)in uint hz_v_layer;\n\
                       layout(location=3)in vec4 hz_v_color;\n"
            .into(),
        body: "hz_Vertex=vec4(fixture_position,1.0);hz_Color=hz_v_color;hz_MultiTexCoord0=vec4(0.0);\
               hz_MultiTexCoord1=vec4(240.0);hz_MultiTexCoord2=vec4(240.0);hz_Normal=vec3(0.0,0.0,1.0);\n"
            .into(),
        ..Default::default()
    };
    let mut inputs = super::super::pack_atlas::game_terrain(Some(terrain.clone()), &[LAVA], false);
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
    let world = || World {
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
    };
    let mut post = gpu.load(files, world(), inputs);
    assert!(post.split_terrain());
    let opaque = u32::from(crate::mesher::OPAQUE_LAYER);
    let mut vertices: Vec<u32> = Vec::new();
    // Strip 0: opaque layer, RED with alpha ~0.25 (kept by SolidOpaque without cutout discard).
    // Strip 1: cutout layer, GREEN with alpha ~0.75 (drawn by SolidCutout, passing > 0.5).
    // Strip 2: cutout layer, BLUE with alpha ~0.25 (discarded by SolidCutout's > 0.5 test).
    let strips = [
        (opaque | 1, u32::from_le_bytes([255, 0, 0, 64])),
        (2, u32::from_le_bytes([0, 255, 0, 191])),
        (2, u32::from_le_bytes([0, 0, 255, 64])),
    ];
    for (i, (layer, rgba)) in strips.into_iter().enumerate() {
        let (x0, x1) = (
            -1.0 + i as f32 * 2.0 / 3.0,
            -1.0 + (i + 1) as f32 * 2.0 / 3.0,
        );
        let corners = [[x0, -1.0], [x1, -1.0], [x1, 1.0], [x0, 1.0]];
        for corner in [0, 1, 2, 0, 2, 3] {
            let [x, y] = corners[corner];
            vertices.extend([x.to_bits(), f32::to_bits(y), 0f32.to_bits(), layer, rgba]);
        }
    }
    let buffer = gpu
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Routed terrain fixture"),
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
        &mut |rp, list, _, _, _| {
            if list.solid() {
                seen.push(list);
                rp.set_vertex_buffer(0, buffer.slice(..));
                match list {
                    TerrainList::SolidOpaque => rp.draw(0..6, 0..1),
                    TerrainList::SolidCutout => rp.draw(6..18, 0..1),
                    _ => {}
                }
            }
        },
    );
    assert_eq!(seen, [TerrainList::SolidOpaque, TerrainList::SolidCutout]);
    assert_eq!(post.recorded_solid_terrain_passes, ["gbuffers_terrain"]);
    let colour = |pixels: &[[u8; 4]], x: usize| {
        let [r, g, b, _] = pixels[x];
        Some([r, g, b]).filter(|&c| c != [0, 0, 0])
    };
    assert_eq!(
        [colour(&pixels, 2), colour(&pixels, 8), colour(&pixels, 13)],
        [Some(RED), Some(GREEN), None]
    );

    // Empty SolidOpaque list (only cutout vertices submitted): visible cutout strip 1 still draws
    // while sub-threshold cutout strip 2 is discarded.
    let pixels = gpu.render(
        &mut post,
        &color,
        &depth,
        &frame,
        &mut |rp, list, _, _, _| {
            if list == TerrainList::SolidCutout {
                rp.set_vertex_buffer(0, buffer.slice(..));
                rp.draw(6..18, 0..1);
            }
        },
    );
    assert_eq!(post.recorded_solid_terrain_passes, ["gbuffers_terrain"]);
    assert_eq!(
        [colour(&pixels, 2), colour(&pixels, 8), colour(&pixels, 13)],
        [None, Some(GREEN), None]
    );

    // Empty SolidCutout list (only opaque strip 0 submitted).
    let pixels = gpu.render(
        &mut post,
        &color,
        &depth,
        &frame,
        &mut |rp, list, _, _, _| {
            if list == TerrainList::SolidOpaque {
                rp.set_vertex_buffer(0, buffer.slice(..));
                rp.draw(0..6, 0..1);
            }
        },
    );
    assert_eq!(post.recorded_solid_terrain_passes, ["gbuffers_terrain"]);
    assert_eq!(
        [colour(&pixels, 2), colour(&pixels, 8), colour(&pixels, 13)],
        [Some(RED), None, None]
    );

    // Authored split pack with a storage image keeps per-part routing (`SolidOpaque`,
    // `SolidCutout`) and falls back to two separate render passes (not shared). Skip only on
    // adapters without fragment storage textures.
    let caps = super::Gpu::of(&gpu.adapter, gpu.device.features());
    if caps.fragment_storage
        && gpu.device.limits().max_storage_textures_per_shader_stage > 0
        && caps.storable(&gpu.adapter, T::Rgba8Unorm, gpu.device.features())
    {
        let mut storage_files = vec![
            ("final.vsh".to_owned(), VERTEX.to_owned()),
            (
                "final.fsh".to_owned(),
                "#version 120\nuniform sampler2D colortex0;varying vec2 uv;\
                 const vec4 colortex0ClearColor = vec4(0.0, 0.0, 0.0, 1.0);\
                 void main(){gl_FragColor=vec4(texture2D(colortex0,uv).rgb,1.0);}"
                    .to_owned(),
            ),
            (
                "gbuffers_terrain_solid.vsh".to_owned(),
                "#version 430\nvoid main(){gl_Position=vec4(gl_Vertex.xy,0.0,1.0);}".to_owned(),
            ),
            (
                "gbuffers_terrain_solid.fsh".to_owned(),
                "#version 430\nlayout(rgba8) uniform writeonly image2D colorimg1;\n\
                 /* DRAWBUFFERS:0 */\n\
                 void main(){imageStore(colorimg1,ivec2(0),vec4(1.0));gl_FragData[0]=vec4(1.0);}"
                    .to_owned(),
            ),
        ];
        storage_files.extend(program("gbuffers_terrain_cutout", GREEN, 1.0));
        let storage_inputs =
            super::super::pack_atlas::game_terrain(Some(terrain.clone()), &[LAVA], false);
        let mut storage_post = gpu.load(storage_files, world(), storage_inputs);
        assert!(
            storage_post
                .terrain
                .as_ref()
                .is_some_and(|p| !p.images.is_empty()),
            "solid storage pipeline must build with its image binding"
        );
        assert!(storage_post.terrain_cutout.is_some());
        assert!(storage_post.split_terrain());
        let mut storage_seen = Vec::new();
        let storage_pixels = gpu.render(
            &mut storage_post,
            &color,
            &depth,
            &frame,
            &mut |rp, list, _, _, _| {
                if list.solid() {
                    storage_seen.push(list);
                    rp.set_vertex_buffer(0, buffer.slice(..));
                    match list {
                        TerrainList::SolidOpaque => rp.draw(0..6, 0..1),
                        TerrainList::SolidCutout => rp.draw(6..12, 0..1),
                        _ => {}
                    }
                }
            },
        );
        assert_eq!(
            storage_seen,
            [TerrainList::SolidOpaque, TerrainList::SolidCutout]
        );
        assert_eq!(
            storage_post.recorded_solid_terrain_passes,
            ["gbuffers_terrain_solid", "gbuffers_terrain_cutout"]
        );
        assert_eq!(
            [
                colour(&storage_pixels, 2),
                colour(&storage_pixels, 8),
                colour(&storage_pixels, 13),
            ],
            [Some([255, 255, 255]), Some(GREEN), None]
        );
    }

    // Authored split pack with blending keeps per-part routing and shares one render pass
    // labelled `gbuffers_terrain_solid+gbuffers_terrain_cutout` when outputs match.
    let mut blended_files = vec![
        ("final.vsh".to_owned(), VERTEX.to_owned()),
        (
            "final.fsh".to_owned(),
            "#version 120\nuniform sampler2D colortex0;varying vec2 uv;\n\
             const vec4 colortex0ClearColor = vec4(0.0, 0.0, 0.0, 1.0);\n\
             void main(){gl_FragColor=vec4(texture2D(colortex0,uv).rgb,1.0);}"
                .to_owned(),
        ),
        (
            "shaders.properties".to_owned(),
            "blend.gbuffers_terrain_solid = SRC_ALPHA ONE_MINUS_SRC_ALPHA ONE ZERO\n".to_owned(),
        ),
    ];
    blended_files.extend(program("gbuffers_terrain_solid", RED, 0.5));
    blended_files.extend(program("gbuffers_terrain_cutout", GREEN, 1.0));
    let blended_inputs = super::super::pack_atlas::game_terrain(Some(terrain), &[LAVA], false);
    let mut blended_post = gpu.load(blended_files, world(), blended_inputs);
    assert!(blended_post.terrain.is_some());
    assert!(blended_post.terrain_cutout.is_some());
    assert!(blended_post.split_terrain());
    let mut blended_seen = Vec::new();
    let blended_pixels = gpu.render(
        &mut blended_post,
        &color,
        &depth,
        &frame,
        &mut |rp, list, _, _, _| {
            if list.solid() {
                blended_seen.push(list);
                rp.set_vertex_buffer(0, buffer.slice(..));
                match list {
                    TerrainList::SolidOpaque => rp.draw(0..6, 0..1),
                    TerrainList::SolidCutout => rp.draw(6..12, 0..1),
                    _ => {}
                }
            }
        },
    );
    assert_eq!(
        blended_seen,
        [TerrainList::SolidOpaque, TerrainList::SolidCutout]
    );
    assert_eq!(
        blended_post.recorded_solid_terrain_passes,
        ["gbuffers_terrain_solid+gbuffers_terrain_cutout"]
    );
    let [r0, g0, b0, _] = blended_pixels[2];
    assert!(
        (126..=129).contains(&r0) && g0 == 0 && b0 == 0,
        "solid strip should blend 50% RED over black clear (not unblended 255), got [{r0}, {g0}, {b0}]"
    );
    assert_eq!(colour(&blended_pixels, 8), Some(GREEN));
    assert_eq!(colour(&blended_pixels, 13), None);
}
