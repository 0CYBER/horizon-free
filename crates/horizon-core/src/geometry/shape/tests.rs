use super::*;

/// Reference implementation mirroring the general discrete grid `collide` walk
/// so every fast path (`SingleBox`, unit cube, and single-cell `Complex`) can
/// be checked bit-for-bit against the general algorithm.
fn collide_reference(shape: &VoxelShape, axis: Axis, aabb: Aabb, amount: f64) -> f64 {
    if shape.is_empty() {
        return amount;
    }
    if amount.abs() < COLLISION_EPSILON {
        return 0.0;
    }
    let i = axis as usize;
    let p = Axis::ALL[(i + 1) % 3];
    let q = Axis::ALL[(i + 2) % 3];
    let sizes = shape.sizes();
    let p_start = shape.find_index(p, aabb.min(p) + COLLISION_EPSILON).max(0);
    let p_end =
        (shape.find_index(p, aabb.max(p) - COLLISION_EPSILON) + 1).min(sizes[p as usize] as i32);
    let q_start = shape.find_index(q, aabb.min(q) + COLLISION_EPSILON).max(0);
    let q_end =
        (shape.find_index(q, aabb.max(q) - COLLISION_EPSILON) + 1).min(sizes[q as usize] as i32);
    let occupied_layer = |layer| {
        (p_start..p_end).any(|u| {
            (q_start..q_end).any(|v| {
                let mut cell = [0; 3];
                cell[i] = layer;
                cell[p as usize] = u;
                cell[q as usize] = v;
                shape.is_full(cell[0], cell[1], cell[2])
            })
        })
    };
    let axis_coords = shape.coordinates(axis);
    if amount > 0.0 {
        let start = shape.find_index(axis, aabb.max(axis) - COLLISION_EPSILON) + 1;
        for layer in start..sizes[i] as i32 {
            if occupied_layer(layer) {
                let distance = axis_coords[layer as usize] - aabb.max(axis);
                return if distance >= -COLLISION_EPSILON {
                    java_min(amount, distance)
                } else {
                    amount
                };
            }
        }
    } else if amount < 0.0 {
        let start = shape.find_index(axis, aabb.min(axis) + COLLISION_EPSILON);
        for layer in (0..start).rev() {
            if occupied_layer(layer) {
                let distance = axis_coords[layer as usize + 1] - aabb.min(axis);
                return if distance <= COLLISION_EPSILON {
                    java_max(amount, distance)
                } else {
                    amount
                };
            }
        }
    }
    amount
}

fn canonical_bits(v: f64) -> u64 {
    if v.is_nan() {
        0x7ff8_0000_0000_0000
    } else {
        v.to_bits()
    }
}

fn next_rand(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *state
}

#[test]
fn stop_at_obstacle_and_reuse_boxes() {
    let shape = VoxelShape::block();
    let player = Aabb::new(Vec3::new(-0.6, 0.0, 0.2), Vec3::new(-0.2, 1.8, 0.8));
    assert_eq!(shape.collide(Axis::X, player, 1.0), 0.2);
    assert_eq!(shape.collide(Axis::Z, player, 1.0), 1.0);
    assert_eq!(shape.boxes().len(), 1);
    assert!(
        shape
            .clip(
                Vec3::new(0.5, 0.5, 0.5),
                Vec3::new(2.0, 0.5, 0.5),
                BlockPos::default()
            )
            .unwrap()
            .inside
    );
    assert_eq!(
        VoxelShape::empty().collide(Axis::X, player, -0.0).to_bits(),
        (-0.0f64).to_bits()
    );
}
#[test]
fn sparse_stair_decomposition() {
    let shape = VoxelShape::from_cube(
        [2, 2, 2],
        &[true, true, false, false, true, true, true, true],
    )
    .unwrap();
    assert_eq!(shape.boxes().len(), 2);
    assert_eq!(
        shape.closest_point(Vec3::new(0.1, 0.9, 0.5)),
        Some(Vec3::new(0.1, 0.5, 0.5))
    );
    assert!(VoxelShape::from_grid(std::array::from_fn(|_| vec![0.0, 1.0]), &[]).is_err());
}
#[test]
fn moved_boxes_are_the_moved_shapes_decomposition() {
    let stair = VoxelShape::from_cube(
        [2, 2, 2],
        &[true, true, false, false, true, true, true, true],
    )
    .unwrap();
    let slab =
        VoxelShape::from_grid([vec![0.0, 1.0], vec![0.0, 0.5], vec![0.0, 1.0]], &[true]).unwrap();
    let offsets = [
        Vec3::new(3.0, -64.0, -7.0),
        Vec3::new(-0.0, 0.0, -0.0),
        Vec3::new(1.0e-9, 319.999, -30_000_000.0),
        Vec3::new(f64::from(i32::MAX), f64::from(i32::MIN), 0.1),
    ];
    for shape in [VoxelShape::block(), stair, slab] {
        for offset in offsets {
            let moved = shape.moved(offset);
            let [nx, ny, nz] = shape.sizes();
            let occupied: Vec<bool> = (0..nx * ny * nz)
                .map(|i| {
                    shape.is_full(
                        (i / (ny * nz)) as i32,
                        (i / nz % ny) as i32,
                        (i % nz) as i32,
                    )
                })
                .collect();
            let rebuilt = VoxelShape::from_grid(
                Axis::ALL.map(|axis| moved.coordinates(axis).to_vec()),
                &occupied,
            )
            .unwrap();
            assert_eq!(moved.boxes(), rebuilt.boxes());
            assert_eq!(moved.bounds(), rebuilt.bounds());
        }
    }
    assert!(VoxelShape::block().is_block());
    assert!(!VoxelShape::block().moved(Vec3::ZERO).is_block());
    assert!(!VoxelShape::block().fresh_identity().is_block());
}
#[test]
fn each_moved_axis_takes_only_its_own_offset() {
    // Three axes of different lengths, so a boundary given another
    // axis's offset would show.
    let coords = [
        vec![0.0, 0.25, 1.0],
        vec![0.0, 0.5],
        vec![0.0, 0.125, 0.75, 1.0],
    ];
    let shape = VoxelShape::from_grid(coords.clone(), &[true; 6]).unwrap();
    let offset = Vec3::new(3.0, -64.0, 0.1);
    let moved = shape.moved(offset);
    for (axis, (values, by)) in Axis::ALL
        .into_iter()
        .zip(coords.iter().zip([3.0, -64.0, 0.1]))
    {
        let expected: Vec<u64> = values.iter().map(|v| (v + by).to_bits()).collect();
        let got: Vec<u64> = moved
            .coordinates(axis)
            .iter()
            .map(|v| v.to_bits())
            .collect();
        assert_eq!(got, expected, "{axis:?}");
        assert_eq!(
            shape.coordinates(axis),
            &values[..],
            "{axis:?} of the original"
        );
    }
}

#[test]
fn inline_representation_bounds_struct_size_and_variants() {
    assert!(std::mem::size_of::<VoxelShape>() <= 112);
    let world_box = VoxelShape::from_box(Aabb::new(
        Vec3::new(10.0, 64.0, -5.0),
        Vec3::new(10.6, 65.8, -4.4),
    ))
    .unwrap();
    assert!(matches!(world_box.repr, ShapeRepr::SingleBox { .. }));
    let moved_block = VoxelShape::block().moved(Vec3::new(4.0, 64.0, -2.0));
    assert!(matches!(moved_block.repr, ShapeRepr::SingleBox { .. }));
    assert!(matches!(
        VoxelShape::block().moved(Vec3::ZERO).repr,
        ShapeRepr::SingleBox { .. }
    ));
    assert!(matches!(
        VoxelShape::block().moved(Vec3::new(0.5, 0.0, 0.0)).repr,
        ShapeRepr::SingleBox { .. }
    ));
    let single_axis_extending = VoxelShape::from_box(Aabb::new(
        Vec3::new(0.0, 0.0, -0.5),
        Vec3::new(1.0, 1.0, 1.5),
    ))
    .unwrap();
    assert!(matches!(
        single_axis_extending.repr,
        ShapeRepr::SingleBox { .. }
    ));
    assert!(matches!(VoxelShape::empty().repr, ShapeRepr::Complex(_)));
    assert!(matches!(VoxelShape::block().repr, ShapeRepr::Complex(_)));
    // Boxes that can produce a noncanonical face stay Complex to keep the
    // shared lazy FaceCache while retaining the O(1) collide fast path.
    let noncanonical_box = VoxelShape::from_box(Aabb::new(
        Vec3::new(-0.5, -0.5, -0.5),
        Vec3::new(1.5, 1.5, 1.5),
    ))
    .unwrap();
    assert!(matches!(
        &noncanonical_box.repr,
        ShapeRepr::Complex(inner) if inner.single_cell_coords.is_some()
    ));
    let moved_noncanonical = VoxelShape::block().moved(Vec3::new(0.5, 0.5, 0.0));
    assert!(matches!(
        &moved_noncanonical.repr,
        ShapeRepr::Complex(inner) if inner.single_cell_coords.is_some()
    ));
    let moved_slab = VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0)))
        .unwrap()
        .moved(Vec3::new(4.0, 64.0, -2.0));
    assert!(matches!(
        &moved_slab.repr,
        ShapeRepr::Complex(inner) if inner.single_cell_coords.is_some()
    ));
}

#[test]
fn collide_fast_paths_match_general_reference_bit_for_bit() {
    let slab = VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))).unwrap();
    let top_slab = VoxelShape::from_box(Aabb::new(
        Vec3::new(0.0, 0.5, 0.0),
        Vec3::new(1.0, 1.0, 1.0),
    ))
    .unwrap();
    let snow = VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.125, 1.0))).unwrap();
    // Two adjacent occupied cells on Y so an internal grid plane at y = 0.5 exists.
    let two_cell = VoxelShape::from_grid(
        [vec![0.0, 1.0], vec![0.0, 0.5, 1.0], vec![0.0, 1.0]],
        &[true, true],
    )
    .unwrap();
    let shapes = [
        VoxelShape::empty(),
        VoxelShape::block(),
        VoxelShape::block().moved(Vec3::ZERO),
        VoxelShape::block().moved(Vec3::new(10.0, -64.0, 3.5)),
        VoxelShape::block().moved(Vec3::new(1.0e20, 0.0, -1.0e20)),
        VoxelShape::block().moved(Vec3::new(f64::NAN, 0.0, 0.0)),
        VoxelShape::from_box(Aabb::new(
            Vec3::new(-0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.75, 2.0),
        ))
        .unwrap(),
        VoxelShape::from_box(Aabb::new(
            Vec3::new(f64::NEG_INFINITY, -1.0, 0.0),
            Vec3::new(f64::INFINITY, 2.0, 0.5),
        ))
        .unwrap(),
        VoxelShape::from_box(Aabb::new(
            Vec3::new(f64::NEG_INFINITY, 0.0, 0.0),
            Vec3::new(f64::INFINITY, 1.0, 1.0),
        ))
        .unwrap()
        .moved(Vec3::new(f64::INFINITY, 0.0, 0.0)),
        slab.moved(Vec3::new(5.0, 64.0, -3.0)),
        top_slab.moved(Vec3::new(-1.0, 0.0, 2.0)),
        snow.moved(Vec3::new(1.0e20, 1.0e20, 0.0)),
        two_cell,
    ];

    let probe_values = [
        f64::NEG_INFINITY,
        -1.0e20,
        -65.0,
        -64.0 - COLLISION_EPSILON,
        -64.0,
        -64.0 + COLLISION_EPSILON,
        -63.0,
        -3.0,
        -1.0,
        -COLLISION_EPSILON,
        -0.0,
        0.0,
        COLLISION_EPSILON * 0.5,
        COLLISION_EPSILON,
        0.25,
        0.5 - COLLISION_EPSILON,
        0.5,
        0.5 + COLLISION_EPSILON,
        1.0 - COLLISION_EPSILON,
        1.0,
        1.0 + COLLISION_EPSILON,
        3.5,
        5.0,
        6.0,
        10.0,
        11.0,
        64.0,
        64.5,
        65.0,
        1.0e20,
        f64::INFINITY,
        f64::NAN,
    ];
    let amounts = [
        f64::NEG_INFINITY,
        -5.0,
        -1.0,
        -2.0 * COLLISION_EPSILON,
        -COLLISION_EPSILON,
        -0.5 * COLLISION_EPSILON,
        -0.0,
        0.0,
        0.5 * COLLISION_EPSILON,
        COLLISION_EPSILON,
        2.0 * COLLISION_EPSILON,
        1.0,
        5.0,
        f64::INFINITY,
        f64::NAN,
    ];

    let mut rng = 0x5eed_cafe_1234_5678u64;
    for (shape_idx, shape) in shapes.iter().enumerate() {
        for axis in Axis::ALL {
            for &amount in &amounts {
                for _ in 0..40 {
                    let pick = |rng: &mut u64| {
                        probe_values[(next_rand(rng) as usize) % probe_values.len()]
                    };
                    let a = Vec3::new(pick(&mut rng), pick(&mut rng), pick(&mut rng));
                    let b = Vec3::new(pick(&mut rng), pick(&mut rng), pick(&mut rng));
                    let aabb = Aabb::new(a, b);
                    let actual = shape.collide(axis, aabb, amount);
                    let expected = collide_reference(shape, axis, aabb, amount);
                    assert_eq!(
                        canonical_bits(actual),
                        canonical_bits(expected),
                        "shape={shape_idx} axis={axis:?} amount={amount} aabb={aabb:?} actual={actual} expected={expected}"
                    );
                }
            }
        }
    }
}

#[test]
fn inline_single_box_matches_complex_across_queries() {
    let aabb = Aabb::new(
        Vec3::new(3.25, -12.5, 7.125),
        Vec3::new(4.75, -10.25, 8.875),
    );
    let inline = VoxelShape::from_box(aabb).unwrap();
    assert!(matches!(inline.repr, ShapeRepr::SingleBox { .. }));
    // Build an equivalent Complex shape directly via build_complex to compare every method.
    let complex = VoxelShape {
        repr: ShapeRepr::Complex(Arc::new(
            VoxelShape::build_complex(
                Axis::ALL.map(|axis| vec![aabb.min(axis), aabb.max(axis)]),
                &[true],
                false,
                [false; 3],
            )
            .unwrap(),
        )),
    };

    assert_eq!(inline.is_empty(), complex.is_empty());
    assert_eq!(inline.bounds(), complex.bounds());
    assert_eq!(inline.boxes(), complex.boxes());
    assert_eq!(inline.sizes(), complex.sizes());
    assert_eq!(inline.is_cube(), complex.is_cube());
    assert_eq!(
        inline.cube_coordinate_axes(),
        complex.cube_coordinate_axes()
    );
    assert_eq!(inline.discrete_bounds(), complex.discrete_bounds());
    assert_eq!(inline.edges(), complex.edges());

    for axis in Axis::ALL {
        assert_eq!(inline.coordinates(axis), complex.coordinates(axis));
        assert_eq!(inline.min(axis).to_bits(), complex.min(axis).to_bits());
        assert_eq!(inline.max(axis).to_bits(), complex.max(axis).to_bits());
        for v in [-100.0, -12.5, 3.25, 4.0, 4.75, 8.875, 100.0, f64::NAN] {
            assert_eq!(inline.find_index(axis, v), complex.find_index(axis, v));
        }
        for (u, v) in [
            (-12.5, 7.125),
            (-11.0, 8.0),
            (4.0, -11.0),
            (8.0, 4.0),
            (100.0, 100.0),
            (f64::NAN, 8.0),
        ] {
            assert_eq!(
                inline.min_at(axis, u, v).to_bits(),
                complex.min_at(axis, u, v).to_bits()
            );
            assert_eq!(
                inline.max_at(axis, u, v).to_bits(),
                complex.max_at(axis, u, v).to_bits()
            );
        }
    }
    for x in -1..=2 {
        for y in -1..=2 {
            for z in -1..=2 {
                assert_eq!(inline.is_full(x, y, z), complex.is_full(x, y, z));
            }
        }
    }
    for point in [
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(4.0, -11.0, 8.0),
        Vec3::new(10.0, -5.0, 20.0),
    ] {
        assert_eq!(inline.closest_point(point), complex.closest_point(point));
    }
    let block = BlockPos::default();
    for (start, end) in [
        (Vec3::new(0.0, -11.0, 8.0), Vec3::new(6.0, -11.0, 8.0)),
        (Vec3::new(4.0, -11.0, 8.0), Vec3::new(6.0, -11.0, 8.0)),
        (Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 1.0)),
    ] {
        assert_eq!(
            inline.clip(start, end, block),
            complex.clip(start, end, block)
        );
    }

    // with_discrete_bounds accepts exact bounds (preserving identity) and rejects mismatches.
    let same = inline.clone().with_discrete_bounds([0; 3], [1; 3]).unwrap();
    assert!(same.same_identity(&inline));
    assert_eq!(
        inline
            .clone()
            .with_discrete_bounds([0; 3], [0; 3])
            .unwrap_err(),
        ShapeError::InvalidBounds
    );
    assert!(!inline.same_identity(&inline.fresh_identity()));
    assert!(!inline.same_identity(&complex));

    let moved_inline = inline.moved(Vec3::new(-1.5, 2.5, 0.25));
    let moved_complex = complex.moved(Vec3::new(-1.5, 2.5, 0.25));
    assert_eq!(moved_inline.boxes(), moved_complex.boxes());
    assert_eq!(moved_inline.bounds(), moved_complex.bounds());
    for axis in Axis::ALL {
        assert_eq!(
            moved_inline.coordinates(axis),
            moved_complex.coordinates(axis)
        );
    }
    assert_eq!(
        inline.optimized().unwrap().boxes(),
        complex.optimized().unwrap().boxes()
    );
}

#[test]
fn single_box_identities_are_unique_across_threads() {
    let base = Aabb::new(Vec3::new(10.0, 20.0, 30.0), Vec3::new(11.0, 21.0, 31.0));
    let per_thread = 256usize;
    let shapes: Vec<VoxelShape> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    (0..per_thread)
                        .map(|i| {
                            if i.is_multiple_of(2) {
                                VoxelShape::from_box(base).unwrap()
                            } else {
                                VoxelShape::block().moved(Vec3::new(10.0, 20.0, 30.0))
                            }
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    });
    let ids: std::collections::HashSet<u64> = shapes
        .iter()
        .map(|shape| match shape.repr {
            ShapeRepr::SingleBox { identity, .. } => identity,
            ShapeRepr::Complex(_) => panic!("expected inline SingleBox"),
        })
        .collect();
    assert_eq!(ids.len(), shapes.len());
}

#[test]
fn fresh_identity_shares_immutable_storage_with_distinct_identity_and_face_cache() {
    let block = VoxelShape::block();
    let block_fresh = block.fresh_identity();
    assert!(!block.same_identity(&block_fresh));
    assert!(!block_fresh.is_block());
    assert!(block.clone().same_identity(&block));
    assert_eq!(block.boxes(), block_fresh.boxes());
    assert!(std::ptr::eq(
        block.boxes().as_ptr(),
        block_fresh.boxes().as_ptr()
    ));
    for axis in Axis::ALL {
        assert!(std::ptr::eq(
            block.coordinates(axis).as_ptr(),
            block_fresh.coordinates(axis).as_ptr()
        ));
    }

    // Single-cell non-cube grids (e.g. carpets, chests) keep shared storage across
    // fresh_identity() while still moving inline into SingleBox without allocation.
    let single_grid = VoxelShape::from_mixed_grid(
        [vec![0.0, 1.0], vec![0.0, 0.0625], vec![0.0, 1.0]],
        &[true],
        [true, false, true],
    )
    .unwrap();
    let single_fresh = single_grid.fresh_identity();
    assert!(!single_grid.same_identity(&single_fresh));
    assert!(std::ptr::eq(
        single_grid.boxes().as_ptr(),
        single_fresh.boxes().as_ptr()
    ));
    for axis in Axis::ALL {
        assert!(std::ptr::eq(
            single_grid.coordinates(axis).as_ptr(),
            single_fresh.coordinates(axis).as_ptr()
        ));
    }
    assert!(matches!(
        single_grid.moved(Vec3::new(1.0, 2.0, 3.0)).repr,
        ShapeRepr::SingleBox { .. }
    ));

    // Complex multi-cell grids share coords, boxes, and occupancy while isolating
    // their lazy face caches; ordinary clones continue sharing the whole identity.
    let grid = VoxelShape::from_cube(
        [2, 2, 2],
        &[true, false, false, false, false, false, false, false],
    )
    .unwrap();
    let grid_fresh = grid.fresh_identity();
    assert!(!grid.same_identity(&grid_fresh));
    assert!(std::ptr::eq(
        grid.boxes().as_ptr(),
        grid_fresh.boxes().as_ptr()
    ));
    for axis in Axis::ALL {
        assert!(std::ptr::eq(
            grid.coordinates(axis).as_ptr(),
            grid_fresh.coordinates(axis).as_ptr()
        ));
    }
    let (ShapeRepr::Complex(a), ShapeRepr::Complex(b)) = (&grid.repr, &grid_fresh.repr) else {
        panic!("expected Complex grid representation");
    };
    assert!(Arc::ptr_eq(&a.occupancy, &b.occupancy));
    assert!(Arc::ptr_eq(&a.boxes, &b.boxes));
    assert!(Arc::ptr_eq(&a.coords.values, &b.coords.values));
    let face_a = grid.face_shape(Direction::Down).unwrap();
    assert!(b.faces.get().is_none());
    let face_b = grid_fresh.face_shape(Direction::Down).unwrap();
    assert!(!face_a.same_identity(&face_b));
    assert!(face_a.same_identity(&grid.clone().face_shape(Direction::Down).unwrap()));

    // Large grids share coordinate and box slices without copying.
    let mut occupied = vec![false; 65_536];
    occupied[0] = true;
    occupied[65_535] = true;
    let large = VoxelShape::from_grid(
        [
            (0..=65_536u32).map(f64::from).collect(),
            vec![0.0, 1.0],
            vec![0.0, 1.0],
        ],
        &occupied,
    )
    .unwrap();
    let large_fresh = large.fresh_identity();
    assert!(!large.same_identity(&large_fresh));
    assert_eq!(large.boxes().len(), 2);
    assert!(std::ptr::eq(
        large.boxes().as_ptr(),
        large_fresh.boxes().as_ptr()
    ));
    for axis in Axis::ALL {
        assert!(std::ptr::eq(
            large.coordinates(axis).as_ptr(),
            large_fresh.coordinates(axis).as_ptr()
        ));
    }

    // Empty-grid bound overrides also share immutable coordinate storage.
    let empty_grid = VoxelShape::from_grid(
        [
            (0..=1024u32).map(f64::from).collect(),
            vec![0.0, 1.0],
            vec![0.0, 1.0],
        ],
        &[false; 1024],
    )
    .unwrap();
    let bounded = empty_grid
        .clone()
        .with_discrete_bounds([i32::MAX; 3], [i32::MIN + 1; 3])
        .unwrap();
    assert!(!empty_grid.same_identity(&bounded));
    assert!(std::ptr::eq(
        empty_grid.coordinates(Axis::X).as_ptr(),
        bounded.coordinates(Axis::X).as_ptr()
    ));
}
