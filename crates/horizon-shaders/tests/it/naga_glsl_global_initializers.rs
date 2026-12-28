//! A global may be initialized from the stage's inputs, uniforms and other globals (GLSL 4.60,
//! 4.3): in file order, before `main`. Hypixel's Ravengard finds a glyph's corners so (#30331).

use naga::{Expression, Statement};

#[test]
fn globals_read_inputs_and_earlier_globals_before_main() {
    let source = "#version 450\nlayout(location = 0) in vec2 uv;\n\
         layout(set = 0, binding = 0) uniform Block { vec2 scale; };\n\
         const float half_ = 0.5;\nfloat fixed_ = half_ * 2.0;\n\
         vec2 inside = fract(uv * scale);\nint right = int(inside.x > half_), left = 1 - right;\n\
         void main() { gl_Position = vec4(inside, float(left), fixed_); }\n";
    let options = naga::front::glsl::Options::from(naga::ShaderStage::Vertex);
    let module = horizon_shaders::parse_glsl(&options, source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
    let entry = &module.entry_points[0].function;
    let steps: Vec<&str> = entry
        .body
        .iter()
        .filter_map(|statement| match statement {
            Statement::Store { pointer, .. } => match entry.expressions[*pointer] {
                Expression::GlobalVariable(global) => {
                    module.global_variables[global].name.as_deref()
                }
                _ => None,
            },
            Statement::Call { function, .. } => module.functions[*function].name.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(steps, ["uv", "inside", "right", "left", "main"]);
    let constant = (module.global_variables.iter())
        .find(|(_, global)| global.name.as_deref() == Some("fixed_"))
        .unwrap();
    assert!(constant.1.init.is_some(), "a constant stays the module's");
}
