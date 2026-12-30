//! Check the pack function independently of the terrain vertex or displacement module.
use super::{Capabilities, MAX_EXPRESSIONS, PackOption, ValidationFlags, Validator};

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
    time: f32,
}
";

// The caller provides the actual sampled inputs. A fragment entry checks the call, return
// type, discard and backend restrictions even when the player's shadow option is off.
const ENTRY: &str = "
@fragment fn horizon_test(@location(0) sprite: vec4<f32>) -> @location(0) vec4<f32> {
    return shadow(ShadowInput(sprite, sprite.rgb, sprite.xy, 0u, true, false, true, sprite, 0.0));
}
";

pub(super) fn checked(
    source: &str,
    count: u32,
    options: &[PackOption],
) -> Result<(String, Vec<String>), String> {
    let mut output = String::new();
    let mut entry = ENTRY.to_owned();
    if count > 0 {
        output.push_str("struct ShadowOutput { @location(0) transmission: vec4<f32>,");
        for index in 0..count {
            output.push_str(&format!(
                "@location({}) extra_{index}: vec4<f32>,",
                index + 1
            ));
        }
        output.push_str("}\n");
        entry = entry.replace("@location(0) vec4<f32>", "ShadowOutput");
    }
    let text = format!("{output}{INPUT}{source}\n{entry}");
    let module = naga::front::wgsl::parse_str(&text).map_err(|e| e.emit_to_string(&text))?;
    // Check before lowering can fold a zero constructor into a constant.
    for (at, name) in crate::stages::scan_identifiers(source, false) {
        if name == "ShadowInput"
            && source[crate::stages::skip_trivia(source, at + name.len())..].starts_with('(')
        {
            return Err(
                "ShadowInput is Horizon's and may gain fields; read it, don't construct it".into(),
            );
        }
    }
    if module.entry_points.len() != 1
        || !module.global_variables.is_empty()
        || module.overrides.iter().any(|(_, o)| o.id.is_some())
        || !module.constants.is_empty()
        || module.types.iter().any(|(_, t)| {
            t.name
                .as_deref()
                .is_some_and(|n| n != "ShadowInput" && !(count > 0 && n == "ShadowOutput"))
        })
    {
        return Err("a shadow file may only add functions and named option overrides".into());
    }
    if super::cost(&module).0 > MAX_EXPRESSIONS {
        return Err(format!("shadow exceeds {MAX_EXPRESSIONS} expressions"));
    }
    let declared = module
        .overrides
        .iter()
        .filter_map(|(_, o)| o.name.clone())
        .collect::<Vec<_>>();
    if let Some(problem) = super::options(&module, options, "shadow")
        .into_iter()
        .next()
    {
        return Err(problem.message);
    }
    if declared
        .iter()
        .any(|id| !options.iter().any(|opt| &opt.id == id))
    {
        return Err("shadow overrides must name pack options".into());
    }
    let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .map_err(|e| e.emit_to_string(&text))?;
    if let Some(problem) = super::translate(&module, &info, false, options, "shadow", (2, 2))
        .into_iter()
        .next()
    {
        return Err(problem.message);
    }
    // Vertex and caster helpers and options may have identical names.
    let names = super::names(&module);
    let original = format!("{output}{INPUT}{source}\n");
    let mut joined = String::with_capacity(original.len());
    let mut start = 0;
    for (at, name) in crate::stages::scan_identifiers(&original, false) {
        // An alias of a named input can disappear from Naga's types but survive in
        // the source joined to the engine's Frame declaration.
        if name == "alias" {
            return Err("a shadow file cannot declare aliases".into());
        }
        if name.starts_with("horizon_") {
            return Err("names starting with horizon_ are Horizon's".into());
        }
        if (at >= output.len() + INPUT.len() || matches!(name, "ShadowInput" | "ShadowOutput"))
            && names.contains(name)
        {
            joined.push_str(&original[start..at]);
            joined.push_str("horizon_caster_");
            start = at;
        }
    }
    joined.push_str(&original[start..]);
    Ok((joined, declared))
}
