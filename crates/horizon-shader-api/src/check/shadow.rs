//! Check the pack function independently of the terrain vertex or displacement module.
use super::{
    Capabilities, MAX_EXPRESSIONS, ValidationFlags, Validator, identifiers, translate_backends,
};

const INPUT: &str = "
struct ShadowInput {
    sprite: vec4<f32>,
    tint: vec3<f32>,
    uv: vec2<f32>,
    material: u32,
    translucent: bool,
    fluid: bool,
    covered: bool,
    transmission: vec4<f32>,
}
";

// The caller provides the actual sampled inputs. A fragment entry checks the call, return
// type, discard and backend restrictions even when the player's shadow option is off.
const ENTRY: &str = "
@fragment fn horizon_test(@location(0) sprite: vec4<f32>) -> @location(0) vec4<f32> {
    return shadow(ShadowInput(sprite, sprite.rgb, sprite.xy, 0u, true, false, true, sprite));
}
";

pub(super) fn checked(source: &str) -> Result<String, String> {
    let text = format!("{INPUT}{source}\n{ENTRY}");
    let module = naga::front::wgsl::parse_str(&text).map_err(|e| e.emit_to_string(&text))?;
    if module.entry_points.len() != 1
        || !module.global_variables.is_empty()
        || !module.overrides.is_empty()
        || !module.constants.is_empty()
        || module.functions.len() != 1
        || super::names(&module)
            .iter()
            .any(|n| n != "ShadowInput" && n != "shadow")
    {
        return Err(
            "a shadow file declares only fn shadow(input: ShadowInput) -> vec4<f32>".into(),
        );
    }
    if module
        .functions
        .iter()
        .any(|(_, f)| f.expressions.len() > MAX_EXPRESSIONS)
    {
        return Err(format!("shadow exceeds {MAX_EXPRESSIONS} expressions"));
    }
    let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .map_err(|e| e.emit_to_string(&text))?;
    translate_backends(&module, &info)?;
    // Keep the two stage names private when joined to the vertex or material source.
    let original = format!("{INPUT}{source}\n");
    let mut joined = String::with_capacity(original.len());
    let mut start = 0;
    for (at, name) in identifiers(&original) {
        // An alias of a named input can disappear from Naga's types but survive in
        // the source joined to the engine's Frame declaration.
        if name == "alias" {
            return Err("a shadow file cannot declare aliases".into());
        }
        if name.starts_with("horizon_") {
            return Err("names starting with horizon_ are Horizon's".into());
        }
        if matches!(name, "shadow" | "ShadowInput") {
            joined.push_str(&original[start..at]);
            joined.push_str("horizon_caster_");
            start = at;
        }
    }
    joined.push_str(&original[start..]);
    Ok(joined)
}
