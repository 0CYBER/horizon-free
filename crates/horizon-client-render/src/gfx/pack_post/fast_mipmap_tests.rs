//! Real-GPU tests for dead-mipmap elision and even-level hardware bilinear downsampling
//! (`fs_down_even` + `prune_dead_mipmaps`).

use std::io::{Cursor, Write};

use super::destination_tests::Fixture;
use super::*;

const VERTEX: &str = "#version 120\nvarying vec2 uv;\nvoid main() { uv = gl_MultiTexCoord0.xy; gl_Position = ftransform(); }\n";

fn load_pack(files: &[(&str, &str)], props: &str) -> Post {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, source: &str| {
        zip.start_file(
            format!("shaders/{name}"),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(source.as_bytes()).unwrap();
    };
    if !props.is_empty() {
        add("shaders.properties", props);
    }
    for &(name, src) in files {
        add(name, src);
    }
    let pack = horizon_shaders::Pack::from_zip_bytes(
        "fast-mipmap-test",
        zip.finish().unwrap().into_inner(),
    )
    .unwrap();
    let mut macros = horizon_shaders::Macros::standard();
    let (properties, _) = horizon_shaders::read_properties(&pack, &mut macros);
    horizon_shaders::load_post(&pack, "", &properties, &macros, &Default::default())
}

/// A buffer whose `MipmapEnabled = true` is only ever read at mip level 0 (`texelFetch(..., 0)`
/// and `textureLod(..., 0.0)`) skips mip allocation and generation while keeping level-0 reads exact.
#[test]
fn dead_mipmap_chain_is_not_allocated_or_generated_and_level_zero_matches() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };
    let post = load_pack(
        &[
            ("composite.vsh", VERTEX),
            (
                "composite.fsh",
                "#version 330 compatibility\n\
                 /*\nconst int colortex1Format = RGBA16F;\n*/\n\
                 /* RENDERTARGETS: 1 */\n\
                 layout(location = 0) out vec4 o;\n\
                 void main() { o = vec4(0.25, 0.5, 0.75, 1.0); }\n",
            ),
            ("final.vsh", VERTEX),
            (
                "final.fsh",
                "#version 330 compatibility\n\
                 /*\nconst bool colortex1MipmapEnabled = true;\n*/\n\
                 uniform sampler2D colortex1;\n\
                 varying vec2 uv;\n\
                 void main() {\n\
                     vec4 a = texelFetch(colortex1, ivec2(gl_FragCoord.xy), 0);\n\
                     vec4 b = textureLod(colortex1, uv, 0.0);\n\
                     gl_FragColor = vec4((a.r + b.r) * 0.5, a.g, b.b, 1.0);\n\
                 }\n",
            ),
        ],
        "",
    );
    let mut pack = gpu.build(post);
    assert_eq!(
        pack.mipped_mask(),
        0,
        "dead colortex1 mip chain should not be allocated"
    );
    let pixels = gpu.render(&mut pack, [8, 8]);
    assert!(
        pack.recorded_mipmaps().is_empty(),
        "dead mipmaps should not run: {:?}",
        pack.recorded_mipmaps()
    );
    let [r, g, b, _] = pixels[0];
    assert!(
        r.abs_diff(64) <= 2 && g.abs_diff(128) <= 2 && b.abs_diff(191) <= 2,
        "level-0 read mismatch: got ({r}, {g}, {b})"
    );
}

/// When an earlier pass declares `colortex1MipmapEnabled = true` and only reads level 0 (without
/// writing colortex1), a later pass reading `textureLod(colortex1, ..., 2.0)` still inherits
/// `mips_valid`, so the earlier pass must keep its mipmap generation live.
#[test]
fn cross_pass_mip_reader_keeps_earlier_mipmap_generation_live() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };
    let post = load_pack(
        &[
            ("composite.vsh", VERTEX),
            (
                "composite.fsh",
                "#version 330 compatibility\n\
                 /*\nconst int colortex1Format = RGBA16F;\n*/\n\
                 /* RENDERTARGETS: 1 */\n\
                 layout(location = 0) out vec4 o;\n\
                 void main() {\n\
                     o = vec4(gl_FragCoord.x < 2.0 ? 1.0 : 0.0, 0.0, 0.0, 1.0);\n\
                 }\n",
            ),
            ("composite1.vsh", VERTEX),
            (
                "composite1.fsh",
                "#version 330 compatibility\n\
                 /*\nconst bool colortex1MipmapEnabled = true;\n*/\n\
                 /* RENDERTARGETS: 2 */\n\
                 uniform sampler2D colortex1;\n\
                 layout(location = 0) out vec4 o;\n\
                 void main() {\n\
                     o = texelFetch(colortex1, ivec2(gl_FragCoord.xy), 0);\n\
                 }\n",
            ),
            ("final.vsh", VERTEX),
            (
                "final.fsh",
                "#version 330 compatibility\n\
                 uniform sampler2D colortex1;\n\
                 void main() {\n\
                     float mean = textureLod(colortex1, vec2(0.5), 2.0).r;\n\
                     gl_FragColor = vec4(mean, 0.0, 0.0, 1.0);\n\
                 }\n",
            ),
        ],
        "",
    );
    let mut pack = gpu.build(post);
    assert_eq!(pack.mipped_mask(), 1 << 1);
    let pixels = gpu.render(&mut pack, [4, 4]);
    assert_eq!(
        pack.recorded_mipmaps(),
        &[("composite1".to_owned(), 1)],
        "cross-pass mip reader must keep composite1's mipmap pass live"
    );
    let [r, ..] = pixels[0];
    assert!(r.abs_diff(128) <= 2, "expected 0.5 mean (128), got {r}");
}

/// An intermediate pass that unconditionally writes `colortex1` kills an earlier dead mipmap
/// request, while a later pass that reads mip > 0 keeps its own mipmap request live.
#[test]
fn earlier_dead_regeneration_is_pruned_while_later_live_regeneration_runs() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };
    let post = load_pack(
        &[
            ("deferred.vsh", VERTEX),
            (
                "deferred.fsh",
                "#version 330 compatibility\n\
                 /*\nconst int colortex1Format = RGBA16F;\n*/\n\
                 /* RENDERTARGETS: 1 */\n\
                 layout(location = 0) out vec4 o;\n\
                 void main() { o = vec4(0.2, 0.0, 0.0, 1.0); }\n",
            ),
            ("deferred1.vsh", VERTEX),
            (
                "deferred1.fsh",
                "#version 330 compatibility\n\
                 /*\nconst bool colortex1MipmapEnabled = true;\n*/\n\
                 /* RENDERTARGETS: 1 */\n\
                 uniform sampler2D colortex1;\n\
                 layout(location = 0) out vec4 o;\n\
                 void main() {\n\
                     vec4 prev = texelFetch(colortex1, ivec2(gl_FragCoord.xy), 0);\n\
                     o = vec4(gl_FragCoord.x < 4.0 ? 1.0 : prev.r * 0.0, 0.0, 0.0, 1.0);\n\
                 }\n",
            ),
            ("final.vsh", VERTEX),
            (
                "final.fsh",
                "#version 330 compatibility\n\
                 /*\nconst bool colortex1MipmapEnabled = true;\n*/\n\
                 uniform sampler2D colortex1;\n\
                 void main() {\n\
                     float mean = textureLod(colortex1, vec2(0.5), 3.0).r;\n\
                     gl_FragColor = vec4(mean, 0.0, 0.0, 1.0);\n\
                 }\n",
            ),
        ],
        "",
    );
    let mut pack = gpu.build(post);
    assert_eq!(pack.mipped_mask(), 1 << 1);
    let pixels = gpu.render(&mut pack, [8, 8]);
    assert_eq!(
        pack.recorded_mipmaps(),
        &[("final".to_owned(), 1)],
        "only final's live mipmap pass should run; deferred1's dead pass must be pruned"
    );
    let [r, ..] = pixels[0];
    assert!(r.abs_diff(128) <= 2, "expected 0.5 mean (128), got {r}");
}

/// A pass that can be skipped by `sizes_differ` (writing buffers of differing `size.buffer`)
/// must not be treated as unconditionally killing an earlier mipmap request.
#[test]
fn size_skippable_writer_does_not_falsely_prune_earlier_mipmap() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };
    let post = load_pack(
        &[
            ("composite.vsh", VERTEX),
            (
                "composite.fsh",
                "#version 330 compatibility\n\
                 /*\nconst int colortex1Format = RGBA16F;\n*/\n\
                 /* RENDERTARGETS: 1 */\n\
                 layout(location = 0) out vec4 o;\n\
                 void main() { o = vec4(gl_FragCoord.x < 2.0 ? 1.0 : 0.0, 0.0, 0.0, 1.0); }\n",
            ),
            ("composite1.vsh", VERTEX),
            (
                "composite1.fsh",
                "#version 330 compatibility\n\
                 /*\nconst bool colortex1MipmapEnabled = true;\n*/\n\
                 /* RENDERTARGETS: 2 */\n\
                 uniform sampler2D colortex1;\n\
                 layout(location = 0) out vec4 o;\n\
                 void main() { o = texelFetch(colortex1, ivec2(gl_FragCoord.xy), 0); }\n",
            ),
            ("composite2.vsh", VERTEX),
            (
                "composite2.fsh",
                "#version 330 compatibility\n\
                 /* RENDERTARGETS: 1,3 */\n\
                 layout(location = 0) out vec4 a;\n\
                 layout(location = 1) out vec4 b;\n\
                 void main() { a = vec4(0.0); b = vec4(0.0); }\n",
            ),
            ("final.vsh", VERTEX),
            (
                "final.fsh",
                "#version 330 compatibility\n\
                 uniform sampler2D colortex1;\n\
                 void main() {\n\
                     float mean = textureLod(colortex1, vec2(0.5), 2.0).r;\n\
                     gl_FragColor = vec4(mean, 0.0, 0.0, 1.0);\n\
                 }\n",
            ),
        ],
        "size.buffer.colortex3 = 8 8\n",
    );
    let mut pack = gpu.build(post);
    assert_eq!(pack.mipped_mask(), 1 << 1);
    // At 4x4, colortex1 (4x4) and colortex3 (8x8) differ, so composite2 is skipped and final
    // reads composite1's mip chain.
    let pixels = gpu.render(&mut pack, [4, 4]);
    assert_eq!(pack.recorded_mipmaps(), &[("composite1".to_owned(), 1)]);
    let [r, ..] = pixels[0];
    assert!(r.abs_diff(128) <= 2, "expected 0.5 mean (128), got {r}");
}

/// `textureQueryLevels` (`ImageQuery::NumLevels`) observes the allocated mip chain length, so it
/// must keep the mip chain allocated and generated rather than collapsing it to 1 level.
#[test]
fn texture_query_levels_keeps_mipmap_chain_allocated() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };
    let post = load_pack(
        &[
            ("composite.vsh", VERTEX),
            (
                "composite.fsh",
                "#version 430 compatibility\n\
                 /*\nconst int colortex1Format = RGBA16F;\n*/\n\
                 /* RENDERTARGETS: 1 */\n\
                 layout(location = 0) out vec4 o;\n\
                 void main() { o = vec4(1.0); }\n",
            ),
            ("final.vsh", VERTEX),
            (
                "final.fsh",
                "#version 430 compatibility\n\
                 /*\nconst bool colortex1MipmapEnabled = true;\n*/\n\
                 uniform sampler2D colortex1;\n\
                 void main() {\n\
                     int levels = textureQueryLevels(colortex1);\n\
                     gl_FragColor = vec4(float(levels) / 8.0, 0.0, 0.0, 1.0);\n\
                 }\n",
            ),
        ],
        "",
    );
    let mut pack = gpu.build(post);
    assert_eq!(pack.mipped_mask(), 1 << 1);
    // An 8x8 mip chain has 4 levels (8, 4, 2, 1) -> 4 / 8 = 0.5 (128).
    let pixels = gpu.render(&mut pack, [8, 8]);
    assert_eq!(pack.recorded_mipmaps(), &[("final".to_owned(), 1)]);
    let [r, ..] = pixels[0];
    assert!(
        r.abs_diff(128) <= 2,
        "expected 4 mip levels (0.5 -> 128), got {r}"
    );
}

/// A compute stage on a later pass (`composite2.csh`) runs before `composite2`'s own mipmaps,
/// so it keeps an earlier pass's mipmap (`composite1`) live and receives its downsampled levels,
/// while a dead mipmap declared on `composite2` itself (whose fragment pass only reads level 0
/// and writes `colortex1`) is still pruned.
#[test]
fn compute_stage_keeps_earlier_mipmap_live_without_keeping_own_dead_mipmap() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };
    let post = load_pack(
        &[
            ("composite.vsh", VERTEX),
            (
                "composite.fsh",
                "#version 330 compatibility\n\
                 /*\nconst int colortex1Format = RGBA16F;\n*/\n\
                 /*\nconst int colortex2Format = RGBA16F;\n*/\n\
                 /* RENDERTARGETS: 1 */\n\
                 layout(location = 0) out vec4 o;\n\
                 void main() { o = vec4(gl_FragCoord.x < 2.0 ? 1.0 : 0.0, 0.0, 0.0, 1.0); }\n",
            ),
            ("composite1.vsh", VERTEX),
            (
                "composite1.fsh",
                "#version 330 compatibility\n\
                 /*\nconst bool colortex1MipmapEnabled = true;\n*/\n\
                 /* RENDERTARGETS: 3 */\n\
                 uniform sampler2D colortex1;\n\
                 layout(location = 0) out vec4 o;\n\
                 void main() { o = texelFetch(colortex1, ivec2(gl_FragCoord.xy), 0); }\n",
            ),
            (
                "composite2.csh",
                "#version 430 compatibility\n\
                 layout(local_size_x = 1, local_size_y = 1, local_size_z = 1) in;\n\
                 const vec2 workGroupsRender = vec2(1.0, 1.0);\n\
                 uniform sampler2D colortex1;\n\
                 layout(rgba16f) writeonly uniform image2D colorimg2;\n\
                 void main() {\n\
                     float mean = textureLod(colortex1, vec2(0.5), 2.0).r;\n\
                     imageStore(colorimg2, ivec2(gl_GlobalInvocationID.xy), vec4(mean, 0.0, 0.0, 1.0));\n\
                 }\n",
            ),
            ("composite2.vsh", VERTEX),
            (
                "composite2.fsh",
                "#version 330 compatibility\n\
                 /*\nconst bool colortex1MipmapEnabled = true;\n*/\n\
                 /* RENDERTARGETS: 1 */\n\
                 uniform sampler2D colortex1;\n\
                 layout(location = 0) out vec4 o;\n\
                 void main() { o = texelFetch(colortex1, ivec2(gl_FragCoord.xy), 0); }\n",
            ),
            ("final.vsh", VERTEX),
            (
                "final.fsh",
                "#version 330 compatibility\n\
                 uniform sampler2D colortex2;\n\
                 void main() { gl_FragColor = texelFetch(colortex2, ivec2(gl_FragCoord.xy), 0); }\n",
            ),
        ],
        "",
    );
    let mut pack = gpu.build(post);
    assert_eq!(pack.mipped_mask(), 1 << 1);
    let pixels = gpu.render(&mut pack, [4, 4]);
    assert_eq!(
        pack.recorded_mipmaps(),
        &[("composite1".to_owned(), 1)],
        "composite2.csh must keep composite1's mipmap live while pruning composite2's own dead mipmap"
    );
    let [r, ..] = pixels[0];
    assert!(r.abs_diff(128) <= 2, "expected 0.5 mean (128), got {r}");
}

/// Forced flips without a write (`flip.<pass>.colortexN = true`) can switch `main` back to an
/// earlier physical side while `mips_valid` stays set. Pruning must conservatively retain mipmap
/// generation on that buffer so the earlier side's mip levels remain populated.
#[test]
fn forced_flip_without_write_retains_earlier_side_mipmap() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };
    let post = load_pack(
        &[
            ("composite.vsh", VERTEX),
            (
                "composite.fsh",
                "#version 330 compatibility\n\
                 /*\nconst int colortex1Format = RGBA16F;\n*/\n\
                 /* RENDERTARGETS: 1 */\n\
                 layout(location = 0) out vec4 o;\n\
                 void main() { o = vec4(1.0, 0.0, 0.0, 1.0); }\n",
            ),
            ("composite1.vsh", VERTEX),
            (
                "composite1.fsh",
                "#version 330 compatibility\n\
                 /*\nconst bool colortex1MipmapEnabled = true;\n*/\n\
                 /* RENDERTARGETS: 1 */\n\
                 uniform sampler2D colortex1;\n\
                 layout(location = 0) out vec4 o;\n\
                 void main() {\n\
                     vec4 _ignore = texelFetch(colortex1, ivec2(gl_FragCoord.xy), 0);\n\
                     o = vec4(0.0, 0.0, 1.0, 1.0);\n\
                 }\n",
            ),
            ("composite2.vsh", VERTEX),
            (
                "composite2.fsh",
                "#version 330 compatibility\n\
                 /*\nconst bool colortex1MipmapEnabled = true;\n*/\n\
                 /* RENDERTARGETS: 2 */\n\
                 layout(location = 0) out vec4 o;\n\
                 void main() { o = vec4(0.0, 1.0, 0.0, 1.0); }\n",
            ),
            ("final.vsh", VERTEX),
            (
                "final.fsh",
                "#version 330 compatibility\n\
                 uniform sampler2D colortex1;\n\
                 void main() {\n\
                     gl_FragColor = vec4(textureLod(colortex1, vec2(0.5), 1.0).rgb, 1.0);\n\
                 }\n",
            ),
        ],
        "flip.composite2.colortex1 = true\n",
    );
    let mut pack = gpu.build(post);
    assert_eq!(pack.mipped_mask(), 1 << 1);
    let pixels = gpu.render(&mut pack, [4, 4]);
    assert_eq!(
        pack.recorded_mipmaps(),
        &[("composite1".to_owned(), 1), ("composite2".to_owned(), 1)],
        "forced flip must retain composite1's mipmap on side B"
    );
    let [r, g, b, _] = pixels[0];
    assert!(
        r >= 250 && g <= 2 && b <= 2,
        "expected side B's red mip (255, 0, 0), got ({r}, {g}, {b})"
    );
}

/// Verifies `fs_down_even` (hardware bilinear) and `fs_down` (odd box filter) transition cleanly
/// on mixed even-then-odd dimensions (12x20 -> 6x10 -> 3x5 -> 1x2 -> 1x1) across RGBA16F,
/// native R11F_G11F_B10F (when `RG11B10UFLOAT_RENDERABLE` is supported), and RGBA8 targets,
/// preserving the exact bright-texel weight down to 1x1.
#[test]
fn even_bilinear_and_odd_box_preserve_exact_mean_across_formats() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = crate::gfx::test_gpu::adapter() else {
        return;
    };
    let want_r11f = adapter
        .features()
        .contains(wgpu::Features::RG11B10UFLOAT_RENDERABLE);
    let required_features = if want_r11f {
        wgpu::Features::RG11B10UFLOAT_RENDERABLE
    } else {
        wgpu::Features::empty()
    };
    let Some((device, queue)) = crate::gfx::test_gpu::request_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_features,
            required_limits: adapter.limits(),
            ..Default::default()
        },
    ) else {
        return;
    };
    let gpu = Fixture {
        adapter,
        device,
        queue,
    };
    // For floating-point targets, 2 lit texels out of 240 (1/120) scaled by 60 -> 0.5 (128).
    // For 8-bit unorm (`RGBA8`), 1/120 quantizes to 2/255 before scaling, so light 30 texels
    // (3x10 block = 1/8 of 240) and scale by 4 -> 0.5 (128) across both even and odd levels.
    let cases = [
        (
            "RGBA16F",
            "(p == ivec2(11, 19) || p == ivec2(0, 0))",
            "60.0",
            wgpu::TextureFormat::Rgba16Float,
        ),
        (
            "R11F_G11F_B10F",
            "(p == ivec2(11, 19) || p == ivec2(0, 0))",
            "60.0",
            if want_r11f {
                wgpu::TextureFormat::Rg11b10Ufloat
            } else {
                wgpu::TextureFormat::Rgba16Float
            },
        ),
        (
            "RGBA8",
            "(p.x < 3 && p.y < 10)",
            "4.0",
            wgpu::TextureFormat::Rgba8Unorm,
        ),
    ];
    for (format_decl, red_cond, red_scale, expected_format) in cases {
        let comp = format!(
            "#version 330 compatibility\n\
             /*\nconst int colortex1Format = {format_decl};\n*/\n\
             /* RENDERTARGETS: 1 */\n\
             layout(location = 0) out vec4 o;\n\
             void main() {{\n\
                 ivec2 p = ivec2(gl_FragCoord.xy);\n\
                 float v = {red_cond} ? 1.0 : 0.0;\n\
                 o = vec4(v, p.x < 6 ? 1.0 : 0.0, p.y < 10 ? 1.0 : 0.0, 1.0);\n\
             }}\n"
        );
        let final_fsh = format!(
            "#version 330 compatibility\n\
             /*\nconst bool colortex1MipmapEnabled = true;\n*/\n\
             uniform sampler2D colortex1;\n\
             void main() {{\n\
                 vec4 m = textureLod(colortex1, vec2(0.5), 4.0);\n\
                 gl_FragColor = vec4(m.r * {red_scale}, m.g, m.b, 1.0);\n\
             }}\n"
        );
        let post = load_pack(
            &[
                ("composite.vsh", VERTEX),
                ("composite.fsh", &comp),
                ("final.vsh", VERTEX),
                ("final.fsh", &final_fsh),
            ],
            "",
        );
        let mut pack = gpu.build(post);
        assert_eq!(
            pack.formats[1], expected_format,
            "{format_decl} should resolve to {expected_format:?}, got {:?}",
            pack.formats[1]
        );
        let pixels = gpu.render(&mut pack, [12, 20]);
        let [r, g, b, _] = pixels[0];
        assert!(
            r.abs_diff(128) <= 3 && g.abs_diff(128) <= 2 && b.abs_diff(128) <= 2,
            "{format_decl} at 12x20 -> 1x1: got ({r}, {g}, {b}), expected (128, 128, 128)"
        );
    }
}
