use super::*;
use crate::gfx::static_entity_shader;

mod device_setup;
mod frame_state;

#[test]
fn android_suspend_drops_active_and_spare_surfaces_after_finishing_gpu_work() {
    for (mut active, mut spare) in [
        (Some(Arc::new(())), None),
        (None, Some(Arc::new(()))),
        (Some(Arc::new(())), Some(Arc::new(()))),
    ] {
        let old = [active.as_ref(), spare.as_ref()].map(|surface| surface.map(Arc::downgrade));
        let mut finished = false;
        drop_android_surfaces(&mut active, &mut spare, || {
            assert!(
                old.iter()
                    .flatten()
                    .all(|surface| surface.upgrade().is_some())
            );
            finished = true;
        });
        assert!(finished);
        assert!(
            old.iter()
                .flatten()
                .all(|surface| surface.upgrade().is_none())
        );
        drop_android_surfaces(&mut active, &mut spare, || panic!("already suspended"));
    }
}

/// Every WGSL shader file translates to HLSL as wgpu's DirectX 12 backend
/// writes it for FXC (shader model 5.1), entry point by entry point, and
/// every shader the OpenGL backend runs also translates to GLSL.
#[test]
fn shaders_translate_to_hlsl_for_directx_12_and_glsl_for_opengl() {
    fn wgsl_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                wgsl_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "wgsl") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    wgsl_files(
        std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")),
        &mut files,
    );
    assert!(files.len() >= 10, "{files:?}");
    // Improved transparency's files are appended to terrain.wgsl and entity.wgsl.
    let mut sources: Vec<(std::path::PathBuf, String)> = Vec::new();
    for path in files {
        let text = std::fs::read_to_string(&path).unwrap();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "oit.wgsl" || name == "gpu_occlusion.wgsl" || name == "hdr_light.wgsl" {
            // The shared maths: it needs the file it is appended to. GPU culling's
            // occlusion test is appended to gpu_culling.wgsl, on Vulkan alone.
            continue;
        } else if name == "rt_unpack.wgsl"
            || name == "terrain_mesh.wgsl"
            || name == "terrain_vis_mesh.wgsl"
        {
            // Appended to terrain.wgsl (`rt::scene`'s `Unpacker` and `mesh_shader`), on
            // ray tracing or mesh-shader devices.
            continue;
        } else if name == "terrain.wgsl" {
            sources.push((path, super::terrain_shader()));
        } else if name == "entity.wgsl" {
            sources.push((path, super::entity_shader()));
        } else if name == "border.wgsl" {
            sources.push((path, super::border_shader()));
        } else if name == "world_primitives.wgsl" {
            sources.push((path, super::world_primitives::shader()));
        } else if name == "stars.wgsl" || name == "custom_sky.wgsl" || name == "mod_celestial.wgsl"
        {
            sources.push((path, super::wgsl_prefix::HDR_LIGHT.to_owned() + &text));
        } else if name == "world_post.wgsl"
            || path.ends_with("frame_gen/interpolation.wgsl")
            || path.ends_with("frame_gen/motion.wgsl")
        {
            sources.push((path, super::world_warp::with_warp(&text)));
        } else if name == "terrain_mesh_cull.wgsl" {
            let shader = super::surface_setup::mesh_shader::cull_shader_with(Default::default());
            sources.push((path, shader));
        } else if name == "hdr.wgsl" {
            sources.push((path, super::hdr::shader()));
        } else if name == "hdr_stats.wgsl" {
            sources.push((path, super::hdr_stats::shader()));
        } else if name == "oit_world.wgsl" {
            let base = super::terrain_shader() + include_str!("../oit.wgsl");
            sources.push((path, base + &text));
        } else if name == "oit_features.wgsl" {
            let base = super::entity_shader() + include_str!("../oit.wgsl");
            sources.push((path, base + &text));
        } else if name == "native_end_sky.wgsl" {
            // This fragment uses the prefixed sky globals and ray functions from terrain.wgsl.
            let base = super::native_sky::vanilla_sky();
            sources.push((
                path,
                format!(
                    "{base}\n{text}\n@fragment fn end_color(in: horizon_sky_SkyOut) -> @location(0) vec4f {{
                        return vec4f(horizon_sky_input_color(horizon_sky_view_ray(in.ndc)), 1.0);
                    }}"
                ),
            ));
        } else if name == "static_entity.wgsl" {
            sources.push((path, static_entity_shader()));
        } else if name == "prepared_model.wgsl" {
            sources.push((
                path,
                super::entity_shader() + include_str!("../prepared_model.wgsl"),
            ));
        } else if name == "block_instance.wgsl" {
            sources.push((path, super::entity_shader() + &text));
        } else if name == "still_skull.wgsl" {
            sources.push((path, super::static_entity_shader() + &text));
        } else if matches!(
            name,
            "visbuffer.wgsl" | "quad_cull.wgsl" | "shadow_cull.wgsl"
        ) {
            // All three kernels use the terrain record decoder.
            sources.push((path, super::terrain_shader() + &text));
        } else if name == "oit_border.wgsl" {
            let base = super::border_shader() + include_str!("../oit.wgsl");
            sources.push((path, base + &text));
        } else if name == "oit_clouds.wgsl" {
            let base = super::entity_shader() + include_str!("../oit.wgsl");
            sources.push((path, base + &text));
        } else {
            sources.push((path, text));
        }
    }
    // The default override specializes written light away. Translate its active form too.
    let written: Vec<_> = sources
        .iter()
        .filter(|(path, _)| {
            matches!(
                path.file_name().and_then(|n| n.to_str()),
                Some("terrain.wgsl" | "entity.wgsl" | "stars.wgsl" | "custom_sky.wgsl")
            )
        })
        .map(|(path, source)| {
            (
                path.clone(),
                source.replace(
                    "override HDR_WRITE_LIGHT: bool = false;",
                    "override HDR_WRITE_LIGHT: bool = true;",
                ),
            )
        })
        .collect();
    sources.extend(written);
    let mut glsl_checked = 0;
    // Shaders the OpenGL backend runs must translate: skipping the ones
    // that fail hides exactly the bug where a shader GL needs cannot
    // compile (#9448).
    let mut glsl_failed = Vec::new();
    let mut translated = std::collections::HashSet::new();
    for (path, text) in sources {
        let module = naga::front::wgsl::parse_str(&text)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{}: {e:?}", path.display()));
        // A select between integer vectors on a vector of bools becomes GLSL's
        // mix(uvec3, uvec3, bvec3) (GLSL 4.5 or EXT_shader_integer_mix). Old AMD OpenGL
        // drivers (Radeon HD 7400M, driver 15.301) pick the float overload and refuse to
        // compile the terrain shader (#9892). Scalar selects become `?:` and work everywhere.
        let functions = module
            .functions
            .iter()
            .map(|(handle, f)| (f, &info[handle]))
            .chain(
                module
                    .entry_points
                    .iter()
                    .enumerate()
                    .map(|(i, e)| (&e.function, info.get_entry_point(i))),
            );
        for (function, function_info) in functions {
            for (handle, expression) in function.expressions.iter() {
                let naga::Expression::Select {
                    condition, accept, ..
                } = *expression
                else {
                    continue;
                };
                let vector_of = |h: naga::Handle<naga::Expression>| match *function_info[h]
                    .ty
                    .inner_with(&module.types)
                {
                    naga::TypeInner::Vector { scalar, .. } => Some(scalar.kind),
                    _ => None,
                };
                assert!(
                    vector_of(condition).is_none()
                        || !matches!(
                            vector_of(accept),
                            Some(naga::ScalarKind::Uint | naga::ScalarKind::Sint)
                        ),
                    "{} {:?}: select between integer vectors ({handle:?}): use scalar selects",
                    path.display(),
                    function.name
                );
            }
        }
        for entry in &module.entry_points {
            let (module, info) = naga::back::pipeline_constants::process_overrides(
                &module,
                &info,
                Some((entry.stage, &entry.name)),
                &Default::default(),
            )
            .unwrap();
            let mut hlsl = String::new();
            naga::back::hlsl::Writer::new(
                &mut hlsl,
                &naga::back::hlsl::Options::default(),
                &naga::back::hlsl::PipelineOptions {
                    entry_point: Some((entry.stage, entry.name.clone())),
                    multisampled: false,
                },
            )
            .write(&module, &info, None)
            .unwrap_or_else(|e| panic!("{} {}: {e}", path.display(), entry.name));
            assert!(!hlsl.is_empty());
            // OpenGL below 4.3 lacks ARB_arrays_of_arrays (#6267): no nested array may reach it.
            // Compute and storage-buffer shaders (culling, frame generation) never run on GL.
            if entry.stage == naga::ShaderStage::Compute
                || text.contains("var<storage")
                || text.contains("var<workgroup>")
            {
                continue;
            }
            for version in [330, 400] {
                let mut glsl = String::new();
                let glsl_result = naga::back::glsl::Writer::new(
                    &mut glsl,
                    &module,
                    &info,
                    &naga::back::glsl::Options {
                        version: naga::back::glsl::Version::Desktop(version),
                        ..Default::default()
                    },
                    &naga::back::glsl::PipelineOptions {
                        shader_stage: entry.stage,
                        entry_point: entry.name.clone(),
                        multiview: None,
                    },
                    Default::default(),
                )
                .and_then(|mut w| w.write());
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if let Err(e) = glsl_result {
                    glsl_failed.push(format!(
                        "{} {} (GLSL {version}): {e}",
                        path.display(),
                        entry.name
                    ));
                    continue;
                }
                translated.insert((name.to_owned(), entry.name.clone()));
                glsl_checked += 1;
                assert!(
                    !glsl.contains("ARB_arrays_of_arrays"),
                    "{} {} needs ARB_arrays_of_arrays on GLSL {version}",
                    path.display(),
                    entry.name
                );
            }
        }
    }
    assert!(
        glsl_failed.is_empty(),
        "shaders the OpenGL backend runs must translate:\n{}",
        glsl_failed.join("\n")
    );
    // These read the world's depth through `textureLoad`; before #9448 their
    // depth binding could not translate, so TAA and the blit never came up. The HUD's
    // CIT glint sampled one image through two samplers until arismoko/horizon#2386.
    for (file, entry) in [
        ("world_post.wgsl", "fs_taa"),
        ("pack_post.wgsl", "fs_blit"),
        ("hud.wgsl", "fs_cit_glint"),
    ] {
        assert!(
            translated.contains(&(file.to_owned(), entry.to_owned())),
            "{file} {entry} must translate to GLSL"
        );
    }
    assert!(glsl_checked >= 10, "{glsl_checked} GLSL translations");
}
#[test]
fn gl_sprite_arrays_are_neither_2d_textures_nor_cube_maps() {
    for (count, gl) in [(1, 2), (2, 2), (5, 5), (6, 7), (12, 13), (2048, 2048)] {
        assert_eq!(super::array_layers(count, true), gl);
        assert_eq!(super::array_layers(count, false), count);
    }
}
/// For a pack past eight arrays, terrain.wgsl binds sixteen and samples each of them.
#[test]
fn terrain_binds_sixteen_sprite_arrays_for_a_pack_that_needs_them() {
    let source = world_warp::with_warp(
        &(wgsl_prefix::HDR_LIGHT.to_owned() + &more_sprite_arrays(include_str!("../terrain.wgsl"))),
    );
    let module = naga::front::wgsl::parse_str(&source).unwrap();
    let arrays = module
        .global_variables
        .iter()
        .filter(|(_, v)| v.name.as_deref().is_some_and(|n| n.starts_with("sprites")))
        .count();
    assert_eq!(arrays, MORE_SPRITE_ARRAYS as usize);
    for call in ["textureSampleGrad", "textureSampleLevel"] {
        assert!(source.contains(&format!("case 7u: {{ return {call}(sprites_7,")));
        assert!(source.contains(&format!("default: {{ return {call}(sprites_15,")));
    }
    naga::valid::Validator::new(Default::default(), naga::valid::Capabilities::all())
        .validate(&module)
        .unwrap();
}

/// Serializes the tests that note the process-global adapter arrays and wait state
/// below, so their notes cannot land between another one's asserts.
static ADAPTER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A resource load fits its block textures into the arrays the opened adapter binds:
/// eight before any adapter is open and on one that samples fewer than 32 textures per
/// stage, so the missing texture stands in for the rest instead of the renderer failing.
#[test]
fn resource_loads_plan_for_the_opened_adapters_sprite_arrays() {
    let _guard = ADAPTER_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let split = sprite_split() as usize;
    assert_eq!(crate::sprites::max_layers(), 8 * split, "no adapter yet");
    let limits = |textures| wgpu::Limits {
        max_sampled_textures_per_shader_stage: textures,
        ..wgpu::Limits::default()
    };
    note_adapter_sprite_arrays(&limits(16));
    assert_eq!(crate::sprites::max_layers(), 8 * split);
    note_adapter_sprite_arrays(&limits(32));
    assert_eq!(crate::sprites::max_layers(), 16 * split);
    note_adapter_sprite_arrays(&limits(16));
}

/// A resource load that waits for the expected renderer's adapter goes on once the
/// renderer notes it (#21509).
#[test]
fn a_waiting_resource_load_goes_on_once_the_adapter_is_noted() {
    let _guard = ADAPTER_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Start from no adapter noted, whatever ran before: otherwise `await_adapter`
    // below returns at once and this test proves nothing.
    *ADAPTER_WAIT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = AdapterWait {
        expected: false,
        noted: false,
    };
    expect_adapter();
    let limits = wgpu::Limits {
        max_sampled_textures_per_shader_stage: 16,
        ..wgpu::Limits::default()
    };
    let renderer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        note_adapter_sprite_arrays(&limits);
    });
    let started = std::time::Instant::now();
    await_adapter();
    assert!(started.elapsed() < ADAPTER_WAIT_LIMIT);
    assert!(ADAPTER_WAIT.lock().unwrap().noted);
    renderer.join().unwrap();
}

/// A renderer that isn't built puts the bound arrays back, so the one kept builds
/// shaders for its own layout; a built one keeps its count.
#[test]
fn a_failed_renderer_puts_the_bound_arrays_back() {
    let count = std::sync::atomic::AtomicU32::new(MORE_SPRITE_ARRAYS);
    drop(BoundArrays::set(&count, SPRITE_ARRAYS));
    assert_eq!(count.into_inner(), MORE_SPRITE_ARRAYS);
    let count = std::sync::atomic::AtomicU32::new(SPRITE_ARRAYS);
    let mut built = BoundArrays::set(&count, MORE_SPRITE_ARRAYS);
    built.kept = true;
    drop(built);
    assert_eq!(count.into_inner(), MORE_SPRITE_ARRAYS);
}

/// OpenGL's terrain without emissive overlays compiles their loop out, which old Intel
/// drivers run very slowly even with an empty table (#31760).
#[test]
fn terrain_without_emissive_overlays_translates_to_glsl() {
    let source = super::without_emissive(&super::terrain_shader());
    let module = naga::front::wgsl::parse_str(&source).unwrap();
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
    let stage = naga::ShaderStage::Vertex;
    let (module, info) = naga::back::pipeline_constants::process_overrides(
        &module,
        &info,
        Some((stage, "vs_terrain")),
        &Default::default(),
    )
    .unwrap();
    let mut glsl = String::new();
    naga::back::glsl::Writer::new(
        &mut glsl,
        &module,
        &info,
        &naga::back::glsl::Options {
            version: naga::back::glsl::Version::Desktop(400),
            ..Default::default()
        },
        &naga::back::glsl::PipelineOptions {
            shader_stage: stage,
            entry_point: "vs_terrain".into(),
            multiview: None,
        },
        naga::proc::BoundsCheckPolicies::default(),
    )
    .unwrap()
    .write()
    .unwrap();
    assert!(glsl.contains("const bool EMISSIVE_LAYERS = false;"));
}

#[test]
fn plain_solid_shaders_translate_for_every_backend() {
    // `SolidPipeline::plain` builds terrain.wgsl's solid entries with `HDR_LIGHTING`
    // off on every backend: they must still translate (the other test translates them
    // with the constants' defaults).
    let module = naga::front::wgsl::parse_str(&super::terrain_shader()).unwrap();
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
    let stage = naga::ShaderStage::Fragment;
    let constants = [("HDR_LIGHTING".to_owned(), 0.0)].into_iter().collect();
    for entry in ["fs_solid", "fs_opaque"] {
        let (module, info) = naga::back::pipeline_constants::process_overrides(
            &module,
            &info,
            Some((stage, entry)),
            &constants,
        )
        .unwrap();
        let msl = naga::back::msl::write_string(
            &module,
            &info,
            &naga::back::msl::Options {
                fake_missing_bindings: true,
                ..Default::default()
            },
            &naga::back::msl::PipelineOptions {
                entry_point: Some((stage, entry.to_owned())),
                ..Default::default()
            },
        );
        // Metal compiles the lighting out from this constant.
        assert!(
            msl.unwrap()
                .0
                .contains("constant bool HDR_LIGHTING = false;"),
            "{entry}"
        );
        let mut hlsl = String::new();
        naga::back::hlsl::Writer::new(
            &mut hlsl,
            &Default::default(),
            &naga::back::hlsl::PipelineOptions {
                entry_point: Some((stage, entry.to_owned())),
                multisampled: false,
            },
        )
        .write(&module, &info, None)
        .unwrap_or_else(|e| panic!("{entry}: {e}"));
        let mut glsl = String::new();
        naga::back::glsl::Writer::new(
            &mut glsl,
            &module,
            &info,
            &naga::back::glsl::Options {
                version: naga::back::glsl::Version::Desktop(330),
                ..Default::default()
            },
            &naga::back::glsl::PipelineOptions {
                shader_stage: stage,
                entry_point: entry.to_owned(),
                multiview: None,
            },
            Default::default(),
        )
        .and_then(|mut w| w.write())
        .unwrap_or_else(|e| panic!("{entry}: {e}"));
    }
}
#[test]
fn chunk_fade_is_vanillas_get_visibility() {
    use super::{chunk_visibility, fade_millis};
    assert_eq!(fade_millis(0.75), 750);
    assert_eq!(fade_millis(0.0), 0);
    assert_eq!(chunk_visibility(0, 750), 0.0_f32);
    assert_eq!(chunk_visibility(375, 750), 0.5);
    assert_eq!(chunk_visibility(750, 750), 1.0);
    assert_eq!(chunk_visibility(0, 0), 1.0, "Off: whole at once");
    assert_eq!(chunk_visibility(u64::MAX, 750), 1.0);
}
#[test]
fn section_compiled_and_visible_gates_on_compile_and_visibility_threshold() {
    use super::section_fade::section_compiled_and_visible;
    use std::time::{Duration, Instant};

    let t0 = Instant::now();
    // Uncompiled sections never pass, even if no fade or past threshold.
    assert!(!section_compiled_and_visible(false, None, 0, t0));
    assert!(!section_compiled_and_visible(
        false,
        Some(&t0),
        750,
        t0 + Duration::from_millis(750),
    ));
    // Compiled with fade disabled (0 ms) passes immediately.
    assert!(section_compiled_and_visible(true, Some(&t0), 0, t0));
    // Compiled with 1000 ms fade waits until elapsed / fade >= 0.3 (300 ms).
    assert!(!section_compiled_and_visible(
        true,
        Some(&t0),
        1000,
        t0 + Duration::from_millis(299),
    ));
    assert!(section_compiled_and_visible(
        true,
        Some(&t0),
        1000,
        t0 + Duration::from_millis(300),
    ));
    // Compiled section without an upload timestamp (e.g. fading over LOD) is visible.
    assert!(section_compiled_and_visible(true, None, 1000, t0));
}
/// Iris 1.11.7's terrain `gl_Vertex`, read back by a probe pack of ours, is each block's
/// position minus the camera with its fraction rounded to 1/65536 block: these are the
/// fractions (in 65536ths) it implied, for eyes at y 69.62 and 82.92, at x 100.3 and
/// 40000.3, at z -13.7 and 20000.7, and off the grid by a fraction of a 65536th.
#[test]
fn a_shader_pack_s_terrain_is_drawn_from_the_camera_in_65536ths() {
    let eye = |x: f64, feet: f64, z: f64| glam::DVec3::new(x, feet + f64::from(1.62f32), z);
    let cases = [
        (eye(13.5, 68.0, -13.5), [32768.0, 40632.0, 32768.0]),
        (eye(13.5, 81.3, -13.5), [32768.0, 60293.0, 32768.0]),
        (eye(100.3, 90.0, -13.7), [19661.0, 40632.0, 19661.0]),
        (eye(40000.3, 120.0, 20000.7), [19661.0, 40632.0, 45875.0]),
        (
            eye(
                13.0 + 0.7 / 8192.0,
                81.0 + 0.3 / 8192.0,
                -13.0 - 0.6 / 8192.0,
            ),
            [6.0, 40635.0, 65531.0],
        ),
    ];
    for (camera, sixty_fifths) in cases {
        let from = super::pack_terrain_camera(camera);
        let fraction = (from - camera.floor()) * 65536.0;
        assert_eq!(fraction.to_array(), sixty_fifths, "{camera}");
    }
}
#[test]
fn section_instance_carries_the_fade_in_the_step() {
    use super::section_instance;
    let step = 1.0 / crate::mesher::UV_STEPS;
    // Fully visible (the option Off) is exactly the record from before the fade.
    assert_eq!(
        section_instance([1.0, 2.0, 3.0], 0, 1.0),
        [1.0, 2.0, 3.0, step]
    );
    for visibility in [0.0_f32, 0.25, 0.5, 0.999] {
        let w = section_instance([0.0; 3], 0, visibility)[3];
        let bits = w.to_bits();
        assert_eq!(f32::from_bits(bits & 0xff80_0000), step);
        let read = 1.0 - (bits & 0x7f_ffff) as f32 / 8_388_608.0;
        assert!((read - visibility).abs() < 1e-6, "{visibility}: {read}");
    }
    // A section fading in over far terrain keeps its dither code unchanged.
    assert_eq!(section_instance([0.0; 3], 7, 0.5)[3], -(7.0 + step));
}
/// A section as `Renderer::upload_mesh` makes one, with `solid` and
/// `translucent` quads, fading in over far terrain since `fading`.
pub(super) fn section(
    solid: u32,
    translucent: u32,
    fading: Option<std::time::Instant>,
) -> super::SectionGpu {
    super::SectionGpu {
        page: 0,
        start: 0,
        translucent_at: (0, u64::from(solid) * 4),
        solid,
        solid_slots: u64::from(solid) * 4,
        packed_far: false,
        narrow: false,
        packed: false,
        sides: crate::mesher::Sides::unsorted(solid),
        translucent,
        translucent_slots: u64::from(translucent) * 4,
        translucent_packed: false,
        has_opaque_translucent: translucent > 0,
        sort: super::translucency::SortState::new(Vec::new()),
        sorted_indices: None,
        flat_id: None,
        gpu_id: None,
        gpu_fading: false,
        uploaded: None,
        fading,
        leaving: None,
        animated_layers: Box::new([]),
        ray_looks: Default::default(),
    }
}
/// A section's fade (`SectionGpu::drawn_faded`) only ends as time goes on,
/// never while it leaves or is held, and by its `fade_end`, at most 10 ms
/// after it has (a fade-in over far terrain is whole 9.4 ms before
/// `lod::FADE`): fading in over far terrain or not, first uploaded or not,
/// both, at every chunk fade-in time, in 1 ms steps over 3 s and at its end.
#[test]
fn a_fade_ends_by_its_deadline_and_never_comes_back() {
    use super::FadeInputs;
    use crate::{fast_hash::FxHashSet, section_map::SectionMap};
    use std::time::{Duration, Instant};
    let ms = Duration::from_millis;
    // The steps start at `zero`; what began `t` ms before it began off the steps.
    let zero = Instant::now() + Duration::from_secs(3);
    let ago = |t: u64| zero - ms(t) + Duration::from_micros(370);
    let key = (3, 5, -2);
    // Neither leaving nor held, leaving, held, both.
    let states = [(false, false), (true, false), (false, true), (true, true)];
    for fading in [None, Some(0), Some(300), Some(590), Some(700)] {
        for up in [None, Some(0), Some(1), Some(740), Some(2_500)] {
            let uploaded: SectionMap<_> = up.map(|t| (key, ago(t))).into_iter().collect();
            for (leaving, held) in states {
                let mut s = section(1, 0, fading.map(ago));
                s.leaving = leaving.then(|| ago(250));
                let retiring: FxHashSet<_> = held.then_some(key).into_iter().collect();
                for fade_ms in [0, 1, 50, 300, 750, 2_000] {
                    let case = (fading, up, leaving, held, fade_ms);
                    let at = |now: Instant| FadeInputs {
                        now,
                        fade_ms,
                        uploaded: &uploaded,
                        retiring: &retiring,
                    };
                    let faded = |now: Instant| s.drawn_faded(key, at(now));
                    let end = s.fade_end(key, at(zero));
                    if leaving || held {
                        assert!(end.is_none(), "{case:?}: an end");
                    }
                    let mut was = true;
                    for t in 0..=3_000 {
                        let now = zero + ms(t);
                        let is = faded(now);
                        assert!(was || !is, "{case:?}: faded again at {t} ms");
                        was = is;
                        if leaving || held {
                            assert!(is, "{case:?}: whole at {t} ms");
                        } else if end.is_none_or(|end| now >= end) {
                            assert!(!is, "{case:?}: faded at {t} ms, past its end");
                        }
                    }
                    if let Some(end) = end {
                        assert!(!faded(end), "{case:?}: faded at its end");
                        assert!(faded(end - ms(10)), "{case:?}: whole 10 ms before it");
                    }
                }
            }
        }
    }
}
/// GPU culling's fading sections over 5 s of 16 ms frames, with no device
/// (`mark_fades`): some 2,000 sections come, fading in as vanilla does or
/// over far terrain, are meshed again, leave over far terrain, are held while
/// it comes in and let go, and go, while the chunk fade-in time goes 750 ms,
/// 2 s, Off and 750 ms. After every frame the GPU keeps only whole sections,
/// the walk lists every other one, each record's flag is its section's, and
/// a flagged section that neither leaves nor is held still faded a frame
/// before. Each kind of event flags sections, and thousands go back. Once
/// GPU culling is switched off (`forget_records`), every mark is the one a
/// section has while it is off.
#[test]
#[ignore = "daily"]
fn fading_sections_go_to_the_cpu_and_come_back() {
    use super::{
        FadeInputs, SectionGpu, SectionKey, decide_fade, forget_records, gpu_culling, hold_fading,
        mark_fades,
    };
    use crate::{fast_hash::FxHashSet, section_map::SectionMap};
    use std::time::{Duration, Instant};
    /// The level's sections: those at y -1 and 14 have no record.
    const ROWS: usize = 14;
    const FRAME: Duration = Duration::from_millis(16);
    /// The renderer's sections and what their fades depend on, and GPU
    /// culling's records and ends.
    #[derive(Default)]
    struct Sim {
        sections: super::resident::Resident<SectionGpu>,
        records: gpu_culling::Records,
        fades: gpu_culling::Fades,
        uploaded: SectionMap<Instant>,
        retiring: FxHashSet<SectionKey>,
    }
    impl Sim {
        /// `Renderer::upload` at `at`: a new section, fading in over far
        /// terrain if `far`, or one meshed again.
        fn upload(&mut self, key: SectionKey, quads: (u32, u32), far: bool, at: Instant) {
            self.retiring.remove(&key);
            let fading = match self.sections.find(key) {
                Some(old) => old.fading,
                None => far.then_some(at),
            };
            if fading.is_none() && !self.uploaded.contains_key(&key) {
                self.uploaded.insert(key, at);
            }
            self.release(key);
            let mut s = section(quads.0, quads.1, fading);
            if s.gpu_recorded(key, ROWS) {
                if let Some(fade_ms) = self.fades.fade_ms {
                    let f = FadeInputs {
                        now: at,
                        fade_ms,
                        uploaded: &self.uploaded,
                        retiring: &self.retiring,
                    };
                    s.gpu_fading = decide_fade(&s, key, &mut self.fades, f);
                }
                s.gpu_id = Some(self.records.insert(s.record(key, None)));
            }
            let marked = s.listed(key, ROWS);
            self.sections.insert_marked(key, s, None, marked);
        }
        /// `Renderer::release_section`.
        fn release(&mut self, key: SectionKey) {
            if let Some(id) = self.sections.remove(key).and_then(|s| s.gpu_id) {
                self.records.remove(id);
            }
        }
        /// `Renderer::leave_section`: its column gone (`remove_columns`), or
        /// no longer left out by far terrain while held (`set_lod_cutout`).
        fn leave(&mut self, key: SectionKey, at: Instant) {
            self.uploaded.remove(&key);
            if let Some(s) = self.sections.find_mut(key)
                && s.leaving.is_none()
            {
                s.leaving = Some(at);
                hold_fading(&mut self.sections, &mut self.records, key);
            }
        }
        /// `Renderer::remove_columns`' held section: far terrain comes in under it.
        fn hold(&mut self, key: SectionKey) {
            self.uploaded.remove(&key);
            self.retiring.insert(key);
            hold_fading(&mut self.sections, &mut self.records, key);
        }
        fn flagged(&self, key: SectionKey) -> bool {
            self.sections.find(key).is_some_and(|s| s.gpu_fading)
        }
    }
    let mut seed = 0x2545_f491_u32;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    // 16 x 16 columns of sections at y -1 to 14.
    let key = |r: u32| {
        let [x, y, z] = [0, 4, 8].map(|shift| ((r >> shift) % 16) as i32);
        (x, y - 1, z)
    };
    // Solid quads alone, with translucent ones, or translucent ones alone.
    let kinds = [(64, 0), (64, 0), (64, 0), (64, 16), (64, 16), (0, 16)];
    let quads = |r: u32| kinds[r as usize % 6];
    let start = Instant::now();
    let mut sim = Sim::default();
    for r in 0..4_096 {
        if next().is_multiple_of(2) {
            sim.upload(key(r), quads(next()), next().is_multiple_of(2), start);
        }
    }
    // Flags set by an upload, `leave_section`, a held section and a fade-in
    // time (GPU culling switched on in the first frame), and dropped.
    let (mut set_by, mut handed_back) = ([0; 4], 0);
    let mut last = start;
    for frame in 0..=312 {
        let now = start + FRAME * frame;
        for event in 0..12 {
            let at = last + (now - last) * (event + 1) / 13;
            let r = next();
            let k = key(r);
            let was = sim.flagged(k);
            let kind = match (r >> 20) % 16 {
                0..=7 => {
                    sim.upload(k, quads(r >> 12), (r >> 24).is_multiple_of(2), at);
                    0
                }
                8 | 9 => {
                    sim.leave(k, at);
                    1
                }
                10 | 11 => {
                    sim.hold(k);
                    2
                }
                12 => {
                    // Far terrain no longer leaves a held section's column out.
                    let held = sim.retiring.iter().next().copied();
                    if let Some(held) = held {
                        sim.retiring.remove(&held);
                        sim.leave(held, at);
                    }
                    continue;
                }
                _ => {
                    sim.uploaded.remove(&k);
                    sim.release(k);
                    continue;
                }
            };
            if !was && sim.flagged(k) {
                set_by[kind] += 1;
            }
        }
        // Those faded out go (`release_left`).
        let gone = |t: Instant| now.saturating_duration_since(t) >= super::lod::FADE;
        let left: Vec<SectionKey> = sim
            .sections
            .iter()
            .filter(|(_, s, _)| s.leaving.is_some_and(gone))
            .map(|(k, ..)| k)
            .collect();
        for k in left {
            sim.release(k);
        }
        let flagged_before: FxHashSet<SectionKey> = sim
            .sections
            .iter()
            .filter(|(_, s, _)| s.gpu_fading)
            .map(|(k, ..)| k)
            .collect();
        let fade_ms = [750, 2_000, 0, 750][frame as usize * 4 / 313];
        let f = FadeInputs {
            now,
            fade_ms,
            uploaded: &sim.uploaded,
            retiring: &sim.retiring,
        };
        mark_fades(&mut sim.sections, &mut sim.records, &mut sim.fades, ROWS, f);
        let a_frame_before = FadeInputs {
            now: now - FRAME,
            ..f
        };
        let mut flagged = 0;
        for (k, s, _) in sim.sections.iter() {
            let marked = sim.sections.is_marked(k);
            assert_eq!(marked, s.listed(k, ROWS), "frame {frame}, {k:?}: its mark");
            // The GPU draws its solid quads whole, or the walk lists it.
            assert!(
                s.solid == 0 || s.gpu_draws_solid(true) || marked,
                "frame {frame}, {k:?}: drawn by neither"
            );
            assert!(
                !s.gpu_draws_solid(true) || !s.drawn_faded(k, f),
                "frame {frame}, {k:?}: drawn whole by the GPU while it fades"
            );
            if let Some(id) = s.gpu_id {
                let record = s.record(k, None);
                assert_eq!(sim.records.at(id), Some(&record), "frame {frame}, {k:?}");
            }
            if s.gpu_fading {
                flagged += 1;
                set_by[3] += usize::from(!flagged_before.contains(&k));
                if s.leaving.is_none() && !sim.retiring.contains(&k) {
                    assert!(
                        s.drawn_faded(k, a_frame_before),
                        "frame {frame}, {k:?}: flagged a frame after its fade"
                    );
                }
            } else {
                handed_back += usize::from(flagged_before.contains(&k));
            }
        }
        assert_eq!(sim.records.fading(), flagged, "frame {frame}");
        last = now;
    }
    assert!(set_by.iter().all(|&n| n > 20), "flags set {set_by:?}");
    // Over a thousand: the half of the uploads over far terrain come in whole.
    assert!(handed_back > 1_000, "{handed_back} handed back");
    // Switched off with sections still flagged: none keeps a record or a
    // flag, and each is marked as while GPU culling is off.
    assert!(sim.records.fading() > 0, "none flagged at the end");
    forget_records(&mut sim.sections, ROWS);
    for (k, s, _) in sim.sections.iter() {
        assert!(s.gpu_id.is_none() && !s.gpu_fading, "{k:?}: kept once off");
        let off = s.translucent > 0 || !s.gpu_recorded(k, ROWS);
        assert_eq!(sim.sections.is_marked(k), off, "{k:?}: its mark once off");
    }
}
#[test]
fn terrain_attributes_follow_the_terrain_vertex() {
    use super::TerrainVertex;
    use std::mem::offset_of;
    let offsets = super::TERRAIN_ATTRIBUTES.map(|a| (a.shader_location, a.offset as usize));
    assert_eq!(
        offsets,
        [
            (0, offset_of!(TerrainVertex, pos)),
            (1, offset_of!(TerrainVertex, uv)),
            (2, offset_of!(TerrainVertex, layer)),
            (4, offset_of!(TerrainVertex, light)),
            (3, offset_of!(TerrainVertex, color)),
        ]
    );
    assert_eq!(std::mem::size_of::<TerrainVertex>(), 24);
}
#[test]
fn cracks_multiply_instead_of_covering_the_block() {
    let blend = super::CRUMBLING_BLEND;
    assert_eq!(blend.color.src_factor, wgpu::BlendFactor::Dst);
    assert_eq!(blend.color.dst_factor, wgpu::BlendFactor::Src);
    assert_eq!(blend.alpha.src_factor, wgpu::BlendFactor::One);
    assert_eq!(blend.alpha.dst_factor, wgpu::BlendFactor::Zero);
}
#[test]
fn hdr_screenshots_keep_every_10_bit_step() {
    // Rgb10a2Unorm: red in the low 10 bits, then green, then blue.
    let px = |r: u32, g: u32, b: u32| (r | g << 10 | b << 20 | 3 << 30).to_le_bytes();
    let out = super::hdr10_to_rgb16(&[px(0, 1023, 512)]);
    assert_eq!(out, [0, 0, 0xff, 0xff, 0x80, 0x20]);
    assert_eq!(
        super::hdr_screenshot_path(std::path::Path::new("screenshots/2026-10-28_12.00.00.png")),
        std::path::Path::new("screenshots/2026-10-28_12.00.00-hdr.png")
    );
}
#[test]
fn texture_filtering_samplers() {
    use super::{sampler_anisotropy, sprite_sampler_descriptor};
    // LevelRenderer.chunkLayerSampler: linear both ways, clamped, in every mode.
    for aniso in [1, 8] {
        let d = sprite_sampler_descriptor(aniso);
        assert_eq!(d.mag_filter, wgpu::FilterMode::Linear);
        assert_eq!(d.min_filter, wgpu::FilterMode::Linear);
        assert_eq!(d.mipmap_filter, wgpu::MipmapFilterMode::Linear);
        assert_eq!(d.address_mode_v, wgpu::AddressMode::ClampToEdge);
        assert_eq!(d.anisotropy_clamp, aniso);
    }
    assert_eq!(
        [1, 2, 3].map(sampler_anisotropy),
        [2, 4, 8],
        "Options.maxAnisotropyValue is 1 << bit"
    );
}
#[test]
fn pack_atlas_padding_counts_the_anisotropy_bit_only_when_anisotropic() {
    use super::pack_anisotropy_bit;
    // Vanilla's Stitcher: `anisotropyBit = maxAnisotropyBit` with anisotropic filtering on,
    // else 0; its padding is `1 << mip << max(bit - 1, 0)`, so 2x (bit 1) pads like no
    // anisotropy and 4x/8x (bits 2, 3) pad more.
    assert_eq!([0, 1].map(|f| pack_anisotropy_bit(f, 8)), [0, 0]);
    assert_eq!(
        [2, 4, 8, 16].map(|a| pack_anisotropy_bit(2, a)),
        [1, 2, 3, 4]
    );
    let shift = |f, a| pack_anisotropy_bit(f, a).saturating_sub(1);
    assert_eq!(shift(0, 1), shift(2, 2), "2x pads like no anisotropy");
    assert_eq!(shift(2, 2), 0);
    assert_eq!(shift(2, 4), 1);
    assert_eq!(shift(2, 8), 2);
    use super::pack_atlas_padding_changes;
    assert!(
        !pack_atlas_padding_changes(0, 1, 2, 2),
        "0 -> 2x keeps layout"
    );
    assert!(pack_atlas_padding_changes(0, 1, 2, 4), "0 -> 4x restitches");
    assert!(
        pack_atlas_padding_changes(2, 4, 2, 8),
        "4x -> 8x restitches"
    );
    assert!(
        pack_atlas_padding_changes(2, 8, 0, 1),
        "8x -> none restitches"
    );
    assert!(
        pack_atlas_padding_changes(2, 2, 2, 4),
        "2x -> 4x restitches"
    );
    assert!(!pack_atlas_padding_changes(0, 1, 1, 1), "RGSS keeps layout");
}
#[test]
fn filtering_uniform_precomputes_log2_sprite_size() {
    assert_eq!(super::filtering_uniform(1, 16, 4), [1.0, 16.0, 4.0, 4.0]);
    assert_eq!(super::filtering_uniform(1, 16, 3), [1.0, 16.0, 0.0, 4.0]);
    assert_eq!(super::filtering_uniform(2, 32, 5), [2.0, 32.0, 5.0, 5.0]);
    assert_eq!(super::filtering_uniform(0, 64, 4), [0.0, 64.0, 0.0, 6.0]);
    assert_eq!(super::filtering_uniform(0, 1, 0), [0.0, 1.0, 0.0, 0.0]);
    // Zero width or oversized mip count must never panic or produce NaN/infinity.
    assert_eq!(super::filtering_uniform(1, 0, 4), [1.0, 0.0, 0.0, 0.0]);
    assert_eq!(super::filtering_uniform(1, 16, 32), [1.0, 16.0, 0.0, 4.0]);
    // Non-power-of-two resource pack sprites still store exact f32 log2(width).
    for width in [24u32, 48, 96] {
        let f = super::filtering_uniform(1, width, 2);
        assert_eq!(f[1], width as f32);
        assert_eq!(f[2], 0.0);
        assert_eq!(f[3].to_bits(), (width as f32).log2().to_bits());
    }
}
#[test]
fn packed_corner_shift_div_255_and_axis_unpack_are_bit_exact() {
    // Exhaustive proof over all 65,536 byte pairs for terrain.wgsl's `mul_div_255`.
    for g in 0u32..=255 {
        for ch in 0u32..=255 {
            let x = g * ch;
            let fast = ((x + 1) * 257) >> 16;
            assert_eq!(fast, x / 255, "g={g} ch={ch}");
        }
    }
    // Exhaustive proof over all 192 (axis, side, start, dir, corner) combinations against
    // `mesher::packed::packed_vertex` (modulo-free branchless axis & step unpacking).
    let block = [3u32, 7, 11];
    for axis in 0u32..3 {
        for side in 0u32..2 {
            for start in 0u32..4 {
                for dir in 0u32..2 {
                    let orient = block[0]
                        | (block[1] << 4)
                        | (block[2] << 8)
                        | (axis << 12)
                        | (side << 14)
                        | (start << 15)
                        | (dir << 17);
                    let words = [0xff80_4020, 0xffff_ffff, 0, 0, 0, orient << 12];
                    for corner in 0u32..4 {
                        let step = (start + if dir == 1 { 4 - corner } else { corner }) & 3;
                        let dw = step >> 1;
                        let du = (step ^ dw) & 1;
                        let a0 = axis == 0;
                        let a1 = axis == 1;
                        let offset = [
                            if a0 {
                                side
                            } else if a1 {
                                dw
                            } else {
                                du
                            },
                            if a0 {
                                du
                            } else if a1 {
                                side
                            } else {
                                dw
                            },
                            if a0 {
                                dw
                            } else if a1 {
                                du
                            } else {
                                side
                            },
                        ];
                        let pos = [
                            (block[0] + offset[0]) as f32,
                            (block[1] + offset[1]) as f32,
                            (block[2] + offset[2]) as f32,
                        ];
                        let expected =
                            crate::mesher::packed::packed_vertex(&words, corner as usize);
                        assert_eq!(
                            pos, expected.pos,
                            "axis={axis} side={side} start={start} dir={dir} corner={corner}"
                        );
                    }
                }
            }
        }
    }
}
/// A wall of merged quads and single faces has no gap: the single faces' corners along a merged
/// quad's edge are rounded to the raster grid off that edge, and pixels between the two showed
/// what is behind the wall (#29281). Nor does a merged quad show over the faces beside it: not
/// through a spyglass, nor in a view whose eye is far from the camera positions are around.
#[test]
fn merged_quads_leave_no_gaps_beside_smaller_faces() {
    use crate::gfx::test_gpu;
    use crate::mesher::{OPAQUE_LAYER, TerrainVertex, packed};
    use glam::Vec3;

    const SIZE: u32 = 1024;
    // A section's whole wall at z = 0: single faces, then a merged quad over every third row.
    let face = |x: u8, y: u8, w: u8, h: u8| {
        let corner = |cx: u8, cy: u8| TerrainVertex {
            pos: [f32::from(x + cx * w), f32::from(y + cy * h), 0.0],
            uv: [u16::from(cx) * 32768, u16::from(cy) * 32768],
            layer: OPAQUE_LAYER,
            light: 0,
            color: u32::MAX,
        };
        let quad = [corner(0, 0), corner(1, 0), corner(1, 1), corner(0, 1)];
        packed::pack_quad_with_size(&quad, packed::WHITE, w, h).expect("packs")
    };
    let (merged_rows, single_rows): (Vec<u8>, Vec<u8>) = (0..16).partition(|y| y % 3 == 0);
    let mut records: Vec<_> = single_rows
        .iter()
        .flat_map(|&y| (0..16).map(move |x| face(x, y, 1, 1)))
        .collect();
    let merged_from = records.len();
    records.extend(merged_rows.iter().map(|&y| face(0, y, 16, 1)));
    let words: Vec<String> = records
        .iter()
        .flat_map(|r| r.map(|w| format!("{w}u")))
        .collect();
    let source = super::terrain_shader()
        + &format!(
            "
struct TestOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) shade: f32,
}}
// The section's origin is its instance's.
@vertex fn test_wall(@builtin(vertex_index) v: u32, @location(0) origin: vec3<f32>) -> TestOut {{
    var words = array<u32, {count}>({words});
    let r = 6u * (v / 6u);
    let k = v % 6u;
    let corner = select(k - 2u, k, k < 3u) & 3u;
    let c = packed_corner(vec3(words[r], words[r + 1u], words[r + 2u]),
        vec3(words[r + 3u], words[r + 4u], words[r + 5u]), select(corner, 0u, k == 3u));
    return TestOut(globals.view_proj * vec4(corner_position(c, origin) + origin, 1.0),
        select(0.5, 1.0, v / 6u >= {merged_from}u));
}}
@fragment fn test_shade(in: TestOut) -> @location(0) vec4<f32> {{
    return vec4(in.shade);
}}
",
            count = words.len(),
            words = words.join(", "),
        );
    let _gpu = test_gpu::lock();
    let Some((_, device, queue)) = test_gpu::optional_device() else {
        return;
    };
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Merged quads test"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let format = wgpu::TextureFormat::R8Unorm;
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Merged quads test"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("test_wall"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: 12,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![0 => Float32x3],
            })],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("test_shade"),
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        multiview_mask: None,
        cache: None,
    });
    let extent = wgpu::Extent3d {
        width: SIZE,
        height: SIZE,
        depth_or_array_layers: 1,
    };
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Merged quads test"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let buffer = |size: u64, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Merged quads test"),
            size,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let globals_buffer = buffer(
        std::mem::size_of::<super::Globals>() as u64,
        wgpu::BufferUsages::UNIFORM,
    );
    let origin_buffer = buffer(12, wgpu::BufferUsages::VERTEX);
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Merged quads test"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: globals_buffer.as_entire_binding(),
        }],
    });

    // Each view larger than the wall in it: its field of view, eye, and the section's origin and
    // the way it looks from that eye.
    let near = (Vec3::new(-6.0, -7.0, -4.5), Vec3::new(0.31, 0.17, -1.0));
    let far = (Vec3::new(-8.0, -8.0, -100.0), Vec3::new(0.008, 0.005, -1.0));
    for (name, fov, eye, (origin, look)) in [
        ("near", 70.0, Vec3::ZERO, near),
        ("through a spyglass", 6.0, Vec3::ZERO, far),
        ("another eye's", 70.0, Vec3::new(256.0, 32.0, -128.0), near),
    ] {
        let view = glam::Mat4::look_at_rh(eye, eye + look, Vec3::new(0.05, 1.0, 0.0));
        let matrix = crate::gfx::world_projection(fov, 1.0, 256.0) * view;
        let origin = origin + eye;
        let mut globals: super::Globals = bytemuck::Zeroable::zeroed();
        globals.view_proj = matrix.to_cols_array_2d();
        let spread = super::merged_spread((fov.to_radians() / 2.0).tan(), SIZE);
        globals.view_origin = eye.extend(spread).to_array();
        queue.write_buffer(&globals_buffer, 0, bytemuck::bytes_of(&globals));
        queue.write_buffer(&origin_buffer, 0, bytemuck::bytes_of(&origin.to_array()));
        let read = buffer(u64::from(SIZE * SIZE), wgpu::BufferUsages::MAP_READ);
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let view = target.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.set_vertex_buffer(0, origin_buffer.slice(..));
            pass.draw(0..records.len() as u32 * 6, 0..1);
        }
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(SIZE),
                    rows_per_image: None,
                },
            },
            extent,
        );
        queue.submit([encoder.finish()]);
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let pixels = read.slice(..).get_mapped_range().unwrap().to_vec();

        // Where a pixel's centre is on the wall, and a place of the wall on the screen.
        let to_clip = matrix.as_dmat4() * glam::DMat4::from_translation(origin.as_dvec3());
        let from_clip = to_clip.inverse();
        let half = f64::from(SIZE) / 2.0;
        let on_wall = |p: glam::DVec2| {
            let ndc = glam::DVec2::new(p.x / half - 1.0, 1.0 - p.y / half);
            let a = from_clip.project_point3(ndc.extend(0.5));
            let b = from_clip.project_point3(ndc.extend(0.01));
            a + (b - a) * (a.z / (a.z - b.z))
        };
        let on_screen = |p: glam::DVec3| {
            let ndc = to_clip.project_point3(p);
            glam::DVec2::new((ndc.x + 1.0) * half, (1.0 - ndc.y) * half)
        };
        let (mut gaps, mut merged, mut furthest) = (Vec::new(), 0, 0.0f64);
        for (i, &shade) in (0..).zip(&pixels) {
            let pixel = glam::DVec2::new(f64::from(i % SIZE) + 0.5, f64::from(i / SIZE) + 0.5);
            if shade == 0 {
                gaps.push(pixel);
            }
            if shade != 255 {
                continue;
            }
            merged += 1;
            let at = on_wall(pixel);
            let edge = match at.y.floor().rem_euclid(3.0) as u32 {
                0 => continue,
                1 => at.y.floor(),
                _ => at.y.ceil(),
            };
            let beside = on_screen(glam::DVec3::new(at.x, edge, 0.0));
            furthest = furthest.max(beside.distance(pixel));
        }
        assert!(
            gaps.is_empty(),
            "{name}: {} gaps, first at {:?}",
            gaps.len(),
            gaps[0]
        );
        assert!(merged > SIZE * SIZE / 5, "{name}: {merged} merged pixels");
        // An eighth of a pixel in the middle of the view, and up to twice that and more at its
        // corners, which are further away than they are deep and move along both axes.
        assert!(
            furthest < 0.5,
            "{name}: a merged quad shows {furthest} pixels past its edge"
        );
    }
}
#[test]
fn rgss_zero_sqrt_lod_and_squared_thresholds_match_vanilla() {
    let dot2 = |a: [f32; 2]| a[0] * a[0] + a[1] * a[1];
    let smoothstep = |e0: f32, e1: f32, x: f32| {
        let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    // Floor clamp must remain a normal f32 so FTZ GPUs never flush it to 0 before `log2`.
    let floor = 1e-36_f32;
    assert!(floor.is_normal() && floor > f32::MIN_POSITIVE);
    let derivs = [
        0.0_f32, 1e-12, 1e-6, 1e-4, 0.01, 0.0625, 0.125, 0.5, 1.0, 10.0, 1000.0, -0.37,
    ];
    for width in [1u32, 16, 24, 32, 64, 256, 1024] {
        let f = super::filtering_uniform(1, width, 4);
        let min_pixel = 1.0 / f[1];
        let min_sq = min_pixel * min_pixel;
        let log2_size = f[3];
        for &dux in &derivs {
            for &duy in &[0.0_f32, 0.03, -0.5] {
                for &dvx in &[0.0_f32, -0.02, 0.4] {
                    for &dvy in &derivs {
                        let du = [dux, duy];
                        let dv = [dvx, dvy];
                        let du_len = dot2(du).sqrt();
                        let dv_len = dot2(dv).sqrt();
                        // Original `rotated_grid` LOD.
                        let eff = (du_len.min(dv_len) * du_len.max(dv_len)).sqrt();
                        let ratio = eff / min_pixel;
                        let orig_rgss = if ratio <= 0.0 {
                            0.0
                        } else {
                            ratio.log2().max(0.0)
                        };
                        // Optimized zero-sqrt `rotated_grid` LOD.
                        let area_sq = dot2(du) * dot2(dv);
                        let fast_rgss = (0.25 * area_sq.max(1e-36).log2() + log2_size).max(0.0);
                        assert!(fast_rgss.is_finite(), "NaN/inf for {width} {du:?} {dv:?}");
                        assert!(
                            (orig_rgss - fast_rgss).abs() < 1e-5,
                            "rgss lod mismatch ({width}, {du:?}, {dv:?}): orig={orig_rgss} fast={fast_rgss}"
                        );
                        // Original vs zero-sqrt `sample_nearest` tiled LOD.
                        let tiled_ratio = du_len.max(dv_len) / min_pixel;
                        let orig_tiled = if tiled_ratio <= 0.0 {
                            0.0
                        } else {
                            tiled_ratio.log2().max(0.0)
                        };
                        let max_grad_sq = dot2(du).max(dot2(dv));
                        let fast_tiled = (0.5 * max_grad_sq.max(1e-36).log2() + log2_size).max(0.0);
                        assert!(fast_tiled.is_finite());
                        assert!(
                            (orig_tiled - fast_tiled).abs() < 1e-5,
                            "tiled lod mismatch ({width}, {du:?}, {dv:?}): orig={orig_tiled} fast={fast_tiled}"
                        );
                    }
                }
            }
        }
        // Squared early-exit thresholds around `min_pixel` and `2 * min_pixel` (±20 ULPs).
        for target in [min_pixel, 2.0 * min_pixel] {
            let base_bits = target.to_bits();
            for delta in -20i32..=20 {
                let Some(bits) = base_bits.checked_add_signed(delta) else {
                    continue;
                };
                let m = f32::from_bits(bits);
                if m < 0.0 {
                    continue;
                }
                let sq = m * m;
                let orig_blend = smoothstep(min_pixel, 2.0 * min_pixel, sq.sqrt());
                let fast_blend = if sq <= min_sq {
                    0.0
                } else if sq >= 4.0 * min_sq {
                    1.0
                } else {
                    smoothstep(min_pixel, 2.0 * min_pixel, sq.sqrt())
                };
                assert_eq!(
                    orig_blend.to_bits(),
                    fast_blend.to_bits(),
                    "blend boundary mismatch at width={width}, m={m}: orig={orig_blend} fast={fast_blend}"
                );
            }
        }
    }
    // `terrain_vertex` visibility guard: `vis < 1.0` iff 23-bit mantissa is non-zero.
    for mantissa in [0u32, 1, 2, 0x003f_ffff, 0x007f_fffe, 0x007f_ffff] {
        let vis = 1.0 - (mantissa as f32) / 8_388_608.0;
        assert_eq!(vis < 1.0, mantissa != 0);
    }
}
#[test]
fn terrain_wgsl_composed_modules_validate() {
    let terrain = super::terrain_shader();
    for (name, source) in [
        ("terrain.wgsl", terrain.clone()),
        (
            "terrain.wgsl + visbuffer.wgsl",
            terrain.clone() + include_str!("../visbuffer.wgsl"),
        ),
        (
            "terrain.wgsl + oit.wgsl + oit_world.wgsl",
            terrain.clone() + include_str!("../oit.wgsl") + include_str!("../oit_world.wgsl"),
        ),
        (
            "terrain.wgsl + rt_unpack.wgsl",
            terrain + include_str!("../rt_unpack.wgsl"),
        ),
    ] {
        let module =
            naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{name}: {e}"));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
    }
}
#[test]
fn distant_tiles_repeat_their_sprite_under_the_clamped_sampler() {
    // terrain.wgsl's tile_uv, evaluated by naga as a constant expression.
    let source = super::terrain_shader();
    let body = source.split("fn tile_uv(").nth(1).unwrap();
    let body = body.split("return ").nth(1).unwrap();
    let expr = &body[..body.find(';').unwrap()];
    let tile_uv = |u: f32, v: f32| -> [f32; 2] {
        let uv = format!("vec2<f32>({u:?}, {v:?})");
        let wgsl = format!("const UV: vec2<f32> = {};", expr.replace("uv", &uv));
        let module = naga::front::wgsl::parse_str(&wgsl).unwrap();
        let (_, constant) = module.constants.iter().next().unwrap();
        let naga::Expression::Compose { components, .. } =
            &module.global_expressions[constant.init]
        else {
            panic!("{wgsl}");
        };
        components
            .iter()
            .map(|&c| match module.global_expressions[c] {
                naga::Expression::Literal(naga::Literal::F32(x)) => x,
                ref e => panic!("{e:?}"),
            })
            .collect::<Vec<_>>()
            .try_into()
            .unwrap()
    };
    // A section's sprite UVs, edges included, stay where the clamped sampler reads them.
    for (u, v) in [(0.0, 1.0), (0.25, 0.75), (1.0, 0.0)] {
        assert_eq!(tile_uv(u, v), [u, v]);
    }
    // A merged face's UV counts blocks: each takes the sprite from its own corner.
    assert_eq!(tile_uv(1.25, 2.0), [0.25, 1.0]);
    assert_eq!(tile_uv(1023.5, 3.75), [0.5, 0.75]);
}
#[test]
fn shader_globals_match_the_rust_layout() {
    // terrain.wgsl and entity.wgsl bind the same buffer: same fields, same order.
    let fields = |source: &str| -> Vec<String> {
        let body = source.split("struct Globals {").nth(1).unwrap();
        body[..body.find('}').unwrap()]
            .lines()
            .filter_map(|l| l.trim().split_once(':').map(|(name, _)| name.to_string()))
            .filter(|name| !name.starts_with("//"))
            .collect()
    };
    let terrain = fields(include_str!("../terrain.wgsl"));
    assert_eq!(terrain, fields(include_str!("../entity.wgsl")));
    let rust = fields(include_str!("../gfx.rs"));
    assert_eq!(terrain, rust);
}
