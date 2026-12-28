use super::*;

/// The composed shader's resource bindings as naga reads them: group, binding, name and
/// address space.
fn bindings(shader: &str) -> Vec<(u32, u32, String, naga::AddressSpace)> {
    let module = naga::front::wgsl::parse_str(shader).unwrap();
    module
        .global_variables
        .iter()
        .filter_map(|(_, global)| {
            let at = global.binding.as_ref()?;
            Some((at.group, at.binding, global.name.clone()?, global.space))
        })
        .collect()
}

/// Whether the composed shader binds anything in `group`.
fn binds_group(shader: &str, group: u32) -> bool {
    bindings(shader).iter().any(|(g, ..)| *g == group)
}

/// Whether the composed shader's fragment stage writes the fragment's depth.
fn writes_frag_depth(shader: &str) -> bool {
    let module = naga::front::wgsl::parse_str(shader).unwrap();
    let frag_depth = |binding: &Option<naga::Binding>| {
        matches!(
            binding,
            Some(naga::Binding::BuiltIn(naga::BuiltIn::FragDepth))
        )
    };
    module
        .entry_points
        .iter()
        .filter(|entry| entry.stage == naga::ShaderStage::Fragment)
        .filter_map(|entry| entry.function.result.as_ref())
        .any(|result| {
            frag_depth(&result.binding)
                || matches!(&module.types[result.ty].inner,
                    naga::TypeInner::Struct { members, .. }
                        if members.iter().any(|m| frag_depth(&m.binding)))
        })
}

/// Whether the composed shader binds `name` at `group` and `binding`.
fn binds(shader: &str, group: u32, binding: u32, name: &str) -> bool {
    bindings(shader)
        .iter()
        .any(|(g, b, n, _)| (*g, *b, n.as_str()) == (group, binding, name))
}

#[test]
fn fragment_cannot_read_vertex_uniform() {
    assert!(compose("fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return horizon_pipeline_view * input.color; }").unwrap_err().contains("horizon_pipeline_view"));
}

#[test]
fn overrides_without_defaults_are_refused() {
    assert!(compose("override strength: f32; fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return input.color * strength; }").unwrap_err().contains("override"));
}

const GLOW: &str = "\
fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return vec4<f32>(input.color.rgb * (1.0 + sin(frame.time)), input.color.a * input.uv.y);
}
";

fn pipeline(id: &str, fragment: &str) -> RenderPipeline {
    RenderPipeline::new(
        Identifier::parse(id).unwrap(),
        Identifier::parse(fragment).unwrap(),
        PipelineBlend::Additive,
        WorldDepth::ThroughWalls,
    )
}
fn id(text: &str) -> Identifier {
    Identifier::parse(text).unwrap()
}

#[test]
fn a_file_with_the_function_composes_into_a_shader_with_both_entry_points() {
    let shader = compose(GLOW).unwrap();
    let module = naga::front::wgsl::parse_str(&shader).unwrap();
    let entries: Vec<_> = module
        .entry_points
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(entries, [VERTEX_ENTRY, FRAGMENT_ENTRY]);
}

#[test]
fn a_refused_file_says_what_is_wrong_and_where() {
    let refused = |text: &str| compose(text).unwrap_err();
    assert!(refused("").starts_with("no function `pipeline_fragment`"));
    assert!(
        refused("fn pipeline_fragment(uv: vec2<f32>) -> vec4<f32> { return vec4<f32>(1.0); }")
            .contains("another signature")
    );
    assert!(
        refused(
            "fn pipeline_fragment(input: PipelineInput) -> vec3<f32> { return input.position; }"
        )
        .contains("another signature")
    );
    // A syntax error is reported on the file's own line, not the composed shader's.
    let broken = "// a comment\nfn pipeline_fragment(input: PipelineInput) -> vec4<f32> {\n    return vec4<f32>(1.0)\n}\n";
    let message = refused(broken);
    assert!(
        message.starts_with("line 3:") || message.starts_with("line 4:"),
        "{message}"
    );
    // A type error is found by validation, with the file's line too.
    let mistyped = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {\n    let x: f32 = input.uv;\n    return vec4<f32>(x);\n}\n";
    assert!(
        refused(mistyped).starts_with("line 2:"),
        "{}",
        refused(mistyped)
    );
    assert!(
        refused(&format!(
            "@group(0) @binding(2) var<uniform> mine: vec4<f32>;\n{GLOW}"
        ))
        .contains("declares a binding")
    );
    assert!(
        refused(&format!(
            "{GLOW}@fragment fn mine() -> @location(0) vec4<f32> {{ return vec4<f32>(1.0); }}\n"
        ))
        .contains("declares an entry point")
    );
}

#[test]
fn an_optional_pipeline_that_fails_leaves_the_others_drawing_and_refuses_its_own_use() {
    let registered = [
        pipeline("example:glow", "example:glow"),
        pipeline("example:broken", "example:broken").optional(),
        pipeline("example:missing", "example:nested/missing").optional(),
        pipeline("example:driver", "example:glow").optional(),
    ];
    let read = |file: &str| match file {
        "assets/example/shaders/pipeline/glow.wgsl" => Ok(GLOW.to_owned()),
        "assets/example/shaders/pipeline/broken.wgsl" => Ok("fn nothing() {}".to_owned()),
        "assets/example/shaders/pipeline/nested/missing.wgsl" => Err("not found".to_owned()),
        other => panic!("read {other}"),
    };
    let set = Pipelines::build(&registered, 7, read).unwrap();

    let glow = set.resolve(&id("example:glow")).unwrap();
    assert_eq!(set.slot(glow), Ok(0));
    let built = set.built()[0].as_ref().unwrap();
    assert_eq!(
        (built.blend, built.depth),
        (PipelineBlend::Additive, WorldDepth::ThroughWalls)
    );
    assert_eq!(
        set.resolve(&id("example:broken")),
        Err(RenderPipelineError::Invalid)
    );
    assert_eq!(
        set.resolve(&id("example:missing")),
        Err(RenderPipelineError::Invalid)
    );
    assert_eq!(
        set.resolve(&id("example:never")),
        Err(RenderPipelineError::Unknown)
    );

    // The GPU turns down a pipeline the load built: it is reported once, a handle taken
    // before is refused, and the rest still draw.
    let driver = set.resolve(&id("example:driver")).unwrap();
    assert!(set.invalidate(3));
    assert!(!set.invalidate(3));
    assert_eq!(set.slot(driver), Err(RenderPipelineError::Invalid));
    assert_eq!(
        set.resolve(&id("example:driver")),
        Err(RenderPipelineError::Invalid)
    );
    assert_eq!(set.slot(glow), Ok(0));
}

#[test]
fn a_required_pipeline_that_fails_fails_the_load_by_name() {
    let registered = [
        pipeline("example:glow", "example:glow"),
        pipeline("example:beam", "example:beam"),
        pipeline("example:extra", "example:extra").optional(),
    ];
    let before = Pipelines::build(&registered, 7, |_| Ok(GLOW.to_owned())).unwrap();
    let handle = before.resolve(&id("example:beam")).unwrap();

    // A pack broke the required beam and the optional extra: the load fails naming the
    // required one only, so nothing of it is published and the previous load still draws.
    let error = Pipelines::build(&registered, 8, |file| match file {
        "assets/example/shaders/pipeline/glow.wgsl" => Ok(GLOW.to_owned()),
        _ => Ok("garbage".to_owned()),
    })
    .unwrap_err();
    assert!(
        error.starts_with(
            "required render pipeline example:beam from mod  refused: assets/example/shaders/pipeline/beam.wgsl: "
        ),
        "{error}"
    );
    assert!(!error.contains("example:glow"), "{error}");
    assert!(!error.contains("example:extra"), "{error}");
    assert_eq!(before.slot(handle), Ok(1));
}

#[test]
fn initial_required_failure_has_a_literal_message() {
    let registered = [pipeline("example:glow", "example:glow")];
    let error = Pipelines::build(&registered, 7, |_| Err("not found".to_owned())).unwrap_err();
    assert_eq!(
        error,
        "required render pipeline example:glow from mod  refused: assets/example/shaders/pipeline/glow.wgsl: not found"
    );
}

#[test]
fn a_reload_makes_old_handles_stale_and_can_fix_or_break_a_pipeline() {
    let registered = [pipeline("example:glow", "example:glow").optional()];
    let before = Pipelines::build(&registered, 7, |_| Ok(GLOW.to_owned())).unwrap();
    let handle = before.resolve(&id("example:glow")).unwrap();

    // A pack replaced the file with one that doesn't compile: the pipeline is invalid in
    // the new load, and the old handle is stale there, not silently redirected.
    let broken = Pipelines::build(&registered, 8, |_| Ok("garbage".to_owned())).unwrap();
    assert_eq!(broken.slot(handle), Err(RenderPipelineError::Stale));
    assert_eq!(
        broken.resolve(&id("example:glow")),
        Err(RenderPipelineError::Invalid)
    );

    let fixed = Pipelines::build(&registered, 9, |_| Ok(GLOW.to_owned())).unwrap();
    assert_eq!(fixed.slot(handle), Err(RenderPipelineError::Stale));
    let again = fixed.resolve(&id("example:glow")).unwrap();
    assert_eq!(fixed.slot(again), Ok(0));
}

/// A textured pipeline's file can call `pipeline_texture`; an untextured one is told why
/// it can't, and neither may declare a binding of its own.
const TEXTURED: Features = Features {
    textured: true,
    scene_depth: false,
    buffers: &[],
    depth_write: false,
};

#[test]
fn only_a_textured_pipeline_samples_and_neither_binds_its_own() {
    let sample = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return pipeline_texture(input.uv) * input.color; }";
    let shader = compose_with(sample, TEXTURED).unwrap();
    assert!(binds(&shader, 2, 0, "horizon_pipeline_texture"));
    assert!(
        compose(sample)
            .unwrap_err()
            .contains("RenderPipeline::textured")
    );
    let own = "@group(1) @binding(3) var<uniform> mine: f32;
fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return pipeline_texture(input.uv) * mine; }";
    assert!(
        compose_with(own, TEXTURED)
            .unwrap_err()
            .contains("declares a binding")
    );
    // Untextured pipelines compose as before: no group 2.
    assert!(!binds_group(&compose(GLOW).unwrap(), 2));
}

const DEPTH: &str = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return vec4<f32>(pipeline_scene_depth(input), pipeline_scene_distance(input), length(pipeline_scene_position(input)), 1.0);
}";
const READS_DEPTH: Features = Features {
    textured: false,
    scene_depth: true,
    buffers: &[],
    depth_write: false,
};

/// A pipeline registered with `reads_scene_depth` can call the scene depth functions and
/// builds as one that reads it; any other is told what to register, and keeps its shader
/// as it was.
#[test]
fn only_a_depth_reading_pipeline_reads_the_scene_depth() {
    let shader = compose_with(DEPTH, READS_DEPTH).unwrap();
    assert!(
        bindings(&shader)
            .iter()
            .any(|(group, _, name, _)| *group == 1 && name == "horizon_pipeline_scene_depth")
    );
    assert!(
        compose(DEPTH)
            .unwrap_err()
            .contains("RenderPipeline::reads_scene_depth")
    );
    assert!(!binds_group(&compose(GLOW).unwrap(), 1));
    let both = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return pipeline_texture(input.uv) * pipeline_scene_depth(input); }";
    let textured_and_depth = Features {
        textured: true,
        scene_depth: true,
        buffers: &[],
        depth_write: false,
    };
    assert!(compose_with(both, textured_and_depth).is_ok());
    let own = format!("@group(1) @binding(2) var<uniform> mine: f32;\n{DEPTH}");
    assert!(
        compose_with(&own, READS_DEPTH)
            .unwrap_err()
            .contains("declares a binding")
    );

    let registered = [
        pipeline("example:depth", "example:depth").reads_scene_depth(),
        pipeline("example:flat", "example:depth").optional(),
    ];
    let set = Pipelines::build(&registered, 1, |_| Ok(DEPTH.to_owned())).unwrap();
    assert!(set.built()[0].as_ref().unwrap().scene_depth);
    assert!(set.built()[1].is_none(), "not registered to read it");
    let glow = Pipelines::build(&registered[..1], 2, |_| Ok(GLOW.to_owned())).unwrap();
    assert!(
        glow.built()[0].as_ref().unwrap().scene_depth,
        "the registration decides, not the file"
    );
}

/// A pipeline registered with `writes_depth` returns its surface, a colour and where it is,
/// and its fragment stage writes that point's depth; any other pipeline is told what to
/// register, and a depth-writing one that returns a colour is told what to return.
#[test]
fn a_depth_writing_pipeline_returns_its_surface() {
    let surface = "fn pipeline_fragment(input: PipelineInput) -> PipelineSurface {
    return PipelineSurface(input.color, input.position * 1.5);
}";
    let writes = Features {
        depth_write: true,
        ..Features::default()
    };
    let shader = compose_with(surface, writes).unwrap();
    assert!(writes_frag_depth(&shader));
    assert!(
        compose(surface)
            .unwrap_err()
            .contains("RenderPipeline::writes_depth"),
        "{:?}",
        compose(surface)
    );
    assert!(
        compose_with(GLOW, writes)
            .unwrap_err()
            .contains("PipelineSurface")
    );
    assert!(!writes_frag_depth(&compose(GLOW).unwrap()));

    let registered = [pipeline("example:surface", "example:surface").writes_depth()];
    let set = Pipelines::build(&registered, 1, |_| Ok(surface.to_owned())).unwrap();
    assert!(set.built()[0].as_ref().unwrap().depth_write);
}

/// A pipeline reads its buffers by the names it registered them with, as arrays of
/// `vec4<f32>` in group 2 after a texture's bindings; a file naming one it didn't register
/// is refused, and the load keeps each buffer's size.
#[test]
fn a_pipeline_reads_its_buffers_by_the_names_it_gave() {
    let reads = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return blasts[0] + grid[arrayLength(&grid) - 1u];
}";
    let buffers = [
        PipelineBuffer::new("blasts", 64),
        PipelineBuffer::new("grid", 16),
    ];
    let shader = compose_with(
        reads,
        Features {
            buffers: &buffers,
            ..Features::default()
        },
    )
    .unwrap();
    let read = naga::AddressSpace::Storage {
        access: naga::StorageAccess::LOAD,
    };
    let found = bindings(&shader);
    for (binding, name) in [(3, "blasts"), (4, "grid")] {
        assert!(
            found.contains(&(2, binding, name.to_owned(), read)),
            "{name} at 2, {binding}: {found:?}"
        );
    }
    assert!(compose(reads).unwrap_err().contains("blasts"));
    let textured = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return pipeline_texture(input.uv) * blasts[0]; }";
    let both = Features {
        textured: true,
        buffers: &buffers[..1],
        ..Features::default()
    };
    assert!(compose_with(textured, both).is_ok());

    let registered = [pipeline("example:blasts", "example:blasts")
        .reads_buffer("blasts", 64)
        .reads_buffer("grid", 32)];
    let set = Pipelines::build(&registered, 1, |_| Ok(reads.to_owned())).unwrap();
    assert_eq!(set.built()[0].as_ref().unwrap().buffers, [64, 32]);
}

/// Every pipeline's input has its fragment's pixel, its place in the view and which side of
/// the quad it is.
#[test]
fn the_input_has_the_pixel_the_place_and_the_side() {
    let side = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return vec4<f32>(input.pixel / frame.viewport + input.screen, select(0.0, 1.0, input.front_facing), 1.0);
}";
    assert!(compose(side).is_ok(), "{:?}", compose(side));
}

/// Sprites are named as the 2D atlas names them; an id naming a file is refused by name,
/// and a required pipeline's refusal fails the load with the named cause.
#[test]
fn a_textured_pipeline_names_its_sprite_and_refuses_a_file_path() {
    let pipeline = |id: &str| {
        let name = Identifier::parse("test:glow").unwrap();
        RenderPipeline::new(
            name.clone(),
            name,
            PipelineBlend::Additive,
            WorldDepth::Tested,
        )
        .textured(PipelineTexture::Sprite(Identifier::parse(id).unwrap()))
    };
    let shader = |_: &str| Ok(GLOW.to_owned());
    let built = |id| {
        Pipelines::build(&[pipeline(id)], 1, shader)
            .map(|set| set.built()[0].as_ref().unwrap().texture.clone().unwrap())
    };
    assert_eq!(
        built("minecraft:block/stone"),
        Ok(BuiltTexture::Sprite("block/stone".into()))
    );
    assert_eq!(
        built("powah:block/energy_charge"),
        Ok(BuiltTexture::Sprite("powah:block/energy_charge".into()))
    );
    assert_eq!(
        load_texture(&PipelineTexture::Sprite(
            Identifier::parse("test:textures/glow").unwrap()
        )),
        Err(PipelineTextureError::NotASpriteKey)
    );
    assert_eq!(
        built("test:effect/glow.png"),
        Err("required render pipeline test:glow from mod  refused: its texture: NotASpriteKey: the id names a file, not a sprite key".into())
    );
}

/// `pipeline_texture`'s texel arithmetic: `uv` 0 to 1 spans the sprite's rect once, the far
/// edge and every repeat (negative too) land back inside it, never on a neighbour's texel.
#[test]
fn the_repeat_picks_integer_texels_inside_the_rect_for_any_uv() {
    // A 16 x 16 sprite at texel (32, 16) of a 64 x 64 atlas.
    let rect = [0.5, 0.25, 0.75, 0.5];
    let at = |u: f32, v: f32| repeat_texel([u, v], rect, [64, 64]);
    assert_eq!(at(0.0, 0.0), [32, 16], "the near corner");
    assert_eq!(at(0.5, 0.5), [40, 24]);
    assert_eq!(
        at(0.999_999, 0.999_999),
        [47, 31],
        "just inside the far edge"
    );
    assert_eq!(at(1.0, 1.0), [32, 16], "the far edge repeats to the start");
    assert_eq!(at(2.5, 3.0625), [40, 17], "repeated");
    assert_eq!(
        at(-0.0625, -0.25),
        [47, 28],
        "negative wraps from the far side"
    );
    assert_eq!(at(-1.0, -2.0), [32, 16]);
    // So small a negative that its fraction rounds to 1.0 still stays inside.
    assert_eq!(at(-1.0e-9, -1.0e-9), [47, 31]);
    assert_eq!(at(-1000.5, 1000.75), [40, 28]);
    // The 2x1 atlas's right half: always its one texel.
    for u in [0.0, 0.25, 0.999, 1.0, -0.5, 7.75] {
        assert_eq!(
            repeat_texel([u, u], [0.5, 0.0, 1.0, 1.0], [2, 1]),
            [1, 0],
            "{u}"
        );
    }
    // The left half: never the right's.
    for u in [0.0, 0.999, -0.001, 3.5] {
        assert_eq!(
            repeat_texel([u, 0.0], [0.0, 0.0, 0.5, 1.0], [2, 1]),
            [0, 0],
            "{u}"
        );
    }
}

#[test]
#[ignore = "daily"]
fn over_cap_shaders_are_refused() {
    // Exceed MAX_EXPRESSIONS: each `x = x + 1.0;` emits several naga expressions.
    let mut big = String::from(
        "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {\n    var x = input.color.r;\n",
    );
    for _ in 0..horizon_shader_api::check::MAX_EXPRESSIONS / 2 {
        big.push_str("    x = x + 1.0;\n");
    }
    big.push_str("    return vec4<f32>(x, input.color.gba);\n}\n");
    let err = compose(&big).unwrap_err();
    assert!(
        err.contains("expressions")
            && err.contains(&horizon_shader_api::check::MAX_EXPRESSIONS.to_string()),
        "{err}"
    );

    // Exceed MAX_TEXTURE_READS (64): 65 direct texture samples on the pipeline's texture.
    let mut many_reads = String::from(
        "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {\n    var acc = vec4<f32>(0.0);\n",
    );
    for _ in 0..=horizon_shader_api::check::MAX_TEXTURE_READS {
        many_reads.push_str(
            "    acc += textureSample(horizon_pipeline_texture, horizon_pipeline_sampler, input.uv);\n",
        );
    }
    many_reads.push_str("    return acc;\n}\n");
    let err = compose_with(&many_reads, TEXTURED).unwrap_err();
    assert!(
        err.contains("texture reads")
            && err.contains(&horizon_shader_api::check::MAX_TEXTURE_READS.to_string()),
        "{err}"
    );
}

#[test]
fn semantic_refusals_report_the_files_own_line() {
    let view = "// header\nfn pipeline_fragment(input: PipelineInput) -> vec4<f32> {\n    return horizon_pipeline_view * input.color;\n}\n";
    let err = compose(view).unwrap_err();
    assert!(
        err.starts_with("line 3:") && err.contains("horizon_pipeline_view"),
        "{err}"
    );

    let ov = "// header\n\noverride strength: f32 = 1.0;\nfn pipeline_fragment(input: PipelineInput) -> vec4<f32> {\n    return input.color * strength;\n}\n";
    let err = compose(ov).unwrap_err();
    assert!(
        err.starts_with("line 3:") && err.contains("override"),
        "{err}"
    );

    let sig = "// header\nfn pipeline_fragment(uv: vec2<f32>) -> vec4<f32> {\n    return vec4<f32>(1.0);\n}\n";
    let err = compose(sig).unwrap_err();
    assert!(
        err.starts_with("line 2:") && err.contains("another signature"),
        "{err}"
    );

    let binding = "// header\n@group(0) @binding(2) var<uniform> mine: vec4<f32>;\nfn pipeline_fragment(input: PipelineInput) -> vec4<f32> {\n    return input.color * mine;\n}\n";
    let err = compose(binding).unwrap_err();
    assert!(
        err.starts_with("line 2:") && err.contains("declares a binding"),
        "{err}"
    );

    let entry = format!(
        "{GLOW}\n@fragment fn mine() -> @location(0) vec4<f32> {{\n    return vec4<f32>(1.0);\n}}\n"
    );
    let err = compose(&entry).unwrap_err();
    assert!(
        err.starts_with("line 6:") && err.contains("declares an entry point"),
        "{err}"
    );
}

#[test]
fn backend_writer_panics_are_contained_as_refusals() {
    let err = contain_backend_translation(|| panic!("simulated backend ICE"))
        .expect_err("panic should produce a refusal message");
    assert!(
        err.contains("translator panicked") && err.contains("simulated backend ICE"),
        "{err}"
    );
}

#[test]
fn pack_binding_validation_rejects_reserved_names_and_cross_mod_collisions() {
    use mod_api::{PackDepthTarget, PackUniformDecl};

    let make = |id: &str, binding: PackBinding| {
        RenderPipeline::new(
            Identifier::parse(id).unwrap(),
            Identifier::parse(id).unwrap(),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .pack_binding(binding)
    };

    // Reserved sampler collision (colortex0 / depthtex0 / shadowcolor0).
    let mut reserved_sampler = vec![
        make(
            "moda:bad_colortex",
            PackBinding::new().depth_target(PackDepthTarget::new("a", "colortex0", true)),
        ),
        make(
            "moda:bad_depth",
            PackBinding::new().depth_target(PackDepthTarget::new("b", "depthtex0", true)),
        ),
        make(
            "moda:bad_shadow",
            PackBinding::new().depth_target(PackDepthTarget::new("c", "shadowcolor0", true)),
        ),
        make(
            "moda:good",
            PackBinding::new().depth_target(PackDepthTarget::new("ok", "modAuxDepth", true)),
        ),
    ];
    validate_pack_bindings(&mut reserved_sampler);
    assert_eq!(reserved_sampler.len(), 1);
    assert_eq!(reserved_sampler[0].id.to_string(), "moda:good");

    // Reserved uniform collision (`cameraPosition`, `renderStage`, `hz_target`).
    let mut reserved_uniform = vec![
        make(
            "moda:bad_cam",
            PackBinding::new().uniform(PackUniformDecl::new(
                "cameraPosition",
                PackUniformType::Vec3,
            )),
        ),
        make(
            "moda:bad_draw",
            PackBinding::new().uniform(PackUniformDecl::new("renderStage", PackUniformType::Int)),
        ),
        make(
            "moda:ok_u",
            PackBinding::new().uniform(
                PackUniformDecl::new("modCustomTime", PackUniformType::Float)
                    .with_previous("prevModCustomTime"),
            ),
        ),
    ];
    validate_pack_bindings(&mut reserved_uniform);
    assert_eq!(reserved_uniform.len(), 1);
    assert_eq!(reserved_uniform[0].id.to_string(), "moda:ok_u");

    // Cross-mod collision check via validate_one_pack_binding directly.
    let mut defines = HashMap::new();
    defines.insert(
        "SHARED_DEF".to_owned(),
        ("mod_a".to_owned(), "1".to_owned()),
    );
    let mut depth_samplers = HashMap::new();
    depth_samplers.insert(
        "modAuxDepth".to_owned(),
        ("mod_a".to_owned(), "shared_depth".to_owned()),
    );
    let mut depth_ids = HashMap::new();
    depth_ids.insert("shared_depth".to_owned(), "mod_a".to_owned());
    let mut uniforms = HashMap::new();
    uniforms.insert(
        "modUniform".to_owned(),
        ("mod_a".to_owned(), None, PackUniformType::Vec3),
    );

    let validate = |owner: &str, binding: &PackBinding| {
        validate_one_pack_binding(
            owner,
            binding,
            &defines,
            &depth_samplers,
            &depth_ids,
            &uniforms,
        )
    };
    // Same mod sharing depth_target.id, define with identical value, or uniform with
    // identical type is permitted.
    assert!(
        validate(
            "mod_a",
            &PackBinding::new()
                .define("SHARED_DEF", "1")
                .depth_target(PackDepthTarget::new("shared_depth", "modAuxDepth", false))
                .uniform(PackUniformDecl::new("modUniform", PackUniformType::Vec3)),
        )
        .is_ok()
    );
    // Same mod redeclaring a define with a different value or a uniform with a different
    // type is refused.
    assert!(validate("mod_a", &PackBinding::new().define("SHARED_DEF", "2"),).is_err());
    assert!(
        validate(
            "mod_a",
            &PackBinding::new().uniform(PackUniformDecl::new("modUniform", PackUniformType::Float)),
        )
        .is_err()
    );
    // Different mod collides on define, depth_id, depth_sampler, or uniform.
    assert!(validate("mod_b", &PackBinding::new().define("SHARED_DEF", "1"),).is_err());
    assert!(
        validate(
            "mod_b",
            &PackBinding::new().depth_target(PackDepthTarget::new(
                "shared_depth",
                "otherSampler",
                true
            )),
        )
        .is_err()
    );
    assert!(
        validate(
            "mod_b",
            &PackBinding::new().uniform(PackUniformDecl::new("modUniform", PackUniformType::Vec3,)),
        )
        .is_err()
    );
}

#[test]
fn pack_program_requests_are_slot_aware_and_keep_uniform_only_bindings() {
    use mod_api::PackUniformDecl;

    let opaque = RenderPipeline::new(
        Identifier::parse("mine:opaque").unwrap(),
        Identifier::parse("mine:opaque").unwrap(),
        PipelineBlend::Translucent,
        WorldDepth::Tested,
    )
    .geometry_class(PipelineGeometryClass::Terrain)
    .pack_binding(PackBinding::new().programs(vec!["gbuffers_terrain".into()]));

    let translucent = RenderPipeline::new(
        Identifier::parse("mine:water").unwrap(),
        Identifier::parse("mine:water").unwrap(),
        PipelineBlend::Additive,
        WorldDepth::Tested,
    )
    .geometry_class(PipelineGeometryClass::Translucent)
    .pack_binding(PackBinding::new().programs(vec!["gbuffers_water".into()]));

    let uniform_only = RenderPipeline::new(
        Identifier::parse("mine:uniforms").unwrap(),
        Identifier::parse("mine:uniforms").unwrap(),
        PipelineBlend::Translucent,
        WorldDepth::Tested,
    )
    .pack_binding(
        PackBinding::new()
            .define("MOD_ACTIVE", "1")
            .uniform(PackUniformDecl::new("modPhase", PackUniformType::Float)),
    );

    let class_only = RenderPipeline::new(
        Identifier::parse("mine:class_terrain").unwrap(),
        Identifier::parse("mine:class_terrain").unwrap(),
        PipelineBlend::Translucent,
        WorldDepth::Tested,
    )
    .geometry_class(PipelineGeometryClass::Terrain);

    let plain_basic = RenderPipeline::new(
        Identifier::parse("mine:plain").unwrap(),
        Identifier::parse("mine:plain").unwrap(),
        PipelineBlend::Translucent,
        WorldDepth::Tested,
    );

    let requests =
        pack_program_requests_of(&[opaque, translucent, uniform_only, class_only, plain_basic]);
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0].default_blend, None);
    assert!(requests[1].default_blend.is_some());
    assert_eq!(requests[2].programs, ["gbuffers_basic"]);
    assert_eq!(requests[2].uniforms.len(), 1);
    assert_eq!(requests[2].defines, vec![("MOD_ACTIVE".into(), "1".into())]);
    assert_eq!(requests[3].pipeline_slot, 3);
    assert_eq!(
        requests[3].slot,
        horizon_shaders::ModPassSlot::AfterOpaqueGbuffers
    );
    assert_eq!(requests[3].default_blend, None);
    assert_eq!(
        requests[3].programs,
        [
            "gbuffers_terrain",
            "gbuffers_textured_lit",
            "gbuffers_textured",
            "gbuffers_basic",
        ]
    );
}

const VANILLA_PROJECTION_INC: &str = "layout(std140) uniform Projection {\n    mat4 ProjMat;\n};\n";
const VANILLA_DYNAMIC_TRANSFORMS_INC: &str = "\
layout(std140) uniform DynamicTransforms {
    mat4 ModelViewMat;
    mat4 TextureMat;
    vec4 ColorModulator;
    vec3 ModelOffset;
};
";
const GLSL_VSH: &str = "\
#version 330
#include <minecraft:projection.glsl>
#include <minecraft:dynamictransforms.glsl>
#include \"beam_common.glsl\"
in vec3 Position;
in vec2 UV0;
in vec4 Color;
out vec2 texCoord0;
out vec4 vertexColor;
void main() {
    gl_Position = ProjMat * ModelViewMat * vec4(Position * BEAM_SCALE, 1.0);
    texCoord0 = UV0;
    vertexColor = Color;
}
";
const GLSL_FSH: &str = "\
#version 330
#include <minecraft:dynamictransforms.glsl>
in vec2 texCoord0;
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    vec4 c = vertexColor * ColorModulator;
#ifdef BOOST_BRIGHTNESS
    c.rgb *= float(BOOST_FACTOR);
#endif
    fragColor = vec4(c.rgb * texCoord0.y, c.a);
}
";

#[test]
fn glsl_core_shader_with_defines_and_includes_builds_alongside_wgsl() {
    let registered = [
        pipeline("example:wgsl_glow", "example:glow"),
        pipeline("example:glsl_beam", "example:fx/beam")
            .vertex_shader(id("example:fx/beam"))
            .define("BOOST_BRIGHTNESS")
            .define_value("BOOST_FACTOR", "2"),
    ];
    let read = |file: &str| match file {
        "assets/example/shaders/pipeline/glow.wgsl" => Ok(GLOW.to_owned()),
        "assets/example/shaders/core/fx/beam.vsh" => Ok(GLSL_VSH.to_owned()),
        "assets/example/shaders/core/fx/beam.fsh" => Ok(GLSL_FSH.to_owned()),
        "assets/example/shaders/core/fx/beam_common.glsl" => {
            Ok("const float BEAM_SCALE = 1.25;\n".to_owned())
        }
        "assets/minecraft/shaders/include/projection.glsl" => Ok(VANILLA_PROJECTION_INC.to_owned()),
        "assets/minecraft/shaders/include/dynamictransforms.glsl" => {
            Ok(VANILLA_DYNAMIC_TRANSFORMS_INC.to_owned())
        }
        other => Err(format!("not found: {other}")),
    };
    let set = Pipelines::build(&registered, 11, read).unwrap();
    let wgsl_ref = set.resolve(&id("example:wgsl_glow")).unwrap();
    let glsl_ref = set.resolve(&id("example:glsl_beam")).unwrap();
    assert_eq!(set.slot(wgsl_ref), Ok(0));
    assert_eq!(set.slot(glsl_ref), Ok(1));
    assert!(matches!(
        set.built()[0].as_ref().unwrap().shader,
        BuiltShader::Wgsl(_)
    ));
    assert!(matches!(
        set.built()[1].as_ref().unwrap().shader,
        BuiltShader::Glsl(_)
    ));
}

#[test]
fn glsl_textured_pipeline_supports_sampler0_and_sprite_include_and_refuses_when_untextured() {
    let textured_fsh = "\
#version 330
uniform sampler2D Sampler0;
#include <horizon:pipeline_sprite.glsl>
in vec2 texCoord0;
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    fragColor = sampleSprite(texCoord0) * vertexColor;
}
";
    let simple_vsh = "\
#version 330
#include <minecraft:projection.glsl>
in vec3 Position;
in vec2 UV0;
in vec4 Color;
out vec2 texCoord0;
out vec4 vertexColor;
void main() {
    gl_Position = ProjMat * vec4(Position, 1.0);
    texCoord0 = UV0;
    vertexColor = Color;
}
";
    let read = |file: &str| match file {
        "assets/example/shaders/core/tex.vsh" => Ok(simple_vsh.to_owned()),
        "assets/example/shaders/core/tex.fsh" => Ok(textured_fsh.to_owned()),
        "assets/minecraft/shaders/include/projection.glsl" => Ok(VANILLA_PROJECTION_INC.to_owned()),
        other => Err(format!("not found: {other}")),
    };
    let good = [pipeline("example:tex", "example:tex")
        .vertex_shader(id("example:tex"))
        .textured(PipelineTexture::Sprite(id("minecraft:block/stone")))];
    let set = Pipelines::build(&good, 1, read).unwrap();
    assert!(set.resolve(&id("example:tex")).is_ok());

    // Without `.textured(...)`, Sampler0 is refused naming the fragment file.
    let untextured_fsh = "\
#version 330
uniform sampler2D Sampler0;
in vec2 texCoord0;
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    fragColor = texture(Sampler0, texCoord0) * vertexColor;
}
";
    let bad = [pipeline("example:untex", "example:untex").vertex_shader(id("example:tex"))];
    let err = Pipelines::build(&bad, 1, |file| match file {
        "assets/example/shaders/core/tex.vsh" => Ok(simple_vsh.to_owned()),
        "assets/example/shaders/core/untex.fsh" => Ok(untextured_fsh.to_owned()),
        "assets/minecraft/shaders/include/projection.glsl" => Ok(VANILLA_PROJECTION_INC.to_owned()),
        other => Err(format!("not found: {other}")),
    })
    .unwrap_err();
    assert!(
        err.contains("assets/example/shaders/core/untex.fsh") && err.contains("Sampler0"),
        "{err}"
    );
}

#[test]
fn glsl_errors_locate_the_failing_stage_file_and_line() {
    let broken_vsh = "\
#version 330
#include <minecraft:projection.glsl>
in vec3 Position;
void main() {
    gl_Position = ProjMat * vec4(undefined_var, 1.0);
}
";
    let ok_vsh = "\
#version 330
#include <minecraft:projection.glsl>
in vec3 Position;
out vec4 vertexColor;
void main() {
    gl_Position = ProjMat * vec4(Position, 1.0);
    vertexColor = vec4(1.0);
}
";
    let broken_fsh = "\
#version 330
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    fragColor = missing_symbol;
}
";
    let read = |file: &str| match file {
        "assets/example/shaders/core/bad_v.vsh" => Ok(broken_vsh.to_owned()),
        "assets/example/shaders/core/ok.vsh" => Ok(ok_vsh.to_owned()),
        "assets/example/shaders/core/bad_f.fsh" => Ok(broken_fsh.to_owned()),
        "assets/example/shaders/core/ok.fsh" => Ok(GLSL_FSH.to_owned()),
        "assets/minecraft/shaders/include/projection.glsl" => Ok(VANILLA_PROJECTION_INC.to_owned()),
        "assets/minecraft/shaders/include/dynamictransforms.glsl" => {
            Ok(VANILLA_DYNAMIC_TRANSFORMS_INC.to_owned())
        }
        other => Err(format!("not found: {other}")),
    };

    let v_err = Pipelines::build(
        &[pipeline("example:bad_v", "example:ok").vertex_shader(id("example:bad_v"))],
        1,
        read,
    )
    .unwrap_err();
    assert!(
        v_err.contains("assets/example/shaders/core/bad_v.vsh")
            && v_err.contains("vertex shader")
            && v_err.contains("line 5 ("),
        "{v_err}"
    );

    let f_err = Pipelines::build(
        &[pipeline("example:bad_f", "example:bad_f").vertex_shader(id("example:ok"))],
        1,
        read,
    )
    .unwrap_err();
    assert!(
        f_err.contains("assets/example/shaders/core/bad_f.fsh")
            && f_err.contains("fragment shader")
            && f_err.contains("line 5 ("),
        "{f_err}"
    );

    let included = Pipelines::build(
        &[pipeline("example:include", "example:bad_f").vertex_shader(id("example:ok"))],
        1,
        |path| match path {
            "assets/example/shaders/core/bad_f.fsh" => Ok(broken_fsh.replace(
                "    fragColor = missing_symbol;",
                "#include <example:bad.glsl>",
            )),
            "assets/example/shaders/include/bad.glsl" => {
                Ok("// header\nfragColor = missing_symbol;".into())
            }
            _ => read(path),
        },
    )
    .unwrap_err();
    assert!(
        included.contains("assets/example/shaders/include/bad.glsl: line 2 ("),
        "{included}"
    );

    // A helper taking `sampler2D` included above `uniform sampler2D Sampler0;` is moved past
    // the declaration by `glsl_fixups`; errors inside the moved helper and after it in the
    // stage file still report their original file and line.
    let moved_stage = "\
#version 330
#include <example:shade.glsl>
uniform sampler2D Sampler0;
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    fragColor = shade(Sampler0, vertexColor.xy);
}
";
    let moved_helper_err = Pipelines::build(
        &[pipeline("example:moved_helper", "example:moved")
            .vertex_shader(id("example:ok"))
            .textured(PipelineTexture::Sprite(id("minecraft:block/stone")))],
        1,
        |path| match path {
            "assets/example/shaders/core/moved.fsh" => Ok(moved_stage.to_owned()),
            "assets/example/shaders/include/shade.glsl" => Ok("\
vec4 shade(sampler2D s, vec2 uv) {
    vec4 t = texture(s, uv);
    return t + missing_in_helper;
}"
            .into()),
            _ => read(path),
        },
    )
    .unwrap_err();
    assert!(
        moved_helper_err.contains("assets/example/shaders/include/shade.glsl: line 3 ("),
        "{moved_helper_err}"
    );

    let after_moved_err = Pipelines::build(
        &[pipeline("example:after_moved", "example:moved")
            .vertex_shader(id("example:ok"))
            .textured(PipelineTexture::Sprite(id("minecraft:block/stone")))],
        1,
        |path| match path {
            "assets/example/shaders/core/moved.fsh" => Ok(moved_stage.replace(
                "    fragColor = shade(Sampler0, vertexColor.xy);",
                "    fragColor = shade(Sampler0, vertexColor.xy) + missing_in_stage;",
            )),
            "assets/example/shaders/include/shade.glsl" => Ok("\
vec4 shade(sampler2D s, vec2 uv) {
    vec4 t = texture(s, uv);
    return t;
}"
            .into()),
            _ => read(path),
        },
    )
    .unwrap_err();
    assert!(
        after_moved_err.contains("assets/example/shaders/core/moved.fsh")
            && after_moved_err.contains("line 7 ("),
        "{after_moved_err}"
    );

    // Optional broken GLSL pipeline resolves Invalid while a healthy one still resolves.
    let mixed = [
        pipeline("example:bad_opt", "example:bad_f")
            .vertex_shader(id("example:ok"))
            .optional(),
        pipeline("example:wgsl_ok", "example:glow"),
    ];
    let set = Pipelines::build(&mixed, 2, |file| match file {
        "assets/example/shaders/pipeline/glow.wgsl" => Ok(GLOW.to_owned()),
        other => read(other),
    })
    .unwrap();
    assert_eq!(
        set.resolve(&id("example:bad_opt")),
        Err(RenderPipelineError::Invalid)
    );
    assert!(set.resolve(&id("example:wgsl_ok")).is_ok());
}

#[test]
fn only_a_plain_wgsl_pipeline_whose_hand_shader_compiles_shades_the_hand() {
    const PLAIN: &str = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
        return vec4<f32>(input.texel.rgb * input.light, input.color.a * frame.time);
    }";
    // `linear_fog` is entity.wgsl's: fine on a quad, a clash on the hand.
    const CLASH: &str = "fn linear_fog() -> f32 { return 1.0; }
    fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return input.color * linear_fog(); }";
    let registered = [
        pipeline("m:plain", "m:plain"),
        pipeline("m:depth", "m:plain").reads_scene_depth(),
        pipeline("m:buffered", "m:plain").reads_buffer("data", 16),
        pipeline("m:clash", "m:clash"),
    ];
    let set = Pipelines::build(&registered, 1, |file| {
        Ok(if file.ends_with("clash.wgsl") {
            CLASH
        } else {
            PLAIN
        }
        .to_owned())
    })
    .unwrap();
    let slot = |name: &str| set.hand_slot(set.resolve(&id(name)).unwrap());
    assert_eq!(slot("m:plain"), Ok(0));
    for refused in ["m:depth", "m:buffered", "m:clash"] {
        assert_eq!(
            slot(refused),
            Err(RenderPipelineError::Invalid),
            "{refused}"
        );
    }
    // On a quad they all still draw.
    assert!(set.slot(set.resolve(&id("m:clash")).unwrap()).is_ok());
}
