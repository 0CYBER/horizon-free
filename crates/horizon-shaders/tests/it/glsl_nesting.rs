//! How deep a shader pack's GLSL may nest (`horizon_shaders::GLSL_NESTING_LIMIT`), parsed as the
//! game parses it (`horizon_shaders::parse_glsl`), and what the deepest module it lets through
//! costs the validator and the backends after it.

use horizon_shaders::{GLSL_NESTING_LIMIT, parse_glsl};
use naga::front::glsl::{ErrorKind, Options, ParseErrors};

fn fragment(globals: &str, body: &str) -> String {
    format!(
        "#version 450\nlayout(location = 0) out vec4 color;\n{globals}\nvoid main() {{\n{body}\n}}\n"
    )
}

fn parse(body: &str) -> Result<naga::Module, ParseErrors> {
    parse_source(&fragment("", body))
}

fn parse_source(source: &str) -> Result<naga::Module, ParseErrors> {
    parse_glsl(&Options::from(naga::ShaderStage::Fragment), source)
}

fn nested_too_deeply(result: Result<naga::Module, ParseErrors>) -> bool {
    result.is_err_and(|e| {
        (e.errors.iter()).any(|e| matches!(e.kind, ErrorKind::NestingLimitExceeded))
    })
}

/// A material chain as packs write it: `if` blocks in `if` blocks, an `else if` chain in the
/// innermost, and calls in calls in its last branch. Complementary's terrain programs nest 34
/// steps deep, and every block and `else if` is one; naga's default of 32 refused their terrain
/// program, and terrain was drawn without it.
#[test]
fn a_pack_s_material_chain_parses() {
    let mut body = String::from(
        "float mat = gl_FragCoord.x;\nfloat emission = gl_FragCoord.y;\nvec3 recolor = vec3(0.0);\n",
    );
    let blocks = 12;
    for i in 0..blocks {
        body += &format!("if (mat < {}.0) {{\n", 100_000 - i * 1000);
    }
    body += "if (mat < 1.0) { recolor = vec3(1.0); }\n";
    for i in 1..12 {
        body += &format!("else if (mat < {i}.5) {{ recolor = vec3({i}.0); }}\n");
    }
    body += "else { recolor = vec3(clamp(sqrt(sqrt(sqrt(smoothstep(0.0, 1.0, emission * 0.28)))), \
             0.12, 0.4) * 1.3) * vec3(0.25, vec2(0.175)); }\n";
    body += &"}\n".repeat(blocks);
    body += "color = vec4(recolor, 1.0);";
    parse(&body).unwrap_or_else(|e| panic!("{e:?}"));
}

/// Calls in calls and a long `+` chain (lowered as deep as it is long) parse up to the limit,
/// and are a diagnostic one step past it.
#[test]
fn nesting_parses_up_to_the_limit_and_not_past_it() {
    let limit = usize::from(GLSL_NESTING_LIMIT);
    // `main`'s statement and the assignment's value take a step each besides the nesting.
    for (name, at) in [
        ("calls", &calls as &dyn Fn(usize) -> String),
        ("chain", &chain),
    ] {
        parse(&at(limit - 2)).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(nested_too_deeply(parse(&at(limit - 1))), "{name}");
    }
}

/// Each array dimension is a step: the type is as deep as its rank, and entry-point inputs and
/// outputs are flattened by walking it.
#[test]
fn each_array_dimension_is_a_step() {
    let limit = usize::from(GLSL_NESTING_LIMIT);
    let array = |rank: usize| fragment(&array_global(rank), "color = vec4(1.0);");
    parse_source(&array(limit)).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(nested_too_deeply(parse_source(&array(limit + 1))));
}

#[test]
fn a_source_nested_far_past_the_limit_is_a_diagnostic() {
    let n = 100_000;
    let parens = format!("color = vec4({}1.0{});", "(".repeat(n), ")".repeat(n));
    assert!(nested_too_deeply(parse(&parens)));
}

fn calls(n: usize) -> String {
    let (open, close) = ("abs(".repeat(n), ")".repeat(n));
    format!("float x = {open}1.0{close};\ncolor = vec4(x);")
}

fn chain(n: usize) -> String {
    format!("float x = 1.0{};\ncolor = vec4(x);", " + 1.0".repeat(n))
}

fn array_global(rank: usize) -> String {
    format!("float values{};", "[1]".repeat(rank))
}

/// The deepest module of each shape the limit lets through validates on `on_glsl_stack`, where
/// the game validates it, and is written by each backend wgpu uses (SPIR-V, HLSL, GLSL, MSL) on a
/// 2 MiB stack, a spawned thread's default, in a debug build too: the backends run on the
/// caller's thread and recurse per level of the module. Measured on Windows, a debug build's
/// writers take up to 1.5 MiB at the limit (nested `if`s, loops, array rank), an optimized
/// build's 128 KiB.
#[test]
fn the_deepest_modules_validate_and_write_on_a_2_mib_stack() {
    let ifs = |n: usize| {
        format!(
            "float x = 0.0;\n{}x = 1.0;\n{}color = vec4(x);",
            "if (gl_FragCoord.x > 0.0) {\n".repeat(n),
            "}\n".repeat(n)
        )
    };
    let else_ifs = |n: usize| {
        let mut body = String::from("float x = 0.0;\nif (gl_FragCoord.x < 0.5) { x = 0.5; }\n");
        for i in 1..n {
            body += &format!("else if (gl_FragCoord.x < {i}.5) {{ x = {i}.0; }}\n");
        }
        body + "color = vec4(x);"
    };
    let loops = |n: usize| {
        format!(
            "float x = 0.0;\n{}x += 1.0;\n{}color = vec4(x);",
            "for (int i = 0; i < 2; i++) {\n".repeat(n),
            "}\n".repeat(n)
        )
    };
    let array = |n: usize| {
        let index = "[0]".repeat(n);
        fragment(&array_global(n), &format!("color = vec4(values{index});"))
    };
    let in_main = |shape: fn(usize) -> String| move |n| fragment("", &shape(n));
    let shapes: [(&str, Box<dyn Fn(usize) -> String>); 6] = [
        ("calls", Box::new(in_main(calls))),
        ("chain", Box::new(in_main(chain))),
        ("ifs", Box::new(move |n| fragment("", &ifs(n)))),
        ("else ifs", Box::new(move |n| fragment("", &else_ifs(n)))),
        ("loops", Box::new(move |n| fragment("", &loops(n)))),
        ("array", Box::new(array)),
    ];
    for (name, shape) in &shapes {
        // The deepest of the shape that parses: one level more is refused for its nesting.
        let mut n = 1;
        let mut deepest = parse_source(&shape(n)).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        loop {
            match parse_source(&shape(n + 1)) {
                Ok(module) => (deepest, n) = (module, n + 1),
                Err(e) => {
                    assert!(nested_too_deeply(Err(e)), "{name} at {}", n + 1);
                    break;
                }
            }
        }
        println!("{name}: {n} levels");
        // Validated where the game validates it, then written on the smaller stack.
        let info = horizon_shaders::on_glsl_stack(|| {
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&deepest)
            .expect("validates")
        })
        .unwrap();
        // And again where wgpu does: on the thread that creates the shader module.
        let again = deepest.clone();
        horizon_shaders::spawn_on_glsl_stack("revalidate", move || {
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&again)
            .expect("validates again")
        })
        .unwrap()
        .join()
        .unwrap_or_else(|_| panic!("{name} again"));
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || write_with_every_backend(&deepest, &info))
            .unwrap()
            .join()
            .unwrap_or_else(|_| panic!("{name}"));
    }
}

fn write_with_every_backend(module: &naga::Module, info: &naga::valid::ModuleInfo) {
    use naga::back::{glsl, hlsl, msl, spv};
    let entry = &module.entry_points[0];
    let (stage, point) = (entry.stage, entry.name.clone());
    let spv_pipeline = spv::PipelineOptions {
        shader_stage: stage,
        entry_point: point.clone(),
    };
    spv::write_vec(module, info, &spv::Options::default(), Some(&spv_pipeline)).expect("spv");
    let hlsl_options = hlsl::Options {
        shader_model: hlsl::ShaderModel::V6_0,
        fake_missing_bindings: true,
        ..Default::default()
    };
    let hlsl_pipeline = hlsl::PipelineOptions {
        entry_point: Some((stage, point.clone())),
        multisampled: false,
    };
    let mut out = String::new();
    hlsl::Writer::new(&mut out, &hlsl_options, &hlsl_pipeline)
        .write(module, info, None)
        .expect("hlsl");
    let glsl_options = glsl::Options {
        version: glsl::Version::Desktop(430),
        ..Default::default()
    };
    let glsl_pipeline = glsl::PipelineOptions {
        shader_stage: stage,
        entry_point: point,
        multiview: None,
    };
    let mut out = String::new();
    glsl::Writer::new(
        &mut out,
        module,
        info,
        &glsl_options,
        &glsl_pipeline,
        naga::proc::BoundsCheckPolicies::default(),
    )
    .and_then(|mut w| w.write().map(drop))
    .expect("glsl");
    let msl_options = msl::Options {
        lang_version: (2, 4),
        fake_missing_bindings: true,
        ..Default::default()
    };
    msl::write_string(module, info, &msl_options, &msl::PipelineOptions::default()).expect("msl");
}
