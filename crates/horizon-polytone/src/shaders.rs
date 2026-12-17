//! Core shader uniforms (public Polytone wiki, Shaders / Extra Shader Uniforms and
//! Expression Uniforms on Any Shader). Unlike post chains, the file *is* the uniform map.
use crate::expr::Program;
use std::collections::BTreeMap;

pub fn modifiers(source: &str) -> Result<BTreeMap<String, Program>, serde_json::Error> {
    let entries: BTreeMap<String, serde_json::Value> = serde_json::from_str(source)?;
    Ok(entries
        .into_iter()
        .filter_map(|(name, value)| {
            let expression = match value {
                serde_json::Value::String(text) => text,
                serde_json::Value::Bool(_) | serde_json::Value::Number(_) => value.to_string(),
                _ => return None,
            };
            match Program::compile(&expression) {
                Ok(program) => Some((name, program)),
                Err(error) => {
                    log::warn!("shader modifier {name}: {error}");
                    None
                }
            }
        })
        .collect())
}

/// The 26.3 projection uses device depth in 0..1. Undo projection and view in reverse order.
pub const GLOBALS: &str = "#ifndef POLYTONE_GLOBALS_GLSL
#define POLYTONE_GLOBALS_GLSL
layout(std140) uniform PolyGlobals {
    mat4 PolyProjMat;
    mat4 PolyModelViewMat;
    float PolySunAngle;
    float PolyDayTime;
    float PolyDeltaTime;
    ivec3 PolyPlayerBlockPos;
    vec3 PolyPlayerOffset;
};
vec3 polyPlayerPos() {
    return vec3(PolyPlayerBlockPos) - PolyPlayerOffset;
}
vec3 polyPositionFromDepth(vec2 uv, float depth) {
    vec4 p = inverse(PolyProjMat * PolyModelViewMat) * vec4(uv * 2.0 - 1.0, depth, 1.0);
    return p.xyz / p.w;
}
#endif
";
