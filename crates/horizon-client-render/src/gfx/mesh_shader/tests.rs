use super::*;
use crate::mesher::{UV_STEPS, packed::PACKED_BASE};

#[test]
fn mesh_dispatch_capacity_applies_per_page() {
    assert!(pages_fit_dispatch([512].into_iter(), 2, 1024));
    assert!(!pages_fit_dispatch([1025].into_iter(), 1, 1024));
    assert!(pages_fit_dispatch([512, 512].into_iter(), 2, 1024));
}

#[test]
fn mesh_dispatch_must_fit_a_frame() {
    let limits = |dim, total| wgpu::Limits {
        max_mesh_workgroups_per_dimension: dim,
        max_mesh_workgroup_total_count: total,
        ..Default::default()
    };
    // Metal Apple7/Apple8 (M1/M2): 1024 per draw drops all but 1024 slices of a frame (#24141).
    assert_eq!(mesh_dispatch_capacity(&limits(1024, 1024)), 1024);
    assert!(!dispatch_fits_frame(&limits(1024, 1024)));
    // Metal Apple9 (2^20): x = 65 535 (dimension clamp), y = 2^20 / 65 535 = 16.
    assert_eq!(
        mesh_dispatch_capacity(&limits(1 << 20, 1 << 20)),
        65_535 * 16
    );
    assert!(dispatch_fits_frame(&limits(1 << 20, 1 << 20)));
    // Desktop Vulkan/D3D12: 65 535 per dimension, 2^22 total.
    // x = 65 535, y = floor(2^22 / 65 535) = 64.
    assert_eq!(
        mesh_dispatch_capacity(&limits(65_535, 1 << 22)),
        65_535 * 64
    );
    assert!(dispatch_fits_frame(&limits(65_535, 1 << 22)));
    // Total below the dimension limit caps x and leaves one row.
    assert_eq!(mesh_dispatch_capacity(&limits(65_535, 4096)), 4096);
    // A device that reports no mesh limits is treated as one workgroup.
    assert_eq!(mesh_dispatch_capacity(&limits(0, 0)), 1);
}

fn validate_wgsl(label: &str, source: &str) -> naga::Module {
    let module = naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|e| panic!("{label} WGSL parse failed:\n{}", e.emit_to_string(source)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|e| panic!("{label} naga validation failed: {e}"));
    module
}

#[test]
fn mesh_shader_switch_resolution() {
    use crate::graphics::TerrainPipelineMode;
    let os = |v: &str| Some(std::ffi::OsString::from(v));
    assert_eq!(resolve(None), Switch::Off);
    assert_eq!(resolve(os("1").as_deref()), Switch::On);
    assert_eq!(resolve(os("mesh").as_deref()), Switch::On);
    assert_eq!(resolve(os("auto").as_deref()), Switch::Auto);
    assert_eq!(resolve(os("0").as_deref()), Switch::Off);
    assert_eq!(resolve(os("mdi").as_deref()), Switch::Off);
    assert_eq!(resolve(os("true").as_deref()), Switch::Off);
    assert_eq!(resolve(os("").as_deref()), Switch::Off);

    // Player setting applies when env var is unset; env var overrides setting.
    assert_eq!(resolve_with(None, TerrainPipelineMode::Mdi), Switch::Off);
    assert_eq!(resolve_with(None, TerrainPipelineMode::Auto), Switch::Auto);
    assert_eq!(resolve_with(None, TerrainPipelineMode::Mesh), Switch::On);
    assert_eq!(
        resolve_with(os("0").as_deref(), TerrainPipelineMode::Mesh),
        Switch::Off
    );
    assert_eq!(
        resolve_with(os("1").as_deref(), TerrainPipelineMode::Mdi),
        Switch::On
    );
}

#[test]
fn mesh_shader_only_when_asked_and_offered() {
    let all = wgpu::Features::all();
    assert_eq!(pick(true, all), MESH_SHADER);
    assert!(pick(false, all).is_empty());
    assert!(pick(true, all - MESH_SHADER).is_empty());
    assert!(!experimental(wgpu::Features::empty()).is_enabled());
    assert!(experimental(MESH_SHADER).is_enabled());
}

#[test]
fn expand_mesh_wgsl_is_byte_for_byte_identical_for_all_tunable_configs() {
    let template = include_str!("../../terrain_mesh.wgsl");
    let legacy_template = template
        .replace("@binding($MESH_BINDING_BASE+2)", "@binding(2)")
        .replace("@binding($MESH_BINDING_BASE+1)", "@binding(1)")
        .replace("@binding($MESH_BINDING_BASE)", "@binding(0)");
    assert!(
        !legacy_template.contains("$MESH_BINDING_BASE"),
        "legacy reference template must have all binding tokens resolved"
    );

    let legacy_expand = |src: &str, cfg: MeshShaderConfig| -> String {
        let cull_field = if cfg.primitive_cull {
            "@builtin(cull_primitive) cull: bool,"
        } else {
            ""
        };
        src.replace("$SLICE_QUADS", &format!("{}u", cfg.slice_quads))
            .replace("$MESH_WG_SIZE", &cfg.workgroup_size.to_string())
            .replace("$MAX_VERTICES", &cfg.max_vertices().to_string())
            .replace("$MAX_PRIMITIVES", &cfg.max_primitives().to_string())
            .replace("$PRIMITIVE_CULL_FIELD", cull_field)
            .replace(
                "$TERRAIN_PRIMITIVE_CULL_ASSIGN",
                if cfg.primitive_cull {
                    TERRAIN_CULL_ASSIGN
                } else {
                    ""
                },
            )
            .replace(
                "$VIS_OPAQUE_PRIMITIVE_CULL_ASSIGN",
                if cfg.primitive_cull {
                    VIS_OPAQUE_CULL_ASSIGN
                } else {
                    ""
                },
            )
            .replace(
                "$VIS_CUTOUT_PRIMITIVE_CULL_ASSIGN",
                if cfg.primitive_cull {
                    VIS_CUTOUT_CULL_ASSIGN
                } else {
                    ""
                },
            )
    };

    let mut tested = 0usize;
    for sq in [8u32, 16, 32] {
        for wg in [16u32, 32, 64] {
            for cull in [false, true] {
                let cfg = MeshShaderConfig::with_params(sq, wg, cull);
                if !cfg.is_valid() {
                    continue;
                }
                tested += 1;
                let actual = expand_mesh_wgsl(template, cfg);
                let expected = legacy_expand(&legacy_template, cfg);
                assert_eq!(
                    actual.as_bytes(),
                    expected.as_bytes(),
                    "expand_mesh_wgsl drifted for {}",
                    cfg.tag()
                );
                assert!(
                    !actual.contains('$'),
                    "unexpanded token left in {} output",
                    cfg.tag()
                );
                assert!(actual.contains("@group(2) @binding(0) var<storage, read> active_slices"));
                assert!(actual.contains("@group(2) @binding(1) var<uniform> mesh_draw"));
                assert!(actual.contains("@group(2) @binding(2) var<storage, read> draw_meta"));
            }
        }
    }
    assert_eq!(tested, 10, "expected all 10 valid tunable configs");

    // Non-zero binding base shifts all three @group(2) bindings and still validates.
    let shifted = "enable wgpu_mesh_shader;\n".to_owned()
        + &crate::gfx::terrain_shader()
        + &expand_mesh_wgsl_with_binding_base(template, MeshShaderConfig::default(), 3);
    assert!(shifted.contains("@group(2) @binding(3) var<storage, read> active_slices"));
    assert!(shifted.contains("@group(2) @binding(4) var<uniform> mesh_draw"));
    assert!(shifted.contains("@group(2) @binding(5) var<storage, read> draw_meta"));
    validate_wgsl("terrain_mesh_shifted_bindings", &shifted);
}

#[test]
fn mesh_frame_allowed_truth_table() {
    use crate::gfx::external::Capabilities;

    let base = MeshGateInputs {
        has_mesh_terrain: true,
        mesh_oom_backing_off: false,
        has_flat: true,
        visbuf_pages_fit: true,
        gpu_frame: false,
        world_warp: false,
        msaa_on: false,
        title: false,
        pack_terrain: false,
        terrain_looks: false,
        has_external: false,
        external_caps: None,
        has_mirror_plane: false,
        has_shadow_view: false,
        has_lods: false,
        cull_non_hiz_active: false,
        counters_frame: false,
    };
    assert!(mesh_frame_allowed(&base));

    // Post/sky/tonemap-only Horizon v0.2 pack (e.g. golden_hour) is allowed.
    let post_sky_tonemap_pack = MeshGateInputs {
        has_external: true,
        external_caps: Some(Capabilities {
            replaces_sky: true,
            tone_curve: true,
            ..Default::default()
        }),
        ..base
    };
    assert!(
        mesh_frame_allowed(&post_sky_tonemap_pack),
        "post/sky/tonemap-only v0.2 pack must be allowed on mesh path"
    );

    // v0.2 [material] pack that built valid mesh terrain pipelines is allowed.
    let material_mesh_pack = MeshGateInputs {
        has_external: true,
        external_caps: Some(Capabilities {
            material: true,
            mesh_terrain: true,
            ..Default::default()
        }),
        ..base
    };
    assert!(
        mesh_frame_allowed(&material_mesh_pack),
        "v0.2 [material] pack with mesh_terrain=true must be allowed on mesh path"
    );

    // v0.2 [shadow] pack: its shadow pass draws the CPU shadow list, not flat frames.
    let native_shadow_pack = MeshGateInputs {
        has_external: true,
        external_caps: Some(Capabilities {
            shadow: true,
            ..Default::default()
        }),
        has_shadow_view: true,
        ..base
    };
    assert!(
        mesh_frame_allowed(&native_shadow_pack),
        "v0.2 [shadow] pack must be allowed on mesh path"
    );
    let material_shadow_pack = MeshGateInputs {
        has_external: true,
        external_caps: Some(Capabilities {
            shadow: true,
            material: true,
            mesh_terrain: true,
            ..Default::default()
        }),
        has_shadow_view: true,
        ..base
    };
    assert!(
        mesh_frame_allowed(&material_shadow_pack),
        "v0.2 [material]+[shadow] pack with mesh_terrain=true must be allowed on mesh path"
    );

    let blocked_cases: &[(&str, fn(&mut MeshGateInputs))] = &[
        ("no mesh_terrain", |g| g.has_mesh_terrain = false),
        ("oom backoff", |g| g.mesh_oom_backing_off = true),
        ("no flat", |g| g.has_flat = false),
        ("visbuf pages overflow", |g| g.visbuf_pages_fit = false),
        ("gpu_frame active", |g| g.gpu_frame = true),
        ("world_warp active", |g| g.world_warp = true),
        ("msaa_on", |g| g.msaa_on = true),
        ("title frame", |g| g.title = true),
        ("pack_terrain", |g| g.pack_terrain = true),
        ("terrain_looks", |g| g.terrain_looks = true),
        ("external pipeline without capabilities", |g| {
            g.has_external = true;
            g.external_caps = None;
        }),
        ("v0.2 [material] pack without mesh_terrain", |g| {
            g.has_external = true;
            g.external_caps = Some(Capabilities {
                material: true,
                mesh_terrain: false,
                ..Default::default()
            });
        }),
        (
            "v0.2 [material] pack with mesh_terrain + displacement",
            |g| {
                g.has_external = true;
                g.external_caps = Some(Capabilities {
                    material: true,
                    mesh_terrain: true,
                    displacement: true,
                    ..Default::default()
                });
            },
        ),
        ("v0.2 [material] pack with mesh_terrain + looks", |g| {
            g.has_external = true;
            g.external_caps = Some(Capabilities {
                material: true,
                mesh_terrain: true,
                looks: true,
                ..Default::default()
            });
        }),
        (
            "v0.2 [material] pack with mesh_terrain + water mirror",
            |g| {
                g.has_external = true;
                g.external_caps = Some(Capabilities {
                    material: true,
                    mesh_terrain: true,
                    reflection: true,
                    ..Default::default()
                });
                g.has_mirror_plane = true;
            },
        ),
        ("v0.2 [displacement] pack", |g| {
            g.has_external = true;
            g.external_caps = Some(Capabilities {
                displacement: true,
                ..Default::default()
            });
        }),
        ("v0.2 looks pack", |g| {
            g.has_external = true;
            g.external_caps = Some(Capabilities {
                looks: true,
                ..Default::default()
            });
        }),
        ("water mirror / reflection plane", |g| {
            g.has_mirror_plane = true;
        }),
        ("post/sky pack with active water mirror", |g| {
            g.has_external = true;
            g.external_caps = Some(Capabilities {
                reflection: true,
                replaces_sky: true,
                tone_curve: true,
                ..Default::default()
            });
            g.has_mirror_plane = true;
        }),
        ("shaders/ pack shadow_view", |g| g.has_shadow_view = true),
        ("v0.2 material pack with lods present", |g| {
            g.has_external = true;
            g.external_caps = Some(Capabilities {
                material: true,
                mesh_terrain: true,
                ..Default::default()
            });
            g.has_lods = true;
        }),
        ("non-Hi-Z cull override", |g| g.cull_non_hiz_active = true),
        ("counters_frame", |g| g.counters_frame = true),
    ];
    for (label, mutate) in blocked_cases {
        let mut inputs = base;
        mutate(&mut inputs);
        assert!(
            !mesh_frame_allowed(&inputs),
            "expected mesh_frame_allowed=false for {label}"
        );
    }
    // Vanilla and post-only frames allow far-terrain LODs alongside hardware mesh shaders.
    let mut vanilla_lods = base;
    vanilla_lods.has_lods = true;
    assert!(mesh_frame_allowed(&vanilla_lods));
}

#[test]
fn direct_mesh_vis_and_cull_shaders_validate_for_16_and_32_slices() {
    use naga::ShaderStage::{Compute, Fragment, Mesh, Task};
    let has_entry = |module: &naga::Module, name: &str, stage| {
        module
            .entry_points
            .iter()
            .any(|ep| ep.name == name && ep.stage == stage)
    };
    for slice_quads in [16u32, 32u32] {
        let cfg = MeshShaderConfig::new(slice_quads);
        let mesh_mod = validate_wgsl("terrain_mesh", &shader_with(cfg));
        assert!(
            !mesh_mod.entry_points.iter().any(|ep| ep.stage == Task),
            "direct mesh pipeline must have no task stage"
        );
        assert!(has_entry(&mesh_mod, "ms_terrain", Mesh));

        let vis_mod = validate_wgsl("terrain_vis_mesh", &vis_shader_with(cfg));
        assert!(has_entry(&vis_mod, "ms_vis_opaque", Mesh));
        assert!(has_entry(&vis_mod, "ms_vis_cutout", Mesh));
        assert!(has_entry(&vis_mod, "fs_vis_mesh_id", Fragment));
        assert!(has_entry(&vis_mod, "fs_vis_mesh_cutout", Fragment));

        let cull_mod = validate_wgsl("terrain_mesh_cull", &cull_shader_with(cfg));
        for ep in [
            "cs_cull_meshlets_phase1",
            "cs_finalize_meshlets",
            "cs_scan_cutout_blocks",
            "cs_scan_cutout_block_sums",
            "cs_scatter_slices",
            "cs_reset_phase2",
            "cs_hiz_test_meshlets",
        ] {
            assert!(
                has_entry(&cull_mod, ep, Compute),
                "missing compute entry point {ep}"
            );
        }
    }
}

#[test]
fn dispatch_2d_splits_large_counts_safely() {
    assert_eq!(dispatch_2d(0, 65_535, 4_194_304), (0, 1, 1));
    assert_eq!(dispatch_2d(1, 65_535, 4_194_304), (1, 1, 1));
    assert_eq!(dispatch_2d(65_535, 65_535, 4_194_304), (65_535, 1, 1));
    assert_eq!(dispatch_2d(65_536, 65_535, 4_194_304), (65_535, 2, 1));
    assert_eq!(dispatch_2d(131_071, 65_535, 4_194_304), (65_535, 3, 1));
    // Respects max_total cap when total exceeds hardware total limit.
    let (x, y, z) = dispatch_2d(10_000_000, 65_535, 262_140);
    assert_eq!((x, y, z), (65_535, 4, 1));
    assert!(u64::from(x) * u64::from(y) <= 262_140);

    // Regression: max_total < max_dim must clamp wg_x to max_total so wg_x * wg_y <= max_total.
    assert_eq!(dispatch_2d(2_000, 65_535, 1_000), (1_000, 1, 1));
    assert_eq!(dispatch_2d(500, 65_535, 1_000), (500, 1, 1));
    assert_eq!(dispatch_2d(100, 64, 10), (10, 1, 1));
    assert_eq!(dispatch_2d(100, 0, 0), (1, 1, 1));

    // Exhaustive grid covering small/boundary/large (total, max_dim, max_total) triples,
    // including max_total < max_dim, max_total == max_dim, and max_total > max_dim.
    let totals = [
        0u32, 1, 2, 3, 7, 8, 9, 15, 16, 17, 63, 64, 65, 255, 256, 1_000, 65_535, 65_536, 131_071,
        4_194_304, 10_000_000,
    ];
    let dims = [1u32, 2, 7, 8, 16, 64, 1_000, 65_535];
    let max_totals = [
        1u32, 2, 5, 8, 15, 16, 32, 64, 256, 1_000, 65_535, 262_140, 4_194_304,
    ];
    for &max_dim in &dims {
        for &max_total in &max_totals {
            for &total in &totals {
                let (wg_x, wg_y, wg_z) = dispatch_2d(total, max_dim, max_total);
                assert_eq!(wg_z, 1);
                if total == 0 {
                    assert_eq!((wg_x, wg_y), (0, 1));
                    continue;
                }
                assert!(
                    wg_x >= 1 && wg_x <= max_dim,
                    "wg_x={wg_x} out of 1..={max_dim} for ({total}, {max_dim}, {max_total})"
                );
                assert!(
                    wg_y >= 1 && wg_y <= max_dim,
                    "wg_y={wg_y} out of 1..={max_dim} for ({total}, {max_dim}, {max_total})"
                );
                let dispatched = u64::from(wg_x) * u64::from(wg_y);
                assert!(
                    dispatched <= u64::from(max_total),
                    "wg_x*wg_y={dispatched} > max_total={max_total} for ({total}, {max_dim}, {max_total})"
                );
                // Must cover all slices whenever total fits in a single row or a full 2D grid
                // whose rounded-up workgroup count fits within max_total and max_dim^2.
                if total <= max_dim.min(max_total) {
                    assert_eq!(
                        (wg_x, wg_y),
                        (total, 1),
                        "single-row dispatch mismatch for ({total}, {max_dim}, {max_total})"
                    );
                } else if u64::from(total) <= u64::from(max_total)
                    && u64::from(max_dim) * u64::from(max_dim) >= u64::from(total)
                    && u64::from(total.div_ceil(wg_x)) * u64::from(wg_x) <= u64::from(max_total)
                {
                    assert!(
                        dispatched >= u64::from(total),
                        "dispatch {wg_x}x{wg_y}={dispatched} under-covers total={total} for ({total}, {max_dim}, {max_total})"
                    );
                }
            }
        }
    }
}

#[test]
fn teleport_threshold_allows_fast_flight_and_resets_on_teleport() {
    assert_eq!(TELEPORT_DIST_SQ, 64.0 * 64.0);
    let origin = glam::DVec3::ZERO;
    // First frame (no previous camera) always resets temporal history.
    assert!(is_teleport(None, origin));
    // Fast creative / elytra flight (< 64 blocks in a single frame) must NOT reset history.
    assert!(!is_teleport(Some(origin), glam::DVec3::new(16.0, 0.0, 0.0)));
    assert!(!is_teleport(
        Some(origin),
        glam::DVec3::new(32.0, 16.0, 0.0)
    ));
    assert!(!is_teleport(Some(origin), glam::DVec3::new(63.9, 0.0, 0.0)));
    assert!(!is_teleport(Some(origin), glam::DVec3::new(64.0, 0.0, 0.0)));
    // Genuine teleport (> 64 blocks in a single frame) resets history.
    assert!(is_teleport(Some(origin), glam::DVec3::new(64.1, 0.0, 0.0)));
    assert!(is_teleport(
        Some(origin),
        glam::DVec3::new(40.0, 40.0, 40.0)
    ));
}

#[test]
fn four_band_compaction_and_seen_bitset_sizing() {
    assert_eq!(band_for_distance_sq(false, 10.0 * 10.0), 0);
    assert_eq!(band_for_distance_sq(false, 63.9 * 63.9), 0);
    assert_eq!(band_for_distance_sq(false, 64.0 * 64.0), 1);
    assert_eq!(band_for_distance_sq(false, 128.0 * 128.0), 2);
    assert_eq!(band_for_distance_sq(false, 256.0 * 256.0), 3);
    assert_eq!(band_for_distance_sq(true, 1.0), 4);
    assert_eq!(band_for_distance_sq(true, 500.0 * 500.0), 4);

    assert_eq!(seen_bitset_words(0), 1);
    assert_eq!(seen_bitset_words(1), 1);
    assert_eq!(seen_bitset_words(32), 1);
    assert_eq!(seen_bitset_words(33), 2);
    assert_eq!(seen_bitset_words(100_000), 3125);

    assert_eq!(meshlet_slices_for(0, 32), 0);
    assert_eq!(meshlet_slices_for(32, 32), 1);
    assert_eq!(meshlet_slices_for(33, 32), 2);
    assert_eq!(meshlet_slices_for(64, 16), 4);
    assert_eq!(meshlet_slices_for(17, 16), 2);
}

#[test]
fn sub_aabb_frustum_and_bucket_culling() {
    let meshlet = |bucket, sub_aabb| MeshletDesc::new(0, 40, bucket, 0, 0, sub_aabb);
    let box_aabb = [8, 4, 2, 12, 8, 6];
    assert!(meshlet_facing(&meshlet(0, box_aabb), [9.0, 0.0, 0.0], 0.0));
    assert!(!meshlet_facing(&meshlet(0, box_aabb), [7.5, 0.0, 0.0], 0.0));
    assert!(meshlet_facing(&meshlet(3, box_aabb), [0.0, 5.0, 0.0], 0.0));
    assert!(!meshlet_facing(&meshlet(3, box_aabb), [0.0, 3.5, 0.0], 0.0));
    assert!(meshlet_facing(&meshlet(6, box_aabb), [0.0, 20.0, 0.0], 7.0));
    assert!(!meshlet_facing(
        &meshlet(6, box_aabb),
        [0.0, 20.0, 0.0],
        9.0
    ));

    let planes = [
        [1.0, 0.0, 0.0, -6.0],
        [-1.0, 0.0, 0.0, 20.0],
        [0.0, 1.0, 0.0, 20.0],
        [0.0, -1.0, 0.0, 20.0],
        [0.0, 0.0, 1.0, 20.0],
        [0.0, 0.0, -1.0, 20.0],
    ];
    assert!(meshlet_in_frustum(
        &meshlet(2, [8, 0, 0, 12, 4, 4]),
        [0.0; 3],
        &planes,
        0.0
    ));
    assert!(!meshlet_in_frustum(
        &meshlet(2, [0, 0, 0, 4, 4, 4]),
        [0.0; 3],
        &planes,
        0.0
    ));
    // A merged quad in it that stands 2 blocks out of it at 7 blocks' distance.
    assert!(meshlet_in_frustum(
        &meshlet(2, [0, 0, 0, 4, 4, 4]),
        [0.0; 3],
        &planes,
        0.3
    ));
}

/// A merged quad is drawn past its edges, and so into the view from just outside it: the
/// culling keeps the meshlet by what is drawn, not by its box.
#[test]
fn a_meshlet_whose_merged_quad_reaches_into_the_view_is_drawn() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = mesh_shader_adapter() else {
        return;
    };
    let Some((device, queue)) = open_mesh_device(&adapter, "Merged quad culling test") else {
        return;
    };
    let camera = downward_camera(&device, &queue, "Merged quad culling globals");
    let buffer = |words: &[u32]| {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Merged quad culling test"),
            size: std::mem::size_of_val(words) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(words));
        buffer
    };
    // The 90 degree view ends at x = 8 on the quad's height, y = -8; the box starts at 9.
    let origins = [[0.0; 4], [8.0f32, -10.0, -4.0, 1.0 / UV_STEPS]];
    let (blocks, origins, arena) = (
        buffer(&[1; 16]),
        buffer(bytemuck::cast_slice(&origins)),
        buffer(&[0; 6 * 64]),
    );
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Merged quad culling test"),
        layout: &group1_layout(&device),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: blocks.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: origins.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: crate::gfx::flat::ARENA_BINDING,
                resource: arena.as_entire_binding(),
            },
        ],
    });
    let meshlet = MeshletDesc::new(0, 1, 2, 0, 0, [1, 2, 0, 3, 2, 2]);
    let mut uploads = crate::gfx::upload::Uploads::new(&device);
    // Its near corners are 12.7 blocks away: a tenth of that is past the view's edge.
    for (merged_spread, slices) in [(0.0, 0), (0.1, 1)] {
        let mut store = new_store(&device, None, MeshShaderConfig::default()).expect("mesh store");
        store.insert_section(0, PACKED_BASE, &[meshlet]);
        let mut encoder = device.create_command_encoder(&Default::default());
        let calls = store.prepare_gpu_cull_pages(
            &device,
            &mut uploads,
            &mut encoder,
            |p| (p == 0).then_some(&group),
            glam::DVec3::ZERO,
            camera.planes,
            camera.view_proj,
            [0.0; 4],
            [64.0, 64.0],
            merged_spread,
            false,
            false,
            None,
        );
        assert_eq!(calls, Some(2));
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        let state = read_buffer_u32(
            &device,
            &queue,
            &store.gpu_pages[&0].state,
            INDIRECT_STATE_WORDS,
        );
        assert_eq!(state[3], slices, "a spread of {merged_spread}");
    }
}

#[test]
fn meshlet_table_stages_rebased_gpu_meshlets_per_page() {
    let mut table = MeshletTable::new();
    let m0 = MeshletDesc::new(0, 16, 2, 0, 0, [0, 0, 0, 4, 4, 4]);
    let m1 = MeshletDesc::new(16, 24, 3, MeshletDesc::FLAG_CUTOUT, 10, [4, 4, 4, 8, 8, 8]);
    let base_a = PACKED_BASE + 4 * 100;
    let base_b = PACKED_BASE + 4 * 400;
    let base_c = PACKED_BASE + 4 * 200;

    table.insert_section(0, base_b, &[m0]);
    table.insert_section(0, base_a, &[m0, m1]);
    table.insert_section(1, base_c, &[m1]);

    let (rebuilt_p0, staged_p0) = table.stage_page(0);
    assert!(rebuilt_p0);
    assert_eq!(
        staged_p0,
        &[m0.to_gpu(base_a), m1.to_gpu(base_a), m0.to_gpu(base_b)]
    );
    assert!(!table.stage_page(0).0);

    table.relocate_section(0, base_b, 1, base_c + 400);
    assert_eq!(table.page_count(0), 2);
    assert_eq!(table.page_count(1), 2);
    table.clear();
    assert_eq!(table.page_count(0), 0);
}

pub(super) fn mesh_shader_adapter() -> Option<wgpu::Adapter> {
    let instance = crate::gfx::test_gpu::instance();
    let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()))
        .into_iter()
        .find(|adapter| adapter.features().contains(MESH_SHADER));
    if adapter.is_none() {
        crate::gfx::test_gpu::skip_or_fail("no adapter with EXPERIMENTAL_MESH_SHADER");
    }
    adapter
}

pub(super) fn open_mesh_device(
    adapter: &wgpu::Adapter,
    label: &str,
) -> Option<(wgpu::Device, wgpu::Queue)> {
    let desc = wgpu::DeviceDescriptor {
        label: Some(label),
        required_features: MESH_SHADER,
        required_limits: adapter.limits(),
        experimental_features: horizon_hdr::experimental_features(),
        ..Default::default()
    };
    crate::gfx::test_gpu::request_device(adapter, &desc)
}

pub(super) struct TestCamera {
    pub(super) globals: wgpu::Buffer,
    pub(super) planes: [[f32; 4]; 6],
    pub(super) view_proj: [[f32; 4]; 4],
    pub(super) merged_spread: f32,
}

pub(super) fn downward_camera(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
) -> TestCamera {
    // Camera at origin looking -Y with -Z as up (FOV 90 deg, aspect 1.0).
    let proj = crate::gfx::world_projection(90.0, 1.0, 256.0);
    let view = glam::Mat4::look_at_rh(glam::Vec3::ZERO, glam::Vec3::NEG_Y, glam::Vec3::NEG_Z);
    let view_proj = proj * view;
    let frustum = crate::gfx::Frustum::from_view_projection(view_proj);
    let planes = frustum.planes().map(|p| p.to_array());

    let mut globals: crate::gfx::Globals = bytemuck::Zeroable::zeroed();
    globals.view_proj = view_proj.to_cols_array_2d();
    globals.fog = [1000.0, 2000.0, 1000.0, 2000.0];
    globals.filtering = [0.0, 16.0, 0.0, 0.0];
    globals.world_view = [1.0, 0.0, 0.0, 0.0];
    // A 64 pixel view's, so merged quads visibly stand out.
    let merged_spread = crate::gfx::merged_spread(1.0, 64);
    globals.view_origin[3] = merged_spread;
    let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: std::mem::size_of::<crate::gfx::Globals>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&globals_buf, 0, bytemuck::bytes_of(&globals));
    TestCamera {
        globals: globals_buf,
        planes,
        view_proj: globals.view_proj,
        merged_spread,
    }
}

pub(super) fn white_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    layers: u32,
) -> wgpu::Texture {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: layers,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    for z in 0..layers {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: 0, z },
                aspect: wgpu::TextureAspect::All,
            },
            &[255, 255, 255, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
    }
    tex
}

pub(super) fn white_view(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    layers: u32,
) -> wgpu::TextureView {
    white_texture(device, queue, label, layers).create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(if layers > 1 {
            wgpu::TextureViewDimension::D2Array
        } else {
            wgpu::TextureViewDimension::D2
        }),
        ..Default::default()
    })
}

pub(super) fn clear_target(
    view: &wgpu::TextureView,
    color: wgpu::Color,
) -> Option<wgpu::RenderPassColorAttachment<'_>> {
    Some(wgpu::RenderPassColorAttachment {
        view,
        resolve_target: None,
        depth_slice: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(color),
            store: wgpu::StoreOp::Store,
        },
    })
}

pub(super) fn clear_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    label: &str,
    targets: &[Option<wgpu::RenderPassColorAttachment<'_>>],
    depth: &wgpu::TextureView,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: targets,
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: depth,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(0.0),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    })
}

pub(super) fn draw_plain_page_zero<'a>(
    terrain: &'a MeshTerrain,
    pass: &mut wgpu::RenderPass<'a>,
    group0: &wgpu::BindGroup,
    group1: &'a wgpu::BindGroup,
) {
    pass.set_bind_group(0, group0, &[]);
    terrain.draw_passes(
        pass,
        |p| (p == 0).then_some(group1),
        &terrain.opaque_plain,
        &terrain.cutout_plain,
    );
}

pub(super) fn read_buffer_u32(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    buf: &wgpu::Buffer,
    words: usize,
) -> Vec<u32> {
    let bytes = (words * 4) as u64;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh test readback"),
        size: bytes,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(buf, 0, &staging, 0, bytes);
    queue.submit([enc.finish()]);
    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().unwrap().unwrap();
    let data = slice.get_mapped_range().unwrap();
    let out: Vec<u32> = bytemuck::cast_slice(&data).to_vec();
    drop(data);
    staging.unmap();
    out
}

#[test]
fn without_mesh_shaders_there_is_no_store() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_adapter, device, _queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    assert!(!on(&device));
    assert!(new_store(&device, None, MeshShaderConfig::default()).is_none());
}

#[test]
fn meshlet_table_incremental_resident_count_matches_exact_sum() {
    let mut table = MeshletTable::new();
    let make = |n: usize| -> Vec<MeshletDesc> {
        (0..n)
            .map(|i| MeshletDesc::new(i as u32 * 4, 4, 0, 0, 0, [0, 0, 0, 4, 4, 4]))
            .collect()
    };
    let assert_exact = |table: &MeshletTable| {
        for (&page, entry) in &table.pages {
            let exact: usize = entry.sections.values().map(|s| s.meshlets.len()).sum();
            assert_eq!(
                entry.resident_count, exact,
                "page {page} resident_count diverged from exact section sum"
            );
            assert_eq!(table.page_count(page), exact as u32);
        }
    };

    // Insert across multiple pages and sections.
    table.insert_section(0, 100, &make(3));
    table.insert_section(0, 200, &make(5));
    table.insert_section(2, 300, &make(4));
    assert_exact(&table);
    assert_eq!(table.page_count(0), 8);
    assert_eq!(table.page_count(2), 4);

    // Replace existing section with smaller and larger counts.
    table.insert_section(0, 100, &make(1));
    assert_exact(&table);
    assert_eq!(table.page_count(0), 6);
    table.insert_section(0, 100, &make(7));
    assert_exact(&table);
    assert_eq!(table.page_count(0), 12);

    // Relocate within same page and across pages (including overwriting an existing slot).
    table.relocate_section(0, 200, 0, 250);
    assert_exact(&table);
    assert_eq!(table.page_count(0), 12);
    table.relocate_section(0, 250, 2, 400);
    assert_exact(&table);
    assert_eq!(table.page_count(0), 7);
    assert_eq!(table.page_count(2), 9);
    table.relocate_section(0, 100, 2, 300);
    assert_exact(&table);
    assert_eq!(table.page_count(0), 0);
    assert_eq!(table.page_count(2), 12);

    // Insert empty removes the section.
    table.insert_section(2, 300, &[]);
    assert_exact(&table);
    assert_eq!(table.page_count(2), 5);

    // Clear drops everything.
    table.clear();
    assert!(table.pages.is_empty());
    assert_eq!(table.page_count(5), 0);
}

#[test]
fn morton3d_section_ordering_clusters_spatially_and_preserves_on_relocate() {
    let mut table = MeshletTable::new();
    let make_desc = |quad_off: u32| {
        vec![MeshletDesc {
            quad_offset: quad_off,
            quad_count: 16,
            bucket: 0,
            flags: 0,
            plane_quant: 0,
            sub_aabb: [0, 0, 0, 16, 16, 16],
            padding: [0; 2],
        }]
    };
    // Insert sections in arbitrary arena allocation order across negative and positive coords.
    let coords = [
        (1000u32, [10, 4, 10]),
        (200u32, [0, 0, 0]),
        (800u32, [1, 0, 0]),
        (400u32, [-1, 0, 0]),
        (600u32, [0, 1, 0]),
        (900u32, [0, 0, 1]),
    ];
    for &(solid_base, pos) in &coords {
        table.insert_section_at(0, solid_base, pos, &make_desc(0));
    }

    let (rebuilt, staged) = table.stage_page(0);
    assert!(rebuilt);
    assert_eq!(staged.len(), coords.len());

    // Independent expected spatial order for X, Y, Z bit-interleaved 3D Morton keys:
    // [-1, 0, 0] (400) < [0, 0, 0] (200) < [1, 0, 0] (800) < [0, 1, 0] (600)
    // < [0, 0, 1] (900) < [10, 4, 10] (1000).
    let actual_bases: Vec<u32> = staged.iter().map(|m| m.vertex_base).collect();
    let expected_bases = vec![400u32, 200, 800, 600, 900, 1000];
    assert_eq!(
        actual_bases, expected_bases,
        "stage_page must emit meshlets ordered by (morton3d(section_pos), solid_base)"
    );

    // Relocating a section to a different solid_base must preserve its Morton spatial key.
    table.relocate_section(0, 800, 0, 100);
    let (rebuilt2, staged2) = table.stage_page(0);
    assert!(rebuilt2);
    let actual_bases2: Vec<u32> = staged2.iter().map(|m| m.vertex_base).collect();
    assert_eq!(
        actual_bases2,
        vec![400u32, 200, 100, 600, 900, 1000],
        "relocate_section must preserve 3D Morton ordering"
    );
}

#[test]
fn naga_validates_all_tunable_mesh_shader_variants() {
    let caps = naga::valid::Capabilities::MESH_SHADER;
    for slice_quads in [8u32, 16, 32] {
        for workgroup_size in [16u32, 32, 64] {
            for primitive_cull in [false, true] {
                let cfg = MeshTuneConfig::with_params(slice_quads, workgroup_size, primitive_cull);
                if !cfg.is_valid() {
                    continue;
                }
                for (name, src) in [
                    ("cull", cull_shader_with(cfg)),
                    ("terrain_mesh", shader_with(cfg)),
                    ("terrain_vis_mesh", vis_shader_with(cfg)),
                ] {
                    let module = naga::front::wgsl::parse_str(&src).unwrap_or_else(|e| {
                        panic!("WGSL parse failed for {name} ({}): {e}", cfg.tag())
                    });
                    let mut validator =
                        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), caps);
                    validator.validate(&module).unwrap_or_else(|e| {
                        panic!("Naga validation failed for {name} ({}): {e}", cfg.tag())
                    });
                }
            }
        }
    }
}
