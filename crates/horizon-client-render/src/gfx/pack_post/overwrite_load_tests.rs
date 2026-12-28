//! Real-GPU regression tests for skipping redundant tile loads (`LoadOp::Clear`) on provably
//! full-screen post-processing passes (`deferred*`, `composite*`, `shadowcomp*`) and keeping
//! `LoadOp::Load` when any soundness condition fails.
use super::destination_tests::Fixture;
use super::*;
use std::io::{Cursor, Write};

#[path = "history_copy_tests.rs"]
mod history_copy_tests;

const STD_VSH: &str = "#version 120\nvarying vec2 uv;\nvoid main() { uv = gl_MultiTexCoord0.xy; gl_Position = ftransform(); }\n";
const CLEAR_TRANSPARENT: wgpu::LoadOp<wgpu::Color> = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
const CLEAR_BLACK: wgpu::LoadOp<wgpu::Color> = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
const LOAD: wgpu::LoadOp<wgpu::Color> = wgpu::LoadOp::Load;

fn load_post_pack(files: &[(&str, &str)], properties: &str) -> Post {
    load_with_inputs(files, properties, &Default::default())
}

fn load_with_inputs(
    files: &[(&str, &str)],
    properties: &str,
    inputs: &horizon_shaders::GameInputs,
) -> Post {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, source: &str| {
        zip.start_file(
            format!("shaders/{name}"),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(source.as_bytes()).unwrap();
    };
    for &(name, source) in files {
        add(name, source);
    }
    if !properties.is_empty() {
        add("shaders.properties", properties);
    }
    let pack = horizon_shaders::Pack::from_zip_bytes(
        "overwrite-load-regression",
        zip.finish().unwrap().into_inner(),
    )
    .unwrap();
    let mut macros = horizon_shaders::Macros::standard();
    let (props, _) = horizon_shaders::read_properties(&pack, &mut macros);
    horizon_shaders::load_post(&pack, "", &props, &macros, inputs)
}

fn build_pack(gpu: &Fixture, files: &[(&str, &str)], properties: &str) -> PackPost {
    gpu.build(load_post_pack(files, properties))
}

fn assert_pixels_close(actual: &[[u8; 4]], expected_at: impl Fn(u32, u32) -> [u8; 4], ctx: &str) {
    let width = if actual.len() == 64 { 8 } else { 16 };
    let wrong: Vec<_> = actual
        .iter()
        .enumerate()
        .filter_map(|(i, got)| {
            let x = i as u32 % width;
            let y = i as u32 / width;
            let want = expected_at(x, y);
            got.iter()
                .zip(want)
                .any(|(g, w)| g.abs_diff(w) > 1)
                .then_some((x, y, *got, want))
        })
        .take(6)
        .collect();
    assert!(wrong.is_empty(), "{ctx}: mismatched pixels {wrong:?}");
}

#[test]
fn full_screen_overwrite_selection_and_pixel_equivalence_deferred_composite_shadowcomp() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };

    for clear in [true, false] {
        let formats = format!(
            "/*\n\
             const int colortex2Format = RGBA16F;\n\
             const int colortex3Format = RGBA16F;\n\
             const int shadowcolor0Format = RGBA16F;\n\
             const int shadowcolor1Format = RGBA16F;\n\
             */\n\
             const bool colortex2Clear = {clear};\n\
             const bool colortex3Clear = {clear};\n\
             const bool shadowcolor0Clear = {clear};\n\
             const bool shadowcolor1Clear = {clear};\n\
             const vec4 colortex2ClearColor = vec4(0.875, 0.125, 0.125, 1.0);\n\
             const vec4 colortex3ClearColor = vec4(0.125, 0.875, 0.125, 1.0);\n\
             const vec4 shadowcolor0ClearColor = vec4(0.125, 0.125, 0.875, 1.0);\n\
             const vec4 shadowcolor1ClearColor = vec4(0.875, 0.875, 0.125, 1.0);\n"
        );
        let deferred2_fsh = format!(
            "#version 120\n/* RENDERTARGETS: 2 */\n{formats}\n\
             void main() {{ gl_FragData[0] = vec4(0.125, 0.5, 0.75, 0.25); }}\n"
        );
        let final_fsh = "#version 330 compatibility\n\
            const int shadowMapResolution = 16;\n\
            uniform sampler2D colortex2;\n\
            uniform sampler2D colortex3;\n\
            uniform sampler2D shadowcolor0;\n\
            uniform sampler2D shadowcolor1;\n\
            in vec2 uv;\n\
            void main() {\n\
                ivec2 p = ivec2(gl_FragCoord.xy);\n\
                vec4 c = vec4(0.0);\n\
                switch (p.x % 4) {\n\
                case 0: c = texelFetch(colortex2, p, 0); break;\n\
                case 1: c = texelFetch(colortex3, p, 0); break;\n\
                case 2: c = texelFetch(shadowcolor0, p, 0); break;\n\
                case 3: c = texelFetch(shadowcolor1, p, 0); break;\n\
                }\n\
                gl_FragColor = c;\n\
            }\n";

        let files = [
            ("deferred.vsh", STD_VSH),
            (
                "deferred.fsh",
                "#version 120\n/* RENDERTARGETS: 2 */\nvoid main() { gl_FragData[0] = vec4(0.75, 0.25, 0.5, 0.75); }\n",
            ),
            ("deferred1.vsh", STD_VSH),
            (
                "deferred1.fsh",
                "#version 120\n/* RENDERTARGETS: 2 */\nvoid main() { gl_FragData[0] = vec4(0.25, 0.75, 0.25, 0.5); }\n",
            ),
            ("deferred2.vsh", STD_VSH),
            ("deferred2.fsh", deferred2_fsh.as_str()),
            ("composite.vsh", STD_VSH),
            (
                "composite.fsh",
                "#version 120\n/* RENDERTARGETS: 3 */\nvoid main() { gl_FragData[0] = vec4(0.5, 0.25, 0.75, 0.5); }\n",
            ),
            ("composite1.vsh", STD_VSH),
            (
                "composite1.fsh",
                "#version 120\n/* RENDERTARGETS: 3 */\nvoid main() { gl_FragData[0] = vec4(0.75, 0.5, 0.25, 0.75); }\n",
            ),
            ("composite2.vsh", STD_VSH),
            (
                "composite2.fsh",
                "#version 120\n/* RENDERTARGETS: 3 */\nvoid main() { gl_FragData[0] = vec4(0.25, 0.75, 0.125, 0.5); }\n",
            ),
            ("shadowcomp.vsh", STD_VSH),
            (
                "shadowcomp.fsh",
                "#version 120\n/* RENDERTARGETS: 0,1 */\nvoid main() { gl_FragData[0] = vec4(0.75, 0.25, 0.25, 1.0); gl_FragData[1] = vec4(0.25, 0.75, 0.25, 1.0); }\n",
            ),
            ("shadowcomp1.vsh", STD_VSH),
            (
                "shadowcomp1.fsh",
                "#version 120\n/* RENDERTARGETS: 0,1 */\nvoid main() { gl_FragData[0] = vec4(0.25, 0.25, 0.75, 1.0); gl_FragData[1] = vec4(0.75, 0.25, 0.75, 1.0); }\n",
            ),
            ("shadowcomp2.vsh", STD_VSH),
            (
                "shadowcomp2.fsh",
                "#version 120\n/* RENDERTARGETS: 0,1 */\nvoid main() { gl_FragData[0] = vec4(0.5, 0.125, 0.375, 0.75); gl_FragData[1] = vec4(0.125, 0.625, 0.875, 0.5); }\n",
            ),
            ("final.vsh", STD_VSH),
            ("final.fsh", final_fsh),
        ];

        let mut post = build_pack(&gpu, &files, "shadow.enabled=true\n");

        for pass_name in [
            "deferred",
            "deferred1",
            "deferred2",
            "composite",
            "composite1",
            "composite2",
        ] {
            assert_eq!(
                post.pass_overwrite_state(pass_name),
                Some((0b1, true)),
                "clear={clear} pass={pass_name}"
            );
            assert_eq!(
                post.can_overwrite_location(pass_name, 0),
                Some(true),
                "clear={clear} pass={pass_name}"
            );
        }
        for pass_name in ["shadowcomp", "shadowcomp1", "shadowcomp2"] {
            assert_eq!(
                post.pass_overwrite_state(pass_name),
                Some((0b11, true)),
                "clear={clear} pass={pass_name}"
            );
            assert_eq!(post.can_overwrite_location(pass_name, 0), Some(true));
            assert_eq!(post.can_overwrite_location(pass_name, 1), Some(true));
        }

        for size in [[16, 16], [8, 8]] {
            for frame in 0..3 {
                let actual = gpu.render(&mut post, size);
                for pass_name in [
                    "deferred",
                    "deferred1",
                    "deferred2",
                    "composite",
                    "composite1",
                    "composite2",
                ] {
                    assert_eq!(
                        post.recorded_post_load(pass_name, 0),
                        Some(CLEAR_TRANSPARENT),
                        "actual LoadOp must clear: clear={clear} pass={pass_name}"
                    );
                }
                for pass_name in ["shadowcomp", "shadowcomp1", "shadowcomp2"] {
                    assert_eq!(
                        post.recorded_post_load(pass_name, 0),
                        Some(CLEAR_TRANSPARENT)
                    );
                    assert_eq!(
                        post.recorded_post_load(pass_name, 1),
                        Some(CLEAR_TRANSPARENT)
                    );
                }
                assert_pixels_close(
                    &actual,
                    |x, _| match x % 4 {
                        0 => [32, 128, 191, 64],
                        1 => [64, 191, 32, 128],
                        2 => [128, 32, 96, 191],
                        _ => [32, 159, 223, 128],
                    },
                    &format!("full-screen overwrite clear={clear} size={size:?} frame={frame}"),
                );
            }
        }
    }
}

#[test]
fn mrt_split_clears_rgb8_with_black_and_rgba16f_with_transparent() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };

    // Case A: composite2 writes MRT (colortex2 = RGB8 [ColorWrites::COLOR, non-storage -> Clear(BLACK)],
    // colortex5 = RGBA16F [ColorWrites::ALL -> Clear(TRANSPARENT)]).
    let files_mask_split = [
        ("composite.vsh", STD_VSH),
        (
            "composite.fsh",
            "#version 120\n/* RENDERTARGETS: 2,5 */\n\
             /*\nconst int colortex2Format = RGB8;\nconst int colortex5Format = RGBA16F;\n*/\n\
             void main() { gl_FragData[0] = vec4(0.75, 0.0, 0.0, 0.0); gl_FragData[1] = vec4(0.0, 0.375, 0.0, 0.75); }\n",
        ),
        ("composite1.vsh", STD_VSH),
        (
            "composite1.fsh",
            "#version 120\n/* RENDERTARGETS: 2,5 */\n\
             void main() { gl_FragData[0] = vec4(0.0, 0.0, 0.75, 0.0); gl_FragData[1] = vec4(0.25, 0.0, 0.25, 0.5); }\n",
        ),
        ("composite2.vsh", STD_VSH),
        (
            "composite2.fsh",
            "#version 120\n/* RENDERTARGETS: 2,5 */\n\
             void main() { gl_FragData[0] = vec4(0.25, 0.5, 0.75, 0.0); gl_FragData[1] = vec4(0.5, 0.25, 0.75, 0.25); }\n",
        ),
        ("final.vsh", STD_VSH),
        (
            "final.fsh",
            "#version 330 compatibility\nuniform sampler2D colortex2;\nuniform sampler2D colortex5;\n\
             void main() {\n\
                 ivec2 p = ivec2(gl_FragCoord.xy);\n\
                 vec4 c2 = texelFetch(colortex2, p, 0);\n\
                 vec4 c5 = texelFetch(colortex5, p, 0);\n\
                 gl_FragColor = (p.x % 2 == 0) ? vec4(c2.a, c2.g, c5.r, 1.0) : c5;\n\
             }\n",
        ),
    ];
    let mut post_a = build_pack(&gpu, &files_mask_split, "");
    assert_eq!(
        post_a.pass_overwrite_state("composite2"),
        Some((0b11, true))
    );
    assert_eq!(post_a.can_overwrite_location("composite2", 0), Some(true));
    assert_eq!(post_a.can_overwrite_location("composite2", 1), Some(true));

    for frame in 0..2 {
        let actual = gpu.render(&mut post_a, [16, 16]);
        assert_eq!(
            post_a.recorded_post_load("composite2", 0),
            Some(CLEAR_BLACK)
        );
        assert_eq!(
            post_a.recorded_post_load("composite2", 1),
            Some(CLEAR_TRANSPARENT)
        );
        assert_pixels_close(
            &actual,
            |x, _| {
                if x % 2 == 0 {
                    // colortex2 alpha must stay 1.0 (255), green 0.5 (128); colortex5.r 0.5 (128).
                    [255, 128, 128, 255]
                } else {
                    [128, 64, 191, 64]
                }
            },
            &format!("MRT RGB8+RGBA16F split frame={frame}"),
        );
    }

    // Case B: shadowcomp2 writes MRT (shadowcolor0 unconditional vec4, shadowcolor1 conditional).
    let files_shadow_split = [
        ("shadowcomp.vsh", STD_VSH),
        (
            "shadowcomp.fsh",
            "#version 120\n/* RENDERTARGETS: 0,1 */\n\
             /*\nconst int shadowcolor0Format = RGBA16F;\nconst int shadowcolor1Format = RGBA16F;\n*/\n\
             void main() { gl_FragData[0] = vec4(0.75, 0.0, 0.0, 1.0); gl_FragData[1] = vec4(0.25, 0.5, 0.75, 1.0); }\n",
        ),
        ("shadowcomp1.vsh", STD_VSH),
        (
            "shadowcomp1.fsh",
            "#version 120\n/* RENDERTARGETS: 0,1 */\n\
             void main() { gl_FragData[0] = vec4(0.0, 0.0, 0.75, 1.0); gl_FragData[1] = vec4(0.75, 0.25, 0.25, 1.0); }\n",
        ),
        ("shadowcomp2.vsh", STD_VSH),
        (
            "shadowcomp2.fsh",
            "#version 120\n/* RENDERTARGETS: 0,1 */\nvarying vec2 uv;\n\
             void main() {\n\
                 gl_FragData[0] = vec4(0.25, 0.75, 0.5, 1.0);\n\
                 if (uv.x >= 0.5) { gl_FragData[1] = vec4(0.5, 0.75, 0.25, 1.0); }\n\
             }\n",
        ),
        ("final.vsh", STD_VSH),
        (
            "final.fsh",
            "#version 330 compatibility\nconst int shadowMapResolution = 16;\n\
             uniform sampler2D shadowcolor0;\nuniform sampler2D shadowcolor1;\n\
             void main() {\n\
                 ivec2 p = ivec2(gl_FragCoord.xy);\n\
                 gl_FragColor = (p.x % 2 == 0) ? texelFetch(shadowcolor0, p, 0) : texelFetch(shadowcolor1, p, 0);\n\
             }\n",
        ),
    ];
    let mut post_b = build_pack(&gpu, &files_shadow_split, "shadow.enabled=true\n");
    // Both RGBA16F outputs (`ColorWrites::ALL`, no discard, no blend) unconditionally overwrite
    // all 4 channels in WebGPU/Metal (unwritten branch writes Naga's zero-initialized `hz_out1`).
    assert_eq!(
        post_b.pass_overwrite_state("shadowcomp2"),
        Some((0b11, true))
    );
    assert_eq!(post_b.can_overwrite_location("shadowcomp2", 0), Some(true));
    assert_eq!(post_b.can_overwrite_location("shadowcomp2", 1), Some(true));

    let actual_b = gpu.render(&mut post_b, [16, 16]);
    assert_eq!(
        post_b.recorded_post_load("shadowcomp2", 0),
        Some(CLEAR_TRANSPARENT)
    );
    assert_eq!(
        post_b.recorded_post_load("shadowcomp2", 1),
        Some(CLEAR_TRANSPARENT)
    );
    assert_pixels_close(
        &actual_b,
        |x, _| {
            if x % 2 == 0 {
                [64, 191, 128, 255]
            } else if x >= 8 {
                [128, 191, 64, 255]
            } else {
                // Unwritten conditional branch initializes shadowcolor1 to 0 rather than
                // loading stale sentinel values, while shadowcolor0 still overwrote cleanly.
                [0, 0, 0, 0]
            }
        },
        "shadowcomp MRT Naga split",
    );
}

#[derive(Clone, Copy, Debug)]
enum NegativeCase {
    DiscardComposite,
    DiscardDeferred,
    DiscardShadowcomp,
    BlendComposite,
    BlendDeferred,
    PartialViewportComposite,
    PartialViewportDeferred,
    VertexDisplacementComposite,
    VertexDisplacementShadowcomp,
    UniformScaledVertexComposite,
    PostfixIncrementVertexComposite,
    LoopIndexMutationVertexComposite,
    BeyondFarPlaneVertexComposite,
}

#[test]
fn negative_discard_blend_viewport_and_vertex_coverage_keep_load_and_preserve_pixels() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };

    for case in [
        NegativeCase::DiscardComposite,
        NegativeCase::DiscardDeferred,
        NegativeCase::DiscardShadowcomp,
        NegativeCase::BlendComposite,
        NegativeCase::BlendDeferred,
        NegativeCase::PartialViewportComposite,
        NegativeCase::PartialViewportDeferred,
        NegativeCase::VertexDisplacementComposite,
        NegativeCase::VertexDisplacementShadowcomp,
        NegativeCase::UniformScaledVertexComposite,
        NegativeCase::PostfixIncrementVertexComposite,
        NegativeCase::LoopIndexMutationVertexComposite,
        NegativeCase::BeyondFarPlaneVertexComposite,
    ] {
        let (stage, is_shadow) = match case {
            NegativeCase::DiscardComposite
            | NegativeCase::BlendComposite
            | NegativeCase::PartialViewportComposite
            | NegativeCase::VertexDisplacementComposite
            | NegativeCase::UniformScaledVertexComposite
            | NegativeCase::PostfixIncrementVertexComposite
            | NegativeCase::LoopIndexMutationVertexComposite
            | NegativeCase::BeyondFarPlaneVertexComposite => ("composite", false),
            NegativeCase::DiscardDeferred
            | NegativeCase::BlendDeferred
            | NegativeCase::PartialViewportDeferred => ("deferred", false),
            NegativeCase::DiscardShadowcomp | NegativeCase::VertexDisplacementShadowcomp => {
                ("shadowcomp", true)
            }
        };

        let prog0 = stage.to_owned();
        let prog1 = format!("{stage}1");
        let prog2 = format!("{stage}2");

        let vsh2 = match case {
            NegativeCase::VertexDisplacementComposite
            | NegativeCase::VertexDisplacementShadowcomp => STD_VSH.replace(
                "ftransform();",
                "ftransform(); gl_Position.x = gl_Position.x * 0.5 + gl_Position.w * 0.5;",
            ),
            NegativeCase::UniformScaledVertexComposite => {
                "#version 120\nuniform float viewWidth;\nvarying vec2 uv;\n\
                 void main() {\n\
                     uv = gl_MultiTexCoord0.xy;\n\
                     gl_Position = ftransform();\n\
                     if (viewWidth > 1.0) { gl_Position.xy *= 0.5; }\n\
                 }\n"
                .to_owned()
            }
            NegativeCase::PostfixIncrementVertexComposite => "#version 120\nvarying vec2 uv;\n\
                 void main() {\n\
                     uv = gl_MultiTexCoord0.xy;\n\
                     float k = 0.0;\n\
                     gl_Position = ftransform();\n\
                     gl_Position.x *= k++;\n\
                 }\n"
            .to_owned(),
            NegativeCase::LoopIndexMutationVertexComposite => "#version 120\nvarying vec2 uv;\n\
                 void main() {\n\
                     uv = gl_MultiTexCoord0.xy;\n\
                     vec4 p = ftransform();\n\
                     int i = 2;\n\
                     for (int j = 0; j < 65; ++j) { p[i] = 0.0; i = 0; }\n\
                     p.z = 0.0;\n\
                     gl_Position = p;\n\
                 }\n"
            .to_owned(),
            NegativeCase::BeyondFarPlaneVertexComposite => "#version 120\nvarying vec2 uv;\n\
                 void main() {\n\
                     uv = gl_MultiTexCoord0.xy;\n\
                     gl_Position = ftransform();\n\
                     gl_Position.z = 1.0000152587890625;\n\
                 }\n"
            .to_owned(),
            _ => STD_VSH.to_owned(),
        };

        let rt = if is_shadow { "0" } else { "2" };
        let fsh0 = format!(
            "#version 120\n/* RENDERTARGETS: {rt} */\n\
             /*\nconst int colortex2Format = RGBA16F;\nconst int shadowcolor0Format = RGBA16F;\n*/\n\
             void main() {{ gl_FragData[0] = vec4(0.25, 0.0, 0.0, 0.5); }}\n"
        );
        let fsh1 = format!(
            "#version 120\n/* RENDERTARGETS: {rt} */\n\
             void main() {{ gl_FragData[0] = vec4(0.0, 0.0, 0.25, 0.25); }}\n"
        );
        let fsh2 = match case {
            NegativeCase::DiscardComposite
            | NegativeCase::DiscardDeferred
            | NegativeCase::DiscardShadowcomp => format!(
                "#version 120\n/* RENDERTARGETS: {rt} */\nvarying vec2 uv;\n\
                 void main() {{ if (uv.x < 0.5) discard; gl_FragData[0] = vec4(0.0, 0.5, 0.0, 0.5); }}\n"
            ),
            NegativeCase::BlendComposite | NegativeCase::BlendDeferred => format!(
                "#version 120\n/* RENDERTARGETS: {rt} */\n\
                 void main() {{ gl_FragData[0] = vec4(0.0, 0.5, 0.0, 0.25); }}\n"
            ),
            _ => format!(
                "#version 120\n/* RENDERTARGETS: {rt} */\n\
                 void main() {{ gl_FragData[0] = vec4(0.0, 0.5, 0.0, 0.5); }}\n"
            ),
        };

        let final_fsh = if is_shadow {
            "#version 120\nconst int shadowMapResolution = 16;\nuniform sampler2D shadowcolor0;\nvarying vec2 uv;\n\
             void main() { gl_FragColor = texture2D(shadowcolor0, uv); }\n"
        } else {
            "#version 120\nuniform sampler2D colortex2;\nvarying vec2 uv;\n\
             void main() { gl_FragColor = texture2D(colortex2, uv); }\n"
        };

        let mut props = if is_shadow {
            "shadow.enabled=true\n".to_owned()
        } else {
            String::new()
        };
        match case {
            NegativeCase::BlendComposite | NegativeCase::BlendDeferred => {
                props.push_str(&format!("blend.{prog2}=ONE ONE ONE ONE\n"));
            }
            NegativeCase::PartialViewportComposite | NegativeCase::PartialViewportDeferred => {
                props.push_str(&format!("scale.{prog2}=0.5 0.5 0.0\n"));
            }
            _ => {}
        }

        let files = [
            (format!("{prog0}.vsh"), STD_VSH.to_owned()),
            (format!("{prog0}.fsh"), fsh0),
            (format!("{prog1}.vsh"), STD_VSH.to_owned()),
            (format!("{prog1}.fsh"), fsh1),
            (format!("{prog2}.vsh"), vsh2),
            (format!("{prog2}.fsh"), fsh2),
            ("final.vsh".to_owned(), STD_VSH.to_owned()),
            ("final.fsh".to_owned(), final_fsh.to_owned()),
        ];
        let refs: Vec<(&str, &str)> = files
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let mut post = build_pack(&gpu, &refs, &props);

        // Previous passes must still optimize; target pass 2 must NEVER overwrite-clear.
        assert_eq!(
            post.can_overwrite_location(&prog0, 0),
            Some(true),
            "{case:?}"
        );
        assert_eq!(
            post.can_overwrite_location(&prog1, 0),
            Some(true),
            "{case:?}"
        );
        assert_eq!(
            post.can_overwrite_location(&prog2, 0),
            Some(false),
            "{case:?}"
        );
        if matches!(
            case,
            NegativeCase::PartialViewportComposite | NegativeCase::PartialViewportDeferred
        ) {
            assert_eq!(
                post.pass_overwrite_state(&prog2).map(|(_, vp)| vp),
                Some(false),
                "{case:?}"
            );
        }

        for frame in 0..2 {
            let actual = gpu.render(&mut post, [16, 16]);
            assert_eq!(
                post.recorded_post_load(&prog0, 0),
                Some(CLEAR_TRANSPARENT),
                "{case:?}"
            );
            assert_eq!(
                post.recorded_post_load(&prog1, 0),
                Some(CLEAR_TRANSPARENT),
                "{case:?}"
            );
            assert_eq!(post.recorded_post_load(&prog2, 0), Some(LOAD), "{case:?}");
            assert_pixels_close(
                &actual,
                |x, y| match case {
                    NegativeCase::DiscardComposite
                    | NegativeCase::DiscardDeferred
                    | NegativeCase::DiscardShadowcomp
                    | NegativeCase::VertexDisplacementComposite
                    | NegativeCase::VertexDisplacementShadowcomp => {
                        if x < 8 {
                            [64, 0, 0, 128]
                        } else {
                            [0, 128, 0, 128]
                        }
                    }
                    NegativeCase::BlendComposite | NegativeCase::BlendDeferred => {
                        // Prior B (0.25, 0, 0, 0.5) + src (0, 0.5, 0, 0.25) = (0.25, 0.5, 0, 0.75).
                        [64, 128, 0, 191]
                    }
                    NegativeCase::PartialViewportComposite
                    | NegativeCase::PartialViewportDeferred => {
                        if x < 8 || y < 8 {
                            [64, 0, 0, 128]
                        } else {
                            [0, 128, 0, 128]
                        }
                    }
                    NegativeCase::UniformScaledVertexComposite => {
                        if (4..12).contains(&x) && (4..12).contains(&y) {
                            [0, 128, 0, 128]
                        } else {
                            [64, 0, 0, 128]
                        }
                    }
                    NegativeCase::PostfixIncrementVertexComposite
                    | NegativeCase::LoopIndexMutationVertexComposite
                    | NegativeCase::BeyondFarPlaneVertexComposite => {
                        // Degenerate or far-clipped quad draws no pixels; LoadOp::Load preserves B.
                        [64, 0, 0, 128]
                    }
                },
                &format!("{case:?} frame={frame}"),
            );
        }
    }
}

#[test]
fn three_channel_rgb_overwrites_clear_black_and_preserve_alpha_1() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };

    // colortex2 (RGB8), colortex3 (RGB16F), and colortex5 (RGB8) are non-storage 3-channel RGB
    // targets with ColorWrites::COLOR: LoadOp::Clear(Color::BLACK) clears alpha to 1.0 without
    // loading DRAM tiles while the shader overwrites `.rgb`.
    // colortex4 (RGBA16F) is written only in `.rgb`: ColorWrites::ALL unconditionally writes all
    // 4 channels (with Naga's zero-initialized `.a`) -> LoadOp::Clear(Color::TRANSPARENT).
    let files = [
        ("composite.vsh", STD_VSH),
        (
            "composite.fsh",
            "#version 120\n/* RENDERTARGETS: 2,3,4,5 */\n\
             /*\n\
             const int colortex2Format = RGB8;\n\
             const int colortex3Format = RGB16F;\n\
             const int colortex4Format = RGBA16F;\n\
             const int colortex5Format = RGB8;\n\
             */\n\
             const vec4 colortex2ClearColor = vec4(0.25, 0.5, 0.75, 0.0);\n\
             const vec4 colortex3ClearColor = vec4(0.25, 0.5, 0.75, 0.0);\n\
             void main() {\n\
                 gl_FragData[0] = vec4(0.75, 0.0, 0.0, 0.0);\n\
                 gl_FragData[1] = vec4(0.75, 0.0, 0.0, 0.0);\n\
                 gl_FragData[2] = vec4(0.75, 0.0, 0.0, 0.75);\n\
                 gl_FragData[3] = vec4(0.75, 0.0, 0.0, 0.0);\n\
             }\n",
        ),
        ("composite1.vsh", STD_VSH),
        (
            "composite1.fsh",
            "#version 120\n/* RENDERTARGETS: 2,3,4,5 */\n\
             void main() {\n\
                 gl_FragData[0] = vec4(0.0, 0.0, 0.75, 0.0);\n\
                 gl_FragData[1] = vec4(0.0, 0.0, 0.75, 0.0);\n\
                 gl_FragData[2] = vec4(0.0, 0.0, 0.75, 0.5);\n\
                 gl_FragData[3] = vec4(0.0, 0.0, 0.75, 0.0);\n\
             }\n",
        ),
        ("composite2.vsh", STD_VSH),
        (
            "composite2.fsh",
            "#version 120\n/* RENDERTARGETS: 2,3,4,5 */\n\
             void main() {\n\
                 gl_FragData[0] = vec4(0.5, 0.25, 0.75, 0.0);\n\
                 gl_FragData[1] = vec4(0.25, 0.75, 0.5, 0.0);\n\
                 gl_FragData[2].rgb = vec3(0.5, 0.25, 0.75);\n\
                 gl_FragData[3].rgb = vec3(0.25, 0.5, 0.75);\n\
             }\n",
        ),
        ("final.vsh", STD_VSH),
        (
            "final.fsh",
            "#version 330 compatibility\n\
             uniform sampler2D colortex2;\n\
             uniform sampler2D colortex3;\n\
             uniform sampler2D colortex4;\n\
             uniform sampler2D colortex5;\n\
             void main() {\n\
                 ivec2 p = ivec2(gl_FragCoord.xy);\n\
                 vec4 c = vec4(0.0);\n\
                 switch (p.x % 4) {\n\
                 case 0: c = texelFetch(colortex2, p, 0); break;\n\
                 case 1: c = texelFetch(colortex3, p, 0); break;\n\
                 case 2: c = texelFetch(colortex4, p, 0); break;\n\
                 case 3: c = texelFetch(colortex5, p, 0); break;\n\
                 }\n\
                 gl_FragColor = c;\n\
             }\n",
        ),
    ];

    let mut post = build_pack(&gpu, &files, "");
    assert_eq!(
        post.pass_overwrite_state("composite2"),
        Some((0b1111, true))
    );
    for loc in 0..4 {
        assert_eq!(post.can_overwrite_location("composite2", loc), Some(true));
    }

    for frame in 0..2 {
        let actual = gpu.render(&mut post, [8, 8]);
        assert_eq!(post.recorded_post_load("composite2", 0), Some(CLEAR_BLACK));
        assert_eq!(post.recorded_post_load("composite2", 1), Some(CLEAR_BLACK));
        assert_eq!(
            post.recorded_post_load("composite2", 2),
            Some(CLEAR_TRANSPARENT)
        );
        assert_eq!(post.recorded_post_load("composite2", 3), Some(CLEAR_BLACK));
        assert_pixels_close(
            &actual,
            |x, _| match x % 4 {
                0 => [128, 64, 191, 255],
                1 => [64, 191, 128, 255],
                2 => [128, 64, 191, 0],
                _ => [64, 128, 191, 255],
            },
            &format!("RGB8/RGB16F and .rgb partial writes frame={frame}"),
        );
    }
}

#[test]
fn storage_bound_rgb_buffer_keeps_load_and_preserves_image_alpha() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };

    // colortex2 is RGB8 (RGBA8-backed) and also bound as `colorimg2` in composite1, which stores
    // alpha = 0.25 into side B before flipping main B->A. composite2 writes side B with
    // ColorWrites::COLOR: because colortex2 is storage-bound, composite2 MUST keep LoadOp::Load
    // so alpha = 0.25 survives instead of being reset to 1.0 by Clear(BLACK), while RGBA16F
    // colortex5 in the same MRT pass still clears with Clear(TRANSPARENT).
    let files = [
        ("composite.vsh", STD_VSH),
        (
            "composite.fsh",
            "#version 120\n/* RENDERTARGETS: 2,5 */\n\
             /*\nconst int colortex2Format = RGB8;\nconst int colortex5Format = RGBA16F;\n*/\n\
             void main() {\n\
                 gl_FragData[0] = vec4(0.75, 0.0, 0.0, 0.0);\n\
                 gl_FragData[1] = vec4(0.0, 0.375, 0.0, 0.75);\n\
             }\n",
        ),
        ("composite1.vsh", STD_VSH),
        (
            "composite1.fsh",
            "#version 430 compatibility\n/* RENDERTARGETS: 5 */\n\
             layout(rgba8) uniform writeonly image2D colorimg2;\n\
             void main() {\n\
                 imageStore(colorimg2, ivec2(gl_FragCoord.xy), vec4(0.125, 0.25, 0.375, 0.25));\n\
                 gl_FragData[0] = vec4(0.25, 0.0, 0.25, 0.5);\n\
             }\n",
        ),
        ("composite2.vsh", STD_VSH),
        (
            "composite2.fsh",
            "#version 120\n/* RENDERTARGETS: 2,5 */\n\
             void main() {\n\
                 gl_FragData[0] = vec4(0.5, 0.25, 0.75, 0.0);\n\
                 gl_FragData[1] = vec4(0.25, 0.75, 0.5, 0.25);\n\
             }\n",
        ),
        ("final.vsh", STD_VSH),
        (
            "final.fsh",
            "#version 330 compatibility\n\
             uniform sampler2D colortex2;\nuniform sampler2D colortex5;\n\
             void main() {\n\
                 ivec2 p = ivec2(gl_FragCoord.xy);\n\
                 gl_FragColor = (p.x % 2 == 0) ? texelFetch(colortex2, p, 0) : texelFetch(colortex5, p, 0);\n\
             }\n",
        ),
    ];

    if !Gpu::of(&gpu.adapter, gpu.device.features()).fragment_storage {
        return;
    }
    let mut post = build_pack(&gpu, &files, "flip.composite1.colortex2=true\n");
    assert_eq!(
        post.can_overwrite_location("composite1", 0),
        Some(true),
        "composite1 with colorimg2 must build on fragment-storage adapters: {:?}",
        post.notes
    );
    assert_eq!(post.pass_overwrite_state("composite2"), Some((0b10, true)));
    assert_eq!(post.can_overwrite_location("composite2", 0), Some(false));
    assert_eq!(post.can_overwrite_location("composite2", 1), Some(true));

    for frame in 0..2 {
        let actual = gpu.render(&mut post, [8, 8]);
        assert_eq!(post.recorded_post_load("composite2", 0), Some(LOAD));
        assert_eq!(
            post.recorded_post_load("composite2", 1),
            Some(CLEAR_TRANSPARENT)
        );
        assert_pixels_close(
            &actual,
            |x, _| {
                if x % 2 == 0 {
                    // RGB overwritten by composite2; alpha = 0.25 (64) from colorimg2 preserved.
                    [128, 64, 191, 64]
                } else {
                    [64, 191, 128, 64]
                }
            },
            &format!("storage-bound RGB8 keeps LoadOp::Load frame={frame}"),
        );
    }
}

#[test]
fn per_attachment_blend_mrt_split_keeps_blended_target_on_load_while_unblended_overwrites() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };

    let files = [
        ("composite.vsh", STD_VSH),
        (
            "composite.fsh",
            "#version 120\n/* RENDERTARGETS: 2,5 */\n\
             /*\nconst int colortex2Format = RGBA16F;\nconst int colortex5Format = RGBA16F;\n*/\n\
             void main() {\n\
                 gl_FragData[0] = vec4(0.25, 0.0, 0.0, 0.5);\n\
                 gl_FragData[1] = vec4(0.0, 0.375, 0.0, 0.75);\n\
             }\n",
        ),
        ("composite1.vsh", STD_VSH),
        (
            "composite1.fsh",
            "#version 120\n/* RENDERTARGETS: 2,5 */\n\
             void main() {\n\
                 gl_FragData[0] = vec4(0.0, 0.0, 0.25, 0.25);\n\
                 gl_FragData[1] = vec4(0.25, 0.0, 0.25, 0.5);\n\
             }\n",
        ),
        ("composite2.vsh", STD_VSH),
        (
            "composite2.fsh",
            "#version 120\n/* RENDERTARGETS: 2,5 */\n\
             void main() {\n\
                 gl_FragData[0] = vec4(0.0, 0.5, 0.0, 0.25);\n\
                 gl_FragData[1] = vec4(0.5, 0.25, 0.75, 0.25);\n\
             }\n",
        ),
        ("final.vsh", STD_VSH),
        (
            "final.fsh",
            "#version 330 compatibility\n\
             uniform sampler2D colortex2;\nuniform sampler2D colortex5;\n\
             void main() {\n\
                 ivec2 p = ivec2(gl_FragCoord.xy);\n\
                 gl_FragColor = (p.x % 2 == 0) ? texelFetch(colortex2, p, 0) : texelFetch(colortex5, p, 0);\n\
             }\n",
        ),
    ];

    let one_one = [horizon_shaders::Factor::One; 4];
    // `horizon_shaders::load_post` clears `buffer_blends` on `composite*` (Iris 1.11.7 rule),
    // so populate `PostProgram::buffer_blends` directly to exercise `pack_post`'s per-attachment
    // `t.blend` MRT split under both per-buffer blend and program-blend + per-buffer `off`.
    for (label, props, buffer_blends) in [
        (
            "per-buffer blend on colortex2",
            "",
            vec![(2, Some(one_one))],
        ),
        (
            "program blend + off on colortex5",
            "blend.composite2=ONE ONE ONE ONE\n",
            vec![(5, None)],
        ),
    ] {
        let mut raw = load_post_pack(&files, props);
        let comp2 = raw
            .programs
            .iter_mut()
            .find(|p| p.name == "composite2")
            .expect("composite2 loaded");
        comp2.buffer_blends = buffer_blends;
        let mut post = gpu.build(raw);

        assert_eq!(
            post.pass_overwrite_state("composite2"),
            Some((0b10, true)),
            "{label}"
        );
        assert_eq!(
            post.can_overwrite_location("composite2", 0),
            Some(false),
            "{label}"
        );
        assert_eq!(
            post.can_overwrite_location("composite2", 1),
            Some(true),
            "{label}"
        );

        for frame in 0..2 {
            let actual = gpu.render(&mut post, [16, 16]);
            assert_eq!(
                post.recorded_post_load("composite2", 0),
                Some(LOAD),
                "{label}"
            );
            assert_eq!(
                post.recorded_post_load("composite2", 1),
                Some(CLEAR_TRANSPARENT),
                "{label}"
            );
            assert_pixels_close(
                &actual,
                |x, _| {
                    if x % 2 == 0 {
                        // Blended onto B's (0.25, 0, 0, 0.5) -> (0.25, 0.5, 0, 0.75).
                        [64, 128, 0, 191]
                    } else {
                        // Unblended attachment overwrites prior B sentinel completely.
                        [128, 64, 191, 64]
                    }
                },
                &format!("{label} frame={frame}"),
            );
        }
    }
}

#[test]
fn clear_false_flip_ping_pong_preserves_and_reads_main_before_overwriting_alt() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };

    let files = [
        ("composite.vsh", STD_VSH),
        (
            "composite.fsh",
            "#version 120\n/* RENDERTARGETS: 2 */\n\
             /*\nconst int colortex2Format = RGBA16F;\nconst int colortex3Format = RGBA16F;\n*/\n\
             const bool colortex2Clear = false;\n\
             uniform sampler2D colortex2;\nvarying vec2 uv;\n\
             void main() {\n\
                 // Sample main (side A) while overwriting alt (side B) with green; flip=false\n\
                 // keeps main on side A so side A's history survives B's LoadOp::Clear.\n\
                 vec4 keep = texture2D(colortex2, uv);\n\
                 gl_FragData[0] = vec4(0.0, 0.75 + keep.r * 0.0, 0.0, 1.0);\n\
             }\n",
        ),
        ("composite1.vsh", STD_VSH),
        (
            "composite1.fsh",
            "#version 120\n/* RENDERTARGETS: 2 */\n\
             uniform sampler2D colortex2;\nvarying vec2 uv;\n\
             void main() {\n\
                 gl_FragData[0] = texture2D(colortex2, uv) + vec4(0.25, 0.0, 0.0, 0.25);\n\
             }\n",
        ),
        ("composite2.vsh", STD_VSH),
        (
            "composite2.fsh",
            "#version 120\n/* RENDERTARGETS: 3 */\n\
             uniform sampler2D colortex2;\nvarying vec2 uv;\n\
             void main() { gl_FragData[0] = texture2D(colortex2, uv); }\n",
        ),
        ("final.vsh", STD_VSH),
        (
            "final.fsh",
            "#version 120\nuniform sampler2D colortex3;\nvarying vec2 uv;\n\
             void main() { gl_FragColor = texture2D(colortex3, uv); }\n",
        ),
    ];

    let mut post = build_pack(&gpu, &files, "flip.composite.colortex2=false\n");
    for name in ["composite", "composite1", "composite2"] {
        assert_eq!(post.can_overwrite_location(name, 0), Some(true), "{name}");
    }

    let expected_steps = [64u8, 128, 191, 255];
    for (frame, &val) in expected_steps.iter().enumerate() {
        let actual = gpu.render(&mut post, [16, 16]);
        for name in ["composite", "composite1", "composite2"] {
            assert_eq!(
                post.recorded_post_load(name, 0),
                Some(CLEAR_TRANSPARENT),
                "{name}"
            );
        }
        assert_pixels_close(
            &actual,
            |_, _| [val, 0, 0, val],
            &format!("clear=false flip ping-pong frame={frame}"),
        );
    }
}

#[test]
fn integer_rgb_colortex0_clear_false_keeps_load_and_preserves_zero_alpha() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };

    // Integer colortex0 (`RGB32UI`) with `colortex0Clear = false` clears side A to alpha 0 at
    // frame start via `other_clears`, so a second full-screen write onto side A must keep
    // `LoadOp::Load` instead of clearing alpha to 1 via `Color::BLACK`.
    let files = [
        ("composite.vsh", STD_VSH),
        (
            "composite.fsh",
            "#version 330 compatibility\n/* RENDERTARGETS: 0 */\n\
             /*\nconst int colortex0Format = RGB32UI;\n*/\n\
             const bool colortex0Clear = false;\n\
             layout(location = 0) out uvec4 o;\n\
             void main() { o = uvec4(3u, 6u, 9u, 0u); }\n",
        ),
        ("composite1.vsh", STD_VSH),
        (
            "composite1.fsh",
            "#version 330 compatibility\n/* RENDERTARGETS: 0 */\n\
             layout(location = 0) out uvec4 o;\n\
             void main() { o = uvec4(6u, 9u, 3u, 0u); }\n",
        ),
        ("final.vsh", STD_VSH),
        (
            "final.fsh",
            "#version 330 compatibility\n\
             uniform usampler2D colortex0;\n\
             void main() {\n\
                 uvec4 v = texelFetch(colortex0, ivec2(gl_FragCoord.xy), 0);\n\
                 gl_FragColor = vec4(float(v.r) / 12.0, float(v.g) / 12.0, float(v.b) / 12.0, float(v.a));\n\
             }\n",
        ),
    ];

    let mut post = build_pack(&gpu, &files, "");
    for name in ["composite", "composite1"] {
        assert_eq!(post.can_overwrite_location(name, 0), Some(false), "{name}");
    }

    for frame in 0..2 {
        let actual = gpu.render(&mut post, [8, 8]);
        for name in ["composite", "composite1"] {
            assert_eq!(post.recorded_post_load(name, 0), Some(LOAD), "{name}");
        }
        assert_pixels_close(
            &actual,
            |_, _| [128, 191, 64, 0],
            &format!("integer RGB32UI colortex0 clear=false preserves alpha=0 frame={frame}"),
        );
    }
}
