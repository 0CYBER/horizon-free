use super::*;

fn test_quad(x: f32, y: f32, z: f32, layer: u16) -> [super::super::TerrainVertex; 4] {
    let v = |dx, dy, dz, u, v_coord| super::super::TerrainVertex {
        pos: [x + dx, y + dy, z + dz],
        uv: [u, v_coord],
        layer,
        light: 0xF0F0,
        color: 0xFFFF_FFFF,
    };
    [
        v(0.0, 1.0, 0.0, 0, 0),
        v(0.0, 1.0, 1.0, 0, 32 << 10),
        v(1.0, 1.0, 1.0, 32 << 10, 32 << 10),
        v(1.0, 1.0, 0.0, 32 << 10, 0),
    ]
}

#[test]
fn meshlet_desc_size_and_alignment() {
    assert_eq!(std::mem::size_of::<MeshletDesc>(), 16);
    assert_eq!(std::mem::align_of::<MeshletDesc>(), 4);
}

#[test]
fn sub_aabb_builder_expands_correctly() {
    let mut b = SubAabbBuilder::default();
    b.include_block(2, 3, 4);
    b.include_block(10, 12, 14);
    assert_eq!(b.build(), [2, 3, 4, 11, 13, 15]);
}

#[test]
fn meshlet_partition_preserves_quad_count() {
    let sides = Sides::unsorted(150);
    let meshlets = build_meshlets(&sides, |q| ((q % 16) as u8, 0, 0));
    assert_eq!(meshlets.len(), 3); // 64 + 64 + 22 = 150
    assert_eq!(meshlets[0].quad_count, 64);
    assert_eq!(meshlets[1].quad_count, 64);
    assert_eq!(meshlets[2].quad_count, 22);

    let sum: u32 = meshlets.iter().map(|m| m.quad_count as u32).sum();
    assert_eq!(sum, 150);
}

#[test]
fn build_section_meshlets_from_packed_and_unpacked_quads() {
    let q0 = test_quad(2.0, 3.0, 4.0, super::super::OPAQUE_LAYER);
    let q1 = test_quad(5.0, 3.0, 6.0, super::super::OPAQUE_LAYER);
    let solid: Vec<super::super::TerrainVertex> = q0.into_iter().chain(q1).collect();
    let packed_words = [
        super::super::packed::pack_quad(&q0, super::super::packed::WHITE).expect("packs"),
        [0, 0, 0, 0, 0, super::super::packed::FULL],
    ];
    let sides = Sides::unsorted(2);
    let meshlets = build_section_meshlets(&sides, &solid, &packed_words);
    assert_eq!(meshlets.len(), 1);
    assert_eq!(meshlets[0].quad_count, 2);
    assert_ne!(meshlets[0].flags & MeshletDesc::FLAG_FULL_VERTICES, 0);
    assert!(!meshlets[0].is_cutout());
    assert_eq!(meshlets[0].min_corner(), [2, 4, 4]);
    assert_eq!(meshlets[0].max_corner(), [6, 5, 7]);

    // Rebase via canonical Step 2 `to_gpu(solid_base)` conversion.
    let gpu = meshlets[0].to_gpu(super::super::packed::PACKED_BASE + 128);
    assert_eq!(gpu.vertex_base, super::super::packed::PACKED_BASE + 128);

    // Verify pure packed layout including spilled FULL records read directly from `packed` when `solid` is empty.
    let mut q_non_grid = q1;
    q_non_grid[0].pos[0] += 0.25; // forces spill to FULL in `packed::layout`
    let all_quads = [q0, q0, q0, q0, q_non_grid];
    let spill_solid: Vec<_> = all_quads.into_iter().flatten().collect();
    let spill_tints = [super::super::packed::WHITE; 5];
    let layout = super::super::packed::layout(&spill_solid, &spill_tints);
    assert!(!layout.is_empty());
    let spill_meshlets = build_section_meshlets(&Sides::unsorted(5), &[], &layout);
    assert_eq!(spill_meshlets.len(), 1);
    assert_ne!(spill_meshlets[0].flags & MeshletDesc::FLAG_FULL_VERTICES, 0);
    assert_eq!(spill_meshlets[0].min_corner(), [2, 4, 4]);
    assert_eq!(spill_meshlets[0].max_corner(), [6, 5, 7]);

    // Pure compact quads without any FULL records must leave FLAG_FULL_VERTICES unset.
    let all_packed = vec![
        super::super::packed::pack_quad(&q0, super::super::packed::WHITE).unwrap(),
        super::super::packed::pack_quad(&q1, super::super::packed::WHITE).unwrap(),
    ];
    let packed_only = build_section_meshlets(&sides, &solid, &all_packed);
    assert_eq!(packed_only[0].flags & MeshletDesc::FLAG_FULL_VERTICES, 0);
    assert_eq!(packed_only[0].min_corner(), [2, 4, 4]);
    assert_eq!(packed_only[0].max_corner(), [6, 5, 7]);
}

#[test]
fn packed_rect_records_produce_exact_meshlet_bounds() {
    // Slab top at y = 8.5, x in [10.25, 10.75], z in [12.0, 12.5].
    let mut rect_quad = test_quad(10.0, 8.0, 12.0, super::super::OPAQUE_LAYER);
    rect_quad[0].pos = [10.25, 8.5, 12.0];
    rect_quad[1].pos = [10.75, 8.5, 12.0];
    rect_quad[2].pos = [10.75, 8.5, 12.5];
    rect_quad[3].pos = [10.25, 8.5, 12.5];
    let rec = super::super::packed::pack_quad(&rect_quad, super::super::packed::WHITE)
        .expect("1/16-grid partial face packs as RECT");
    assert_ne!(rec[5] & super::super::packed::RECT, 0);

    let quads = [rect_quad; 4];
    let solid: Vec<_> = quads.into_iter().flatten().collect();
    let packed = super::super::packed::layout(&solid, &[super::super::packed::WHITE; 4]);
    assert!(!packed.is_empty());

    let sides = Sides::unsorted(4);
    let from_solid = build_section_meshlets(&sides, &solid, &packed);
    let from_packed = build_section_meshlets(&sides, &[], &packed);
    assert_eq!(from_packed.len(), 1);
    assert_eq!(from_packed[0].flags & MeshletDesc::FLAG_FULL_VERTICES, 0);
    assert_eq!(from_packed[0].min_corner(), from_solid[0].min_corner());
    assert_eq!(from_packed[0].max_corner(), from_solid[0].max_corner());
    assert_eq!(from_packed[0].min_corner(), [10, 8, 12]);
    assert_eq!(from_packed[0].max_corner(), [11, 9, 13]);
}

#[test]
fn build_section_meshlets_splits_mixed_unsorted_cutout_runs() {
    let q0 = test_quad(1.0, 2.0, 3.0, super::super::OPAQUE_LAYER);
    let q1 = test_quad(2.0, 2.0, 3.0, 0); // cutout
    let q2 = test_quad(3.0, 2.0, 3.0, 0); // cutout
    let q3 = test_quad(4.0, 2.0, 3.0, super::super::OPAQUE_LAYER);
    let quads = [q0, q1, q2, q3];
    let solid: Vec<_> = quads.into_iter().flatten().collect();
    let sides = Sides::unsorted(4);

    let meshlets = build_section_meshlets(&sides, &solid, &[]);
    assert_eq!(meshlets.len(), 3);
    assert_eq!(
        (
            meshlets[0].quad_offset,
            meshlets[0].quad_count,
            meshlets[0].is_cutout()
        ),
        (0, 1, false)
    );
    assert_eq!(
        (
            meshlets[1].quad_offset,
            meshlets[1].quad_count,
            meshlets[1].is_cutout()
        ),
        (1, 2, true)
    );
    assert_eq!(
        (
            meshlets[2].quad_offset,
            meshlets[2].quad_count,
            meshlets[2].is_cutout()
        ),
        (3, 1, false)
    );

    let covered: u32 = meshlets.iter().map(|m| u32::from(m.quad_count)).sum();
    assert_eq!(covered, 4);
}

#[test]
fn build_section_meshlets_preserves_sorted_buckets_and_planes() {
    let quad_top_opaque = test_quad(2.0, 3.0, 4.0, super::super::OPAQUE_LAYER);
    // Bottom face (-Y) cutout quad at y = 1.0
    let v = |x, y, z, layer| super::super::TerrainVertex {
        pos: [x, y, z],
        uv: [0, 0],
        layer,
        light: 0xF0F0,
        color: 0xFFFF_FFFF,
    };
    let quad_bottom_cutout = [
        v(6.0, 1.0, 6.0, 0),
        v(7.0, 1.0, 6.0, 0),
        v(7.0, 1.0, 7.0, 0),
        v(6.0, 1.0, 7.0, 0),
    ];
    let mut solid: Vec<_> = quad_top_opaque
        .into_iter()
        .chain(quad_bottom_cutout)
        .collect();
    let mut tints = vec![super::super::packed::WHITE; 2];
    let sides = super::super::sort_tinted(&mut solid, &mut tints);
    let packed = super::super::packed::layout(&solid, &tints);

    let meshlets = build_section_meshlets(&sides, &solid, &packed);
    assert_eq!(meshlets.len(), 2);
    let total_quads: u32 = meshlets.iter().map(|m| u32::from(m.quad_count)).sum();
    assert_eq!(total_quads, 2);
    assert!(meshlets.iter().any(|m| m.bucket == 3 && !m.is_cutout()));
    assert!(meshlets.iter().any(|m| m.bucket == 6 && m.is_cutout()));
    for m in &meshlets {
        let start = m.quad_offset as usize;
        for q in start..(start + m.quad_count as usize) {
            let q_cutout = (solid[q * 4].layer & super::super::OPAQUE_LAYER) == 0;
            assert_eq!(m.is_cutout(), q_cutout);
        }
    }
}

fn desc_in_frustum(desc: &MeshletDesc, planes: &[[f32; 4]; 6]) -> bool {
    if desc.is_unbounded() {
        return true;
    }
    let bmin = desc.min_corner().map(f32::from);
    let bmax = desc.max_corner().map(f32::from);
    planes.iter().all(|&[nx, ny, nz, w]| {
        let px = if nx >= 0.0 { bmax[0] } else { bmin[0] };
        let py = if ny >= 0.0 { bmax[1] } else { bmin[1] };
        let pz = if nz >= 0.0 { bmax[2] } else { bmin[2] };
        nx * px + ny * py + nz * pz + w >= 0.0
    })
}

#[test]
fn build_section_meshlets_keeps_conservative_bounds_across_section_edges() {
    let mut q_ext_east = test_quad(15.0, 2.0, 2.0, super::super::OPAQUE_LAYER);
    q_ext_east[2].pos[0] = 16.25;
    q_ext_east[3].pos[0] = 16.25;

    let mut q_ext_west = test_quad(0.0, 2.0, 2.0, super::super::OPAQUE_LAYER);
    q_ext_west[0].pos[0] = -0.25;
    q_ext_west[1].pos[0] = -0.25;

    let q_in = test_quad(4.0, 2.0, 2.0, super::super::OPAQUE_LAYER);

    // Frustum plane between section edge x=16.0 and extending vertex x=16.25 (x >= 16.125).
    let east_planes = [
        [1.0, 0.0, 0.0, -16.125],
        [-1.0, 0.0, 0.0, 32.0],
        [0.0, 1.0, 0.0, 16.0],
        [0.0, -1.0, 0.0, 16.0],
        [0.0, 0.0, 1.0, 16.0],
        [0.0, 0.0, -1.0, 16.0],
    ];
    // Frustum plane between section edge x=0.0 and extending vertex x=-0.25 (x <= -0.125).
    let west_planes = [
        [1.0, 0.0, 0.0, 16.0],
        [-1.0, 0.0, 0.0, -0.125],
        [0.0, 1.0, 0.0, 16.0],
        [0.0, -1.0, 0.0, 16.0],
        [0.0, 0.0, 1.0, 16.0],
        [0.0, 0.0, -1.0, 16.0],
    ];

    // In-range geometry retains compact [0..16] bounds and is correctly culled beyond x=16.125.
    let in_solid: Vec<_> = q_in.into_iter().collect();
    let in_meshlets = build_section_meshlets(&Sides::unsorted(1), &in_solid, &[]);
    assert!(!in_meshlets[0].is_unbounded());
    assert_eq!(in_meshlets[0].max_corner(), [5, 4, 3]);
    assert!(!desc_in_frustum(&in_meshlets[0], &east_planes));

    // 1. Raw solid quads extending past east (+X = 16.25) and west (-X = -0.25) section edges.
    let east_raw: Vec<_> = q_ext_east.into_iter().collect();
    let east_meshlets = build_section_meshlets(&Sides::unsorted(1), &east_raw, &[]);
    assert!(!east_meshlets[0].is_unbounded());
    assert_eq!(east_meshlets[0].max_corner()[0], 17);
    assert!(desc_in_frustum(&east_meshlets[0], &east_planes));

    let west_raw: Vec<_> = q_ext_west.into_iter().collect();
    let west_meshlets = build_section_meshlets(&Sides::unsorted(1), &west_raw, &[]);
    assert!(west_meshlets[0].is_unbounded());
    assert!(desc_in_frustum(&west_meshlets[0], &west_planes));

    // 2. Spilled FULL packed quads preserve the exact same conservative/unbounded behavior.
    let spill_tints = [super::super::packed::WHITE; 5];
    let east_spill_solid: Vec<_> = [q_in, q_in, q_in, q_in, q_ext_east]
        .into_iter()
        .flatten()
        .collect();
    let east_packed = super::super::packed::layout(&east_spill_solid, &spill_tints);
    assert!(!east_packed.is_empty());
    let east_spill_meshlets = build_section_meshlets(&Sides::unsorted(5), &[], &east_packed);
    assert!(!east_spill_meshlets[0].is_unbounded());
    assert_eq!(east_spill_meshlets[0].max_corner()[0], 17);
    assert!(desc_in_frustum(&east_spill_meshlets[0], &east_planes));

    let west_spill_solid: Vec<_> = [q_in, q_in, q_in, q_in, q_ext_west]
        .into_iter()
        .flatten()
        .collect();
    let west_packed = super::super::packed::layout(&west_spill_solid, &spill_tints);
    assert!(!west_packed.is_empty());
    let west_spill_meshlets = build_section_meshlets(&Sides::unsorted(5), &[], &west_packed);
    assert!(west_spill_meshlets[0].is_unbounded());
    assert!(desc_in_frustum(&west_spill_meshlets[0], &west_planes));
}

#[test]
fn sort_solid_populates_meshlets_only_when_pack_meshlets_is_enabled() {
    let prev = packing_meshlets();
    let make_mesh = || {
        let v = super::super::TerrainVertex {
            pos: [1.0, 2.0, 3.0],
            uv: [0, 0],
            layer: super::super::OPAQUE_LAYER,
            light: 0xF0F0,
            color: 0xFFFF_FFFF,
        };
        super::super::SectionMesh {
            solid: vec![v; 4],
            ..Default::default()
        }
    };

    pack_meshlets(false);
    let mut off_mesh = make_mesh();
    off_mesh.sort_solid();
    assert!(off_mesh.meshlets.is_empty());
    assert_eq!(off_mesh.meshlets.capacity(), 0);
    assert_eq!(off_mesh.bounds, off_mesh.compute_bounds());

    pack_meshlets(true);
    let mut on_mesh = make_mesh();
    on_mesh.sort_solid();
    assert_eq!(on_mesh.meshlets.len(), 1);
    assert_eq!(on_mesh.meshlets[0].quad_count, 1);
    assert_eq!(on_mesh.bounds, on_mesh.compute_bounds());

    pack_meshlets(prev);
}

/// Reference per-quad `floor`/`ceil` quantization matching the original `SubAabbBuilder`,
/// which quantized and enforced non-degeneracy (`max >= min + 1`) after each quad.
fn reference_sub_aabb_multi(quads: &[[super::super::TerrainVertex; 4]]) -> ([u8; 6], bool) {
    let mut min = [u8::MAX; 3];
    let mut max = [0u8; 3];
    let mut unbounded = false;
    for quad in quads {
        for v in quad {
            for (axis, &coord) in v.pos.iter().enumerate() {
                let (lo, hi) = if (0.0..=16.0).contains(&coord) {
                    (
                        coord.floor().clamp(0.0, 15.0) as u8,
                        coord.ceil().clamp(1.0, 16.0) as u8,
                    )
                } else if (16.0..=255.0).contains(&coord) {
                    (
                        coord.floor().clamp(16.0, 254.0) as u8,
                        coord.ceil().clamp(17.0, 255.0) as u8,
                    )
                } else {
                    unbounded = true;
                    (0, 16)
                };
                min[axis] = min[axis].min(lo);
                max[axis] = max[axis].max(hi);
            }
        }
        for axis in 0..3 {
            if min[axis] <= 254 {
                max[axis] = max[axis].max(min[axis] + 1);
            }
        }
    }
    if min[0] > max[0] {
        ([0, 0, 0, 16, 16, 16], unbounded)
    } else {
        ([min[0], min[1], min[2], max[0], max[1], max[2]], unbounded)
    }
}

/// Reference single-quad `floor`/`ceil` quantization matching the original `SubAabbBuilder`.
fn reference_sub_aabb(quad: &[super::super::TerrainVertex; 4]) -> ([u8; 6], bool) {
    reference_sub_aabb_multi(std::slice::from_ref(quad))
}

#[test]
fn sub_aabb_builder_matches_reference_bit_for_bit() {
    // Empty builder returns conservative full-section bounds.
    assert_eq!(SubAabbBuilder::default().build(), [0, 0, 0, 16, 16, 16]);

    let coords: &[f32] = &[
        -100.0,
        -0.25,
        -0.0001,
        -0.0,
        0.0,
        f32::from_bits(1),
        1e-6,
        0.25,
        0.5,
        0.9999,
        1.0,
        1.0001,
        7.5,
        15.0,
        15.9999,
        16.0,
        16.0001,
        16.25,
        17.0,
        17.5,
        254.0,
        254.9999,
        255.0,
        255.0001,
        300.0,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
    ];
    let mk = |pos: [f32; 3]| super::super::TerrainVertex {
        pos,
        uv: [0, 0],
        layer: super::super::OPAQUE_LAYER,
        light: 0,
        color: 0,
    };

    // Every single boundary coordinate on all 4 corners.
    for &c in coords {
        let quad = [mk([c, c, c]); 4];
        let (exp_aabb, exp_unb) = reference_sub_aabb(&quad);
        let mut b = SubAabbBuilder::default();
        b.include_vertices(&quad);
        assert_eq!(b.unbounded, exp_unb, "unbounded mismatch for {c:?}");
        assert_eq!(b.build(), exp_aabb, "sub_aabb mismatch for {c:?}");
    }

    // Pseudo-random mixed integer, fractional, negative, >16, >255, inf, and NaN quads.
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for case in 0..2000 {
        let quad: [super::super::TerrainVertex; 4] = std::array::from_fn(|_| {
            let p = [0, 1, 2].map(|_| coords[(next() as usize) % coords.len()]);
            mk(p)
        });
        let (exp_aabb, exp_unb) = reference_sub_aabb(&quad);
        let mut b = SubAabbBuilder::default();
        b.include_vertices(&quad);
        assert_eq!(b.unbounded, exp_unb, "case {case}");
        assert_eq!(b.build(), exp_aabb, "case {case}");
    }
}

#[test]
fn sub_aabb_builder_multi_quad_documents_tighter_conservative_bounds() {
    let mk_vert = |pos: [f32; 3]| super::super::TerrainVertex {
        pos,
        uv: [0, 0],
        layer: super::super::OPAQUE_LAYER,
        light: 0xF0F0,
        color: 0xFFFF_FFFF,
    };
    let mk_quad = |corners: [[f32; 3]; 4]| corners.map(mk_vert);
    let build_new = |quads: &[[super::super::TerrainVertex; 4]]| {
        let mut b = SubAabbBuilder::default();
        for q in quads {
            b.include_vertices(q);
        }
        (b.build(), b.unbounded)
    };
    let assert_encloses_in_range = |quads: &[[super::super::TerrainVertex; 4]],
                                    aabb: [u8; 6],
                                    label: &str| {
        for axis in 0..3 {
            assert!(
                aabb[axis + 3] > aabb[axis],
                "{label}: axis {axis} degenerate ({aabb:?})"
            );
        }
        for q in quads {
            for v in q {
                for (axis, &coord) in v.pos.iter().enumerate() {
                    if (0.0..=255.0).contains(&coord) {
                        assert!(
                            f32::from(aabb[axis]) <= coord && coord <= f32::from(aabb[axis + 3]),
                            "{label}: axis {axis} coord {coord} outside {aabb:?}"
                        );
                    }
                }
            }
        }
    };

    // 1. Multi-plane front-to-back `+X` quads (`x = 10.0` then `x = 5.0`, with fractional Y/Z).
    // The old builder applied `max = max.max(min + 1)` after EACH quad, so the flat integer
    // quad at `x = 10.0` immediately inflated `max_x` to `11`, leaving a stale `[5, 11]` span
    // (and making the bound order-dependent: `[5, 10]` in reverse order). Deferring quantization
    // and non-degeneracy to `build()` yields the tighter, order-independent `[5, 10]` span
    // while conservatively enclosing every vertex in `[5.0, 10.0]`.
    let q_high = mk_quad([
        [10.0, 2.25, 4.5],
        [10.0, 3.75, 4.5],
        [10.0, 3.75, 5.25],
        [10.0, 2.25, 5.25],
    ]);
    let q_low = mk_quad([
        [5.0, 2.0, 4.0],
        [5.0, 3.0, 4.0],
        [5.0, 3.0, 5.0],
        [5.0, 2.0, 5.0],
    ]);
    assert_eq!(
        reference_sub_aabb_multi(&[q_high, q_low]),
        ([5, 2, 4, 11, 4, 6], false)
    );
    assert_eq!(
        reference_sub_aabb_multi(&[q_low, q_high]),
        ([5, 2, 4, 10, 4, 6], false)
    );
    let (new_fwd, unb_fwd) = build_new(&[q_high, q_low]);
    let (new_rev, unb_rev) = build_new(&[q_low, q_high]);
    assert_eq!((new_fwd, unb_fwd), ([5, 2, 4, 10, 4, 6], false));
    assert_eq!((new_rev, unb_rev), (new_fwd, unb_fwd));
    assert_encloses_in_range(&[q_high, q_low], new_fwd, "front-to-back +X");

    // End-to-end meshlet build after front-to-back sort produces the same tight bound.
    let mut sorted_solid: Vec<_> = [q_low, q_high].into_iter().flatten().collect();
    let sides = super::super::sides::sort_parts(&mut sorted_solid, false);
    assert_eq!(sorted_solid[0].pos[0], 10.0);
    assert_eq!(sorted_solid[4].pos[0], 5.0);
    let meshlets = build_section_meshlets(&sides, &sorted_solid, &[]);
    assert_eq!(meshlets.len(), 1);
    assert_eq!(meshlets[0].quad_count, 2);
    assert_eq!(meshlets[0].sub_aabb, [5, 2, 4, 10, 4, 6]);

    // 2. Coplanar multi-quad meshlet (all vertices on `x = 10.0`): deferred non-degeneracy
    // in `build()` still expands `[10, 10]` to `[10, 11]`, matching the old bound.
    let q_coplanar_a = mk_quad([
        [10.0, 2.0, 1.0],
        [10.0, 3.0, 1.0],
        [10.0, 3.0, 2.0],
        [10.0, 2.0, 2.0],
    ]);
    let q_coplanar_b = mk_quad([
        [10.0, 6.25, 4.0],
        [10.0, 7.5, 4.0],
        [10.0, 7.5, 5.0],
        [10.0, 6.25, 5.0],
    ]);
    assert_eq!(
        reference_sub_aabb_multi(&[q_coplanar_a, q_coplanar_b]),
        ([10, 2, 1, 11, 8, 5], false)
    );
    assert_eq!(
        build_new(&[q_coplanar_a, q_coplanar_b]),
        ([10, 2, 1, 11, 8, 5], false)
    );

    // 3. Out-of-section (`> 16.0`), fractional, section-edge (`16.0`), and negative/unbounded
    // multi-quad combinations.
    let q_17 = mk_quad([
        [17.0, 1.0, 1.0],
        [17.0, 2.0, 1.0],
        [17.0, 2.0, 2.0],
        [17.0, 1.0, 2.0],
    ]);
    let q_frac = mk_quad([
        [15.25, 1.25, 1.25],
        [15.75, 1.25, 1.25],
        [15.75, 1.75, 1.75],
        [15.25, 1.75, 1.75],
    ]);
    assert_eq!(
        reference_sub_aabb_multi(&[q_17, q_frac]),
        ([15, 1, 1, 18, 2, 2], false)
    );
    let (aabb_17_frac, unb_17_frac) = build_new(&[q_17, q_frac]);
    assert_eq!((aabb_17_frac, unb_17_frac), ([15, 1, 1, 17, 2, 2], false));
    assert_encloses_in_range(&[q_17, q_frac], aabb_17_frac, ">16 + fractional");

    let q_17_b = mk_quad([
        [17.0, 2.0, 2.0],
        [17.0, 3.0, 2.0],
        [17.0, 3.0, 3.0],
        [17.0, 2.0, 3.0],
    ]);
    let q_neg = mk_quad([
        [-0.25, 2.0, 2.0],
        [0.5, 2.0, 2.0],
        [0.5, 3.0, 3.0],
        [-0.25, 3.0, 3.0],
    ]);
    assert_eq!(
        reference_sub_aabb_multi(&[q_17_b, q_neg]),
        ([0, 2, 2, 18, 3, 3], true)
    );
    let (aabb_17_neg, unb_17_neg) = build_new(&[q_17_b, q_neg]);
    assert_eq!((aabb_17_neg, unb_17_neg), ([0, 2, 2, 17, 3, 3], true));
    assert_encloses_in_range(&[q_17_b, q_neg], aabb_17_neg, ">16 + negative");

    // Section-edge `16.0` maps its lower bound to `15`, so `[16.0, 15.0]` matches the old
    // bound `[15, 16]` whereas `[17.0, 16.0]` tightens from `[15, 18]` to `[15, 17]`.
    let q_16 = mk_quad([
        [16.0, 2.0, 2.0],
        [16.0, 3.0, 2.0],
        [16.0, 3.0, 3.0],
        [16.0, 2.0, 3.0],
    ]);
    let q_15 = mk_quad([
        [15.0, 2.0, 2.0],
        [15.0, 3.0, 2.0],
        [15.0, 3.0, 3.0],
        [15.0, 2.0, 3.0],
    ]);
    assert_eq!(
        reference_sub_aabb_multi(&[q_16, q_15]),
        ([15, 2, 2, 16, 3, 3], false)
    );
    assert_eq!(build_new(&[q_16, q_15]), ([15, 2, 2, 16, 3, 3], false));
    assert_eq!(
        reference_sub_aabb_multi(&[q_17_b, q_16]),
        ([15, 2, 2, 18, 3, 3], false)
    );
    assert_eq!(build_new(&[q_17_b, q_16]), ([15, 2, 2, 17, 3, 3], false));

    // 4. Randomized multi-quad invariant sweep: across 2..=6 quads (including flat integer
    // planes, fractional coords, negative/unbounded, >16, >255, inf, and NaN), the new
    // builder always matches `unbounded` and `min`, tightens `max` by at most 1 where per-quad
    // inflation fired, stays order-independent, and conservatively encloses every in-range
    // vertex.
    let coords: &[f32] = &[
        -0.5,
        -0.0,
        0.0,
        0.25,
        1.0,
        5.0,
        7.5,
        10.0,
        15.0,
        15.75,
        16.0,
        16.25,
        17.0,
        254.0,
        255.0,
        256.0,
        f32::INFINITY,
        f32::NAN,
    ];
    let mut state = 0xA076_1D64_78BD_642Fu64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut tighter_cases = 0usize;
    for case in 0..500 {
        let count = 2 + (next() as usize % 5);
        let mut quads = Vec::with_capacity(count);
        for _ in 0..count {
            let q = if next().is_multiple_of(2) {
                // Flat integer plane on one axis to exercise per-quad inflation differences.
                let flat_axis = (next() as usize) % 3;
                let plane = coords[(next() as usize) % coords.len()];
                std::array::from_fn(|_| {
                    let mut p = [0, 1, 2].map(|_| coords[(next() as usize) % coords.len()]);
                    p[flat_axis] = plane;
                    mk_vert(p)
                })
            } else {
                std::array::from_fn(|_| {
                    mk_vert([0, 1, 2].map(|_| coords[(next() as usize) % coords.len()]))
                })
            };
            quads.push(q);
        }
        let (old_aabb, old_unb) = reference_sub_aabb_multi(&quads);
        let (new_aabb, new_unb) = build_new(&quads);
        assert_eq!(new_unb, old_unb, "case {case}: unbounded mismatch");
        for axis in 0..3 {
            assert_eq!(
                new_aabb[axis], old_aabb[axis],
                "case {case}: axis {axis} min mismatch (new={new_aabb:?}, old={old_aabb:?})"
            );
            assert!(
                new_aabb[axis + 3] <= old_aabb[axis + 3]
                    && old_aabb[axis + 3] - new_aabb[axis + 3] <= 1,
                "case {case}: axis {axis} max out of expected tightening range (new={new_aabb:?}, old={old_aabb:?})"
            );
        }
        if new_aabb != old_aabb {
            tighter_cases += 1;
        }
        assert_encloses_in_range(&quads, new_aabb, "random multi-quad");

        let mut reversed = quads;
        reversed.reverse();
        assert_eq!(
            build_new(&reversed),
            (new_aabb, new_unb),
            "case {case}: SubAabbBuilder must be order-independent"
        );
    }
    assert!(
        tighter_cases > 0,
        "randomized multi-quad sweep should exercise tighter bounds"
    );
}

#[test]
fn spatial_clustering_shrinks_sub_aabb_volume_on_terrain_patterns() {
    let make_face = |corners: [[f32; 3]; 4], layer: u16| {
        corners.map(|pos| super::super::TerrainVertex {
            pos,
            uv: [0, 0],
            layer,
            light: 0xF0F0,
            color: 0xFFFF_FFFF,
        })
    };
    let cube_faces = |x: f32, y: f32, z: f32| {
        let (a, b, c) = (x + 1.0, y + 1.0, z + 1.0);
        [
            [[a, y, z], [a, b, z], [a, b, c], [a, y, c]], // +X
            [[x, y, z], [x, y, c], [x, b, c], [x, b, z]], // -X
            [[x, b, z], [x, b, c], [a, b, c], [a, b, z]], // +Y
            [[x, y, z], [a, y, z], [a, y, c], [x, y, c]], // -Y
            [[x, y, c], [a, y, c], [a, b, c], [x, b, c]], // +Z
            [[x, y, z], [x, b, z], [a, b, z], [a, y, z]], // -Z
        ]
    };

    // 1. Pure-opaque multi-wall cliff section (4 vertical +X walls at x=1, 5, 10, 15,
    // emitted in y -> z -> x scanline order as the mesher walks a section).
    let mut wall_scanline = Vec::new();
    for y in 0..16 {
        for z in 0..16 {
            for x in [0, 4, 9, 14] {
                let faces = cube_faces(x as f32, y as f32, z as f32);
                wall_scanline.extend(make_face(faces[0], super::super::OPAQUE_LAYER));
            }
        }
    }
    let avg_volume = |meshlets: &[MeshletDesc]| -> f64 {
        let sum: u64 = meshlets
            .iter()
            .map(|m| {
                let mn = m.min_corner();
                let mx = m.max_corner();
                u64::from(mx[0] - mn[0]) * u64::from(mx[1] - mn[1]) * u64::from(mx[2] - mn[2])
            })
            .sum();
        sum as f64 / meshlets.len() as f64
    };
    // Baseline: pure bucket-only scanline order (no plane sort, no Morton).
    let raw_meshlets = build_section_meshlets(
        &Sides::unsorted((wall_scanline.len() / 4) as u32),
        &wall_scanline,
        &[],
    );
    let mut wall_sorted = wall_scanline;
    let wall_sides = super::super::sides::sort_parts(&mut wall_sorted, false);
    let sorted_meshlets = build_section_meshlets(&wall_sides, &wall_sorted, &[]);
    let raw_vol = avg_volume(&raw_meshlets);
    let sorted_vol = avg_volume(&sorted_meshlets);
    // Scanline mixes all 4 walls per Y-layer (x in 1..15 -> 14x1x16 = 224 vol) into every
    // meshlet; plane + 2D Morton isolates each plane into exact 1x8x8 = 64 vol quadrants
    // (3.5x smaller volume and 14x tighter X-axis span for GPU directional culling).
    assert!(
        sorted_vol * 3.0 < raw_vol,
        "expected >3x volume shrinkage on multi-wall pure-opaque terrain: raw={raw_vol}, sorted={sorted_vol}"
    );
    for m in &raw_meshlets {
        assert_eq!(m.max_corner()[0] - m.min_corner()[0], 14);
    }
    for m in &sorted_meshlets {
        let mn = m.min_corner();
        let mx = m.max_corner();
        assert_eq!(mx[0] - mn[0], 1, "each +X meshlet must lie on one plane");
        assert_eq!(mx[1] - mn[1], 8, "2D Morton must form 8x8 tiles");
        assert_eq!(mx[2] - mn[2], 8, "2D Morton must form 8x8 tiles");
    }

    // 2. Scattered `OTHER` cross-plants in two opposite octants across all Y layers:
    // scanline interleaves both octants, whereas 3D Morton isolates each octant cleanly.
    let mut other_scanline = Vec::new();
    for y in 0..16 {
        for (bx, bz) in [(1, 1), (2, 1), (13, 13), (14, 13)] {
            let (x, y, z) = (bx as f32, y as f32, bz as f32);
            let cross = [
                [x + 0.15, y, z + 0.15],
                [x + 0.85, y, z + 0.85],
                [x + 0.85, y + 0.9, z + 0.85],
                [x + 0.15, y + 0.9, z + 0.15],
            ];
            other_scanline.extend(make_face(cross, 0));
        }
    }
    // 64 quads -> emit 2 quads per block (128 total -> 2 meshlets of 64).
    let other_double: Vec<_> = other_scanline
        .iter()
        .copied()
        .chain(other_scanline.iter().copied())
        .collect();
    let raw_other = build_section_meshlets(
        &Sides::unsorted((other_double.len() / 4) as u32),
        &other_double,
        &[],
    );
    let mut sorted_other_verts = other_double;
    let other_sides = super::super::sides::sort_parts(&mut sorted_other_verts, false);
    let sorted_other = build_section_meshlets(&other_sides, &sorted_other_verts, &[]);
    assert!(
        avg_volume(&sorted_other) * 4.0 < avg_volume(&raw_other),
        "expected >4x volume shrinkage on OTHER cross-plants: raw={}, sorted={}",
        avg_volume(&raw_other),
        avg_volume(&sorted_other)
    );
}

#[test]
fn split_sides_fast_path_matches_unsplit_cutout_meshlet_counts() {
    let mut solid = Vec::new();
    // Mix >64 opaque and >64 cutout quads across multiple axis buckets and `OTHER`
    // so both single-meshlet and multi-meshlet parts are exercised.
    for i in 0..90u32 {
        let x = (i % 16) as f32;
        let z = ((i / 16) % 16) as f32;
        let y = (i % 8) as f32;
        solid.extend(test_quad(x, y, z, super::super::OPAQUE_LAYER));
        solid.extend(test_quad(x, y + 1.0, z, 0));
        // Sloped `OTHER` quad (alternating opaque/cutout).
        let layer = if i.is_multiple_of(2) {
            super::super::OPAQUE_LAYER
        } else {
            0
        };
        let v = |px, py, pz| super::super::TerrainVertex {
            pos: [px, py, pz],
            uv: [0, 0],
            layer,
            light: 0xF0F0,
            color: 0xFFFF_FFFF,
        };
        solid.extend([
            v(x, y, z),
            v(x + 1.0, y, z),
            v(x + 1.0, y + 1.0, z + 1.0),
            v(x, y + 1.0, z + 1.0),
        ]);
    }

    for grouped in [false, true] {
        let mut sorted = solid.clone();
        let sides = super::super::sides::sort_parts(&mut sorted, grouped);
        assert!(sides.is_split());

        let ends = std::array::from_fn(|p| sides.part_end(p));
        let planes = std::array::from_fn(|b| sides.bucket_plane(b));
        let unsplit = Sides::from_parts(ends, sides.is_grouped(), false, planes);
        assert!(!unsplit.is_split());

        let fast = build_section_meshlets(&sides, &sorted, &[]);
        let scanned = build_section_meshlets(&unsplit, &sorted, &[]);
        assert_eq!(fast, scanned, "grouped={grouped}");

        let fast_opaque = fast.iter().filter(|m| !m.is_cutout()).count();
        let fast_cutout = fast.iter().filter(|m| m.is_cutout()).count();
        assert!(fast_opaque > 0 && fast_cutout > 0);
        assert_eq!(
            fast_opaque,
            scanned.iter().filter(|m| !m.is_cutout()).count()
        );
        assert_eq!(
            fast_cutout,
            scanned.iter().filter(|m| m.is_cutout()).count()
        );
    }
}

#[test]
fn build_section_meshlets_with_bounds_matches_compute_bounds() {
    // 1. In-bounds solid + translucent vertices.
    let mut mesh = super::super::SectionMesh::default();
    mesh.solid
        .extend(test_quad(2.0, 3.0, 4.0, super::super::OPAQUE_LAYER));
    mesh.solid.extend(test_quad(15.0, 12.0, 14.0, 0));
    mesh.translucent.extend(test_quad(0.5, 1.0, 1.5, 0));
    let sides = super::super::sides::sort_parts(&mut mesh.solid, false);
    let mut out = Vec::new();
    let raw = build_section_meshlets_with_bounds(&sides, &mesh.solid, &[], &mut out)
        .expect("in-bounds solid mesh must yield fused bounds");
    assert_eq!(
        Some(mesh.finish_bounds(raw.0, raw.1)),
        mesh.compute_bounds()
    );

    // 2. Vertex extending below 0.0 sets `unbounded` and yields `None` so caller falls back.
    let mut neg_quad = test_quad(0.0, 2.0, 2.0, super::super::OPAQUE_LAYER);
    neg_quad[0].pos[0] = -0.25;
    let neg_solid: Vec<_> = neg_quad.into_iter().collect();
    let neg_sides = Sides::unsorted(1);
    let raw_neg = build_section_meshlets_with_bounds(&neg_sides, &neg_solid, &[], &mut out);
    assert!(raw_neg.is_none());
    assert!(out[0].is_unbounded());
}
