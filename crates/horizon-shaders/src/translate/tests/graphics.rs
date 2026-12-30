#[test]
fn paged_maps_read_through_their_page_table() {
    let vsh = "#version 120\nvarying vec2 uv;\nvoid main() { gl_Position = ftransform(); uv = gl_MultiTexCoord0.st; }\n";
    // A read with a bias, at a level, with gradients; a local named like a map is not one.
    let fsh = "#version 120\nuniform sampler2D normals;\nuniform sampler2D specular;\nvarying vec2 uv;\n\
                   float f() { float normals = 0.5; return normals; }\n\
                   void main() { gl_FragData[0] = texture2D(normals, uv, -1.0) + texture2DLod(specular, uv, 0.0)\n\
                   + textureGrad(normals, uv, dFdx(uv), dFdy(uv)) + vec4(f()); }\n";
    let files = [
        ("shaders/gbuffers_entities.vsh", vsh),
        ("shaders/gbuffers_entities.fsh", fsh),
    ];
    let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
    let m = Macros::standard();
    for paged_maps in [false, true] {
        let inputs = GbuffersInputs {
            body: "    hz_Vertex = vec4(0.0, 0.0, 0.0, 1.0);\n".into(),
            paged_maps,
            ..Default::default()
        };
        let p = translate_gbuffers(
            &preprocess(&pack, "gbuffers_entities.vsh", &m),
            &preprocess(&pack, "gbuffers_entities.fsh", &m),
            Target::Buffers,
            &inputs,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        // Calls of the functions named `name`, in every function's body.
        let calls = |name: &str| {
            let bodies: Vec<String> = (p.fragment.functions.iter().map(|(_, f)| &f.body))
                .chain([&p.fragment.entry_points[0].function.body])
                .map(|body| format!("{body:?}"))
                .collect();
            (p.fragment.functions.iter())
                .filter(|(_, f)| f.name.as_deref() == Some(name))
                .map(|(h, _)| {
                    let call = format!("function: {h:?}");
                    bodies
                        .iter()
                        .map(|b| b.matches(&call).count())
                        .sum::<usize>()
                })
                .sum::<usize>()
        };
        // The three reads of the maps, and each of the three overloads reading.
        let n = if paged_maps { 3 } else { 0 };
        assert_eq!((calls("hz_pagedTexture"), calls("hz_pagedRead")), (n, n));
    }
}

#[test]
fn shadow_water_inside_a_boats_patch_is_discarded() {
    let vsh = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
    let fsh = "#version 120\nvoid main() { gl_FragData[0] = vec4(0.2, 0.4, 0.8, 0.5); }\n";
    let files = [("shaders/shadow.vsh", vsh), ("shaders/shadow.fsh", fsh)];
    let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
    let m = Macros::standard();
    for water_patches in [false, true] {
        let inputs = GbuffersInputs {
            body: "    hz_Vertex = vec4(0.0, 0.0, 0.0, 1.0);\n".into(),
            water_patches,
            ..Default::default()
        };
        let p = translate_shadow(
            &preprocess(&pack, "shadow.vsh", &m),
            &preprocess(&pack, "shadow.fsh", &m),
            &inputs,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let boxes = (p.interface.uniforms.iter())
            .filter(|u| u.name.starts_with("horizonWaterPatch"))
            .count();
        let kills = (p.fragment.functions.iter().map(|(_, f)| f))
            .chain([&p.fragment.entry_points[0].function])
            .any(|f| format!("{:?}", f.body).contains("Kill"));
        let expected = if water_patches {
            2 * WATER_PATCHES + 1
        } else {
            0
        };
        assert_eq!((boxes, kills), (expected, water_patches));
    }
}

#[test]
fn water_behind_a_boats_patch_is_discarded() {
    let vsh = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
    let fsh = "#version 120\n#extension GL_ARB_shader_texture_lod : enable\n\
                   void main() { gl_FragData[0] = vec4(0.2, 0.4, 0.8, 0.5); }\n";
    let files = [
        ("shaders/gbuffers_water.vsh", vsh),
        ("shaders/gbuffers_water.fsh", fsh),
    ];
    let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
    let m = Macros::standard();
    for water_mask in [false, true] {
        let inputs = GbuffersInputs {
            body: "    hz_Vertex = vec4(0.0, 0.0, 0.0, 1.0);\n".into(),
            water_mask,
            ..Default::default()
        };
        let p = translate_gbuffers(
            &preprocess(&pack, "gbuffers_water.vsh", &m),
            &preprocess(&pack, "gbuffers_water.fsh", &m),
            Target::Buffers,
            &inputs,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let sampler = (p.interface.samplers.iter()).any(|s| s.name == WATER_MASK);
        let kills = (p.fragment.functions.iter().map(|(_, f)| f))
            .chain([&p.fragment.entry_points[0].function])
            .any(|f| format!("{:?}", f.body).contains("Kill"));
        // The pack's own program discards nothing: only our check does.
        assert_eq!((sampler, kills), (water_mask, water_mask));
    }
}

#[test]
fn the_alpha_test_discards_below_its_reference() {
    assert_eq!(
        AlphaTest::parse("GREATER 0.1"),
        Some(Some(AlphaTest {
            op: ">",
            reference: 0.1
        }))
    );
    assert_eq!(AlphaTest::parse("off"), Some(None));
    assert_eq!(AlphaTest::parse("GL_ALWAYS 0"), Some(None));
    assert_eq!(AlphaTest::parse("SOMETIMES 0.5"), None);
    let vsh = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
    let legacy = "#version 120\nvoid main() { gl_FragData[0] = vec4(0.5); }\n";
    let outs = "#version 330\nlayout(location = 0) out vec4 c;\nvoid main() { c = vec4(0.5); }\n";
    for (fsh, kills) in [(legacy, true), (outs, false)] {
        let files = [
            ("shaders/gbuffers_entities.vsh", vsh),
            ("shaders/gbuffers_entities.fsh", fsh),
        ];
        let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
        let m = Macros::standard();
        let inputs = GbuffersInputs {
            body: "    hz_Vertex = vec4(0.0, 0.0, 0.0, 1.0);\n".into(),
            alpha_test: AlphaTest::parse("GREATER 0.1").unwrap(),
            ..Default::default()
        };
        let p = translate_gbuffers(
            &preprocess(&pack, "gbuffers_entities.vsh", &m),
            &preprocess(&pack, "gbuffers_entities.fsh", &m),
            Target::Buffers,
            &inputs,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let functions = p.fragment.functions.iter().map(|(_, f)| f);
        let kill = functions
            .chain([&p.fragment.entry_points[0].function])
            .any(|f| format!("{:?}", f.body).contains("Kill"));
        // With `out` variables the pack tests alpha itself.
        assert_eq!(kill, kills, "{fsh}");
    }
}

#[test]
fn uninstanced_buffer_members_are_not_game_attributes() {
    let inputs = GbuffersInputs {
        attributes: vec![
            ("vaPosition", "vec3", "hz_Vertex.xyz"),
            ("at_velocity", "vec3", "gbufferPreviousModelView[3].xyz"),
        ],
        ..Default::default()
    };
    let pp = |code: &str| Preprocessed {
        code: code.into(),
        ..Default::default()
    };
    let vertex = pp(
        "layout(std430, binding=0) readonly buffer B { vec3 vaPosition; float at_velocity[2]; };\n\
             void main() { gl_Position = vec4(vaPosition, at_velocity[1]); }",
    );
    let fragment = pp("void main() { gl_FragColor = vec4(1.0); }");
    let p = translate_gbuffers(&vertex, &fragment, Target::Buffers, &inputs).unwrap();
    assert_eq!(p.interface.buffers, [0]);
    assert!(
        !p.interface
            .uniforms
            .iter()
            .any(|u| u.name == "gbufferPreviousModelView")
    );
}

/// Only game-provided velocity needs the previous frame, not a pack's own variable.
#[test]
fn a_game_attribute_brings_the_previous_view_it_reads() {
    let translate = |attribute: &str, read: &str| {
        let vsh = format!(
            "#version 120\n{attribute}varying vec3 v;\nvoid main() {{\n    gl_Position = ftransform();\n    v = {read};\n}}\n"
        );
        let fsh =
            "#version 120\nvarying vec3 v;\nvoid main() {\n    gl_FragData[0] = vec4(v, 1.0);\n}\n";
        let files = [
            ("shaders/gbuffers_entities.vsh", vsh.as_str()),
            ("shaders/gbuffers_entities.fsh", fsh),
        ];
        let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
        let m = Macros::standard();
        let game = GbuffersInputs {
            declarations: "layout(location = 0) in vec3 game_pos;\n\
                               vec3 game_velocity(mat4 now, mat4 then) { return (now * vec4(game_pos, 1.0) - then * vec4(game_pos, 1.0)).xyz; }\n"
                .into(),
            body: "    hz_Vertex = vec4(game_pos, 1.0);\n    hz_Color = vec4(1.0);\n".into(),
            attributes: vec![(
                "at_velocity",
                "vec3",
                "game_velocity(gbufferModelView, gbufferPreviousModelView)",
            )],
            ..Default::default()
        };
        let p = translate_gbuffers(
            &preprocess(&pack, "gbuffers_entities.vsh", &m),
            &preprocess(&pack, "gbuffers_entities.fsh", &m),
            Target::Buffers,
            &game,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        p.interface
            .uniforms
            .iter()
            .any(|u| u.name == "gbufferPreviousModelView")
    };
    assert!(translate("attribute vec3 at_velocity;", "at_velocity"));
    assert!(translate("", "at_velocity"));
    assert!(!translate("", "vec3(0.0)"));
    assert!(!translate(
        "const float at_velocity = 0.5;",
        "vec3(at_velocity)"
    ));
}

#[test]
fn gbuffers_programs_read_the_games_vertices() {
    let vsh = "#version 120\nattribute vec4 mc_Entity;\nattribute vec2 mc_midTexCoord;\nvarying vec2 uv;\nvarying vec2 light;\n\
                   varying vec4 color;\nvarying vec3 normal;\nvarying float id;\nvoid main() {\n    \
                   gl_Position = ftransform();\n    uv = (gl_TextureMatrix[0] * gl_MultiTexCoord0).xy;\n    \
                   light = (gl_TextureMatrix[1] * gl_MultiTexCoord1).xy;\n    color = gl_Color;\n    \
                   normal = normalize(gl_NormalMatrix * gl_Normal);\n    id = mc_Entity.x + mc_midTexCoord.x;\n}\n";
    let fsh = "#version 120\nuniform sampler2D texture;\nuniform sampler2D lightmap;\nuniform mat4 gbufferModelView;\n\
                   uniform int renderStage;\nvarying vec2 uv;\nvarying vec2 light;\nvarying vec4 color;\nvarying vec3 normal;\nvarying float id;\n\
                   void main() {\n    vec4 c = texture2D(texture, uv) * texture2D(lightmap, light) * color;\n    \
                   /* DRAWBUFFERS:02 */\n    gl_FragData[0] = c * gl_FragCoord.z * float(renderStage);\n    \
                   gl_FragData[1] = vec4(normal * 0.5 + 0.5, id);\n}\n";
    let files: Vec<(String, &str)> = [("gbuffers_terrain.vsh", vsh), ("gbuffers_terrain.fsh", fsh)]
        .iter()
        .map(|(p, t)| (format!("shaders/{p}"), *t))
        .collect();
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), *t)).collect();
    let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
    let m = Macros::standard();
    let game = GbuffersInputs {
        declarations: "layout(location = 0) in vec3 game_pos;\nlayout(location = 1) in uvec2 game_uv;".into(),
        body: "    hz_Vertex = vec4(game_pos, 1.0);\n    hz_MultiTexCoord0 = vec4(vec2(game_uv) / 32768.0, 0.0, 1.0);\n    \
                   hz_MultiTexCoord1 = vec4(240.0, 240.0, 0.0, 1.0);\n    hz_Color = vec4(1.0);\n    hz_Normal = vec3(0.0, 1.0, 0.0);\n"
            .into(),
        attributes: vec![("mc_midTexCoord", "vec2", "vec2(game_uv) / 32768.0")],
        ..Default::default()
    };
    let p = translate_gbuffers(
        &preprocess(&pack, "gbuffers_terrain.vsh", &m),
        &preprocess(&pack, "gbuffers_terrain.fsh", &m),
        Target::Buffers,
        &game,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let names: Vec<&str> = p
        .interface
        .uniforms
        .iter()
        .map(|u| u.name.as_str())
        .collect();
    for name in [
        "gbufferModelView",
        "gbufferProjection",
        "gbufferModelViewInverse",
    ] {
        assert!(names.contains(&name), "{name} missing from {names:?}");
    }
    assert_eq!(p.interface.outputs, vec![0, 1]);
    // renderStage is set per draw, in its own block.
    assert!(p.interface.draw && !names.contains(&"renderStage"));
    let per_draw = p.fragment.global_variables.iter().any(|(_, v)| {
        v.binding
            .as_ref()
            .is_some_and(|b| b.group == 2 && b.binding == 0)
    });
    assert!(per_draw);
    let inputs: Vec<&str> = p.vertex.entry_points[0]
        .function
        .arguments
        .iter()
        .filter_map(|a| a.name.as_deref())
        .collect();
    assert!(
        inputs.contains(&"game_pos") && inputs.contains(&"game_uv"),
        "{inputs:?}"
    );
    // From the light, the compatibility matrices are the shadow camera's.
    let shadow = translate_shadow(
        &preprocess(&pack, "gbuffers_terrain.vsh", &m),
        &preprocess(&pack, "gbuffers_terrain.fsh", &m),
        &game,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let names: Vec<&str> = (shadow.interface.uniforms.iter())
        .map(|u| u.name.as_str())
        .collect();
    for name in ["shadowModelView", "shadowProjection", "gbufferModelView"] {
        assert!(names.contains(&name), "{name} missing from {names:?}");
    }
}

#[test]
fn vertex_outputs_the_fragment_stage_never_reads_take_no_location() {
    // As GL's linker drops an inactive varying: only `seen` travels. The others stay
    // globals of the vertex stage, which still reads what it wrote into them.
    let vsh = "#version 120\nvarying vec4 seen;\nflat varying int count;\nvarying mat3 tbn;\n\
                   varying vec2 uvs[2];\nvoid main() {\n    gl_Position = ftransform();\n    \
                   count = 3;\n    tbn = mat3(2.0);\n    uvs[1] = vec2(4.0);\n    \
                   seen = vec4(float(count), tbn[0][0], uvs[1]);\n}\n";
    let fsh = "#version 120\nvarying vec4 seen;\nflat varying int count;\nvarying mat3 tbn;\n\
                   varying vec2 uvs[2];\nvoid main() { gl_FragColor = seen; }\n";
    let p = program(
        &[("composite.vsh", vsh), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let locations = |module: &naga::Module, output: bool| -> Vec<u32> {
        let f = &module.entry_points[0].function;
        let bindings: Vec<Option<naga::Binding>> = if output {
            let ty = f.result.as_ref().map(|r| r.ty);
            match ty.map(|t| &module.types[t].inner) {
                Some(naga::TypeInner::Struct { members, .. }) => {
                    members.iter().map(|m| m.binding.clone()).collect()
                }
                _ => f.result.iter().map(|r| r.binding.clone()).collect(),
            }
        } else {
            f.arguments.iter().map(|a| a.binding.clone()).collect()
        };
        bindings
            .into_iter()
            .filter_map(|b| match b {
                Some(naga::Binding::Location { location, .. }) => Some(location),
                _ => None,
            })
            .collect()
    };
    assert_eq!(locations(&p.vertex, true), [0]);
    assert_eq!(locations(&p.fragment, false), [0]);
}

#[test]
fn varyings_past_the_limit_pack_into_vec4s() {
    // A composite like ChocLite's: 16 vec3s, two vec2s and 7 floats (59 components) in 25
    // varyings; the weakest GPUs take 15 locations, which hold 60 components as vec4s.
    let mut decls = String::new();
    let mut writes = String::new();
    let mut sum = String::from("vec3(0.0)");
    for k in 0..16 {
        decls.push_str(&format!("varying vec3 v{k};\n"));
        writes.push_str(&format!("    v{k} = vec3({k}.0, {k}.5, -{k}.0);\n"));
        sum.push_str(&format!(" + v{k}"));
    }
    for k in 0..7 {
        decls.push_str(&format!("varying float f{k};\n"));
        writes.push_str(&format!("    f{k} = {k}.25;\n"));
        sum.push_str(&format!(" + vec3(f{k})"));
    }
    decls.push_str("varying vec2 uv;\nvarying vec2 lp;\n");
    writes.push_str("    uv = vec2(1.0);\n    lp = vec2(2.0);\n");
    sum.push_str(" + vec3(uv, lp.x)");
    let vsh = format!(
        "#version 120\n{decls}void main() {{\n    gl_Position = ftransform();\n{writes}}}\n"
    );
    let fsh = format!("#version 120\n{decls}void main() {{ gl_FragColor = vec4({sum}, 1.0); }}\n");
    let p = program(
        &[
            ("composite.vsh", vsh.as_str()),
            ("composite.fsh", fsh.as_str()),
        ],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let inputs: Vec<u32> = (p.fragment.entry_points[0].function.arguments.iter())
        .filter_map(|a| match a.binding {
            Some(naga::Binding::Location { location, .. }) => Some(location),
            _ => None,
        })
        .collect();
    assert!(inputs.len() <= 15, "{} fragment inputs", inputs.len());
    assert!(!inputs.is_empty());
    // Both stages still validate and write as the same interface.
    for m in [&p.vertex, &p.fragment] {
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(m)
        .unwrap_or_else(|e| panic!("{e:?}"));
    }
}

#[test]
fn a_fragment_constant_named_as_a_varying_is_not_packed() {
    // ChocLite's composite: the vertex stage passes `moonlight`, the fragment stage has its
    // own `const vec3 moonlight`; packing it made the fragment stage assign to the constant.
    let mut decls = String::new();
    let mut writes = String::new();
    let mut sum = String::from("vec3(0.0)");
    for k in 0..16 {
        decls.push_str(&format!("varying vec3 v{k};\n"));
        writes.push_str(&format!("    v{k} = vec3({k}.0);\n"));
        sum.push_str(&format!(" + v{k}"));
    }
    let vsh = format!(
        "#version 120\n{decls}varying vec3 moonlight;\nvoid main() {{\n    \
             gl_Position = ftransform();\n{writes}    moonlight = vec3(1.0);\n}}\n"
    );
    let fsh = format!(
        "#version 120\n{decls}const vec3 moonlight = vec3(0.5);\n\
             void main() {{ gl_FragColor = vec4({sum} + moonlight, 1.0); }}\n"
    );
    program(
        &[
            ("composite.vsh", vsh.as_str()),
            ("composite.fsh", fsh.as_str()),
        ],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn varyings_within_the_limit_are_not_packed() {
    let vsh = "#version 120\nvarying vec3 a;\nvarying float b;\nvoid main() {\n    \
                   gl_Position = ftransform();\n    a = vec3(1.0);\n    b = 2.0;\n}\n";
    let fsh = "#version 120\nvarying vec3 a;\nvarying float b;\n\
                   void main() { gl_FragColor = vec4(a, b); }\n";
    let p = program(
        &[("composite.vsh", vsh), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let inputs = (p.fragment.entry_points[0].function.arguments.iter())
        .filter(|a| matches!(a.binding, Some(naga::Binding::Location { .. })))
        .count();
    assert_eq!(inputs, 2);
}

#[test]
fn matrix_and_array_varyings_travel_in_parts() {
    let vsh = "#version 120\nvarying mat3 tbn;\nflat varying ivec2 ids[2];\nvarying mat2x3 m[2];\n\
                   void main() {\n    gl_Position = ftransform();\n    tbn = mat3(2.0);\n    \
                   ids[1] = ivec2(3);\n    m[1][0] = vec3(4.0);\n}\n";
    let fsh = "#version 120\nvarying mat3 tbn;\nflat varying ivec2 ids[2];\nvarying mat2x3 m[2];\n\
                   void main() { gl_FragColor = vec4(tbn[2] + m[1][0], float(ids[1].x)); }\n";
    let p = program(
        &[("composite.vsh", vsh), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let inputs = p.fragment.entry_points[0].function.arguments.len();
    // 3 columns + 2 elements + 2 x 2 columns, and the fragment position.
    assert!(inputs >= 9, "{inputs} inputs");
    assert_eq!(
        varying_parts("flat ivec2 @[2];").unwrap().1,
        [
            ("flat ivec2 @;".to_owned(), "[0]".to_owned()),
            ("flat ivec2 @;".to_owned(), "[1]".to_owned())
        ]
    );
    assert_eq!(varying_parts("mat2x3 @[2];").unwrap().1[3].1, "[1][1]");
    assert!(varying_parts("vec4 @;").is_none());
    assert!(varying_parts("vec4 @[N];").is_none());
}

#[test]
fn sized_array_types_initialize_globals() {
    let fsh = "#version 400\nuniform float k;\nivec3[2] offsets = ivec3[](ivec3(1, 0, 0), ivec3(0, int(k), 0));\n\
                   out vec4 c;\nvoid main() { c = vec4(offsets[1], 1.0); }\n";
    program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn struct_varyings_travel_packed() {
    let lib = "struct Light { vec3 color; float power; int id; mat2 m; float k[2]; };\n";
    let vsh = "#version 400\n#include \"/lib.glsl\"\nflat out Light light;\nvoid main() {\n    \
                   gl_Position = ftransform();\n    light.color = vec3(1.0);\n    light.id = 2;\n}\n";
    let fsh = "#version 400\n#include \"/lib.glsl\"\nflat in Light light;\nout vec4 c;\n\
                   void main() { c = vec4(light.color * light.power * light.m[1].x * light.k[1], float(light.id)); }\n";
    let p = program(
        &[
            ("lib.glsl", lib),
            ("composite.vsh", vsh),
            ("composite.fsh", fsh),
        ],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    // color and power, the matrix's columns, the array, and the int: four slots.
    let inputs = p.fragment.entry_points[0].function.arguments.len();
    assert_eq!(inputs, 4, "{inputs} inputs");
    let structs = std::collections::HashMap::from([(
        "S".to_owned(),
        vec![
            ("vec3".to_owned(), "a".to_owned()),
            ("int".to_owned(), "i".to_owned()),
            ("float".to_owned(), "b[2]".to_owned()),
        ],
    )]);
    assert_eq!(
        struct_parts("S @;", &structs).unwrap(),
        [
            (
                "vec4 @;".to_owned(),
                vec![
                    (".xyz".to_owned(), ".a".to_owned()),
                    (".w".to_owned(), ".b[0]".to_owned())
                ]
            ),
            (
                "flat int @;".to_owned(),
                vec![(String::new(), ".i".to_owned())]
            ),
            (
                "float @;".to_owned(),
                vec![(String::new(), ".b[1]".to_owned())]
            ),
        ]
    );
    let bools = std::collections::HashMap::from([(
        "B".to_owned(),
        vec![("bool".to_owned(), "b".to_owned())],
    )]);
    assert!(struct_parts("B @;", &bools).is_none());
}

#[test]
fn vulkan_type_names_are_free_names() {
    let fsh = "#version 400\nuniform sampler2D colortex0;\nout vec4 c;\n\
                   vec4 fetch(sampler2D sampler, vec2 p) { return texture(sampler, p); }\n\
                   void main() { float texture2D = 1.0; c = fetch(colortex0, vec2(0.5)) * texture2D; }\n";
    program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn gathers_and_vertex_texture_reads_translate() {
    let vsh = "#version 400\nuniform sampler2D colortex1;\nout vec3 tint;\nvoid main() {\n    \
                   gl_Position = ftransform();\n    tint = texture(colortex1, vec2(0.5)).rgb;\n}\n";
    let fsh = "#version 400\nuniform sampler2D colortex1;\nuniform sampler2D depthtex0;\nin vec3 tint;\nout vec4 c;\n\
                   struct S { float k[2]; };\n\
                   void main() {\n    const S s = S(float[2](1.0, 2.0));\n    \
                   vec4 d = textureGather(depthtex0, vec2(0.5)) + textureGather(colortex1, vec2(0.5), 3);\n    \
                   c = vec4(tint * vec3(d.x > 0.5) * s.k[1], float(ivec2(d.xy) % 2));\n}\n";
    program(
        &[("composite.vsh", vsh), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn fields_and_elements_as_out_arguments_write_spirv() {
    let fsh = "#version 330\nstruct S { float a; vec2 b; };\nvoid f(out float x) { x = 0.5; }\n\
                   void main() { S s; float arr[2]; f(s.a); f(arr[1]); f(s.b.y);\n\
                   gl_FragData[0] = vec4(s.a, arr[1], s.b.y, 1.0); }\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    for module in [&p.vertex, &p.fragment] {
        let info = Validator::new(ValidationFlags::all(), Capabilities::all())
            .validate(module)
            .unwrap();
        let entry = &module.entry_points[0];
        let pipeline = naga::back::spv::PipelineOptions {
            shader_stage: entry.stage,
            entry_point: entry.name.clone(),
        };
        naga::back::spv::write_vec(module, &info, &Default::default(), Some(&pipeline)).unwrap();
    }
}

#[track_caller]
fn check_composite_fragment(fsh: &str) {
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&p.fragment)
        .unwrap();
    let entry = &p.fragment.entry_points[0];
    let pipeline = naga::back::spv::PipelineOptions {
        shader_stage: entry.stage,
        entry_point: entry.name.clone(),
    };
    naga::back::spv::write_vec(&p.fragment, &info, &Default::default(), Some(&pipeline)).unwrap();
}

/// `textureGatherOffsets` (GLSL 4.60, 8.9.4), which naga lacks: offsets from a `const`
/// array or a constructor, a component, an unsigned texture and the depth compare form, in a
/// pack function that takes the sampler too; every form must reach SPIR-V.
#[test]
fn shadow_depth_reads_through_a_plain_sampler_translate() {
    // One function given a colour buffer and a shadow depth, direct reads with a level, a
    // texel offset and a projection, and a local named like a depth sampler elsewhere.
    let fsh = "#version 330 compatibility\nuniform sampler2D colortex0;\n\
                   uniform sampler2D shadowtex1;\nuniform sampler2D shadow;\n\
                   vec4 tap(sampler2D s, vec2 p) {\n    \
                   return texture2D(s, p) + texture2DLod(s, p, 0.0) + texture2DProj(s, vec3(p, 1.0));\n}\n\
                   float lit(vec2 p) { float shadow = texture2D(shadowtex1, p).r; return shadow * 0.5; }\n\
                   void main() {\n    vec2 uv = gl_FragCoord.xy / 64.0;\n    \
                   gl_FragData[0] = tap(colortex0, uv) + tap(shadowtex1, uv) + texture(shadow, uv)\n        \
                   + textureOffset(shadow, uv, ivec2(1, 0)) + textureProj(shadow, vec4(uv, 0.0, 1.0))\n        \
                   + vec4(lit(uv));\n}\n";
    check_composite_fragment(fsh);
}

#[test]
fn texture_gather_offsets_translate() {
    let fsh = "#version 430\nuniform sampler2D colortex0;\nuniform usampler2D colortex5;\n\
                   uniform sampler2DShadow shadowtex0;\nout vec4 c;\n\
                   const ivec2 ring[4] = ivec2[4](ivec2(-1, 0), ivec2(1, 0), ivec2(0, -1), ivec2(0, 1));\n\
                   float edge(sampler2D s, vec2 uv) { return textureGatherOffsets(s, uv, ring, 3).x; }\n\
                   void main() {\n    vec2 uv = gl_FragCoord.xy / 64.0;\n    \
                   vec4 a = textureGatherOffsets(colortex0, uv, ring);\n    \
                   uvec4 b = textureGatherOffsets(colortex5, uv,\n        \
                   ivec2[4](ivec2(0), ivec2(2, 0), ivec2(0, 2), ivec2(2)), 1);\n    \
                   vec4 d = textureGatherOffsets(shadowtex0, uv, 0.5, ring);\n    \
                   c = a + vec4(b) + d + edge(colortex0, uv);\n}\n";
    check_composite_fragment(fsh);
    // A program that doesn't call it gets none of it.
    let plain = program(
        &[
            ("composite.vsh", VSH_120),
            (
                "composite.fsh",
                "#version 120\nvoid main() { gl_FragColor = vec4(1.0); }\n",
            ),
        ],
        Target::Buffers,
    )
    .unwrap();
    assert!(
        !plain
            .fragment
            .functions
            .iter()
            .any(|(_, f)| f.name.as_deref() == Some("hz_textureGatherOffsets"))
    );
}

/// `textureQueryLod` (GLSL 4.60, 8.9.1), which naga lacks, on 2D, 3D and integer samplers
/// and through a pack function that takes the sampler: every form reaches SPIR-V, and a
/// program that doesn't call it gets none of it.
#[test]
fn texture_query_lod_translates() {
    let fsh = "#version 430\nuniform sampler2D colortex0;\nuniform sampler3D lut;\n\
                   uniform usampler2D colortex5;\nout vec4 c;\n\
                   float level(sampler2D s, vec2 uv) { return textureQueryLod(s, uv).x; }\n\
                   void main() {\n    vec2 uv = gl_FragCoord.xy / 64.0;\n    \
                   vec2 a = textureQueryLod(colortex0, uv);\n    \
                   vec2 b = textureQueryLod(lut, vec3(uv, 0.5));\n    \
                   vec2 d = textureQueryLod(colortex5, uv);\n    \
                   c = vec4(a + b + d, level(colortex0, uv), 1.0);\n}\n";
    check_composite_fragment(fsh);
    let plain = program(
        &[
            ("composite.vsh", VSH_120),
            (
                "composite.fsh",
                "#version 120\nvoid main() { gl_FragColor = vec4(1.0); }\n",
            ),
        ],
        Target::Buffers,
    )
    .unwrap();
    assert!(
        !plain
            .fragment
            .functions
            .iter()
            .any(|(_, f)| f.name.as_deref() == Some("hz_textureQueryLod"))
    );
}

/// A `return` with code after it in its block (Miniature's hand: `#ifdef GBUFFERS_HAND
/// return 0.5 * diffuse; #endif` and the rest of the function), which naga's frontend
/// leaves half-built.
#[test]
fn early_returns_with_values_translate() {
    let fsh = "#version 120\nuniform sampler2D shadowtex1;\nuniform mat4 shadowModelView;\n\
                   float len2(vec3 v) { return dot(v, v); }\n\
                   float f(float d, vec3 p) {\n    d *= 2.0;\n    return 0.5 * d;\n    \
                   vec3 q = p * len2(p);\n    vec4 v = shadowModelView * vec4(q, 1.0);\n    \
                   if (dot(q, q) < 4.0 && d > 0.0 && v.z < 1.0) {\n        \
                   float s = texture2D(shadowtex1, v.st).x;\n        return d * s / shadowModelView[2].z;\n    }\n    \
                   return d;\n}\nvoid main() { gl_FragColor = vec4(f(0.5, vec3(1.0))); }\n";
    program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
}

/// A non-void function whose only `return` has unreachable code after it and no trailing
/// return at the end of the block (which naga would otherwise end with `return;` without a value).
#[test]
fn early_return_without_trailing_return_translates() {
    let fsh = "#version 120\n\
                   vec3 exposure(vec3 color) {\n    return color * 3.5;\n    int x = 1;\n}\n\
                   void main() { gl_FragColor = vec4(exposure(vec3(1.0)), 1.0); }\n";
    program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
}

/// GLSL's `dot` and `normalize` take a `float` too (genType); naga's take vectors only. A
/// pack's own `dot` is kept.
#[test]
fn scalar_dot_and_normalize_translate() {
    let fsh = "#version 330\nuniform float k;\nout vec4 c;\n\
                   void main() { c = vec4(dot(k, 2.0), normalize(k - 0.5), dot(vec2(k), vec2(1.0)), 1.0); }\n";
    let own = "#version 330\nuniform float k;\nout vec4 c;\nfloat dot(float a, float b) { return a + b; }\n\
                   void main() { c = vec4(dot(k, 2.0)); }\n";
    for fsh in [fsh, own] {
        program(
            &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{fsh}: {e:?}"));
    }
}

/// GL_AMD_shader_trinary_minmax adds `min3`, `max3` and `mid3` for genType, genIType and
/// genUType; naga has none of them. A pack's own `max3` is kept, with or without the
/// extension (glslangValidator takes both).
#[test]
fn trinary_min_max_translate() {
    let ext = "#extension GL_AMD_shader_trinary_minmax : require\n";
    let calls = "uniform float k;\nuniform int i;\nuniform uint u;\nout vec4 c;\n\
                     void main() {\n    vec3 v = vec3(k, 0.5, 0.25);\n    \
                     float f = min3(k, 0.5, 0.25) + max3(v.xy, v.yz, v.zx).y + mid3(v, v.yzx, v.zxy).z\n        \
                     + mid3(vec4(k), vec4(0.5), vec4(1.0)).w;\n    \
                     ivec2 n = max3(ivec2(i), ivec2(2), ivec2(-1)) + ivec2(mid3(i, 3, 7), min3(ivec4(i), ivec4(1), ivec4(2)).x);\n    \
                     uvec3 m = min3(uvec3(u), uvec3(2u), uvec3(9u)) + mid3(u, 4u, 8u) + max3(uvec4(u), uvec4(1u), uvec4(5u)).xyz;\n    \
                     c = vec4(f, float(n.x + n.y), float(m.x), mid3(1.0, 2.0, 3.0));\n}\n";
    let own = "uniform float k;\nout vec4 c;\n\
                   float max3(float a, float b, float c) { return max(a, max(b, c)); }\n\
                   void main() { c = vec4(max3(k, 0.5, 0.25)); }\n";
    for fsh in [
        format!("#version 330\n{ext}{calls}"),
        format!("#version 330\n{ext}{own}"),
        format!("#version 330\n{own}"),
    ] {
        program(
            &[("composite.vsh", VSH_120), ("composite.fsh", &fsh)],
            Target::Buffers,
        )
        .unwrap_or_else(|e| panic!("{fsh}: {e:?}"));
    }
    let csh = format!(
        "#version 430\n{ext}layout(local_size_x = 1) in;\n\
             layout(std430, binding = 0) buffer B {{ uvec2 data; }} b;\n\
             void main() {{ b.data = uvec2(max3(b.data.x, 2u, 3u), min3(b.data, uvec2(1u), uvec2(4u)).y); }}\n"
    );
    let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/composite.csh", &csh)])).unwrap();
    translate_compute(&preprocess(&pack, "composite.csh", &Macros::standard()))
        .unwrap_or_else(|e| panic!("{e:?}"));
}

/// GLSL converts a returned value to the function's type (Kappa's `GetEmissionScale`):
/// `return 1;` in a `float` function, an `int` or `ivec2` returned as `float` or `vec2`.
#[test]
fn returns_convert_to_the_function_type() {
    let fsh = "#version 330\nuniform int k;\nout vec4 c;\n\
                   float one() { return 1; }\nfloat twice(int a) { return a * 2 + 1; }\n\
                   vec2 cell() { ivec2 p = ivec2(k, 3); return p; }\n\
                   float unsigned_value() { uint u = 3u; return u; }\n\
                   float early(float x) {\n    if (x > 0.5) return 2;\n    return x;\n}\n\
                   void main() { c = vec4(one() + twice(k), cell(), unsigned_value() + early(0.7)); }\n";
    program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
}

/// Returns that are an `if`'s branches, last in a function that returns a value (TAA's
/// `ClipAABB` in BSL, Complementary and Solas): naga ends such tail blocks with a `return`
/// of its own, which must not land in a guard of ours.
#[test]
fn returns_as_branches_stay_plain() {
    let fsh = "#version 120\nuniform float k;\n\
                   vec3 clip(vec3 a, vec3 b) {\n    vec3 d = b - a;\n    \
                   if (k > 1.0) return a + d / k;\n    else return b;\n}\n\
                   float pick(float x) {\n    if (x > 0.5) { return 1.0; }\n    return x;\n}\n\
                   void main() { gl_FragColor = vec4(clip(vec3(0.0), vec3(1.0)), pick(k)); }\n";
    program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
}

/// A vertex stage that redeclares `gl_PerVertex` and whose block instance shares its name
/// with a function's parameter: it still writes the position, and the
/// block still reaches the fragment stage.
#[test]
fn a_per_vertex_redeclaration_and_a_parameter_named_like_the_instance() {
    let vsh = "#version 460\nout gl_PerVertex { vec4 gl_Position; };\n\
                   float luma(vec3 v) { return dot(v, vec3(0.3, 0.6, 0.1)); }\n\
                   out VertexData {\n    layout(location = 1, component = 0) vec2 coord;\n} v;\n\
                   void main() { v.coord = vec2(luma(vec3(1.0))); gl_Position = vec4(0.0, 0.0, 0.5, 1.0); }\n";
    let fsh = "#version 460\nin VertexData {\n    layout(location = 1, component = 0) vec2 coord;\n} v;\n\
                   /* RENDERTARGETS: 0 */\nlayout(location = 0) out vec4 c;\n\
                   void main() { c = vec4(v.coord, 0.0, 1.0); }\n";
    program(
        &[("composite.vsh", vsh), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
}

/// Interface blocks between the stages may give members their own interpolation (GLSL 4.60,
/// 4.3.9; Shrimple's gbuffers programs): a `flat` member arrives flat.
#[test]
fn interface_block_members_keep_their_qualifiers() {
    let vsh = "#version 330 compatibility\nout VertexData {\n    flat int id;\n    vec2 uv;\n} vOut;\n\
                   void main() { gl_Position = ftransform(); vOut.id = 3; vOut.uv = vec2(0.5); }\n";
    let fsh = "#version 330 compatibility\nin VertexData {\n    flat int id;\n    vec2 uv;\n} vIn;\n\
                   void main() { gl_FragData[0] = vec4(float(vIn.id), vIn.uv, 1.0); }\n";
    let p = program(
        &[("composite.vsh", vsh), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let entry = &p.fragment.entry_points[0].function;
    let mut flats = 0;
    for arg in &entry.arguments {
        let bindings: Vec<&naga::Binding> = match &p.fragment.types[arg.ty].inner {
            naga::TypeInner::Struct { members, .. } => {
                members.iter().filter_map(|m| m.binding.as_ref()).collect()
            }
            _ => arg.binding.iter().collect(),
        };
        for b in bindings {
            if let naga::Binding::Location {
                interpolation: Some(naga::Interpolation::Flat),
                ..
            } = b
            {
                flats += 1;
            }
        }
    }
    assert_eq!(flats, 1, "one flat input, `id`");
}

/// A function that returns a value may reach its end without a `return` (GLSL 4.60, 6.1:
/// the value is undefined): after a loop (Lux's `MaxIdx`), an `if` without `else`, a
/// `switch` without `default`; it returns zero there. A function ending in its own
/// `return` keeps it.
#[test]
fn functions_reaching_their_end_return_zero() {
    let fsh = "#version 330\nuniform int k;\nout vec4 c;\n\
                   struct S { float a; ivec2 b; };\n\
                   float after_loop(float x) {\n    for (int i = 0; i < 4; i++) {\n        \
                   if (x > float(i)) return float(i);\n    }\n}\n\
                   vec3 after_if(float x) { if (x > 0.5) return vec3(x); }\n\
                   int after_switch() { switch (k) { case 0: return 1; case 1: return 2; } }\n\
                   S after_struct(float x) { if (x > 0.5) { return S(x, ivec2(k)); } }\n\
                   float own(float x) { return x * 2.0; }\n\
                   void main() {\n    float x = float(k) * 0.25;\n    \
                   c = vec4(after_loop(x) + after_if(x).x, float(after_switch()), \
                   after_struct(x).a, own(x));\n}\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let zero_returns = |name: &str| {
        let (_, f) = (p.fragment.functions.iter())
            .find(|(_, f)| f.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("{name} missing"));
        fn count(f: &naga::Function, b: &naga::Block) -> usize {
            b.iter()
                .map(|s| match s {
                    naga::Statement::Return { value: Some(v) } => matches!(
                        f.expressions[*v],
                        naga::Expression::ZeroValue(t) if Some(t) == f.result.as_ref().map(|r| r.ty)
                    )
                    .into(),
                    naga::Statement::Block(b) => count(f, b),
                    naga::Statement::If { accept, reject, .. } => {
                        count(f, accept) + count(f, reject)
                    }
                    naga::Statement::Switch { cases, .. } => {
                        cases.iter().map(|c| count(f, &c.body)).sum()
                    }
                    naga::Statement::Loop {
                        body, continuing, ..
                    } => count(f, body) + count(f, continuing),
                    _ => 0,
                })
                .sum()
        }
        count(f, &f.body)
    };
    for name in ["after_loop", "after_if", "after_switch", "after_struct"] {
        assert!(zero_returns(name) > 0, "{name}: its end returns no zero");
    }
    assert_eq!(zero_returns("own"), 0, "own: its own return was replaced");
}

/// A function may be declared again (GLSL 4.60, 6.1), before or after its definition: Bloop
/// includes the same helper's prototype from two files.
#[test]
fn functions_declared_again_translate() {
    let fsh = "#version 330\nuniform float k;\nout vec4 c;\n\
                   float f(float x);\nfloat f(float x);\nvec2 g(vec2 v, float s);\n\
                   float f(float x) { return x * 2.0; }\nfloat f(float x);\n\
                   vec2 g(vec2 v, float s) { return v * s; }\nvec2 g(vec2 v,\n       float s);\n\
                   void main() { c = vec4(f(k), g(vec2(k), 3.0), 1.0); }\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    for name in ["f", "g"] {
        assert!(
            (p.fragment.functions.iter()).any(|(_, f)| f.name.as_deref() == Some(name)),
            "{name} missing"
        );
    }
}

/// A prototype declared again leaves the lines after it where they were: an error below it
/// still names its own line.
#[test]
fn errors_after_a_prototype_declared_again_keep_their_line() {
    let fsh = "#version 330\nout vec4 c;\nfloat f(float x);\nfloat f(float x\n);\n\
                   float f(float x) { return x; }\nvoid main() { c = vec4(f(nowhere)); }\n";
    let errors = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .err()
    .expect("`nowhere` is not declared");
    assert!(
        errors
            .iter()
            .all(|e| e.line == 7 && e.message.contains("nowhere")),
        "{errors:?}"
    );
}

/// `if (c) return; else ...` keeps its `else`: the statements the translation guards with
/// `if (true)` must not take an `else` that belongs to the pack's `if`.
#[test]
fn else_stays_with_its_if() {
    let fsh = "#version 120\nuniform float k;\n\
                   void g(inout float x) { if (k > 0.5) return; else x = 3.0; }\n\
                   float h(float x) { if (k > 0.5) return 1.0; else x = 2.0; return x; }\n\
                   void main() {\n    float x = 0.0;\n    g(x);\n    \
                   if (k > 0.9) discard; else x += h(x);\n    gl_FragColor = vec4(x);\n}\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    // Our guards are `if (true)`: one with an `else` took the pack's.
    fn guard_with_else(f: &naga::Function, body: &naga::Block) -> bool {
        body.iter().any(|s| match s {
            naga::Statement::If {
                condition,
                accept,
                reject,
            } => {
                let ours = matches!(
                    f.expressions[*condition],
                    naga::Expression::Literal(naga::Literal::Bool(true))
                );
                // naga ends a void function's tail blocks with a `return` of its own.
                let pack_code = reject.iter().any(|s| {
                    !matches!(s, naga::Statement::Return { .. } | naga::Statement::Emit(_))
                });
                (ours && pack_code) || guard_with_else(f, accept) || guard_with_else(f, reject)
            }
            naga::Statement::Block(b) => guard_with_else(f, b),
            _ => false,
        })
    }
    for name in ["g", "h", "hz_main"] {
        let f = p
            .fragment
            .functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some(name))
            .map(|(_, f)| f)
            .unwrap_or_else(|| panic!("{name} missing"));
        assert!(
            !guard_with_else(f, &f.body),
            "{name}: the pack's else moved into our if (true)"
        );
    }
}

#[test]
fn a_pack_keeps_its_own_inverse() {
    let fsh = "#version 120\nuniform mat4 gbufferProjection;\n\
                   mat4 inverse(mat4 m) { return m; }\n\
                   void main() { gl_FragData[0] = inverse(gbufferProjection) * vec4(1.0); }\n";
    program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
}
