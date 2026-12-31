use super::*;
use horizon_shader_api::{MANIFEST, Pack, StageKind, check};

fn stage(material: &str) -> CheckedStage {
    let manifest = "schema = 1\nid = \"t\"\nname = \"T\"\nversion = \"1\"\napi = \"0.2\"\n\
            [material]\nfile = \"material.wgsl\"\n\
            [[options]]\nid = \"gain\"\nname = \"Gain\"\ntype = \"float\"\n\
            default = 1.0\nmin = 0.0\nmax = 2.0\n";
    let files = [(MANIFEST, manifest), ("material.wgsl", material)]
        .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
        .into();
    let mut report = check(&Pack::from_files(files).unwrap()).unwrap();
    assert_eq!(report.stages[0].kind, StageKind::Material);
    report.stages.remove(0)
}

/// The fade-in as its varying carries it: a section a quarter visible (`section_instance`
/// with step 1: mantissa `1 - visibility` = 0.75) keeps its visibility, and a fragment 24
/// blocks away, half-way into the 16-block blend, is 1 - (1 - 0.25) / 2 = 0.625 visible.
#[test]
fn the_fade_in_keeps_the_sections_visibility() {
    let w = f32::from_bits(1.0f32.to_bits() | (0.75 * 8_388_608.0) as u32);
    // `horizon_material_vertex`.
    let instance = 1.0 - (w.to_bits() & 0x7fffff) as f32 / 8_388_608.0;
    let fade = ((1.0 - instance) * 65535.0).round() as u32;
    // `horizon_material_faded`.
    let unpacked = 1.0 - fade as f32 / 65535.0;
    assert!((unpacked - 0.25).abs() < 1.0 / 65535.0);
    let blend = ((24.0f32 - 16.0) / 16.0).clamp(0.0, 1.0);
    let visibility = 1.0 + (unpacked - 1.0) * blend;
    assert!((visibility - 0.625).abs() < 1.0 / 65535.0);
}

#[test]
fn the_terrain_takes_a_prefix_and_validates_with_a_pack() {
    let terrain = vanilla_terrain();
    for name in [
        "Globals",
        "globals",
        "sprites_7",
        "sprite",
        "SPRITE_SPLIT",
        "block_slots",
        "sample_lightmap",
        "apply_fog",
    ] {
        assert!(terrain.contains(&format!("{PREFIX}{name}")), "{name}");
    }
    assert!(!terrain.contains("fs_sky"), "the sky stays out");
    // A pack may use any name Horizon's terrain uses unprefixed.
    let own = "override gain: f32;\nconst PI: f32 = 3.0;\n\
            fn sprite(c: vec4<f32>) -> vec4<f32> { return c * PI; }\n\
            fn apply_fog(c: vec4<f32>) -> vec4<f32> { return c * gain; }\n\
            fn material(input: MaterialInput) -> Surface {\n    \
                let lit = input.albedo * input.tint * vec4(input.lightmap, 1.0);\n    \
                let t = vec2<i32>(input.screen * frame.resolution);\n    \
                let behind = textureLoad(opaque_color, t, 0) * textureLoad(opaque_depth, t, 0);\n    \
                let mirrored = textureSampleLevel(reflection, reflection_sampler, input.screen, 0.0);\n    \
                let kind = f32(input.face + input.fluid) * input.emission * mirrored.a;\n    \
                let frame_of = vec4(cross(input.normal, input.tangent.xyz) * input.tangent.w, kind);\n    \
                return Surface(apply_fog(sprite(lit)) + (behind + frame_of) * 0.0);\n}\n";
    let stage = stage(own);
    let tags = [(7, 1), (3, 1), (9, 2)];
    let materials = [(5, 1000)];
    assert!(layer_table("t", &tags).contains("case 3u, 7u: { return 1u; }"));
    let source = stage.source.clone() + crate::gfx::looks::NO_LOOK_WGSL;
    let module = module(
        (&source, &stage.file),
        &tags,
        &materials,
        (false, false, false, false, false),
        false,
    )
    .unwrap();
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|e| {
        panic!(
            "{}",
            e.emit_to_string(&shader_source(
                &source,
                &tags,
                &materials,
                (false, false, false, false, false),
                false
            ))
        )
    });
    let entries: Vec<&str> = module
        .entry_points
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    for entry in [
        "horizon_material_vs",
        "horizon_material_vs_flat",
        "horizon_material_vs_section",
        "horizon_material_vs_section_flat",
        "horizon_material_fs_solid",
        "horizon_material_fs_depth",
        "horizon_material_fs_depth_msaa",
        "horizon_material_fs_translucent",
    ] {
        assert!(entries.contains(&entry), "{entry}");
    }
    // The depth pre-pass and the equal-testing colour pass must find the same depth.
    let invariant = module.types.iter().any(|(_, ty)| match &ty.inner {
        naga::TypeInner::Struct { members, .. } => {
            ty.name.as_deref() == Some("HorizonMaterialOut")
                && members.iter().any(|m| {
                    matches!(
                        m.binding,
                        Some(naga::Binding::BuiltIn(naga::BuiltIn::Position {
                            invariant: true
                        }))
                    )
                })
        }
        _ => false,
    });
    assert!(invariant, "the clip position is invariant");
    drop(info);
    assert_eq!(
        present_constants(&module, &[("gain".into(), 1.5), ("other".into(), 1.0)]),
        [("gain", 1.5)]
    );
}

/// The terrain shader of a pack with a vertex stage, whose tint the renderer decodes.
#[test]
fn the_terrain_validates_with_a_vertex_stage() {
    let manifest = "schema = 1\nid = \"t\"\nname = \"T\"\nversion = \"1\"\napi = \"0.2\"\n\
            [material]\nfile = \"material.wgsl\"\n[vertex]\nfile = \"vertex.wgsl\"\n";
    let material = "fn material(input: MaterialInput) -> Surface {\n    \
                return Surface(input.albedo * input.tint * vec4(input.colored_light, 1.0));\n}\n";
    let vertex = "fn vertex(input: VertexInput) -> vec3<f32> {\n    \
                return input.position + select(input.tint.rgb * input.block_emission + input.quad_uv_center + input.block_center.xyz * input.block_center.w, vec3(0.0), input.translucent);\n}\n";
    let files = [
        (MANIFEST, manifest),
        ("material.wgsl", material),
        ("vertex.wgsl", vertex),
    ]
    .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
    .into();
    let report = check(&Pack::from_files(files).unwrap()).unwrap();
    let stage = report
        .stages
        .iter()
        .find(|s| s.kind == StageKind::Material)
        .unwrap();
    let text = stage.source.clone() + crate::gfx::looks::NO_LOOK_WGSL;
    let source = (text.as_str(), stage.file.as_str());
    let module = module(source, &[], &[], (true, false, false, false, false), false).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}

/// A material stage that traces, with a vertex stage and `[displacement]`: its terrain built
/// against the scene validates, and only its fragment entries read the scene, which the
/// renderer binds for the fragment stage alone.
#[test]
fn a_traced_terrain_reads_the_scene_in_its_fragments_only() {
    use horizon_shader_api::stages::{RAY_LOOKS_BINDING, RAY_SCENE_BINDING};
    let manifest = "schema = 1\nid = \"t\"\nname = \"T\"\nversion = \"1\"\napi = \"0.2\"\n\
            [material]\nfile = \"material.wgsl\"\n[vertex]\nfile = \"vertex.wgsl\"\n\
            [displacement]\n[ray_tracing]\n";
    let material = "fn material(input: MaterialInput) -> Surface {\n    \
                let hit = trace(input.position, input.normal, 16.0);\n    \
                let maps = hit_normal_map(hit) * hit_specular_map(hit).r * hit.emission;\n    \
                return Surface(input.albedo * f32(hit.distance < 0.0) + maps * hit.tangent);\n}\n\
            fn displacement(input: DisplacementInput) -> f32 { return 0.0; }\n";
    let vertex = "fn vertex(input: VertexInput) -> vec3<f32> { return input.position; }\n";
    let files = [
        (MANIFEST, manifest),
        ("material.wgsl", material),
        ("vertex.wgsl", vertex),
    ]
    .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
    .into();
    let report = check(&Pack::from_files(files).unwrap()).unwrap();
    let stage = report
        .stages
        .iter()
        .find(|s| s.kind == StageKind::Material)
        .unwrap();
    let text = stage.scene_source.clone().unwrap() + crate::gfx::looks::NO_LOOK_WGSL;
    let source = (text.as_str(), stage.file.as_str());
    let module = module(source, &[], &[], (true, true, false, false, false), false).unwrap();
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
    let scene: Vec<_> = (module.global_variables.iter())
        .filter(|(_, g)| {
            (g.binding.as_ref()).is_some_and(|b| b.group == GROUP && b.binding >= RAY_SCENE_BINDING)
        })
        .map(|(handle, _)| handle)
        .collect();
    // The hit's emission is decoded from the vertex.
    assert_eq!(scene.len(), 12);
    assert!(scene.iter().all(|&g| {
        module.global_variables[g].binding.as_ref().unwrap().binding != RAY_LOOKS_BINDING
    }));
    for (i, entry) in module.entry_points.iter().enumerate() {
        let reads = scene
            .iter()
            .any(|&g| !info.get_entry_point(i)[g].is_empty());
        // The material's fragment entries; no vertex entry, none of terrain.wgsl's own,
        // copied with its section, which don't call `material`, and not the depth pre-pass.
        let material = entry.name.starts_with("horizon_material_fs")
            && !entry.name.starts_with("horizon_material_fs_depth");
        assert_eq!(reads, material, "{}", entry.name);
    }
    let fragments = module
        .entry_points
        .iter()
        .filter(|e| e.name.starts_with("horizon_material_fs"));
    // Solid, 4x MSAA's solid, translucent, the displaced grid and the two depth pre-passes.
    assert_eq!(fragments.count(), 6);
}

/// A pack's own text that happens to hold a `lit_tint` mark's spelling keeps it.
#[test]
fn a_pack_s_own_text_keeps_a_lit_mark_s_spelling() {
    let text = test_shader("/* @lit_out@ */\n");
    assert!(text.starts_with("/* @lit_out@ */\n"), "{text}");
}

/// `MaterialInput.lit_tint`'s varying is the terrain's 15th, the last the weakest GPUs have
/// (`inter_stage_tests::LIMIT`), and only a pack's that names it: with and without a vertex
/// stage and `[displacement]`'s grid, a pack naming every optional input (`shaded_tint`, the
/// light-source fields and `lit_tint`) fits, at 15 in every entry point that carries the
/// terrain's varyings; one naming none is at 14, and its shader holds none of the field's
/// text, so it is built as before it.
#[test]
fn lit_tint_takes_the_terrain_s_last_varying_only_where_named() {
    use super::super::inter_stage_tests::{LIMIT, interfaces};
    let stage = |material: &str| {
        let manifest = "schema = 1\nid = \"t\"\nname = \"T\"\nversion = \"1\"\napi = \"0.2\"\n\
                [material]\nfile = \"material.wgsl\"\n[vertex]\nfile = \"vertex.wgsl\"\n\
                [displacement]\n";
        let material = format!(
            "{material}fn displacement(input: DisplacementInput) -> f32 {{ return 0.0; }}\n"
        );
        let vertex = "fn vertex(input: VertexInput) -> vec3<f32> { return input.position; }\n";
        let files = [
            (MANIFEST, manifest),
            ("material.wgsl", &material),
            ("vertex.wgsl", vertex),
        ]
        .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
        .into();
        let report = check(&Pack::from_files(files).unwrap()).unwrap();
        let at = report
            .stages
            .iter()
            .position(|s| s.kind == StageKind::Material);
        report.stages.into_iter().nth(at.unwrap()).unwrap()
    };
    let named = stage(
        "fn material(input: MaterialInput) -> Surface {\n    \
                let t = f32(input.light_source_tier) * input.light_source_threshold;\n    \
                return Surface(input.shaded_tint * vec4<f32>(input.lit_tint * t, 1.0));\n}\n",
    );
    let plain = stage(
        "fn material(input: MaterialInput) -> Surface {\n    return Surface(input.albedo);\n}\n",
    );
    assert!(named.lit_tint() && named.shaded_tint() && named.light_source());
    assert!(!plain.lit_tint() && !plain.shaded_tint() && !plain.light_source());
    for vertex in [false, true] {
        for displaced in [false, true] {
            let most = |stage: &CheckedStage| {
                let inputs = (
                    vertex,
                    displaced,
                    stage.shaded_tint(),
                    stage.light_source(),
                    stage.lit_tint(),
                );
                let source = stage.source.clone() + crate::gfx::looks::NO_LOOK_WGSL;
                let text = shader_source(&source, &[], &[], inputs, false);
                let module = naga::front::wgsl::parse_str(&text).unwrap();
                naga::valid::Validator::new(
                    naga::valid::ValidationFlags::all(),
                    naga::valid::Capabilities::all(),
                )
                .validate(&module)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&text)));
                let counts: Vec<u32> = (interfaces(&text).iter())
                    .filter(|i| i.entry.starts_with("horizon_material_"))
                    .map(|i| i.total())
                    .collect();
                // Four vertex entries, the solid, translucent and 4x MSAA fragments, their
                // two depth pre-passes, and the displaced grid's two.
                assert_eq!(counts.len(), 9 + 2 * usize::from(displaced));
                (counts.into_iter().max().unwrap(), text)
            };
            let case = format!("vertex {vertex}, displaced {displaced}");
            let (lit, text) = most(&named);
            assert_eq!((lit, LIMIT), (15, 15), "{case}");
            assert!(text.contains("@location(11) lit_tint"), "{case}");
            let (unlit, text) = most(&plain);
            assert_eq!(unlit, 14, "{case}");
            assert!(
                !text.contains("lit_tint") && !text.contains("@lit"),
                "{case}"
            );
        }
    }
}

#[test]
fn the_displaced_grid_validates_with_a_pack() {
    let manifest = "schema = 1\nid = \"t\"\nname = \"T\"\nversion = \"1\"\napi = \"0.2\"\n\
            [material]\nfile = \"material.wgsl\"\n[displacement]\n";
    let material = "fn material(input: MaterialInput) -> Surface {\n    \
                return Surface(input.albedo * (1.0 - 0.5 * input.displaced));\n}\n\
            fn displacement(input: DisplacementInput) -> f32 {\n    \
                return (1.0 - input.height) * 0.125 * f32(input.material + 1u);\n}\n";
    let files = [(MANIFEST, manifest), ("material.wgsl", material)]
        .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
        .into();
    let mut report = check(&Pack::from_files(files).unwrap()).unwrap();
    let stage = report.stages.remove(0);
    let materials = [(5, 1000)];
    let source = stage.source.clone() + crate::gfx::looks::NO_LOOK_WGSL;
    let module = module(
        (&source, &stage.file),
        &[],
        &materials,
        (false, true, false, false, false),
        false,
    )
    .unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|e| {
        let text = shader_source(
            &source,
            &[],
            &materials,
            (false, true, false, false, false),
            false,
        );
        panic!("{}", e.emit_to_string(&text))
    });
    for entry in [
        "horizon_material_vs_displaced",
        "horizon_material_fs_displaced",
    ] {
        assert!(
            module.entry_points.iter().any(|e| e.name == entry),
            "{entry}"
        );
    }
}

/// An identity material (vanilla's own lighting, `albedo * tint * lightmap`), its colours
/// decoded on the way in and encoded on the way out as the entries do, draws vanilla's
/// product of the gamma colours within an 8-bit step.
#[test]
fn an_identity_material_is_vanilla_s_within_an_8_bit_step() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    // The entries' call of `material`, with a 16×16 grid of colours.
    let entry = "@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0, 0.0, 1.0);
    }
    @fragment fn fs(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let c = floor(p.xy) / 15.0;
    let albedo = vec4(c.x, c.y, 1.0 - c.x, 1.0);
    let tint = vec4(0.9, 1.0 - 0.5 * c.y, 0.7, 1.0);
    let lightmap = vec3(c.y, 0.8, 1.0 - c.y);
    let out = material(MaterialInput(vec4(horizon_line_in(albedo.rgb), albedo.a),
        vec4(horizon_line_in(tint.rgb), tint.a), 1.0, 1.0, vec2(1.0), horizon_line_in(lightmap),
        vec3(0.0), vec2(0.0), false, 0u, 0u, vec2(0.0), 0u, 0u, 0.0, vec3(0.0, 1.0, 0.0),
        vec4(1.0, 0.0, 0.0, 1.0), horizon_line_in(vec3(0.0)), 0.0)).color;
    return vec4(horizon_line_out(out.rgb), out.a);
    }
    ";
    let vanilla = "fn material(input: MaterialInput) -> Surface {\n    \
            return Surface(input.albedo * input.tint * vec4(input.lightmap, 1.0));\n}\n";
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let manifest = "schema = 1\nid = \"t\"\nname = \"T\"\nversion = \"1\"\napi = \"0.2\"\n\
            [material]\nfile = \"material.wgsl\"\n";
    let files = [(MANIFEST, manifest), ("material.wgsl", vanilla)]
        .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
        .into();
    let report = check(&Pack::from_files(files).unwrap()).unwrap();
    let source = report.stages[0].source.clone()
        + horizon_shader_api::stages::PBR_STUB
        + super::super::native_post::line_helpers(false)
        + entry;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        multiview_mask: None,
        cache: None,
    });
    let size = wgpu::Extent3d {
        width: 16,
        height: 16,
        depth_or_array_layers: 1,
    };
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = target.create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &view,
            resolve_target: None,
            depth_slice: None,
            ops: Default::default(),
        })],
        ..Default::default()
    });
    pass.set_pipeline(&pipeline);
    pass.draw(0..3, 0..1);
    drop(pass);
    let screenshot = crate::gfx::copy_frame(&device, &mut encoder, &target, [16, 16]);
    queue.submit([encoder.finish()]);
    screenshot
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let drawn = screenshot.slice(..).get_mapped_range().unwrap().to_vec();
    // The entry's grid, multiplied as vanilla does: in gamma.
    let mut worst = 0;
    for (y, row) in drawn
        .chunks(crate::gfx::padded_row(16) as usize)
        .enumerate()
    {
        for (x, pixel) in row[..64].chunks(4).enumerate() {
            let c = [x as f32 / 15.0, y as f32 / 15.0];
            let albedo = [c[0], c[1], 1.0 - c[0]];
            let tint = [0.9, 1.0 - 0.5 * c[1], 0.7];
            let lightmap = [c[1], 0.8, 1.0 - c[1]];
            for i in 0..3 {
                let vanilla = (albedo[i] * tint[i] * lightmap[i] * 255.0).round() as u8;
                worst = worst.max(pixel[i].abs_diff(vanilla));
            }
        }
    }
    assert!(worst <= 1, "{worst}");
}

/// The vertex colour's alpha byte as the shaders read it back, on every device here: the
/// engine's terrain (`terrain_vertex`) its HDR tier, a pack's material
/// (`horizon_material_out`, with no quad look) whether its quad is a fluid's, the light
/// level it gives off (`MaterialInput.fluid`, `emission`) and the same tier, for each tier a
/// block has, each level and both kinds of quad, as mesher.rs writes them.
#[test]
fn the_vertex_alpha_reads_back_as_the_mesher_writes_it() {
    use crate::mesher::{WHOLE, as_fluid, emitting, giving_off};
    // (alpha byte, tier code, fluid, level): the codes are terrain.wgsl's `emission`.
    let tiers = [0, 1, 2, 3, 1 | WHOLE, 2 | WHOLE, 3 | WHOLE];
    let mut cases = Vec::new();
    for (tier, code) in tiers.into_iter().zip([0u32, 1, 2, 3, 5, 6, 7]) {
        for level in 0..=15u8 {
            let lit = giving_off(emitting(0xFF80_8080, tier), level);
            for (color, fluid) in [(lit, false), (as_fluid(lit), true)] {
                cases.push((color >> 24, code, fluid, u32::from(level)));
            }
        }
    }
    let entries = format!(
        "
@group(3) @binding(0) var<storage, read_write> test_out: array<vec2<u32>, 256>;
@vertex fn test_alpha(@builtin(vertex_index) v: u32) -> @builtin(position) vec4<f32> {{
    // As the vertex fetch converts a Unorm8x4 attribute (terrain.wgsl's `unorm8x4`).
    let color = vec4(0.5, 0.5, 0.5, f32(v) * (1.0 / 255.0));
    let engine = {PREFIX}terrain_vertex(vec3(0.0), vec2(0.0), 0u, color, vec2(0u), vec3(0.0),
        1.0);
    let pack = horizon_material_out(vec3(0.0), vec2(0.0), 0u, color, vec2(0.0), vec2(0u), 1.0);
    test_out[v] = vec2(engine.emission, pack.look);
    return vec4(2.0, 2.0, 2.0, 1.0);
}}
@fragment fn test_fs() -> @location(0) vec4<f32> {{
    return vec4(0.0);
}}
"
    );
    let stage = stage(
        "override gain: f32 = 1.0;\n\
             fn material(input: MaterialInput) -> Surface {\n    \
                 return Surface(input.albedo * input.emission * gain);\n}\n",
    );
    let source = stage.source.clone() + crate::gfx::looks::NO_LOOK_WGSL;
    let source = shader_source(
        &source,
        &[],
        &[],
        (false, false, false, false, false),
        false,
    ) + &entries;
    let _gpu = crate::gfx::test_gpu::lock();
    let instance = crate::gfx::test_gpu::instance();
    let mut tested = Vec::new();
    for adapter in pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all())) {
        let info = adapter.get_info();
        let device_name = format!("{} ({:?})", info.name, info.backend);
        let features = wgpu::Features::VERTEX_WRITABLE_STORAGE;
        if !adapter.features().contains(features) {
            eprintln!("{device_name}: no vertex storage writes");
            continue;
        }
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_features: features,
                required_limits: adapter.limits(),
                ..Default::default()
            }))
        else {
            continue;
        };
        let (globals, empty) = super::super::native_pack::tests::terrain_layouts(&device);
        let outs = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            bind_group_layouts: &[Some(&globals), Some(&empty), Some(&empty), Some(&outs)],
            ..Default::default()
        });
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(source.as_str().into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("test_alpha"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::PointList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("test_fs"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        // Group 0 of blank resources, as `native_pack`'s looks test binds it.
        let texture = |layers: u32, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: layers,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let sampled = wgpu::TextureUsages::TEXTURE_BINDING;
        let array = texture(2, sampled).create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let plain = texture(1, sampled).create_view(&Default::default());
        let sampler = device.create_sampler(&Default::default());
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16384,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        let resource = |binding: u32| match binding {
            0 => uniform.as_entire_binding(),
            2 | 4 => wgpu::BindingResource::Sampler(&sampler),
            3 | 12 => wgpu::BindingResource::TextureView(&plain),
            _ => wgpu::BindingResource::TextureView(&array),
        };
        let entries: Vec<_> = (0..=12)
            .map(|binding| wgpu::BindGroupEntry {
                binding,
                resource: resource(binding),
            })
            .collect();
        let terrain = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &globals,
            entries: &entries,
        });
        let none = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &empty,
            entries: &[],
        });
        let size = 256 * 8;
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let written = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        let read = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
        let out_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &outs,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: written.as_entire_binding(),
            }],
        });
        let view =
            texture(1, wgpu::TextureUsages::RENDER_ATTACHMENT).create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: Default::default(),
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &terrain, &[]);
        pass.set_bind_group(1, &none, &[]);
        pass.set_bind_group(2, &none, &[]);
        pass.set_bind_group(3, &out_group, &[]);
        pass.draw(0..256, 0..1);
        drop(pass);
        encoder.copy_buffer_to_buffer(&written, 0, &read, 0, size);
        queue.submit([encoder.finish()]);
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let got: Vec<[u32; 2]> =
            bytemuck::pod_collect_to_vec(&read.slice(..).get_mapped_range().unwrap());
        for &(byte, code, fluid, level) in &cases {
            // `horizon_material_out`'s `look`: without a look, face 0 and no shade's code;
            // the light-source code the engine's terrain reads.
            let look = u32::from(fluid) << 3 | level << 8 | code << 12;
            assert_eq!(
                got[byte as usize],
                [code, look],
                "{device_name}: alpha {byte:#04x} (tier {code}, fluid {fluid}, level {level})"
            );
        }
        tested.push(device_name);
    }
    crate::gfx::test_gpu::require_any_tested(
        !tested.is_empty(),
        "no device with VERTEX_WRITABLE_STORAGE",
    );
    eprintln!("read back on {tested:?}");
}

include!("tests_gpu.rs");
