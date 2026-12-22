//! Tests for interprocedural backward kill-slicing (`horizon_shaders::build_depth_prepass`).

use std::io::{Cursor, Write};
use std::path::Path;

use horizon_shaders::{
    GbuffersInputs, Macros, Pack, Parts, Target, build_depth_prepass, dimension_folder, discover,
    load_post, preprocess, read_properties, translate_gbuffers,
};

fn emit_msl(module: &naga::Module, lang_version: (u8, u8)) -> Result<String, String> {
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    let info = validator.validate(module).map_err(|e| format!("{e:?}"))?;
    let opts = naga::back::msl::Options {
        lang_version,
        ..Default::default()
    };
    let mut out = String::new();
    let mut writer = naga::back::msl::Writer::new(&mut out);
    writer
        .write(
            module,
            &info,
            &opts,
            &naga::back::msl::PipelineOptions::default(),
        )
        .map_err(|e| format!("{e:?}"))?;
    Ok(out)
}

fn terrain_inputs() -> GbuffersInputs {
    GbuffersInputs {
        parts: Some(Parts {
            solid: "(hz_part == 0u)".into(),
            cutout_alpha_test: Some(horizon_shaders::AlphaTest {
                op: ">",
                reference: 0.5,
            }),
        }),
        item_id_declared: false,
        far_depth: false,
        paged_maps: false,
        water_mask: false,
        water_patches: false,
        declarations: "layout(location=0) in vec3 pos;\nlayout(location=1) in vec2 uv;\nlayout(location=2) in vec4 col;\nlayout(location=3) in uint hz_part;\n".into(),
        body: "hz_Vertex=vec4(pos,1.0);hz_Color=col;hz_MultiTexCoord0=vec4(uv,0.0,1.0);\
               hz_MultiTexCoord1=vec4(240.0);hz_MultiTexCoord2=vec4(240.0);hz_Normal=vec3(0.0,1.0,0.0);\n"
            .into(),
        attributes: vec![],
        after: String::new(),
        alpha_test: None,
        part_clip: None,
        const_draw_stage: None,
    }
}

fn zip_pack(files: &[(&str, &str)]) -> Pack {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    Pack::from_zip_bytes("test.zip", zip.finish().unwrap().into_inner()).unwrap()
}

fn translate_pair(vsh: &str, fsh: &str) -> horizon_shaders::Program {
    let pack = zip_pack(&[
        ("shaders/gbuffers_terrain.vsh", vsh),
        ("shaders/gbuffers_terrain.fsh", fsh),
    ]);
    let macros = Macros::standard();
    let vp = preprocess(&pack, "gbuffers_terrain.vsh", &macros);
    let fp = preprocess(&pack, "gbuffers_terrain.fsh", &macros);
    translate_gbuffers(&vp, &fp, Target::Buffers, &terrain_inputs()).unwrap()
}

const SIMPLE_VSH: &str = "\
#version 120
varying vec2 texCoord;
void main() {
    texCoord = gl_MultiTexCoord0.xy;
    gl_Position = ftransform();
}
";

#[test]
fn drops_rgb_only_inout_lighting_helper_and_emits_invariant_and_early_depth_msl() {
    let fsh = "\
#version 120
uniform sampler2D tex;
uniform sampler2D shadowtex0;
varying vec2 texCoord;

void DoLighting(inout vec4 color, vec2 uv) {
    vec3 acc = vec3(0.0);
    for (int i = 0; i < 8; i++) {
        vec2 o = vec2(float(i) * 0.01, float(i) * 0.02);
        acc += texture2D(shadowtex0, uv + o).rgb
             + texture2D(shadowtex0, uv - o).rgb
             + texture2D(shadowtex0, uv + o.yx).rgb
             + texture2D(shadowtex0, uv - o.yx).rgb
             + texture2D(shadowtex0, uv + o * 2.0).rgb
             + texture2D(shadowtex0, uv - o * 2.0).rgb;
    }
    color.rgb *= acc * 0.02;
}

void main() {
    vec4 color = texture2D(tex, texCoord);
    if (color.a <= 0.5) discard;
    DoLighting(color, texCoord);
    gl_FragData[0] = color;
    gl_FragData[1] = vec4(color.rgb, 1.0);
}
";
    let prog = translate_pair(SIMPLE_VSH, fsh);
    let built = build_depth_prepass(&prog.vertex, &prog.fragment).expect("eligible");
    assert_eq!(built.stats.sliced_texture_ops, 1, "{:?}", built.stats);
    assert!(built.stats.worth_prepass(), "{:?}", built.stats);

    let vs_msl = emit_msl(&built.vertex, (2, 4)).expect("invariant VS MSL");
    assert!(
        vs_msl.contains("[[position, invariant]]"),
        "VS missing invariant:\n{vs_msl}"
    );
    let pp_msl = emit_msl(&built.prepass_fragment, (2, 4)).expect("prepass FS MSL");
    assert!(
        pp_msl.contains("discard_fragment"),
        "prepass missing discard:\n{pp_msl}"
    );
    assert!(
        !pp_msl.contains("shadowtex0"),
        "prepass retained dead shadowtex0:\n{pp_msl}"
    );
    let sh_msl = emit_msl(&built.shaded_fragment, (2, 4)).expect("shaded FS MSL");
    assert!(
        sh_msl.contains("[[early_fragment_tests]]"),
        "shaded FS missing [[early_fragment_tests]]:\n{sh_msl}"
    );
}

#[test]
fn light_terrain_shader_below_prepass_threshold_is_not_worth_prepass() {
    let fsh = "\
#version 120
uniform sampler2D tex;
uniform sampler2D shadowtex0;
varying vec2 texCoord;

void main() {
    vec4 color = texture2D(tex, texCoord);
    if (color.a <= 0.5) discard;
    vec3 acc = vec3(0.0);
    for (int i = 0; i < 4; i++) {
        acc += texture2D(shadowtex0, texCoord + vec2(float(i) * 0.01, 0.0)).rgb;
    }
    gl_FragData[0] = vec4(color.rgb * acc * 0.25, color.a);
}
";
    let prog = translate_pair(SIMPLE_VSH, fsh);
    let built = build_depth_prepass(&prog.vertex, &prog.fragment).expect("slicable");
    assert_eq!(built.stats.sliced_texture_ops, 1, "{:?}", built.stats);
    assert!(
        !built.stats.worth_prepass(),
        "light terrain shader should not trigger a depth pre-pass: {:?}",
        built.stats
    );
}

#[test]
fn keeps_inout_helper_when_it_writes_alpha() {
    let fsh = "\
#version 120
uniform sampler2D tex;
uniform sampler2D shadowtex0;
varying vec2 texCoord;

void MutateAlpha(inout vec4 color, vec2 uv) {
    color.a *= texture2D(shadowtex0, uv).r;
}

void main() {
    vec4 color = texture2D(tex, texCoord);
    MutateAlpha(color, texCoord);
    if (color.a <= 0.5) discard;
    gl_FragData[0] = color;
}
";
    let prog = translate_pair(SIMPLE_VSH, fsh);
    let built = build_depth_prepass(&prog.vertex, &prog.fragment).expect("valid");
    assert_eq!(
        built.stats.sliced_texture_ops, built.stats.full_texture_ops,
        "{:?}",
        built.stats
    );
    let pp_msl = emit_msl(&built.prepass_fragment, (2, 4)).expect("prepass MSL");
    assert!(
        pp_msl.contains("shadowtex0"),
        "alpha dependency must stay:\n{pp_msl}"
    );
}

#[test]
fn flow_sensitive_drops_post_discard_lighting_even_when_earlier_discard_reads_rgb() {
    let fsh = "\
#version 120
uniform sampler2D tex;
uniform sampler2D shadowtex0;
varying vec2 texCoord;

void DoLighting(inout vec4 color, vec2 uv) {
    vec3 acc = vec3(0.0);
    for (int i = 0; i < 8; i++) {
        acc += texture2D(shadowtex0, uv + vec2(float(i) * 0.01, 0.0)).rgb;
    }
    color.rgb *= acc;
}

void main() {
    vec4 color = texture2D(tex, texCoord);
    if (color.r + color.a < 0.5) discard;
    DoLighting(color, texCoord);
    gl_FragData[0] = color;
}
";
    let prog = translate_pair(SIMPLE_VSH, fsh);
    let built = build_depth_prepass(&prog.vertex, &prog.fragment).expect("eligible");
    let pp_msl = emit_msl(&built.prepass_fragment, (2, 4)).expect("prepass MSL");
    assert!(
        !pp_msl.contains("shadowtex0"),
        "post-discard DoLighting must be dropped:\n{pp_msl}"
    );
    assert_eq!(built.stats.sliced_texture_ops, 1, "{:?}", built.stats);
}

#[test]
fn drops_dead_rgb_in_vec4_compose_and_componentwise_clamp() {
    let fsh = "\
#version 120
uniform sampler2D tex;
uniform sampler2D shadowtex0;
varying vec2 texCoord;

vec3 HeavyShadow(vec2 uv) {
    vec3 s = vec3(0.0);
    for (int i = 0; i < 6; i++) {
        s += texture2D(shadowtex0, uv + vec2(float(i) * 0.02, 0.0)).rgb;
    }
    return s;
}

void main() {
    vec4 color = texture2D(tex, texCoord);
    color.rgb *= HeavyShadow(texCoord);
    color = clamp(color, vec4(0.0), vec4(50.0, 50.0, 50.0, 1.0));
    gl_FragData[0] = vec4(color.rgb, color.a);
}
";
    let prog = translate_pair(SIMPLE_VSH, fsh);
    let built = build_depth_prepass(&prog.vertex, &prog.fragment).expect("eligible");
    let pp_msl = emit_msl(&built.prepass_fragment, (2, 4)).expect("prepass MSL");
    assert!(
        !pp_msl.contains("shadowtex0"),
        "dead RGB compose/clamp chain must be dropped:\n{pp_msl}"
    );
    assert_eq!(built.stats.sliced_texture_ops, 1, "{:?}", built.stats);
}

#[test]
fn preserves_emit_load_before_overwrite_early_return_and_switch_fallthrough() {
    let fsh = "\
#version 330 compatibility
uniform sampler2D tex;
uniform sampler2D shadowtex0;
in vec2 texCoord;
out vec4 outColor;

void main() {
    vec4 c = texture(tex, texCoord);
    float orig = c.a;
    c.a = 1.0;
    if (texCoord.x < 0.1) return;
    int k = int(texCoord.y * 4.0);
    float gate = 1.0;
    switch (k) {
        case 0:
            gate = texture(shadowtex0, texCoord).r;
        case 1:
            if (orig * gate <= 0.5) discard;
            break;
        default:
            break;
    }
    outColor = c;
}
";
    let prog = translate_pair(SIMPLE_VSH, fsh);
    let built = build_depth_prepass(&prog.vertex, &prog.fragment).expect("valid");
    let pp_msl = emit_msl(&built.prepass_fragment, (2, 4)).expect("prepass MSL");
    assert!(
        pp_msl.contains("shadowtex0"),
        "switch fallthrough dependency must stay:\n{pp_msl}"
    );
    assert!(
        pp_msl.contains("return;"),
        "early return before discard must stay:\n{pp_msl}"
    );
}

#[test]
fn preserves_uncertain_while_float_non_const_and_u32_underflow_loops() {
    let while_fsh = "\
#version 120
uniform sampler2D tex;
uniform sampler2D shadowtex0;
varying vec2 texCoord;
void main() {
    vec4 c = texture2D(tex, texCoord);
    if (c.a <= 0.5) discard;
    float x = texCoord.x;
    while (x < 10.0) {
        x += texture2D(shadowtex0, vec2(x, 0.0)).r;
    }
    gl_FragData[0] = vec4(c.rgb + x, c.a);
}
";
    let prog = translate_pair(SIMPLE_VSH, while_fsh);
    let built = build_depth_prepass(&prog.vertex, &prog.fragment).expect("valid");
    let pp_msl = emit_msl(&built.prepass_fragment, (2, 4)).expect("prepass MSL");
    assert!(
        pp_msl.contains("shadowtex0"),
        "uncertain while loop must not be deleted:\n{pp_msl}"
    );

    let float_non_const_fsh = "\
#version 120
uniform sampler2D tex;
uniform sampler2D shadowtex0;
varying vec2 texCoord;
void main() {
    vec4 c = texture2D(tex, texCoord);
    if (c.a <= 0.5) discard;
    float acc = 0.0;
    for (float i = texCoord.x; i < 4.0; i += 1.0) {
        acc += texture2D(shadowtex0, vec2(i * 0.1, 0.0)).r;
    }
    gl_FragData[0] = vec4(c.rgb + acc, c.a);
}
";
    let prog2 = translate_pair(SIMPLE_VSH, float_non_const_fsh);
    let built2 = build_depth_prepass(&prog2.vertex, &prog2.fragment).expect("valid");
    let pp_msl2 = emit_msl(&built2.prepass_fragment, (2, 4)).expect("prepass MSL");
    assert!(
        pp_msl2.contains("while(true)"),
        "unproven float loop itself must stay conservative:\n{pp_msl2}"
    );

    let u32_underflow_fsh = "\
#version 330 compatibility
uniform sampler2D tex;
uniform sampler2D shadowtex0;
in vec2 texCoord;
out vec4 outColor;
void main() {
    vec4 c = texture(tex, texCoord);
    if (c.a <= 0.5) discard;
    float acc = 0.0;
    for (uint i = 1u; i >= 1u; i -= 2u) {
        acc += texture(shadowtex0, vec2(float(i) * 0.1, 0.0)).r;
    }
    outColor = vec4(c.rgb + acc, c.a);
}
";
    let prog3 = translate_pair(SIMPLE_VSH, u32_underflow_fsh);
    let built3 = build_depth_prepass(&prog3.vertex, &prog3.fragment).expect("valid");
    let pp_msl3 = emit_msl(&built3.prepass_fragment, (2, 4)).expect("prepass MSL");
    assert!(
        pp_msl3.contains("while(true)"),
        "u32 descending step > bound loop must stay conservative:\n{pp_msl3}"
    );

    // By contrast, a proven finite counted int loop feeding only dead RGB is deleted completely.
    let finite_dead_fsh = "\
#version 120
uniform sampler2D tex;
uniform sampler2D shadowtex0;
varying vec2 texCoord;
void main() {
    vec4 c = texture2D(tex, texCoord);
    if (c.a <= 0.5) discard;
    float acc = 0.0;
    for (int i = 0; i < 8; i++) {
        acc += texture2D(shadowtex0, vec2(float(i) * 0.1, 0.0)).r;
    }
    gl_FragData[0] = vec4(c.rgb + acc, c.a);
}
";
    let prog4 = translate_pair(SIMPLE_VSH, finite_dead_fsh);
    let built4 = build_depth_prepass(&prog4.vertex, &prog4.fragment).expect("valid");
    let pp_msl4 = emit_msl(&built4.prepass_fragment, (2, 4)).expect("prepass MSL");
    assert!(
        !pp_msl4.contains("while(true)") && !pp_msl4.contains("shadowtex0"),
        "proven finite dead loop must be dropped:\n{pp_msl4}"
    );
}

#[test]
fn rejects_frag_depth_no_kill_early_depth_sample_mask_and_storage_writes() {
    let frag_depth = "\
#version 120
uniform sampler2D tex;
varying vec2 texCoord;
void main() {
    vec4 c = texture2D(tex, texCoord);
    if (c.a <= 0.5) discard;
    gl_FragDepth = 0.5;
    gl_FragData[0] = c;
}
";
    let prog = translate_pair(SIMPLE_VSH, frag_depth);
    assert!(build_depth_prepass(&prog.vertex, &prog.fragment).is_none());

    let no_kill = "\
#version 330 compatibility
uniform sampler2D tex;
in vec2 texCoord;
layout(location = 0) out vec4 outColor;
void main() {
    outColor = texture(tex, texCoord);
}
";
    let prog_no_kill = translate_pair(SIMPLE_VSH, no_kill);
    assert!(build_depth_prepass(&prog_no_kill.vertex, &prog_no_kill.fragment).is_none());

    // Direct Naga IR rejections: existing EarlyDepthTest, SampleMask output, writable storage.
    let base_fsh = "\
#version 120
uniform sampler2D tex;
varying vec2 texCoord;
void main() {
    vec4 c = texture2D(tex, texCoord);
    if (c.a <= 0.5) discard;
    gl_FragData[0] = c;
}
";
    let base = translate_pair(SIMPLE_VSH, base_fsh);
    assert!(build_depth_prepass(&base.vertex, &base.fragment).is_some());

    let mut with_early = base.fragment.clone();
    with_early.entry_points[0].early_depth_test = Some(naga::EarlyDepthTest::Force);
    assert!(build_depth_prepass(&base.vertex, &with_early).is_none());

    let mut with_mask = base.fragment.clone();
    let u32_ty = with_mask.types.insert(
        naga::Type {
            name: None,
            inner: naga::TypeInner::Scalar(naga::Scalar::U32),
        },
        naga::Span::default(),
    );
    let ep_fn = &mut with_mask.entry_points[0].function;
    let mask_val = ep_fn
        .expressions
        .append(naga::Expression::ZeroValue(u32_ty), naga::Span::default());
    ep_fn.result = Some(naga::FunctionResult {
        ty: u32_ty,
        binding: Some(naga::Binding::BuiltIn(naga::BuiltIn::SampleMask)),
    });
    for stmt in ep_fn.body.iter_mut() {
        if let naga::Statement::Return { value } = stmt {
            *value = Some(mask_val);
        }
    }
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&with_mask)
    .expect("SampleMask fixture must be valid Naga IR");
    assert!(build_depth_prepass(&base.vertex, &with_mask).is_none());

    let mut vs_storage = base.vertex.clone();
    vs_storage.global_variables.append(
        naga::GlobalVariable {
            name: Some("side_effect".into()),
            space: naga::AddressSpace::Storage {
                access: naga::StorageAccess::LOAD | naga::StorageAccess::STORE,
            },
            binding: Some(naga::ResourceBinding {
                group: 4,
                binding: 0,
            }),
            ty: vs_storage.types.insert(
                naga::Type {
                    name: None,
                    inner: naga::TypeInner::Scalar(naga::Scalar::U32),
                },
                naga::Span::default(),
            ),
            init: None,
            memory_decorations: naga::MemoryDecorations::empty(),
        },
        naga::Span::default(),
    );
    assert!(build_depth_prepass(&vs_storage, &base.fragment).is_none());
}

#[test]
fn dynamic_vector_indexing_preserves_source_components() {
    let fsh = "\
#version 330 compatibility
uniform sampler2D tex;
uniform sampler2D shadowtex0;
in vec2 texCoord;
out vec4 outColor;
void main() {
    vec4 s = vec4(0.0);
    vec4 d = vec4(0.0);
    s.x = texture(shadowtex0, texCoord).r;
    int i = int(texCoord.x * 4.0) & 3;
    int j = int(texCoord.y * 4.0) & 3;
    d[j] = s[i];
    if (d.a < 0.5) discard;
    outColor = texture(tex, texCoord);
}
";
    let prog = translate_pair(SIMPLE_VSH, fsh);
    let built = build_depth_prepass(&prog.vertex, &prog.fragment).expect("valid");
    let pp_msl = emit_msl(&built.prepass_fragment, (2, 4)).expect("prepass MSL");
    assert!(
        pp_msl.contains("shadowtex0"),
        "dynamic index s[i] -> d[j] must keep s.x write:\n{pp_msl}"
    );
}

#[test]
fn preserves_return_inside_retained_loop() {
    let fsh = "\
#version 120
uniform sampler2D tex;
varying vec2 texCoord;
void early_loop() {
    while (texCoord.x > 0.2) {
        return;
    }
}
void main() {
    vec4 c = texture2D(tex, texCoord);
    if (c.a <= 0.5) discard;
    early_loop();
    gl_FragData[0] = c;
}
";
    let prog = translate_pair(SIMPLE_VSH, fsh);
    let built = build_depth_prepass(&prog.vertex, &prog.fragment).expect("valid");
    let pp_msl = emit_msl(&built.prepass_fragment, (2, 4)).expect("prepass MSL");
    assert!(
        pp_msl.contains("return;"),
        "return inside retained while loop must not be stripped:\n{pp_msl}"
    );
}

#[test]
fn deeply_nested_switches_respect_analysis_budget() {
    let mut body = String::from("if (c.a <= 0.5) discard;\n");
    for level in 0..24 {
        body = format!(
            "switch (int(texCoord.x * {f}.0)) {{ case 0: {body} break; default: break; }}\n",
            f = level + 2
        );
    }
    let fsh = format!(
        "#version 330 compatibility\nuniform sampler2D tex;\nin vec2 texCoord;\nout vec4 outColor;\nvoid main() {{\nvec4 c = texture(tex, texCoord);\n{body}\noutColor = c;\n}}\n"
    );
    let prog = translate_pair(SIMPLE_VSH, &fsh);
    let start = std::time::Instant::now();
    let result = build_depth_prepass(&prog.vertex, &prog.fragment);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "analysis exceeded budget time: {:?}",
        start.elapsed()
    );
    assert!(
        result.is_none(),
        "24 nested switches should bail out via step budget"
    );
}

#[test]
fn preserves_return_inside_finite_loop_nested_in_live_loop() {
    // Round 2 regression: finite inner loop inside an enclosing live while loop must retain its
    // `return;` so the outer while loop cannot turn into an infinite loop.
    let fsh = r#"
#version 330 compatibility
uniform sampler2D tex;
in vec2 texCoord;
out vec4 outColor;
void exit_via_inner_for() {
    while (texCoord.x > 0.2) {
        for (int i = 0; i < 1; ++i) {
            return;
        }
    }
}
void main() {
    vec4 c = texture(tex, texCoord);
    if (c.a < 0.5) discard;
    exit_via_inner_for();
    outColor = c;
}
"#;
    let prog = translate_pair(SIMPLE_VSH, fsh);
    let built = build_depth_prepass(&prog.vertex, &prog.fragment).expect("slicable");
    let pp_msl = emit_msl(&built.prepass_fragment, (2, 4)).expect("prepass MSL");
    assert!(
        pp_msl.contains("return;"),
        "inner finite-loop return inside live while loop must stay:\n{pp_msl}"
    );
}

#[test]
fn real_packs_kill_slice_stats() {
    let Some(dir) = std::env::var_os("HORIZON_TEST_SHADER_PACKS") else {
        return;
    };
    let dir = Path::new(&dir);
    let opt_dir = std::env::var_os("HORIZON_TEST_SHADER_PACK_OPTS").map(std::path::PathBuf::from);
    let found = discover(dir);
    let mut checked = 0usize;
    let mut heavy_seen = false;
    let mut heavy_worth = 0usize;
    for f in found
        .iter()
        .filter(|f| f.problem.is_none() && f.name.ends_with(".zip"))
    {
        let Ok(mut pack) = Pack::open(&f.path) else {
            continue;
        };
        if let Some(opt_file) = opt_dir.as_ref().map(|d| d.join(format!("{}.txt", f.name)))
            && opt_file.is_file()
            && let Ok(txt) = std::fs::read_to_string(&opt_file)
        {
            let chosen = horizon_shaders::parse_chosen(&txt);
            pack = pack.with_chosen(chosen);
        }
        let mut macros = Macros::standard();
        macros.define_renderer(4);
        let (props, _) = read_properties(&pack, &mut macros);
        let inputs = horizon_shaders::GameInputs {
            terrain: Some(terrain_inputs()),
            terrain_one_pass: Some(terrain_inputs()),
            ..Default::default()
        };
        let folder = dimension_folder(&pack, 0);
        let post = load_post(&pack, &folder, &props, &macros, &inputs);
        for (slot, prog_opt) in [
            ("terrain", &post.terrain),
            ("terrain_cutout", &post.terrain_cutout),
        ] {
            let Some(pp) = prog_opt else { continue };
            let Some(prog) = &pp.program else { continue };
            checked += 1;
            match build_depth_prepass(&prog.vertex, &prog.fragment) {
                Some(built) => {
                    let msl_ok = emit_msl(&built.vertex, (2, 4)).is_ok()
                        && emit_msl(&built.prepass_fragment, (2, 4)).is_ok()
                        && emit_msl(&built.shaded_fragment, (2, 4)).is_ok();
                    let s = built.stats;
                    let pct = if s.full_weighted_ops > 0 {
                        (u64::from(s.sliced_weighted_ops) * 100) / u64::from(s.full_weighted_ops)
                    } else {
                        100
                    };
                    let heavy = s.full_texture_ops >= 30 || s.full_weighted_ops >= 2000;
                    if heavy {
                        heavy_seen = true;
                        if s.worth_prepass() {
                            heavy_worth += 1;
                        }
                    }
                    println!(
                        "PACK {} [{}={}] tex: {} -> {}  weighted: {} -> {} ({}%)  worth={} msl_ok={}",
                        f.name,
                        slot,
                        pp.name,
                        s.full_texture_ops,
                        s.sliced_texture_ops,
                        s.full_weighted_ops,
                        s.sliced_weighted_ops,
                        pct,
                        s.worth_prepass(),
                        msl_ok,
                    );
                    assert!(msl_ok, "MSL failed for {} {}", f.name, pp.name);
                }
                None => {
                    println!(
                        "PACK {} [{}={}] -> None (ineligible / no kill)",
                        f.name, slot, pp.name
                    );
                }
            }
        }
    }
    assert!(checked > 0, "expected real shader packs in {dir:?}");
    if heavy_seen {
        assert!(
            heavy_worth > 0,
            "expected at least one worthwhile heavy real-pack slice in {dir:?}"
        );
    }
}
