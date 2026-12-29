//! Declarative shader-pack bindings from mod-registered `RenderPipeline`s.

use super::{Blend, Group, Loader, PostProgram, blend};
use crate::{GbuffersInputs, Properties, Target, translate_gbuffers};

/// Where in a shader pack's frame a bound mod pipeline runs, ordered in frame execution order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModPassSlot {
    Shadow,
    AfterSky,
    AfterOpaqueGbuffers,
    AfterTranslucentGbuffers,
    AfterWeather,
}

/// Request from a registered mod `RenderPipeline`'s `PackBinding` to resolve and compile a
/// shader-pack program for that pipeline.
#[derive(Clone, Debug)]
pub struct ModProgramRequest {
    pub pipeline_slot: usize,
    pub id: String,
    pub programs: Vec<String>,
    pub slot: ModPassSlot,
    pub defines: Vec<(String, String)>,
    pub depth_target_id: Option<String>,
    pub depth_sampler: Option<String>,
    pub write_depth: bool,
    pub through_walls: bool,
    /// OpenGL polygon offset (factor, units); absent inherits the pack program's offset.
    pub depth_bias: Option<(f32, i32)>,
    pub uniforms: Vec<(String, Option<String>)>,
    pub glsl_declarations: Option<String>,
    pub glsl_vertex_body: Option<String>,
    pub default_blend: Option<Blend>,
}

/// A compiled shader-pack program resolved for a mod `RenderPipeline`.
#[derive(Clone)]
pub struct ModPostProgram {
    pub pipeline_slot: usize,
    pub id: String,
    pub slot: ModPassSlot,
    pub program: PostProgram,
    pub depth_target_id: Option<String>,
    pub depth_sampler: Option<String>,
    pub write_depth: bool,
    pub through_walls: bool,
    /// OpenGL polygon offset (factor, units); absent inherits the pack program's offset.
    pub depth_bias: Option<(f32, i32)>,
}

pub(super) fn load_mod_programs(
    loader: &mut Loader<'_>,
    properties: &Properties,
    requests: &[ModProgramRequest],
) -> Vec<ModPostProgram> {
    let mut mod_programs = Vec::new();
    for req in requests {
        if req.programs.is_empty() {
            continue;
        }
        let mut declarations = String::from(
            "layout(location = 0) in vec3 hz_mod_pos;\n\
             layout(location = 1) in vec2 hz_mod_uv;\n\
             layout(location = 2) in vec4 hz_mod_color;\n",
        );
        if let Some(extra) = &req.glsl_declarations {
            declarations.push_str(extra);
            declarations.push('\n');
        }
        let mut body = String::from(
            "hz_Vertex = vec4(hz_mod_pos, 1.0);\n\
             hz_Color = hz_mod_color;\n\
             hz_MultiTexCoord0 = vec4(hz_mod_uv, 0.0, 1.0);\n\
             hz_MultiTexCoord1 = vec4(240.0, 240.0, 0.0, 1.0);\n\
             hz_Normal = vec3(0.0, 1.0, 0.0);\n",
        );
        if let Some(extra) = &req.glsl_vertex_body {
            body.push_str(extra);
            body.push('\n');
        }
        let mod_inputs = GbuffersInputs {
            declarations,
            body,
            ..Default::default()
        };
        let group = match req.slot {
            ModPassSlot::Shadow => Group::Shadow,
            ModPassSlot::AfterTranslucentGbuffers | ModPassSlot::AfterWeather => Group::Translucent,
            ModPassSlot::AfterSky | ModPassSlot::AfterOpaqueGbuffers => Group::Gbuffers,
        };
        let loaded = req.programs.iter().find_map(|name| {
            let key = properties.get(&format!("alphaTest.{name}"));
            let test = key.and_then(|v| crate::AlphaTest::parse(v.trim()));
            let mut per_prog = mod_inputs.clone();
            if let Some(test) = test {
                per_prog.alpha_test = test;
            }
            loader.load(name.clone(), group, |v, f| {
                translate_gbuffers(v, f, Target::Buffers, &per_prog)
            })
        });
        if let Some(mut program) = loaded {
            program.blend = blend(properties, &program.name).unwrap_or(req.default_blend);
            mod_programs.push(ModPostProgram {
                pipeline_slot: req.pipeline_slot,
                id: req.id.clone(),
                slot: req.slot,
                program,
                depth_target_id: req.depth_target_id.clone(),
                depth_sampler: req.depth_sampler.clone(),
                write_depth: req.write_depth,
                through_walls: req.through_walls,
                depth_bias: req.depth_bias,
            });
        }
    }
    mod_programs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameInputs, Macros, Pack, load_post};

    #[test]
    fn mod_pack_binding_resolves_fallback_chain_defines_uniforms_and_aux_depth() {
        let vsh = "#version 120\n\
            #ifdef MOD_PACK_ENABLED\n\
            varying vec4 modColor;\n\
            void main() {\n\
                gl_Position = ftransform();\n\
                modColor = gl_Color;\n\
            }\n\
            #else\n\
            void main() { gl_Position = vec4(0.0); }\n\
            #endif\n";
        let fsh = "#version 120\n\
            uniform float modCustomTime;\n\
            uniform float prevModCustomTime;\n\
            uniform sampler2D modAuxDepth;\n\
            varying vec4 modColor;\n\
            void main() {\n\
                float d = texture2D(modAuxDepth, vec2(0.5)).r;\n\
                gl_FragData[0] = vec4(modColor.rgb * (modCustomTime - prevModCustomTime + d), 1.0);\n\
            }\n";
        let files = [
            ("shaders/gbuffers_mod_fallback.vsh", vsh),
            ("shaders/gbuffers_mod_fallback.fsh", fsh),
        ];
        let pack =
            Pack::from_zip_bytes("mod-binding-test", crate::pack::tests::zip(&files)).unwrap();
        let mut macros = Macros::standard();
        let (properties, _) = crate::read_properties(&pack, &mut macros);
        let inputs = GameInputs {
            mod_programs: vec![ModProgramRequest {
                pipeline_slot: 3,
                id: "mymod:custom".into(),
                programs: vec![
                    "gbuffers_mod_missing".into(),
                    "gbuffers_mod_fallback".into(),
                ],
                slot: ModPassSlot::AfterOpaqueGbuffers,
                defines: vec![("MOD_PACK_ENABLED".into(), "1".into())],
                depth_target_id: Some("mymod_aux".into()),
                depth_sampler: Some("modAuxDepth".into()),
                write_depth: true,
                through_walls: false,
                depth_bias: None,
                uniforms: vec![("modCustomTime".into(), Some("prevModCustomTime".into()))],
                glsl_declarations: None,
                glsl_vertex_body: None,
                default_blend: None,
            }],
            ..Default::default()
        };
        let post = load_post(&pack, "", &properties, &macros, &inputs);
        assert_eq!(post.mod_programs.len(), 1, "notes: {:?}", post.notes);
        assert_eq!(post.mod_programs[0].pipeline_slot, 3);
        assert_eq!(post.mod_programs[0].program.name, "gbuffers_mod_fallback");
        assert_eq!(
            post.mod_depth_samplers,
            vec![("modAuxDepth".into(), "mymod_aux".into())]
        );
        assert_eq!(
            post.mod_uniform_previous,
            vec![("prevModCustomTime".into(), "modCustomTime".into())]
        );
        let iface = &post.mod_programs[0]
            .program
            .program
            .as_ref()
            .unwrap()
            .interface;
        assert!(iface.uniforms.iter().any(|u| u.name == "modCustomTime"));
        assert!(iface.uniforms.iter().any(|u| u.name == "prevModCustomTime"));
        assert!(iface.samplers.iter().any(|s| s.name == "modAuxDepth"));
    }

    #[test]
    fn conflicting_previous_uniform_mappings_are_dropped_with_a_note() {
        let files = [(
            "shaders/gbuffers_terrain.fsh",
            "#version 120\nvoid main() { gl_FragData[0] = vec4(1.0); }\n",
        )];
        let pack = Pack::from_zip_bytes("mod-prev-conflict-test", crate::pack::tests::zip(&files))
            .unwrap();
        let mut macros = Macros::standard();
        let (properties, _) = crate::read_properties(&pack, &mut macros);
        let request = |slot: usize, uniforms: Vec<(String, Option<String>)>| ModProgramRequest {
            pipeline_slot: slot,
            id: format!("mymod:p{slot}"),
            programs: Vec::new(),
            slot: ModPassSlot::AfterOpaqueGbuffers,
            defines: Vec::new(),
            depth_target_id: None,
            depth_sampler: None,
            write_depth: false,
            through_walls: false,
            depth_bias: None,
            uniforms,
            glsl_declarations: None,
            glsl_vertex_body: None,
            default_blend: None,
        };
        // Identical repeated mappings stay tracked once.
        let shared = load_post(
            &pack,
            "",
            &properties,
            &macros,
            &GameInputs {
                mod_programs: vec![
                    request(0, vec![("timeA".into(), Some("prevTime".into()))]),
                    request(1, vec![("timeA".into(), Some("prevTime".into()))]),
                ],
                ..Default::default()
            },
        );
        assert_eq!(
            shared.mod_uniform_previous,
            vec![("prevTime".into(), "timeA".into())]
        );
        // The same previous name bound to two different currents is dropped for both,
        // with a note, instead of silently keeping the first.
        let conflicted = load_post(
            &pack,
            "",
            &properties,
            &macros,
            &GameInputs {
                mod_programs: vec![
                    request(0, vec![("timeA".into(), Some("prevTime".into()))]),
                    request(1, vec![("timeB".into(), Some("prevTime".into()))]),
                    request(2, vec![("timeA".into(), Some("prevTime".into()))]),
                ],
                ..Default::default()
            },
        );
        assert!(
            conflicted.mod_uniform_previous.is_empty(),
            "{:?}",
            conflicted.mod_uniform_previous
        );
        assert!(
            conflicted
                .notes
                .iter()
                .any(|n| n.contains("prevTime") && n.contains("timeA") && n.contains("timeB")),
            "{:?}",
            conflicted.notes
        );
    }

    #[test]
    fn conflicting_defines_are_dropped_with_a_note() {
        let vsh = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
        let fsh = "#version 120\n\
            #ifdef FEATURE\n\
            uniform float definedFlag;\n\
            void main() { gl_FragData[0] = vec4(definedFlag, 0.0, 0.0, 1.0); }\n\
            #else\n\
            void main() { gl_FragData[0] = vec4(1.0); }\n\
            #endif\n";
        let files = [
            ("shaders/gbuffers_terrain.vsh", vsh),
            ("shaders/gbuffers_terrain.fsh", fsh),
        ];
        let pack =
            Pack::from_zip_bytes("mod-define-conflict-test", crate::pack::tests::zip(&files))
                .unwrap();
        let mut macros = Macros::standard();
        let (properties, _) = crate::read_properties(&pack, &mut macros);
        let request = |slot: usize, defines: Vec<(String, String)>| ModProgramRequest {
            pipeline_slot: slot,
            id: format!("mymod:d{slot}"),
            programs: vec!["gbuffers_terrain".into()],
            slot: ModPassSlot::AfterOpaqueGbuffers,
            defines,
            depth_target_id: None,
            depth_sampler: None,
            write_depth: false,
            through_walls: false,
            depth_bias: None,
            uniforms: Vec::new(),
            glsl_declarations: None,
            glsl_vertex_body: None,
            default_blend: None,
        };
        let identical = load_post(
            &pack,
            "",
            &properties,
            &macros,
            &GameInputs {
                mod_programs: vec![
                    request(0, vec![("FEATURE".into(), "1".into())]),
                    request(1, vec![("FEATURE".into(), "1".into())]),
                ],
                ..Default::default()
            },
        );
        let iface = &identical.mod_programs[0]
            .program
            .program
            .as_ref()
            .unwrap()
            .interface;
        assert!(iface.uniforms.iter().any(|u| u.name == "definedFlag"));
        assert!(!identical.notes.iter().any(|n| n.contains("FEATURE")));

        let conflicted = load_post(
            &pack,
            "",
            &properties,
            &macros,
            &GameInputs {
                mod_programs: vec![
                    request(0, vec![("FEATURE".into(), "1".into())]),
                    request(1, vec![("FEATURE".into(), "2".into())]),
                    request(2, vec![("FEATURE".into(), "1".into())]),
                ],
                ..Default::default()
            },
        );
        let iface = &conflicted.mod_programs[0]
            .program
            .program
            .as_ref()
            .unwrap()
            .interface;
        assert!(!iface.uniforms.iter().any(|u| u.name == "definedFlag"));
        assert!(
            conflicted
                .notes
                .iter()
                .any(|n| n.contains("FEATURE") && n.contains("`1`") && n.contains("`2`")),
            "{:?}",
            conflicted.notes
        );
    }
}
