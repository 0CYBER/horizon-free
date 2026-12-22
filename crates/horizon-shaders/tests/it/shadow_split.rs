//! Integration tests for terrain-constant `HzDraw` folding, constant-condition branch pruning,
//! and shadow pass solid/cutout splitting (authored `shadow_solid`/`shadow_cutout` and synthetic
//! Apple tiled-GPU split when solid becomes discard-free).

use std::io::{Cursor, Write};
use std::path::Path;

use horizon_shaders::{
    GameInputs, GbuffersInputs, GeometryInputs, Macros, Pack, Parts, Post, load_post,
    read_properties,
};

const SHADOW_VSH: &str =
    "#version 120\nvoid main() { gl_Position = shadowProjection * shadowModelView * gl_Vertex; }\n";
const FINAL_VSH: &str = "#version 120\nvarying vec2 uv;\nvoid main() { uv = gl_MultiTexCoord0.xy; gl_Position = ftransform(); }\n";
const FINAL_FSH: &str = "#version 120\nuniform sampler2D shadowtex0;\nvarying vec2 uv;\nvoid main() { gl_FragColor = texture2D(shadowtex0, uv); }\n";

fn has_kill(module: &naga::Module) -> bool {
    fn block(b: &naga::Block) -> bool {
        b.iter().any(|s| match s {
            naga::Statement::Kill => true,
            naga::Statement::Block(inner) => block(inner),
            naga::Statement::If { accept, reject, .. } => block(accept) || block(reject),
            naga::Statement::Switch { cases, .. } => cases.iter().any(|c| block(&c.body)),
            naga::Statement::Loop {
                body, continuing, ..
            } => block(body) || block(continuing),
            _ => false,
        })
    }
    module.entry_points.iter().any(|e| block(&e.function.body))
        || module.functions.iter().any(|(_, f)| block(&f.body))
}

fn terrain_inputs(split_terrain_parts: bool) -> GameInputs {
    let base = GbuffersInputs {
        declarations:
            "layout(location=0) in vec3 hz_v_pos;\nlayout(location=2) in uint hz_v_layer;\n".into(),
        body: "hz_Vertex = vec4(hz_v_pos, 1.0); hz_Color = vec4(1.0); \
               hz_MultiTexCoord0 = vec4(0.0); hz_MultiTexCoord1 = vec4(240.0); \
               hz_MultiTexCoord2 = vec4(240.0); hz_Normal = vec3(0.0, 0.0, 1.0);\n"
            .into(),
        ..Default::default()
    };
    let mut solid = base.clone();
    solid.part_clip = Some(("(hz_v_layer & 0x8000u) != 0u".into(), true));
    let mut cutout = base.clone();
    cutout.part_clip = Some(("(hz_v_layer & 0x8000u) != 0u".into(), false));
    let one_pass = GbuffersInputs {
        parts: Some(Parts {
            solid: "(hz_v_layer & 0x8000u) != 0u".into(),
            cutout_alpha_test: None,
        }),
        ..base.clone()
    };
    let terrain_geometry = GeometryInputs {
        inputs: base.clone(),
        pull: "        hz_v_pos = vec3(float(hz_vertex_index), 0.0, 0.0); hz_v_layer = hz_vertex_index;\n".into(),
        index: "uint(@)".into(),
    };
    GameInputs {
        terrain: Some(base.clone()),
        terrain_parts: Some([solid, cutout]),
        terrain_one_pass: Some(one_pass),
        terrain_geometry: Some(terrain_geometry),
        entities: Some(base.clone()),
        lines: Some(base.clone()),
        hand: Some(base),
        split_terrain_parts,
        ..Default::default()
    }
}

fn load_zip(files: &[(&str, &str)], properties: &str, split_terrain_parts: bool) -> Post {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, src: &str| {
        zip.start_file(
            format!("shaders/{name}"),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(src.as_bytes()).unwrap();
    };
    for &(name, src) in files {
        add(name, src);
    }
    add("final.vsh", FINAL_VSH);
    add("final.fsh", FINAL_FSH);
    if !properties.is_empty() {
        add("shaders.properties", properties);
    }
    let pack =
        Pack::from_zip_bytes("shadow-split-test", zip.finish().unwrap().into_inner()).unwrap();
    let mut macros = Macros::standard();
    let (props, _) = read_properties(&pack, &mut macros);
    load_post(
        &pack,
        "",
        &props,
        &macros,
        &terrain_inputs(split_terrain_parts),
    )
}

#[test]
fn terrain_const_draw_prunes_entity_item_block_entity_discards_and_splits_shadow() {
    let shadow_fsh = "#version 120\n\
        uniform sampler2D tex;\n\
        uniform int entityId;\n\
        uniform int blockEntityId;\n\
        uniform int currentRenderedItemId;\n\
        uniform bool isElytraFlying;\n\
        void main() {\n\
            if (currentRenderedItemId == 45124 && !isElytraFlying) discard;\n\
            if (entityId > 0) { if (entityId == 50016) discard; }\n\
            if (blockEntityId / 100 == 155) discard;\n\
            gl_FragData[0] = texture2D(tex, vec2(0.5));\n\
        }\n";
    let files = [("shadow.vsh", SHADOW_VSH), ("shadow.fsh", shadow_fsh)];

    // Apple tiled GPU (`split_terrain_parts = true`): constant-folding removes all three
    // entity/item/blockEntity discards, so solid shadow has zero `Kill` and splits from cutout.
    let split = load_zip(&files, "", true);
    let solid = split.shadow.as_ref().expect("shadow solid loaded");
    let cutout = split.shadow_cutout.as_ref().expect("shadow cutout loaded");
    let solid_prog = solid.program.as_ref().unwrap();
    let cutout_prog = cutout.program.as_ref().unwrap();
    assert!(!solid_prog.interface.draw, "terrain shadow folds HzDraw");
    assert!(!cutout_prog.interface.draw, "cutout shadow folds HzDraw");
    assert!(
        !has_kill(&solid_prog.fragment),
        "solid shadow must have zero Kill after pruning"
    );
    assert!(
        has_kill(&cutout_prog.fragment),
        "cutout shadow keeps > 0.1 alpha test"
    );

    // Entities and block entities MUST still keep dynamic `HzDraw` and keep their discards!
    let ent = split
        .shadow_entities
        .as_ref()
        .expect("shadow entities loaded");
    let ent_prog = ent.program.as_ref().unwrap();
    assert!(ent_prog.interface.draw, "shadow_entities keeps HzDraw");
    assert!(has_kill(&ent_prog.fragment));

    // Non-Apple (`split_terrain_parts = false`): stays combined, still folds HzDraw.
    let combined = load_zip(&files, "", false);
    assert!(combined.shadow.is_some());
    assert!(combined.shadow_cutout.is_none());
    assert!(
        !combined
            .shadow
            .as_ref()
            .unwrap()
            .program
            .as_ref()
            .unwrap()
            .interface
            .draw
    );
}

#[test]
fn synthetic_shadow_split_skips_when_solid_retains_runtime_discard_or_override() {
    // Runtime discard (like BSL vegetation/water check) stays in solid -> do NOT split.
    let runtime_discard = "#version 120\n\
        uniform sampler2D tex;\n\
        uniform float flag;\n\
        void main() {\n\
            if (flag > 0.5) discard;\n\
            gl_FragData[0] = texture2D(tex, vec2(0.5));\n\
        }\n";
    let post = load_zip(
        &[("shadow.vsh", SHADOW_VSH), ("shadow.fsh", runtime_discard)],
        "",
        true,
    );
    assert!(post.shadow.is_some());
    assert!(
        post.shadow_cutout.is_none(),
        "must not split when solid shadow still discards"
    );

    // Explicit alphaTest.shadow override -> do NOT split.
    let simple = "#version 120\nuniform sampler2D tex;\nvoid main() { gl_FragData[0] = texture2D(tex, vec2(0.5)); }\n";
    for prop in [
        "alphaTest.shadow = GREATER 0.5\n",
        "alphaTest.shadow = off\n",
        "blend.shadow = ONE ONE ZERO ONE\n",
    ] {
        let post = load_zip(
            &[("shadow.vsh", SHADOW_VSH), ("shadow.fsh", simple)],
            prop,
            true,
        );
        assert!(post.shadow.is_some(), "{prop}");
        assert!(post.shadow_cutout.is_none(), "{prop} must not split");
    }

    // Core-profile `out vec4` with zero discard in either part -> do NOT split.
    let core =
        "#version 330 core\nlayout(location=0) out vec4 o;\nvoid main() { o = vec4(1.0); }\n";
    let post = load_zip(
        &[("shadow.vsh", SHADOW_VSH), ("shadow.fsh", core)],
        "",
        true,
    );
    assert!(post.shadow.is_some());
    assert!(
        post.shadow_cutout.is_none(),
        "core shader with no cutout discard must stay combined"
    );
}

#[test]
fn authored_shadow_solid_and_shadow_cutout_load_independently() {
    let solid_fsh = "#version 120\nvoid main() { gl_FragData[0] = vec4(1.0, 0.0, 0.0, 0.0); }\n";
    let cutout_fsh = "#version 120\nvoid main() { gl_FragData[0] = vec4(0.0, 1.0, 0.0, 0.5); }\n";
    let files = [
        ("shadow_solid.vsh", SHADOW_VSH),
        ("shadow_solid.fsh", solid_fsh),
        ("shadow_cutout.vsh", SHADOW_VSH),
        ("shadow_cutout.fsh", cutout_fsh),
    ];
    let post = load_zip(&files, "", false);
    let solid = post.shadow.as_ref().expect("authored shadow_solid");
    let cutout = post.shadow_cutout.as_ref().expect("authored shadow_cutout");
    assert_eq!(solid.name, "shadow_solid");
    assert_eq!(cutout.name, "shadow_cutout");
    assert!(!has_kill(&solid.program.as_ref().unwrap().fragment));
    assert!(has_kill(&cutout.program.as_ref().unwrap().fragment));
}

#[test]
fn guarded_const_division_falls_back_to_dynamic_draw_uniforms() {
    let fsh = "#version 120\n\
        uniform int entityId;\n\
        /* DRAWBUFFERS:0 */\n\
        void main() {\n\
            int x = 1;\n\
            if (entityId != 0) x = 32 / entityId;\n\
            gl_FragData[0] = vec4(float(x), 0.0, 0.0, 1.0);\n\
        }\n";
    let files = [("shadow.vsh", SHADOW_VSH), ("shadow.fsh", fsh)];
    let post = load_zip(&files, "", false);
    let shadow = post
        .shadow
        .as_ref()
        .expect("guarded division by entityId must compile via dynamic fallback");
    let prog = shadow.program.as_ref().unwrap();
    assert!(
        prog.interface.draw,
        "fallback after const-eval error must keep dynamic HzDraw block"
    );
}

#[test]
fn scalar_helper_calls_preserve_const_locals_within_budget() {
    let mut locals = String::new();
    let mut calls = String::new();
    for i in 0..32 {
        locals.push_str(&format!("    int v{i} = {i};\n"));
        calls.push_str(&format!("    acc += bump(v{i});\n"));
    }
    let fsh = format!(
        "#version 120\n\
         uniform int entityId;\n\
         int bump(int x) {{ return x + 1; }}\n\
         /* DRAWBUFFERS:0 */\n\
         void main() {{\n\
             int flag = entityId;\n\
             int acc = 0;\n\
         {locals}\
         {calls}\
             if (flag > 0) discard;\n\
             gl_FragData[0] = vec4(float(acc) * 0.001, 0.0, 0.0, 1.0);\n\
         }}\n"
    );
    let files = [("shadow.vsh", SHADOW_VSH), ("shadow.fsh", fsh.as_str())];
    let post = load_zip(&files, "", true);
    let solid = post.shadow.as_ref().expect("shadow solid loaded");
    let cutout = post.shadow_cutout.as_ref().expect("shadow cutout loaded");
    assert!(
        !has_kill(&solid.program.as_ref().unwrap().fragment),
        "scalar helper calls must not invalidate unrelated constant locals"
    );
    assert!(has_kill(&cutout.program.as_ref().unwrap().fragment));
}

#[test]
fn shadow_geometry_programs_preserve_part_clip_and_per_part_alpha_tests() {
    let gsh = "#version 330 compatibility\n\
        layout(triangles) in;\n\
        layout(triangle_strip, max_vertices = 3) out;\n\
        void main() {\n\
            for (int i = 0; i < 3; i++) {\n\
                gl_Position = gl_in[i].gl_Position;\n\
                EmitVertex();\n\
            }\n\
            EndPrimitive();\n\
        }\n";
    // 1. Combined `shadow` with `shadow.gsh` and a global initializer reading `alphaTestRef`:
    // keeps per-part `hz_cutout` varying, initializes `threshold` inside `hz_init_part_ref()`
    // (after `hz_cutout` is set on vertex 0, NOT before `hz_main()`), and never synthetically splits.
    let vsh_with_init = "#version 330 compatibility\n\
        uniform float alphaTestRef;\n\
        float threshold = alphaTestRef;\n\
        out float v_thresh;\n\
        void main() { v_thresh = threshold; gl_Position = shadowProjection * shadowModelView * gl_Vertex; }\n";
    let gsh_pass = "#version 330 compatibility\n\
        layout(triangles) in;\n\
        layout(triangle_strip, max_vertices = 3) out;\n\
        in float v_thresh[];\n\
        out float g_thresh;\n\
        void main() {\n\
            for (int i = 0; i < 3; i++) {\n\
                g_thresh = v_thresh[i];\n\
                gl_Position = gl_in[i].gl_Position;\n\
                EmitVertex();\n\
            }\n\
            EndPrimitive();\n\
        }\n";
    let fsh_thresh = "#version 330 compatibility\n\
        in float g_thresh;\n\
        /* DRAWBUFFERS:0 */\n\
        void main() { gl_FragData[0] = vec4(g_thresh, 0.0, 0.0, 0.05); }\n";
    let combined = load_zip(
        &[
            ("shadow.vsh", vsh_with_init),
            ("shadow.gsh", gsh_pass),
            ("shadow.fsh", fsh_thresh),
        ],
        "",
        true,
    );
    assert!(combined.shadow_cutout.is_none());
    let combined_prog = combined
        .shadow
        .as_ref()
        .expect("combined shadow.gsh loaded");
    assert!(combined_prog.geometry_triangles > 0);
    let frag = &combined_prog.program.as_ref().unwrap().fragment;
    assert!(
        has_kill(frag),
        "combined shadow.gsh fragment keeps cutout alpha test"
    );
    let vert = &combined_prog.program.as_ref().unwrap().vertex;
    assert!(
        vert.entry_points[0]
            .function
            .result
            .as_ref()
            .is_some_and(|r| matches!(&vert.types[r.ty].inner, naga::TypeInner::Struct { members, .. } if members.iter().any(|m| m.name.as_deref() == Some("hz_cutout")))),
        "combined shadow.gsh must emit flat hz_cutout varying for per-part alpha test"
    );
    // `hz_init_part_ref` must call `hz_init_hz_vs_threshold` (NOT `main` before `hz_main`).
    let init_ref_fn = vert
        .functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("hz_init_part_ref"))
        .map(|(_, f)| f)
        .expect("hz_init_part_ref helper must exist for geometry parts");
    let calls_threshold_init = |body: &naga::Block| -> bool {
        body.iter().any(|s| {
            matches!(
                s,
                naga::Statement::Call { function, .. }
                    if vert.functions[*function]
                        .name
                        .as_deref()
                        .is_some_and(|n| n.contains("hz_init_") && n.contains("threshold"))
            )
        })
    };
    assert!(
        calls_threshold_init(&init_ref_fn.body),
        "global initializer reading alphaTestRef must run inside hz_init_part_ref"
    );
    assert!(
        !calls_threshold_init(&vert.entry_points[0].function.body),
        "main() must not run alphaTestRef-dependent global initializer before hz_main()"
    );

    // 2. Authored `shadow_solid.gsh` + `shadow_cutout.gsh` with identical `alphaTest = off`
    // and no `alphaTestRef`: verify their folded `hz_main` clips opposite boolean parts
    // (`!= true` vs `!= false`), and defers storage-writing global initializers into
    // `hz_init_part_ref()` after the early-return `part_clip` check.
    let gsh_solid_init = "#version 430 compatibility\n\
        layout(triangles) in;\n\
        layout(triangle_strip, max_vertices = 3) out;\n\
        layout(std430, binding = 0) buffer Seen { uint seen; };\n\
        uint touch() { seen = 1u; return 1u; }\n\
        uint initialized = touch();\n\
        void main() {\n\
            for (int i = 0; i < 3; i++) {\n\
                gl_Position = gl_in[i].gl_Position;\n\
                EmitVertex();\n\
            }\n\
            EndPrimitive();\n\
        }\n";
    let fsh_plain = "#version 330 compatibility\n\
        /* DRAWBUFFERS:0 */\n\
        void main() { gl_FragData[0] = vec4(1.0); }\n";
    let authored = load_zip(
        &[
            ("shadow_solid.vsh", SHADOW_VSH),
            ("shadow_solid.gsh", gsh_solid_init),
            ("shadow_solid.fsh", fsh_plain),
            ("shadow_cutout.vsh", SHADOW_VSH),
            ("shadow_cutout.gsh", gsh),
            ("shadow_cutout.fsh", fsh_plain),
        ],
        "bufferObject.0 = 16\nalphaTest.shadow_solid = off\nalphaTest.shadow_cutout = off\n",
        false,
    );
    let solid = authored.shadow.as_ref().expect("shadow_solid.gsh loaded");
    let cutout = authored
        .shadow_cutout
        .as_ref()
        .expect("shadow_cutout.gsh loaded");
    assert!(solid.geometry_triangles > 0 && cutout.geometry_triangles > 0);
    // Find the early-return `part_clip` `if` in `hz_main`'s loop and extract the Bool literal it
    // compares against (`(solid) != true` vs `(solid) != false`).
    let clip_target_bool = |module: &naga::Module| -> Option<bool> {
        let (_, hz_main) = module
            .functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some("hz_main"))?;
        fn has_return(block: &naga::Block) -> bool {
            block.iter().any(|st| match st {
                naga::Statement::Return { .. } => true,
                naga::Statement::Block(b) => has_return(b),
                naga::Statement::If { accept, reject, .. } => {
                    has_return(accept) || has_return(reject)
                }
                _ => false,
            })
        }
        fn find_early_return_cond(
            block: &naga::Block,
            exprs: &naga::Arena<naga::Expression>,
        ) -> Option<bool> {
            for s in block.iter() {
                match s {
                    naga::Statement::If {
                        condition,
                        accept,
                        reject,
                    } => {
                        if has_return(accept)
                            && let naga::Expression::Binary {
                                op: naga::BinaryOperator::NotEqual,
                                right: rhs,
                                ..
                            } = exprs[*condition]
                        {
                            match exprs[rhs] {
                                naga::Expression::Literal(naga::Literal::Bool(want)) => {
                                    return Some(want);
                                }
                                naga::Expression::ZeroValue(_) => return Some(false),
                                _ => {}
                            }
                        }
                        if let Some(w) = find_early_return_cond(accept, exprs) {
                            return Some(w);
                        }
                        if let Some(w) = find_early_return_cond(reject, exprs) {
                            return Some(w);
                        }
                    }
                    naga::Statement::Loop { body, .. } => {
                        if let Some(w) = find_early_return_cond(body, exprs) {
                            return Some(w);
                        }
                    }
                    naga::Statement::Block(b) => {
                        if let Some(w) = find_early_return_cond(b, exprs) {
                            return Some(w);
                        }
                    }
                    _ => {}
                }
            }
            None
        }
        find_early_return_cond(&hz_main.body, &hz_main.expressions)
    };
    assert_eq!(
        clip_target_bool(&solid.program.as_ref().unwrap().vertex),
        Some(true),
        "shadow_solid.gsh must clip non-solid quads (want_solid = true)"
    );
    assert_eq!(
        clip_target_bool(&cutout.program.as_ref().unwrap().vertex),
        Some(false),
        "shadow_cutout.gsh must clip solid quads (want_solid = false)"
    );
    // Authored split geometry must defer `initialized = touch()` into `hz_init_part_ref()`,
    // NOT run it in `main()`, and execute `part_clip`'s early return before calling it.
    let solid_vert = &solid.program.as_ref().unwrap().vertex;
    let solid_init_ref = solid_vert
        .functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("hz_init_part_ref"))
        .expect("authored shadow_solid.gsh must define hz_init_part_ref");
    let calls_named = |body: &naga::Block, needle: &str| -> bool {
        fn visit(b: &naga::Block, m: &naga::Module, needle: &str) -> bool {
            b.iter().any(|s| match s {
                naga::Statement::Call { function, .. } => m.functions[*function]
                    .name
                    .as_deref()
                    .is_some_and(|n| n.contains(needle)),
                naga::Statement::Block(inner) => visit(inner, m, needle),
                naga::Statement::If { accept, reject, .. } => {
                    visit(accept, m, needle) || visit(reject, m, needle)
                }
                naga::Statement::Loop { body, .. } => visit(body, m, needle),
                _ => false,
            })
        }
        visit(body, solid_vert, needle)
    };
    assert!(
        calls_named(&solid_init_ref.1.body, "initialized"),
        "geometry global initializer must run inside hz_init_part_ref"
    );
    assert!(
        !calls_named(&solid_vert.entry_points[0].function.body, "initialized"),
        "main() must not run geometry global initializers before part_clip"
    );
    // Walk `hz_main` in execution order: the early return must precede `hz_init_part_ref`.
    let (_, solid_hz_main) = solid_vert
        .functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("hz_main"))
        .unwrap();
    let mut events = Vec::new();
    fn record_order(b: &naga::Block, m: &naga::Module, out: &mut Vec<&'static str>) {
        for s in b.iter() {
            match s {
                naga::Statement::Return { .. } => out.push("return"),
                naga::Statement::Call { function, .. }
                    if m.functions[*function].name.as_deref() == Some("hz_init_part_ref") =>
                {
                    out.push("init");
                }
                naga::Statement::Block(inner) => record_order(inner, m, out),
                naga::Statement::If { accept, reject, .. } => {
                    record_order(accept, m, out);
                    record_order(reject, m, out);
                }
                naga::Statement::Loop { body, .. } => record_order(body, m, out),
                _ => {}
            }
        }
    }
    record_order(&solid_hz_main.body, solid_vert, &mut events);
    let ret_pos = events
        .iter()
        .position(|&e| e == "return")
        .expect("part_clip return");
    let init_pos = events
        .iter()
        .position(|&e| e == "init")
        .expect("hz_init_part_ref call");
    assert!(
        ret_pos < init_pos,
        "part_clip early return must precede hz_init_part_ref in hz_main: {events:?}"
    );
}

#[test]
fn shadow_plain_accounts_for_buffer_minimums_and_drops_speculative_notes() {
    // 1. Combined `shadow` prunes `data[7]` (`entityId == 0`), while `shadow_plain` hits
    // constant division by zero (`0 + 1 - int(0.1 * 10.0) == 0`) and falls back to dynamic
    // `HzDraw`, retaining the 128-byte storage buffer. `buffer_minimums()` must include it.
    let fsh_buf = "#version 430 compatibility\n\
        layout(std430, binding = 0) buffer B { vec4 data[8]; };\n\
        uniform int entityId;\n\
        uniform float alphaTestRef;\n\
        /* DRAWBUFFERS:0 */\n\
        void main() {\n\
            gl_FragData[0] = vec4(1.0);\n\
            if (entityId > 0)\n\
                gl_FragData[0] += data[7] * float(32 / (entityId + 1 - int(alphaTestRef * 10.0)));\n\
        }\n";
    let props = "bufferObject.0 = 16\nshadowEntities = false\n\
        shadowBlockEntities = false\nshadowTranslucent = false\n";
    let post = load_zip(
        &[("shadow.vsh", SHADOW_VSH), ("shadow.fsh", fsh_buf)],
        props,
        false,
    );
    let combined = post.shadow.as_ref().expect("combined shadow loaded");
    let plain = post.shadow_plain.as_ref().expect("shadow_plain loaded");
    let has_storage = |module: &naga::Module| {
        module.global_variables.iter().any(|(_, var)| {
            matches!(var.space, naga::AddressSpace::Storage { .. })
                && var.binding.as_ref().is_some_and(|b| b.group == 4)
        })
    };
    assert!(
        !has_storage(&combined.program.as_ref().unwrap().fragment),
        "combined shadow must prune dead storage buffer global"
    );
    assert!(
        has_storage(&plain.program.as_ref().unwrap().fragment),
        "shadow_plain dynamic fallback must retain storage buffer global"
    );
    assert_eq!(
        post.buffer_minimums().get(&0),
        Some(&128),
        "buffer_minimums must cover shadow_plain's 128-byte storage block"
    );

    // 2. When speculative `shadow_plain` fails constant evaluation (`const float alphaTestRef = 0.1`)
    // even though combined `shadow` succeeded, no false `shadow: skipped` note may leak.
    let fsh_plain_fail = "#version 120\n\
        uniform float alphaTestRef;\n\
        /* DRAWBUFFERS:0 */\n\
        void main() {\n\
            int x = 1;\n\
            if (alphaTestRef < 0.05) x = 32 / (1 - int(alphaTestRef * 10.0));\n\
            gl_FragData[0] = vec4(float(x) * 0.01, 0.0, 0.0, 1.0);\n\
        }\n";
    let post = load_zip(
        &[("shadow.vsh", SHADOW_VSH), ("shadow.fsh", fsh_plain_fail)],
        "shadowEntities = false\nshadowBlockEntities = false\nshadowTranslucent = false\n",
        false,
    );
    assert!(post.shadow.is_some(), "{:?}", post.notes);
    assert!(post.shadow_plain.is_none());
    assert!(
        !post.notes.iter().any(|n| n.contains("shadow: skipped")),
        "speculative shadow_plain failure must not add a skipped note: {:?}",
        post.notes
    );
}

#[test]
fn buffer_minimums_keeps_lines_beacon_beam_and_hand_water_after_shadow_pruning() {
    let shadow_fsh = "#version 430 compatibility\n\
        layout(std430, binding = 0) buffer B0 { vec4 d0[8]; };\n\
        layout(std430, binding = 1) buffer B1 { vec4 d1[8]; };\n\
        layout(std430, binding = 2) buffer B2 { vec4 d2[8]; };\n\
        uniform int entityId;\n\
        /* DRAWBUFFERS:0 */\n\
        void main() {\n\
            gl_FragData[0] = vec4(1.0);\n\
            if (entityId > 0) gl_FragData[0] += d0[7] + d1[7] + d2[7];\n\
        }\n";
    let use_buf = |binding: u32| {
        format!(
            "#version 430 compatibility\n\
             layout(std430, binding = {binding}) buffer B {{ vec4 d[8]; }};\n\
             /* DRAWBUFFERS:0 */\n\
             void main() {{ gl_FragData[0] = d[7]; }}\n"
        )
    };
    let line_fsh = use_buf(0);
    let beam_fsh = use_buf(1);
    let hand_water_fsh = use_buf(2);
    let props = "bufferObject.0 = 16\nbufferObject.1 = 16\nbufferObject.2 = 16\n\
        shadowEntities = false\nshadowBlockEntities = false\nshadowTranslucent = false\n";
    let gbuffers_vsh = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
    let post = load_zip(
        &[
            ("shadow.vsh", SHADOW_VSH),
            ("shadow.fsh", shadow_fsh),
            ("gbuffers_line.vsh", gbuffers_vsh),
            ("gbuffers_line.fsh", &line_fsh),
            ("gbuffers_beaconbeam.vsh", gbuffers_vsh),
            ("gbuffers_beaconbeam.fsh", &beam_fsh),
            ("gbuffers_hand_water.vsh", gbuffers_vsh),
            ("gbuffers_hand_water.fsh", &hand_water_fsh),
        ],
        props,
        false,
    );
    let shadow_frag = &post
        .shadow
        .as_ref()
        .unwrap()
        .program
        .as_ref()
        .unwrap()
        .fragment;
    assert!(
        !shadow_frag
            .global_variables
            .iter()
            .any(|(_, v)| matches!(v.space, naga::AddressSpace::Storage { .. })),
        "shadow must prune all three dead storage globals"
    );
    assert!(post.lines.is_some() && post.beacon_beam.is_some() && post.hand_water.is_some());
    let mins = post.buffer_minimums();
    assert_eq!(mins.get(&0), Some(&128), "lines storage buffer minimum");
    assert_eq!(
        mins.get(&1),
        Some(&128),
        "beacon_beam storage buffer minimum"
    );
    assert_eq!(
        mins.get(&2),
        Some(&128),
        "hand_water storage buffer minimum"
    );
}

#[test]
fn authored_shadow_split_preserves_generic_shadow_fsh_settings() {
    let generic_vsh = "#version 120\n\
        const float wetnessHalflife = 75.0;\n\
        void main() { gl_Position = shadowProjection * shadowModelView * gl_Vertex; }\n";
    let generic_fsh = "#version 120\n\
        const float shadowDistance = 48.0;\n\
        const float sunPathRotation = 20.0;\n\
        const bool colortex4Clear = false;\n\
        /* DRAWBUFFERS:0 */\n\
        void main() { gl_FragData[0] = vec4(1.0); }\n";
    let plain_fsh = "#version 120\n\
        /* DRAWBUFFERS:0 */\n\
        void main() { gl_FragData[0] = vec4(1.0); }\n";
    let override_fsh = "#version 120\n\
        const float shadowDistance = 128.0;\n\
        /* DRAWBUFFERS:0 */\n\
        void main() { gl_FragData[0] = vec4(1.0); }\n";
    // 1. Both specialized programs load with all other shadow roles disabled: generic `shadow`'s
    // shadow settings, non-shadow buffer settings (`colortex4Clear = false`), and vertex settings
    // (`wetnessHalflife = 75.0`) are all preserved.
    let no_fallbacks =
        "shadowEntities = false\nshadowBlockEntities = false\nshadowTranslucent = false\n";
    let post = load_zip(
        &[
            ("shadow.vsh", generic_vsh),
            ("shadow.fsh", generic_fsh),
            ("shadow_solid.vsh", SHADOW_VSH),
            ("shadow_solid.fsh", plain_fsh),
            ("shadow_cutout.vsh", SHADOW_VSH),
            ("shadow_cutout.fsh", plain_fsh),
        ],
        no_fallbacks,
        false,
    );
    assert_eq!(
        post.shadow.as_ref().map(|p| p.name.as_str()),
        Some("shadow_solid")
    );
    assert_eq!(
        post.shadow_cutout.as_ref().map(|p| p.name.as_str()),
        Some("shadow_cutout")
    );
    assert_eq!(
        (
            post.config.shadow.distance,
            post.config.shadow.sun_path_rotation
        ),
        (48.0, 20.0)
    );
    assert!(!post.config.buffers[4].clear);
    assert_eq!(post.config.half_lives[0], Some(75.0));

    // 2. Default properties (water/entities/blocks fall back to `shadow`) AND missing
    // `shadow_cutout` (also falls back to `shadow`): specialized `shadow_solid`'s `128.0` must
    // NOT be overwritten by generic `shadow`'s `48.0`, while generic `sunPathRotation`,
    // `colortex4Clear`, and `wetnessHalflife` remain intact.
    let overridden = load_zip(
        &[
            ("shadow.vsh", generic_vsh),
            ("shadow.fsh", generic_fsh),
            ("shadow_solid.vsh", SHADOW_VSH),
            ("shadow_solid.fsh", override_fsh),
        ],
        "",
        false,
    );
    assert_eq!(
        overridden.shadow.as_ref().map(|p| p.name.as_str()),
        Some("shadow_solid")
    );
    assert_eq!(
        overridden.shadow_cutout.as_ref().map(|p| p.name.as_str()),
        Some("shadow")
    );
    assert_eq!(
        overridden.shadow_water.as_ref().map(|p| p.name.as_str()),
        Some("shadow")
    );
    assert_eq!(
        overridden.shadow_entities.as_ref().map(|p| p.name.as_str()),
        Some("shadow")
    );
    assert_eq!(
        (
            overridden.config.shadow.distance,
            overridden.config.shadow.sun_path_rotation
        ),
        (128.0, 20.0)
    );
    assert!(!overridden.config.buffers[4].clear);
    assert_eq!(overridden.config.half_lives[0], Some(75.0));
}

#[test]
fn synthetic_shadow_split_falls_back_to_combined_when_alpha_test_ref_breaks_solid() {
    // When solid terrain sets `const float alphaTestRef = 0.0`, `32 / int(alphaTestRef * 10.0)`
    // fails GLSL constant evaluation; synthetic splitting must retry combined `shadow` (where
    // `alphaTestRef` is a runtime per-part variable) instead of dropping shadows.
    let fsh = "#version 120\n\
        uniform float alphaTestRef;\n\
        /* DRAWBUFFERS:0 */\n\
        void main() {\n\
            int x = 1;\n\
            if (alphaTestRef > 0.0) x = 32 / int(alphaTestRef * 10.0);\n\
            gl_FragData[0] = vec4(float(x) * 0.01, 0.0, 0.0, 1.0);\n\
        }\n";
    let post = load_zip(&[("shadow.vsh", SHADOW_VSH), ("shadow.fsh", fsh)], "", true);
    assert!(
        post.shadow.is_some(),
        "failed synthetic split must fall back to combined shadow: {:?}",
        post.notes
    );
    assert!(post.shadow_cutout.is_none());
}

#[test]
fn real_packs_shadow_split_and_kill_counts() {
    let Ok(dir) = std::env::var("HORIZON_TEST_SHADER_PACKS") else {
        return;
    };
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "zip"))
        .collect();
    entries.sort();
    for path in entries {
        let name = path.file_name().unwrap().to_string_lossy();
        let pack = Pack::open(Path::new(&path)).unwrap();
        let mut macros = Macros::standard();
        let (props, _) = read_properties(&pack, &mut macros);
        let post = load_post(&pack, "world0", &props, &macros, &terrain_inputs(true));
        let solid = post.shadow.as_ref();
        let cutout = post.shadow_cutout.as_ref();
        let solid_kill = solid
            .and_then(|p| p.program.as_ref())
            .map(|p| has_kill(&p.fragment));
        let cutout_kill = cutout
            .and_then(|p| p.program.as_ref())
            .map(|p| has_kill(&p.fragment));
        let solid_draw = solid
            .and_then(|p| p.program.as_ref())
            .map(|p| p.interface.draw);
        if name.starts_with("Complementary") {
            assert_eq!(solid.map(|p| p.name.as_str()), Some("shadow"));
            assert_eq!(cutout.map(|p| p.name.as_str()), Some("shadow"));
            assert_eq!(solid_kill, Some(false));
            assert_eq!(cutout_kill, Some(true));
            assert_eq!(solid_draw, Some(false));
        } else if name.starts_with("photon_") {
            assert_eq!(solid.map(|p| p.name.as_str()), Some("shadow_solid"));
            assert_eq!(cutout.map(|p| p.name.as_str()), Some("shadow_cutout"));
            assert_eq!(solid_draw, Some(false));
        }
    }
}
