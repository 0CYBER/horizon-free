use super::compute::work_group_size;
use super::*;

/// A gbuffers program whose fragment stage writes `float(<name>)` after `decl`.
fn item_program(
    program: &str,
    decl: &str,
    name: &str,
    game: &GbuffersInputs,
) -> Result<Program, Vec<Error>> {
    let vsh = "#version 330 compatibility\nvoid main() { gl_Position = ftransform(); }\n";
    let fsh = format!(
        "#version 330 compatibility\n{decl}\nlayout(location = 0) out vec4 c;\n\
             void main() {{ c = vec4(float({name})); }}\n"
    );
    let (v, f) = (format!("{program}.vsh"), format!("{program}.fsh"));
    let files = [
        (format!("shaders/{v}"), vsh.to_owned()),
        (format!("shaders/{f}"), fsh),
    ];
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
    let m = Macros::standard();
    translate_gbuffers(
        &preprocess(&pack, &v, &m),
        &preprocess(&pack, &f, &m),
        Target::Buffers,
        game,
    )
}

fn item_game() -> GbuffersInputs {
    GbuffersInputs {
        declarations: "layout(location = 0) in vec3 game_pos;".into(),
        body: "    hz_Vertex = vec4(game_pos, 1.0);\n".into(),
        ..Default::default()
    }
}

/// `currentRenderedItemId` is set per draw, in `HzDraw`, as `entityId` is.
#[test]
fn the_rendered_item_id_is_a_per_draw_value() {
    let decl = "uniform int currentRenderedItemId;";
    let p = item_program("gbuffers_hand", decl, "currentRenderedItemId", &item_game())
        .unwrap_or_else(|e| panic!("{e:?}"));
    let names: Vec<&str> = p
        .interface
        .uniforms
        .iter()
        .map(|u| u.name.as_str())
        .collect();
    assert!(
        p.interface.draw && !names.contains(&"currentRenderedItemId"),
        "{names:?}"
    );
}

/// The hand's programs may read `currentRenderedItemId` without declaring it, as Iris lets
/// them; terrain's may not, nor a longer name that begins with it.
#[test]
fn the_hand_may_read_the_rendered_item_id_undeclared() {
    let hand = GbuffersInputs {
        item_id_declared: true,
        ..item_game()
    };
    let p = item_program("gbuffers_hand", "", "currentRenderedItemId", &hand)
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(p.interface.draw);
    assert!(
        item_program(
            "gbuffers_terrain",
            "",
            "currentRenderedItemId",
            &item_game()
        )
        .is_err()
    );
    let longer = "uniform int currentRenderedItemId2;";
    let p = item_program("gbuffers_hand", longer, "currentRenderedItemId2", &hand)
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(!p.interface.draw);
}

/// A declaration inserted into a stage brings its own (default) origins with it, so
/// the pack's lines after it keep pointing at their authored lines.
#[test]
fn declarations_inserted_into_a_stage_keep_origin_parity() {
    let pp = Preprocessed {
        code: "#version 430\n\nfloat a;\nfloat b;".into(),
        lines: (1..=4)
            .map(|line| crate::Origin { file: 0, line })
            .collect(),
        files: vec!["stage.fsh".into()],
        ..Default::default()
    };
    let out = with_declaration(&pp, "uniform float x;\nuniform float y;");
    assert_eq!(out.line_error(), None, "{:?}", out.code);
    assert_eq!(out.locate(4), "stage.fsh:3");
    assert_eq!(out.locate(5), "stage.fsh:4");
}

fn dispatch_program(declaration: &str) -> ComputeProgram {
    let source =
        format!("#version 430\nlayout(local_size_x=1) in;\n{declaration}\nvoid main(){{}}\n");
    let pack =
        Pack::from_zip_bytes("dispatch.zip", zip(&[("shaders/composite.csh", &source)])).unwrap();
    translate_compute(&preprocess(&pack, "composite.csh", &Macros::standard()))
        .unwrap_or_else(|errors| panic!("{declaration}: {errors:?}"))
}

#[test]
fn compute_dispatch_splats_absolute_vector_constants() {
    for (declaration, expected) in [
        ("const ivec3 workGroups = ivec3(1);", [1, 1, 1]),
        ("const ivec3 workGroups = ivec3(2);", [2, 2, 2]),
        ("const ivec3 workGroups = ivec3(2, 3, 4);", [2, 3, 4]),
    ] {
        let program = dispatch_program(declaration);
        assert_eq!(program.work_groups, Some(expected), "{declaration}");
        assert_eq!(program.work_groups_render, [1.0, 1.0]);
    }
}

#[test]
fn compute_dispatch_splats_relative_vector_constants() {
    for (declaration, expected) in [
        ("const vec2 workGroupsRender = vec2(0.5);", [0.5, 0.5]),
        ("const vec3 workGroupsRender = vec3(0.25);", [0.25, 0.25]),
        (
            "const vec2 workGroupsRender = vec2(0.25, 0.75);",
            [0.25, 0.75],
        ),
        ("", [1.0, 1.0]),
    ] {
        let program = dispatch_program(declaration);
        assert_eq!(program.work_groups_render, expected, "{declaration}");
        assert_eq!(program.work_groups, None);
    }
}

/// Core matrix state and compatibility matrix state describe the same geometry transform.
#[test]
fn gbuffers_core_matrices_use_frame_state() {
    for declaration in ["", "uniform mat4 projectionMatrix, modelViewMatrix;"] {
        for profile in ["330 compatibility", "330 core"] {
            let source = format!(
                "#version {profile}\n{declaration}\nin vec3 vaPosition;\nvoid main() {{ gl_Position = projectionMatrix * modelViewMatrix * vec4(vaPosition, 1.0); }}\n"
            );
            let p = core_matrix_program(&source, false).unwrap();
            for name in ["projectionMatrix", "modelViewMatrix"] {
                assert!(!p.interface.uniforms.iter().any(|u| u.name == name));
            }
            for name in ["gbufferProjection", "gbufferModelView"] {
                assert!(p.interface.uniforms.iter().any(|u| u.name == name));
            }
        }
    }
}

/// `normalMatrix` follows the geometry's transform in a core-profile gbuffers stage and stays
/// a uniform of the frame (zero) in a compatibility-profile one, as our #9136 probe's Iris
/// 1.11.7 pictures show at these four `#version` lines.
#[test]
fn core_normal_matrix_uses_frame_state_in_the_core_profile_only() {
    for (profile, core) in [
        ("330 core", true),
        ("330", true),
        ("150", true),
        ("330 compatibility", false),
    ] {
        let source = format!(
            "#version {profile}\nuniform mat3 normalMatrix;\nin vec3 vaNormal;\nout vec3 n;\n\
                 void main() {{ n = normalMatrix * vaNormal; gl_Position = vec4(n, 1.0); }}\n"
        );
        let p = core_matrix_program(&source, false).unwrap();
        let uniform = p
            .interface
            .uniforms
            .iter()
            .any(|u| u.name == "normalMatrix");
        assert_eq!(uniform, !core, "{profile}");
    }
}

/// `textureMatrix` in the vertex stage is the texture matrix state, not a frame uniform the
/// game has no value for; the fragment stage's own one keeps its slot (Iris 1.11.7 reads
/// zero there in our probe, #9080).
#[test]
fn vertex_texture_matrix_is_not_a_frame_uniform() {
    let vertex = "#version 460 core\nuniform mat4 textureMatrix;\nin vec2 vaUV0;\nout vec2 uv;\n\
                      void main() { uv = mat2(textureMatrix) * vaUV0 + textureMatrix[3].xy; gl_Position = vec4(1.0); }";
    let p = core_matrix_program(vertex, false).unwrap();
    assert!(
        !p.interface
            .uniforms
            .iter()
            .any(|u| u.name == "textureMatrix")
    );
    let fragment = "#version 460 core\nuniform mat4 textureMatrix;\nout vec4 color;\n\
                        void main() { color = textureMatrix[0]; }";
    let files = [
        ("shaders/gbuffers_terrain.vsh", vertex),
        ("shaders/gbuffers_terrain.fsh", fragment),
    ];
    let pack = Pack::from_zip_bytes("texture-matrix.zip", zip(&files)).unwrap();
    let macros = Macros::standard();
    let p = translate_gbuffers(
        &preprocess(&pack, "gbuffers_terrain.vsh", &macros),
        &preprocess(&pack, "gbuffers_terrain.fsh", &macros),
        Target::Buffers,
        &GbuffersInputs::default(),
    )
    .unwrap();
    assert!(
        p.interface
            .uniforms
            .iter()
            .any(|u| u.name == "textureMatrix" && u.ty == "mat4")
    );
}

#[test]
fn core_matrix_aliases_preserve_authored_names_and_errors() {
    for declarations in [
        "mat4 projectionMatrix = mat4(2.0), modelViewMatrix = mat4(3.0);",
        "mat4 projectionMatrix; mat4 modelViewMatrix;",
        "const mat4 projectionMatrix = mat4(2.0), modelViewMatrix = mat4(3.0);",
        "uniform mat4 projectionMatrix, modelViewMatrix;",
    ] {
        let source = format!(
            "#version 330\n{declarations}\n\
                 struct S {{ mat4 projectionMatrix; mat4 modelViewMatrix; }};\n\
                 vec4 local(mat4 projectionMatrix, mat4 modelViewMatrix) {{\n\
                 return projectionMatrix * modelViewMatrix * vec4(1.0); }}\n\
                 void main() {{\n\
                 S s; s.projectionMatrix = mat4(1.0); s.modelViewMatrix = mat4(1.0);\n\
                 vec4 p = projectionMatrix * modelViewMatrix * vec4(1.0);\n\
                 {{ mat4 projectionMatrix = modelViewMatrix; p += projectionMatrix * vec4(1.0); }}\n\
                 for (int modelViewMatrix = 0; modelViewMatrix < 2; modelViewMatrix++) p.x += float(modelViewMatrix);\n\
                 gl_Position = p + local(s.projectionMatrix, s.modelViewMatrix); }}"
        );
        core_matrix_program(&source, false).unwrap_or_else(|e| panic!("{declarations}: {e:?}"));
    }
    core_matrix_program(
        "#version 330\nmat4 projectionMatrix() { return mat4(2.0); }\nvoid main() { gl_Position = projectionMatrix() * modelViewMatrix * vec4(1.0); }", false,
    ).unwrap();
    let unknown = core_matrix_program(
        "#version 330\nvoid main() { gl_Position = unknownMatrix * vec4(1.0); }",
        false,
    )
    .err()
    .unwrap();
    assert!(unknown.iter().any(|e| e.message.contains("unknownMatrix")));
    let shadow = core_matrix_program(
        "#version 330\nvoid main() { gl_Position = projectionMatrix * modelViewMatrix * vec4(1.0); }", true,
    ).unwrap();
    for name in ["shadowProjection", "shadowModelView"] {
        assert!(shadow.interface.uniforms.iter().any(|u| u.name == name));
    }
    // Composite shaders have their own transform; undeclared core names stay errors.
    let composite = program(
        &[
            (
                "composite.vsh",
                "#version 330\nvoid main() { gl_Position = projectionMatrix * vec4(1.0); }",
            ),
            (
                "composite.fsh",
                "#version 330\nout vec4 c; void main() { c = vec4(1.0); }",
            ),
        ],
        Target::Buffers,
    )
    .err()
    .unwrap();
    assert!(
        composite
            .iter()
            .any(|e| e.message.contains("projectionMatrix"))
    );
}

fn core_matrix_program(source: &str, shadow: bool) -> Result<Program, Vec<Error>> {
    let files = [
        ("shaders/gbuffers_line.vsh", source),
        (
            "shaders/gbuffers_line.fsh",
            "#version 330\nout vec4 color; void main() { color = vec4(1.0); }",
        ),
    ];
    let pack = Pack::from_zip_bytes("core-matrices.zip", zip(&files)).unwrap();
    let macros = Macros::standard();
    let vertex = preprocess(&pack, "gbuffers_line.vsh", &macros);
    let fragment = preprocess(&pack, "gbuffers_line.fsh", &macros);
    let inputs = GbuffersInputs {
        body: "hz_Vertex = vec4(0.25, 0.5, -2.0, 1.0);".into(),
        attributes: vec![("vaPosition", "vec3", "hz_Vertex.xyz")],
        ..Default::default()
    };
    if shadow {
        translate_shadow(&vertex, &fragment, &inputs)
    } else {
        translate_gbuffers(&vertex, &fragment, Target::Buffers, &inputs)
    }
}

#[test]
fn compute_dispatch_does_not_guess_unsupported_scalar_expressions() {
    for declaration in [
        "const ivec3 workGroups = ivec3(-1);",
        "const vec2 workGroupsRender = vec2(-0.5);",
        "const ivec3 workGroups = ivec3(int(1.0));",
    ] {
        let source =
            format!("#version 430\nlayout(local_size_x=1) in;\n{declaration}\nvoid main(){{}}\n");
        let pack = Pack::from_zip_bytes("dispatch.zip", zip(&[("shaders/composite.csh", &source)]))
            .unwrap();
        assert!(
            translate_compute(&preprocess(&pack, "composite.csh", &Macros::standard())).is_err(),
            "{declaration}"
        );
    }
}
use crate::pack::tests::zip;
use crate::{Macros, Pack, preprocess};

pub(super) fn program(files: &[(&str, &str)], target: Target) -> Result<Program, Vec<Error>> {
    let files: Vec<(String, &str)> = files
        .iter()
        .map(|(p, t)| (format!("shaders/{p}"), *t))
        .collect();
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), *t)).collect();
    let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
    let m = Macros::standard();
    translate_composite(
        &preprocess(&pack, "composite.vsh", &m),
        &preprocess(&pack, "composite.fsh", &m),
        target,
    )
}

const VSH_120: &str = "#version 120\nvarying vec2 texcoord;\nvoid main() {\n    gl_Position = ftransform();\n    \
                           texcoord = (gl_TextureMatrix[0] * gl_MultiTexCoord0).xy;\n}\n";

fn deferred_compute(csh: &str) -> Result<ComputeProgram, Vec<Error>> {
    let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", csh)])).unwrap();
    translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
}

fn checked_compute(csh: &str) -> ComputeProgram {
    deferred_compute(csh).unwrap_or_else(|e| panic!("{e:?}"))
}

#[track_caller]
fn assert_composite_translates(fsh: &str) {
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    );
    assert!(p.is_ok(), "{:?}", p.err());
}

#[test]
fn mixed_type_array_constructor_arguments_validate() {
    // Drivers take these; naga composed them unconverted ("Composing 0's component type").
    for body in [
        "int k[2] = int[2](1u, 2); return float(k[1]);",
        "float k[] = float[](1u, 2); return k[1];",
        "uint k[2] = uint[2](1.0, 2); return float(k[1]);",
        "vec2 k[2] = vec2[](ivec2(1), texcoord); return k[1].x;",
    ] {
        let fsh = format!(
            "#version 120\nvarying vec2 texcoord;\nfloat n2d() {{ {body} }}\nvoid main() {{ gl_FragColor = vec4(n2d()); }}\n"
        );
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", &fsh)],
            Target::Window,
        );
        assert!(p.is_ok(), "{body}: {:?}", p.err());
    }
}

#[test]
fn mixed_type_constructor_arguments_validate() {
    // Each kind of constructor and call, with arguments drivers convert (spec 5.4).
    let cases = [
        ("", "vec3 k = vec3(1u, 2, texcoord.x); return k.x;"),
        ("", "ivec2 k = ivec2(1u, 2.0); return float(k.x);"),
        ("", "mat2 m = mat2(1u, 2, texcoord.x, 4.0); return m[0].x;"),
        (
            "struct S { int a; float b; vec2 c; };\n",
            "S s = S(1u, 2, ivec2(3)); return s.b;",
        ),
        (
            "struct S { uint a; float b; };\n",
            "S s = S(1.0, 2); return s.b;",
        ),
        (
            "float h(float x, int y) { return x + float(y); }\n",
            "return h(1, 2);",
        ),
    ];
    let mut bad = Vec::new();
    for (decl, body) in cases {
        let fsh = format!(
            "#version 120\nvarying vec2 texcoord;\n{decl}float n2d() {{ {body} }}\nvoid main() {{ gl_FragColor = vec4(n2d()); }}\n"
        );
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", &fsh)],
            Target::Window,
        );
        if let Err(e) = p {
            bad.push(format!("{body}: {:?}", e.first().map(|e| &e.message)));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn compatibility_programs_translate() {
    let fsh = "#version 120\nuniform sampler2D colortex0;\nuniform sampler2D depthtex0;\nuniform float viewWidth;\n\
                   uniform bool hideGUI;\nuniform int frameCounter;\nvarying vec2 texcoord;\n\
                   vec3 tint(sampler2D s, vec2 c) { return texture2D(s, c).rgb; }\nvoid main() {\n    \
                   vec3 c = tint(colortex0, texcoord) * texture2D(depthtex0, texcoord).r;\n    if (hideGUI) c *= 0.5;\n    \
                   /* DRAWBUFFERS:04 */\n    gl_FragData[0] = vec4(c, 1.0);\n    gl_FragData[1] = vec4(frameCounter / viewWidth);\n}\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap();
    let i = &p.interface;
    let samplers: Vec<(&str, u32)> = i
        .samplers
        .iter()
        .map(|s| (s.name.as_str(), s.binding))
        .collect();
    assert_eq!(samplers, [("colortex0", 1), ("depthtex0", 3)]);
    let uniforms: Vec<(&str, &str)> = i
        .uniforms
        .iter()
        .map(|u| (u.name.as_str(), u.ty.as_str()))
        .collect();
    assert_eq!(
        uniforms,
        [
            ("hz_target", "vec4"),
            ("hz_fog_color", "vec4"),
            ("hz_fog", "vec4"),
            ("hz_depth_linear", "vec4"),
            ("frameCounter", "int"),
            ("hideGUI", "bool"),
            ("viewWidth", "float")
        ]
    );
    assert_eq!(i.uniforms[0].offset, 0);
    assert!(i.uniform_size >= 28);
    assert_eq!(i.outputs, [0, 1]);
}

/// naga drops non-constant global initializers: they run in our `main`, one per declarator,
/// converting as GLSL's initialization does.
#[test]
fn global_initializers_read_uniforms() {
    let fsh = "#version 120\nuniform float rainStrength;\nuniform ivec2 atlasSize;\n\
                   vec2 size = atlasSize;\nvec3 a = vec3(rainStrength), b = a * 2.0, c;\n\
                   const float k = rainStrength > 0.5 ? 1.0 : 0.0;\nfloat w[] = float[](rainStrength, 1.0);\n\
                   void main() { c = b; gl_FragColor = vec4(a + c, size.x * k + w[0]); }\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Window,
    );
    assert!(p.is_ok(), "{:?}", p.err());
}

/// `sqrt` of a negative is undefined in GLSL: in functions it reads zero, as packs written
/// against GL drivers expect at `sqrt(1.0 - y * y)` with y rounding just above 1. A global
/// constant keeps the built-in, so it stays a constant (an array's size here).
#[test]
fn sqrt_in_functions_never_takes_a_negative() {
    let fsh = "#version 120\nconst int n = int(sqrt(16.0));\nfloat w[n];\n\
                   vec2 f(vec2 v) { float y = v.x; return vec2(sqrt(1.0 - y * y), sqrt(v).y); }\n\
                   void main() { w[3] = 1.0; gl_FragColor = vec4(f(vec2(1.0)), w[3], 1.0); }\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Window,
    )
    .unwrap();
    let clamped = p.fragment.functions.iter().any(|(_, f)| {
        f.expressions.iter().any(|(_, e)| {
            matches!(e, naga::Expression::Math { fun: naga::MathFunction::Sqrt, arg, .. }
                if matches!(f.expressions[*arg], naga::Expression::Math { fun: naga::MathFunction::Max, .. }))
        })
    });
    assert!(clamped, "sqrt's argument is clamped at zero");
}

/// #8175: a `bool` member of a `layout(std430)` buffer (GLSL: size and alignment 4) is
/// "not host-shareable" to naga. The shapes packs write: read in a condition, in an
/// expression, written from a comparison, an array of them, beside other members.
#[test]
fn bool_members_of_std430_buffers_translate() {
    let mut failures = Vec::new();
    for (block, body) in [
        (
            "layout(std430, binding = 4) buffer State { mat4 matrix; bool flag; };",
            "if (flag) { gl_FragColor = vec4(1.0); } else { gl_FragColor = vec4(0.0); }",
        ),
        (
            "layout(std430, binding = 4) buffer State { bool flag; };",
            "gl_FragColor = vec4(float(flag), 0.0, 0.0, 1.0);",
        ),
        (
            "layout(std430, binding = 4) buffer State { int count; bool flag; } state;",
            "gl_FragColor = vec4(state.flag ? 1.0 : 0.0, float(state.count), 0.0, 1.0);",
        ),
        (
            "layout(std430, binding = 4) buffer State { bool flags[4]; };",
            "gl_FragColor = vec4(flags[2] && !flags[1] ? 1.0 : 0.0, 0.0, 0.0, 1.0);",
        ),
        (
            "layout(std430, binding = 4) buffer State { vec2 size; bool flag; };",
            "flag = size.x > 1.0;
    gl_FragColor = vec4(size, flag ? 1.0 : 0.0, 1.0);",
        ),
        // #27774: a precision qualifier on the member, which naga's block parser
        // takes none of, and a `bool` held through a struct (the composite
        // program's unnamed "not host-shareable" global).
        (
            "layout(std430, binding = 4) buffer State { mediump bool flag; };",
            "flag = true;\n    gl_FragColor = vec4(flag ? 1.0 : 0.0);",
        ),
        (
            "struct Inner { bool flag; float weight; };\n\
                 layout(std430, binding = 4) buffer State { Inner inner; };",
            "inner.flag = inner.weight > 1.0;\n    \
                 gl_FragColor = vec4(inner.flag ? inner.weight : 0.0);",
        ),
        (
            "struct Inner { lowp bool flags[2]; };\n\
                 layout(std430, binding = 4) buffer State { Inner inners[3]; } state;",
            "gl_FragColor = vec4(state.inners[1].flags[0] ? 1.0 : 0.0);",
        ),
    ] {
        let fsh = format!(
            "#version 430 compatibility
{block}
void main() {{
    {body}
}}
"
        );
        if let Err(e) = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", &fsh)],
            Target::Buffers,
        ) {
            failures.push(format!("`{block}` / `{body}`: {e:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{}",
        failures.join(
            "
"
        )
    );
}

/// #8175: what the rewrite cannot make sure of is refused with the member's name and its
/// line, not left to naga's "Global variable [6] '' is invalid".
#[test]
fn bool_buffer_members_that_cannot_be_rewritten_are_named() {
    for (block, body, wanted) in [
        (
            "layout(std430, binding = 4) buffer State { bool flag; };",
            "flag |= true;",
            "`flag`: `|=`",
        ),
        (
            "layout(std430, binding = 4) buffer State { bool flag; };",
            "bool other = (flag = true);",
            "`flag` is assigned inside an expression",
        ),
        (
            "layout(std430, binding = 4) buffer State { bool flag; };",
            "bool flag = false;",
            "`flag` is also declared as a local or parameter",
        ),
        (
            "layout(std430, binding = 4) buffer State { bvec2 pair; };",
            "",
            "`pair`: a `bvec2` is not supported",
        ),
        (
            "layout(std430, binding = 4) buffer State { bool flag; } states[2];",
            "",
            "an instance array",
        ),
        (
            "struct Inner { bool flag; };\n\
                 layout(std430, binding = 4) buffer State { Inner inner; };",
            "Inner copy = Inner(true);",
            "a constructor of struct `Inner`",
        ),
        (
            "struct Inner { bool flag; };\nstruct Other { float flag; };\n\
                 layout(std430, binding = 4) buffer State { Inner inner; };",
            "Other other;",
            "`flag` is also declared by another struct",
        ),
    ] {
        let fsh = format!(
            "#version 430 compatibility
{block}
void main() {{
    {body}
    gl_FragColor = vec4(1.0);
}}
"
        );
        let errors = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", &fsh)],
            Target::Buffers,
        )
        .err()
        .unwrap_or_else(|| panic!("`{body}` translated"));
        let error = errors
            .iter()
            .find(|e| e.message.contains(wanted))
            .unwrap_or_else(|| panic!("`{wanted}` in {errors:?}"));
        assert_eq!(error.file, "composite.fsh");
        assert!(error.line >= 2, "{error:?}");
        assert!(!error.message.contains("host-shareable"), "{error:?}");
    }
}

/// #8175: a compute program reads and writes a `bool` of its buffer too.
#[test]
fn bool_members_of_std430_buffers_translate_in_compute_programs() {
    let source = "#version 430
layout(local_size_x = 1) in;
                      layout(std430, binding = 3) buffer State { int count; bool flag; };
                      void main() {
    flag = count > 2;
    if (flag) { count = 0; }
}
";
    let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/setup.csh", source)])).unwrap();
    let stage = crate::preprocess(&pack, "setup.csh", &crate::Macros::standard());
    let result = crate::translate_compute(&stage);
    assert!(result.is_ok(), "{:?}", result.err());
}

#[test]
fn core_programs_translate() {
    let vsh = "#version 330 core\nin vec3 vaPosition;\nin vec2 vaUV0;\nuniform mat4 modelViewMatrix, projectionMatrix;\n\
                   out vec2 uv;\nflat out int flatId;\nvoid main() {\n    \
                   gl_Position = projectionMatrix * modelViewMatrix * vec4(vaPosition, 1.0);\n    uv = vaUV0;\n    flatId = 1;\n}\n";
    let fsh = "#version 330 core\nin vec2 uv;\nuniform sampler2D colortex0;\nuniform usampler2D colortex5;\n\
                   layout(location = 2) out vec4 color;\nvoid main() {\n    \
                   if (texture(colortex0, uv).a < 0.1) discard;\n    color = texture(colortex0, uv) + float(texelFetch(colortex5, ivec2(gl_FragCoord.xy), 0).r);\n}\n";
    let p = program(
        &[("composite.vsh", vsh), ("composite.fsh", fsh)],
        Target::Window,
    )
    .unwrap();
    assert_eq!(p.interface.outputs, [2]);
    assert!(
        p.interface
            .uniforms
            .iter()
            .any(|u| u.name == "projectionMatrix" && u.ty == "mat4")
    );
}

/// `gl_FogFragCoord` travels from the vertex stage to the fragment stage as a float (MakeUp,
/// E-LITE, VanillAA).
#[test]
fn fog_frag_coord_is_a_varying() {
    let vsh = "#version 120\nvarying vec2 texcoord;\nvoid main() {\n    gl_Position = ftransform();\n    \
                   texcoord = gl_MultiTexCoord0.xy;\n    gl_FogFragCoord = length((gl_ModelViewMatrix * gl_Vertex).xyz);\n}\n";
    let fsh = "#version 120\nvarying vec2 texcoord;\n\
                   void main() { gl_FragColor = vec4(vec3(texcoord, gl_FogFragCoord * 0.01), 1.0); }\n";
    let p = program(
        &[("composite.vsh", vsh), ("composite.fsh", fsh)],
        Target::Buffers,
    );
    assert!(p.is_ok(), "{:?}", p.err());
    // Read by the fragment stage without the vertex stage writing it: still declared.
    assert_composite_translates(fsh);
}

/// #8174: the interpolation qualifiers on a varying, in the order and the profile packs write
/// them. The reporter's own two-line pair first; each variant alone, so one failing shows.
#[test]
fn interpolation_qualifiers_translate_on_varyings() {
    let vsh = |version: &str, decl: &str| {
        format!(
            "#version {version}
{decl}
void main() {{
    texcoord = gl_MultiTexCoord0.xy;
                     gl_Position = gl_ModelViewProjectionMatrix * gl_Vertex;
}}
"
        )
    };
    let fsh = |version: &str, decl: &str| {
        format!(
            "#version {version}
{decl}
void main() {{ gl_FragColor = vec4(texcoord, 0.0, 1.0); }}
"
        )
    };
    let mut failures = Vec::new();
    for version in ["430 compatibility", "330 compatibility", "430"] {
        for qualifier in [
            "flat",
            "smooth",
            "centroid",
            "noperspective",
            "centroid smooth",
            "flat centroid",
            "centroid flat",
        ] {
            for order in [0, 1] {
                let (out, input) = if order == 0 {
                    (
                        format!("{qualifier} out vec2 texcoord;"),
                        format!("{qualifier} in vec2 texcoord;"),
                    )
                } else {
                    (
                        format!("out {qualifier} vec2 texcoord;"),
                        format!("in {qualifier} vec2 texcoord;"),
                    )
                };
                let p = program(
                    &[
                        ("composite.vsh", &vsh(version, &out)),
                        ("composite.fsh", &fsh(version, &input)),
                    ],
                    Target::Buffers,
                );
                if let Err(e) = p {
                    failures.push(format!("{version}: `{out}` / `{input}`: {e:?}"));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{}",
        failures.join(
            "
"
        )
    );
}

/// #8174: the same qualifiers on the members of an interface block, which is how packs with
/// a `dimensions/` folder pass their varyings. Before #6875 the members' `flat` reached naga
/// as "Expected Void, Struct or a type, found Interpolation(Flat)".
#[test]
fn interpolation_qualifiers_translate_on_interface_block_members() {
    let mut failures = Vec::new();
    for member in [
        "flat vec2 texcoord;",
        "flat int id; vec2 texcoord;",
        "smooth vec2 texcoord;",
        "centroid vec2 texcoord;",
        "noperspective vec2 texcoord;",
        "flat centroid vec2 texcoord;",
        "centroid flat vec2 texcoord;",
        "flat sample vec2 texcoord;",
        "sample flat vec2 texcoord;",
        "layout(location = 1) flat vec2 texcoord;",
    ] {
        let id_out = if member.contains("int id") {
            "    vOut.id = 1;
"
        } else {
            ""
        };
        let vsh = format!(
            "#version 430 compatibility
out VertexData {{ {member} }} vOut;
void main() {{
{id_out}                     vOut.texcoord = gl_MultiTexCoord0.xy;
    gl_Position = gl_ModelViewProjectionMatrix * gl_Vertex;
}}
"
        );
        let fsh = format!(
            "#version 430 compatibility
in VertexData {{ {member} }} vIn;
                 void main() {{ gl_FragColor = vec4(vIn.texcoord, 0.0, 1.0); }}
"
        );
        if let Err(e) = program(
            &[("composite.vsh", &vsh), ("composite.fsh", &fsh)],
            Target::Buffers,
        ) {
            failures.push(format!("`{member}`: {e:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{}",
        failures.join(
            "
"
        )
    );
}

#[test]
fn frag_coord_is_set_for_every_target() {
    let fsh = "#version 120\nvoid main() { gl_FragColor = vec4(gl_FragCoord.x); }\n";
    for target in [Target::Buffers, Target::Window] {
        let p = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            target,
        )
        .unwrap();
        let m = &p.fragment;
        let (handle, _) = m
            .global_variables
            .iter()
            .find(|(_, g)| g.name.as_deref() == Some("hz_FragCoord"))
            .unwrap();
        // naga calls our `main` from its entry point: look in every function.
        let functions = m.functions.iter().map(|(_, f)| f);
        let stores = functions.chain([&m.entry_points[0].function]).any(|f| {
            f.body.iter().any(|s| match s {
                naga::Statement::Store { pointer, .. } => {
                    matches!(f.expressions[*pointer], naga::Expression::GlobalVariable(h) if h == handle)
                }
                _ => false,
            })
        });
        assert!(stores, "{target:?}: main does not set hz_FragCoord");
    }
}

/// Code after an unconditional `discard` (BSL's `gbuffers_clouds` with its own clouds on)
/// or `return;` still makes a valid module.
#[test]
fn code_after_discard_or_return_translates() {
    let vsh = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
    for fsh in [
        "#version 120\nuniform sampler2D texture;\nvoid main() {\n    discard;\n    vec4 c = texture2D(texture, vec2(0.5));\n    gl_FragData[0] = c;\n}\n",
        "#version 120\nvoid main() {\n    gl_FragData[0] = vec4(1.0);\n    return;\n    gl_FragData[0] = vec4(0.5);\n}\n",
    ] {
        let files = [
            ("shaders/gbuffers_clouds.vsh", vsh),
            ("shaders/gbuffers_clouds.fsh", fsh),
        ];
        let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
        let m = Macros::standard();
        let inputs = GbuffersInputs {
            body: "    hz_Vertex = vec4(0.0, 0.0, 0.0, 1.0);\n".into(),
            ..Default::default()
        };
        translate_gbuffers(
            &preprocess(&pack, "gbuffers_clouds.vsh", &m),
            &preprocess(&pack, "gbuffers_clouds.fsh", &m),
            Target::Buffers,
            &inputs,
        )
        .unwrap_or_else(|e| panic!("{fsh}: {e:?}"));
    }
}

include!("tests/graphics.rs");
include!("tests/buffers_and_dispatch.rs");
