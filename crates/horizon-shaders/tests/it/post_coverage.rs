//! Integration tests for [`horizon_shaders::post_overwrite_locations`].

use std::collections::BTreeSet;
use std::io::{Cursor, Write};

use horizon_shaders::{
    Kind, Macros, Pack, Properties, Target, dimension_folder, discover, load_post,
    post_overwrite_locations, preprocess, read_properties, translate_composite,
};

fn zip(files: &[(&str, &str)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for &(name, body) in files {
        writer.start_file(name, opts).unwrap();
        writer.write_all(body.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn translate_pair(vsh: &str, fsh: &str) -> horizon_shaders::Program {
    let pack = Pack::from_zip_bytes(
        "post-coverage.zip",
        zip(&[
            ("shaders/composite.vsh", vsh),
            ("shaders/composite.fsh", fsh),
        ]),
    )
    .unwrap();
    let macros = Macros::standard();
    let v = preprocess(&pack, "composite.vsh", &macros);
    let f = preprocess(&pack, "composite.fsh", &macros);
    translate_composite(&v, &f, Target::Buffers)
        .unwrap_or_else(|e| panic!("translate failed: {e:?}"))
}

const STD_VSH: &str = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
const STD_FSH: &str =
    "#version 120\n/* DRAWBUFFERS:0 */\nvoid main() { gl_FragData[0] = vec4(1.0); }\n";

#[test]
fn accepts_standard_fullscreen_post_vertex_patterns() {
    for vsh in [
        STD_VSH,
        "#version 120\nvoid main() { gl_Position = gl_ModelViewProjectionMatrix * gl_Vertex; }\n",
        "#version 120\nvoid main() { gl_Position = vec4(gl_Vertex.xy * 2.0 - 1.0, 0.0, 1.0); }\n",
        "#version 120\nvoid main() { vec2 p = gl_Vertex.xy; gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0); }\n",
        "#version 120\nuniform float viewWidth;\nvarying float v;\n\
         void main() { if (viewWidth > 0.0) { v = 1.0; } else { v = 2.0; } gl_Position = ftransform(); }\n",
    ] {
        let prog = translate_pair(vsh, STD_FSH);
        assert_eq!(
            post_overwrite_locations(&prog.vertex, &prog.fragment),
            BTreeSet::from([0]),
            "expected overwrite for vsh:\n{vsh}"
        );
    }
}

#[test]
fn rejects_partial_or_uniform_displaced_vertex_coverage() {
    for vsh in [
        "#version 120\nvoid main() { gl_Position = ftransform(); gl_Position.xy *= 0.5; }\n",
        "#version 120\nuniform float viewWidth;\n\
         void main() { gl_Position = ftransform(); gl_Position.x *= clamp(viewWidth, 0.5, 1.0); }\n",
        "#version 120\nvoid main() { gl_Position = vec4(gl_Vertex.xy, 0.0, 1.0); }\n",
        "#version 120\nuniform float viewWidth;\n\
         void main() { if (viewWidth > 0.0) { return; } gl_Position = ftransform(); }\n",
    ] {
        let prog = translate_pair(vsh, STD_FSH);
        assert!(
            post_overwrite_locations(&prog.vertex, &prog.fragment).is_empty(),
            "expected rejection for vsh:\n{vsh}"
        );
    }
}

#[test]
fn rejects_postfix_emit_order_and_loop_index_mutation_counterexamples() {
    // Postfix increment (`k++`) evaluates Load(k) = 0.0 before Store(k, 1.0) per Statement::Emit.
    let postfix_vsh = "#version 120\nvoid main() {\n\
        float k = 0.0;\n\
        gl_Position = ftransform();\n\
        gl_Position.x *= k++;\n\
    }\n";
    let prog = translate_pair(postfix_vsh, STD_FSH);
    assert!(post_overwrite_locations(&prog.vertex, &prog.fragment).is_empty());

    // Loop with dynamic indexed write mutating `i` invalidates the entire vector `p`.
    let loop_vsh = "#version 120\nvoid main() {\n\
        vec4 p = ftransform();\n\
        int i = 2;\n\
        for (int j = 0; j < 65; ++j) { p[i] = 0.0; i = 0; }\n\
        p.z = 0.0;\n\
        gl_Position = p;\n\
    }\n";
    let prog = translate_pair(loop_vsh, STD_FSH);
    assert!(post_overwrite_locations(&prog.vertex, &prog.fragment).is_empty());
}

#[test]
fn rejects_depth_clip_diagonal_gap_rounding_and_sample_mask_counterexamples() {
    // 1. Beyond far plane by <1e-5 after OpenGL [-1, 1] -> WebGPU [0, 1] z remap.
    let far_clip_vsh = "#version 120\nvoid main() {\n\
        gl_Position = ftransform();\n\
        gl_Position.z = 1.0000152587890625;\n\
    }\n";
    let prog = translate_pair(far_clip_vsh, STD_FSH);
    assert!(post_overwrite_locations(&prog.vertex, &prog.fragment).is_empty());

    // 2. Two triangles separated by a tiny sliver along their shared diagonal.
    let diag_gap_vsh = "#version 330 compatibility\nvoid main() {\n\
        gl_Position = ftransform();\n\
        gl_Position.x += gl_VertexID < 3 ? 0.000008 : -0.000008;\n\
    }\n";
    let prog = translate_pair(diag_gap_vsh, STD_FSH);
    assert!(post_overwrite_locations(&prog.vertex, &prog.fragment).is_empty());

    // 3. Fragment module declaring BuiltIn::SampleMask must be rejected.
    let mut prog = translate_pair(STD_VSH, STD_FSH);
    let u32_ty = prog.fragment.types.insert(
        naga::Type {
            name: None,
            inner: naga::TypeInner::Scalar(naga::Scalar::U32),
        },
        naga::Span::UNDEFINED,
    );
    let vec4_ty = prog.fragment.types.insert(
        naga::Type {
            name: None,
            inner: naga::TypeInner::Vector {
                size: naga::VectorSize::Quad,
                scalar: naga::Scalar::F32,
            },
        },
        naga::Span::UNDEFINED,
    );
    let out_struct = prog.fragment.types.insert(
        naga::Type {
            name: Some("FragOut".into()),
            inner: naga::TypeInner::Struct {
                members: vec![
                    naga::StructMember {
                        name: Some("color".into()),
                        ty: vec4_ty,
                        binding: Some(naga::Binding::Location {
                            location: 0,
                            interpolation: None,
                            sampling: None,
                            blend_src: None,
                            per_primitive: false,
                        }),
                        offset: 0,
                    },
                    naga::StructMember {
                        name: Some("mask".into()),
                        ty: u32_ty,
                        binding: Some(naga::Binding::BuiltIn(naga::BuiltIn::SampleMask)),
                        offset: 16,
                    },
                ],
                span: 20,
            },
        },
        naga::Span::UNDEFINED,
    );
    prog.fragment.entry_points[0].function.result = Some(naga::FunctionResult {
        ty: out_struct,
        binding: None,
    });
    assert!(post_overwrite_locations(&prog.vertex, &prog.fragment).is_empty());

    // 4. FMA-contraction sensitive rounding: 4097^2 rounds to 16785408 in separate f32
    //    arithmetic (zero shift) but evaluates to 16785409 - 16785408 = 1.0 under FMA.
    let fma_vsh = "#version 120\nvoid main() {\n\
        gl_Position = ftransform();\n\
        float a = 4096.0 + gl_Vertex.x;\n\
        gl_Position.x -= gl_Vertex.x * (a * a - 16785408.0);\n\
    }\n";
    let prog = translate_pair(fma_vsh, STD_FSH);
    assert!(post_overwrite_locations(&prog.vertex, &prog.fragment).is_empty());

    // 5. Fast-math reciprocal division (41.0 / 41.0 -> 41.0 * rcp(41.0) = 0.99999994 -> int 0),
    //    non-power-of-two division, algebraic reassociation, nested distribution, and
    //    multiplicative overflow/underflow reassociation.
    for vsh in [
        "#version 120\nvoid main() {\n\
            gl_Position = ftransform();\n\
            float d = 32.0 + 9.0 * gl_Vertex.x;\n\
            gl_Position.x *= float(int(41.0 / d));\n\
        }\n",
        "#version 120\nvoid main() {\n\
            gl_Position = ftransform();\n\
            float d = 2.0 + gl_Vertex.x;\n\
            gl_Position.x *= (1.0 / d) * d;\n\
        }\n",
        "#version 120\nvoid main() {\n\
            gl_Position = ftransform();\n\
            float x = gl_Vertex.x, y = gl_Vertex.y;\n\
            float a = 16777216.0;\n\
            gl_Position.x = ((-a * (x + y) + a * x) + a * y) + gl_Position.x;\n\
        }\n",
        "#version 120\nvoid main() {\n\
            gl_Position = ftransform();\n\
            float z = gl_Vertex.x - gl_Vertex.x;\n\
            gl_Position.x += 32.0 * (32.0 * (32.0 * (32.0 * (32.0 * z))));\n\
        }\n",
        "#version 120\nvoid main() {\n\
            gl_Position = ftransform();\n\
            float big = gl_Vertex.x >= 0.0 ? 1.1805916207174113e21 : 1.0;\n\
            float tiny = 1.0 / big;\n\
            float p = (big * tiny) * (big * tiny);\n\
            gl_Position.x *= p;\n\
        }\n",
        // Nested division hiding factor exponents (`s = t / (a / b)` rewritten as `(t * b) / a`),
        // at 2^-80, 2^-20, and 2^-2 (the 2^-2 case passes the inner `a / b` check and specifically
        // exercises the outer divisor exponent-history guard).
        "#version 120\nvoid main() {\n\
            gl_Position = ftransform();\n\
            float x = gl_Vertex.x, y = gl_Vertex.y;\n\
            float t = 8.271806125530277e-25;\n\
            float u = 1.0 + x, v = 1.0 + y;\n\
            float a = t * u, b = t * v;\n\
            float s = t / (a / b);\n\
            gl_Position.x = 3.0 - (4.835703278458517e24 * s) / v;\n\
        }\n",
        "#version 120\nvoid main() {\n\
            gl_Position = ftransform();\n\
            float x = gl_Vertex.x, y = gl_Vertex.y;\n\
            float t = 9.5367431640625e-7;\n\
            float u = 1.0 + x, v = 1.0 + y;\n\
            float a = t * u, b = t * v;\n\
            float s = t / (a / b);\n\
            gl_Position.x = 3.0 - (4194304.0 * s) / v;\n\
        }\n",
        "#version 120\nvoid main() {\n\
            gl_Position = ftransform();\n\
            float x = gl_Vertex.x, y = gl_Vertex.y;\n\
            float t = 0.25;\n\
            float u = 1.0 + x, v = 1.0 + y;\n\
            float a = t * u, b = t * v;\n\
            float s = t / (a / b);\n\
            gl_Position.x = 3.0 - (16.0 * s) / v;\n\
        }\n",
        // Computed zero products summed and repeatedly squared (`(x * y + x * y)^128` ->
        // `(x + x)^128 * y^128 = Inf * 0 = NaN`).
        "#version 120\nvoid main() {\n\
            float x = gl_Vertex.x;\n\
            float y = float(1 - int(x));\n\
            float z = x * y;\n\
            float q = z + z;\n\
            q *= q; q *= q; q *= q;\n\
            q *= q; q *= q; q *= q; q *= q;\n\
            gl_Position = ftransform();\n\
            gl_Position.x += q;\n\
        }\n",
        // Zero multiplication hiding factor overflow (`(H * x) * (H * (1 - x))`), both 2^80 and 2^20.
        "#version 120\nvoid main() {\n\
            gl_Position = ftransform();\n\
            float x = gl_Vertex.x;\n\
            float h = 1.2089258196146292e24;\n\
            gl_Position.x += (h * x) * (h * float(1 - int(x)));\n\
        }\n",
        "#version 120\nvoid main() {\n\
            gl_Position = ftransform();\n\
            float x = gl_Vertex.x;\n\
            float h = 1048576.0;\n\
            gl_Position.x += (h * x) * (h * float(1 - int(x)));\n\
        }\n",
        // Addition common-factor extraction overflow (`p+p+p+p = (4*H)*a`), both 2^126 and 2^32.
        "#version 120\nvoid main() {\n\
            gl_Position = ftransform();\n\
            float x = gl_Vertex.x;\n\
            float h = 8.507059173023462e37;\n\
            float a = x == 0.0 ? 1.1754943508222875e-38 : 2.350988701644575e-38;\n\
            float p = h * a;\n\
            gl_Position.x = p + p + p + p - (5.0 + 2.0 * x);\n\
        }\n",
        "#version 120\nvoid main() {\n\
            gl_Position = ftransform();\n\
            float x = gl_Vertex.x;\n\
            float h = 4294967296.0;\n\
            float a = x == 0.0 ? 2.3283064365386963e-10 : 4.6566128730773926e-10;\n\
            float p = h * a;\n\
            gl_Position.x = p + p + p + p - (5.0 + 2.0 * x);\n\
        }\n",
        // Matrix-multiply 4-term reassociation (`[2^24, -2^24, 1, 0] * [1, 1, 1, 1]`).
        "#version 120\nvoid main() {\n\
            gl_Position = ftransform();\n\
            mat4 m = mat4(\n\
                vec4(16777216.0, 0.0, 0.0, 0.0),\n\
                vec4(-16777216.0, 0.0, 0.0, 0.0),\n\
                vec4(1.0, 0.0, 0.0, 0.0),\n\
                vec4(0.0, 0.0, 0.0, 0.0)\n\
            );\n\
            vec4 v = m * vec4(1.0, 1.0, 1.0, 1.0);\n\
            gl_Position.x *= v.x;\n\
        }\n",
    ] {
        let prog = translate_pair(vsh, STD_FSH);
        assert!(
            post_overwrite_locations(&prog.vertex, &prog.fragment).is_empty(),
            "expected rejection for vsh:\n{vsh}"
        );
    }
}

#[test]
fn rejects_direct_and_helper_fragment_discard() {
    let direct = translate_pair(
        STD_VSH,
        "#version 120\n/* DRAWBUFFERS:0 */\n\
         void main() { if (gl_FragCoord.x < 1.0) discard; gl_FragData[0] = vec4(1.0); }\n",
    );
    assert!(post_overwrite_locations(&direct.vertex, &direct.fragment).is_empty());

    let helper = translate_pair(
        STD_VSH,
        "#version 120\n/* DRAWBUFFERS:0 */\n\
         void maybe_cut() { if (gl_FragCoord.x < 1.0) discard; }\n\
         void main() { maybe_cut(); gl_FragData[0] = vec4(1.0); }\n",
    );
    assert!(post_overwrite_locations(&helper.vertex, &helper.fragment).is_empty());
}

#[test]
fn accepts_mrt_outputs_and_widened_layout_outputs() {
    let mrt = translate_pair(
        STD_VSH,
        "#version 330 compatibility\n/* RENDERTARGETS: 0,2,5 */\n\
         layout(location = 0) out vec4 o0;\n\
         layout(location = 1) out vec3 o1;\n\
         layout(location = 2) out float o2;\n\
         void main() { o0 = vec4(1.0); o1 = vec3(0.5); o2 = 0.25; }\n",
    );
    assert_eq!(
        post_overwrite_locations(&mrt.vertex, &mrt.fragment),
        BTreeSet::from([0, 1, 2])
    );
}

#[test]
fn load_post_proves_fullscreen_deferred_and_composite_passes() {
    let pack = Pack::from_zip_bytes(
        "mini.zip",
        zip(&[
            ("shaders/deferred.vsh", STD_VSH),
            ("shaders/deferred.fsh", STD_FSH),
            ("shaders/composite.vsh", STD_VSH),
            (
                "shaders/composite.fsh",
                "#version 120\n/* DRAWBUFFERS:01 */\n\
                 void main() { gl_FragData[0] = vec4(1.0); gl_FragData[1] = vec4(0.5); }\n",
            ),
        ]),
    )
    .unwrap();
    let macros = Macros::standard();
    let props = Properties::parse("", &macros);
    let post = load_post(&pack, "", &props, &macros, &Default::default());
    let mut saw_deferred = false;
    let mut saw_composite = false;
    for p in &post.programs {
        let prog = p.program.as_ref().unwrap();
        let got = post_overwrite_locations(&prog.vertex, &prog.fragment);
        if p.name == "deferred" {
            saw_deferred = true;
            assert_eq!(got, BTreeSet::from([0]));
        } else if p.name == "composite" {
            saw_composite = true;
            assert_eq!(got, BTreeSet::from([0, 1]));
        }
    }
    assert!(saw_deferred && saw_composite);
}

#[test]
fn real_packs_post_overwrite_coverage() {
    let Some(dir) = std::env::var_os("HORIZON_TEST_SHADER_PACKS") else {
        return;
    };
    for found in discover(std::path::Path::new(&dir)) {
        if found.problem.is_some() {
            continue;
        }
        let pack = Pack::open(&found.path).unwrap();
        let mut macros = Macros::standard();
        macros.define_renderer(4);
        let (shaders, _) = read_properties(&pack, &mut macros);
        let folder = dimension_folder(&pack, 0);
        let post = load_post(&pack, &folder, &shaders, &macros, &Default::default());
        // Post-stage shader estimate only: `GameInputs::default()` omits geometry-stage
        // `colorimgN` bindings, and adapter format fallbacks / pipeline refusals are not run.
        let mut storage_color: u16 = 0;
        let mut mark_images = |images: &[horizon_shaders::Image]| {
            for img in images {
                for name in std::iter::once(img.name.as_str()).chain(img.before.as_deref()) {
                    if let Some(b) = name
                        .strip_prefix("colorimg")
                        .and_then(|n| n.parse::<usize>().ok())
                        .filter(|&n| n < 16)
                    {
                        storage_color |= 1 << b;
                    }
                }
            }
        };
        for p in post.programs.iter().chain(&post.shadow_comp) {
            if let Some(prog) = &p.program {
                mark_images(&prog.interface.images);
            }
            for (_, c) in &p.compute {
                mark_images(&c.interface.images);
            }
        }
        let mut accepted = Vec::new();
        let mut rejected = Vec::new();
        let mut optimized_attachments = 0usize;
        let mut total_attachments = 0usize;
        for p in post.programs.iter().chain(&post.shadow_comp) {
            if p.name == "final" {
                continue;
            }
            let Some(prog) = &p.program else {
                continue;
            };
            if p.buffers.is_empty() {
                continue;
            }
            let got = post_overwrite_locations(&prog.vertex, &prog.fragment);
            let scale_full = p.scale == [1.0, 0.0, 0.0];
            let mut pass_opt = 0usize;
            for (loc, &buf) in p.buffers.iter().enumerate() {
                total_attachments += 1;
                let own_blend = p.buffer_blends.iter().find(|(n, _)| *n == buf);
                let blended = own_blend.map_or(p.blend, |(_, b)| *b).is_some();
                let rgb_blocked = !p.group.shadow()
                    && post.config.buffers.get(buf as usize).is_some_and(|b| {
                        b.format.channels == 3
                            && (matches!(b.format.kind, Kind::Int | Kind::Uint)
                                || ((storage_color & 1 << buf != 0)
                                    && !(b.format.kind == Kind::Float && b.format.bits == 11)))
                    });
                if scale_full && !blended && !rgb_blocked && got.contains(&(loc as u32)) {
                    pass_opt += 1;
                    optimized_attachments += 1;
                }
            }
            if pass_opt > 0 {
                accepted.push(format!("{}({}/{})", p.name, pass_opt, p.buffers.len()));
            } else {
                let reason = if got.is_empty() {
                    "vsh/fsh"
                } else if !scale_full {
                    "viewport"
                } else {
                    "blend/rgb"
                };
                rejected.push(format!("{}[{}]", p.name, reason));
            }
        }
        println!(
            "\nPACK {} (post-stage estimate): passes={}/{} attachments={}/{}\n  ACCEPT: {}\n  REJECT: {}",
            found.name,
            accepted.len(),
            accepted.len() + rejected.len(),
            optimized_attachments,
            total_attachments,
            accepted.join(", "),
            rejected.join(", ")
        );
    }
}
