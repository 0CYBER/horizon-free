use super::*;

/// Reference 2D connected-component Morton keys on one axis-aligned plane run.
fn reference_plane_keys(run: &[[TerrainVertex; 4]], axis: usize) -> Vec<u16> {
    let (u_axis, v_axis) = plane_axes(axis);
    let mut uf: [u16; 257] = std::array::from_fn(|k| k as u16);
    for q in run {
        match (axis_span(q, u_axis), axis_span(q, v_axis)) {
            (AxisSpan::Unbounded, _) | (_, AxisSpan::Unbounded) => {
                return vec![0; run.len()];
            }
            (AxisSpan::OutsideOnly, _) | (_, AxisSpan::OutsideOnly) => {}
            (
                AxisSpan::Cells {
                    lo: u0,
                    hi: u1,
                    touches_outside: u_out,
                },
                AxisSpan::Cells {
                    lo: v0,
                    hi: v1,
                    touches_outside: v_out,
                },
            ) => {
                let rep = if u_out || v_out {
                    OUTSIDE_2D
                } else {
                    u16::from(morton2d(u0, v0))
                };
                for v in v0..=v1 {
                    for u in u0..=u1 {
                        uf_union(&mut uf, rep, u16::from(morton2d(u, v)));
                    }
                }
            }
        }
    }
    run.iter()
        .map(|q| {
            let node = match (axis_span(q, u_axis), axis_span(q, v_axis)) {
                (AxisSpan::OutsideOnly, _) | (_, AxisSpan::OutsideOnly) => OUTSIDE_2D,
                (AxisSpan::Cells { lo: u0, .. }, AxisSpan::Cells { lo: v0, .. }) => {
                    u16::from(morton2d(u0, v0))
                }
                _ => unreachable!(),
            };
            uf_find(&mut uf, node)
        })
        .collect()
}

/// Reference 3D connected-component Morton keys on an `OTHER` part.
fn reference_other_keys(part: &[[TerrainVertex; 4]]) -> Vec<u16> {
    let mut uf: Vec<u16> = (0..=OUTSIDE_3D).collect();
    for q in part {
        match (axis_span(q, 0), axis_span(q, 1), axis_span(q, 2)) {
            (AxisSpan::Unbounded, _, _)
            | (_, AxisSpan::Unbounded, _)
            | (_, _, AxisSpan::Unbounded) => {
                return vec![0; part.len()];
            }
            (AxisSpan::OutsideOnly, _, _)
            | (_, AxisSpan::OutsideOnly, _)
            | (_, _, AxisSpan::OutsideOnly) => {}
            (
                AxisSpan::Cells {
                    lo: x0,
                    hi: x1,
                    touches_outside: x_out,
                },
                AxisSpan::Cells {
                    lo: y0,
                    hi: y1,
                    touches_outside: y_out,
                },
                AxisSpan::Cells {
                    lo: z0,
                    hi: z1,
                    touches_outside: z_out,
                },
            ) => {
                let rep = if x_out || y_out || z_out {
                    OUTSIDE_3D
                } else {
                    morton3d(x0, y0, z0)
                };
                for z in z0..=z1 {
                    for y in y0..=y1 {
                        for x in x0..=x1 {
                            uf_union(&mut uf, rep, morton3d(x, y, z));
                        }
                    }
                }
            }
        }
    }
    part.iter()
        .map(|q| {
            let node = match (axis_span(q, 0), axis_span(q, 1), axis_span(q, 2)) {
                (AxisSpan::OutsideOnly, _, _)
                | (_, AxisSpan::OutsideOnly, _)
                | (_, _, AxisSpan::OutsideOnly) => OUTSIDE_3D,
                (
                    AxisSpan::Cells { lo: x0, .. },
                    AxisSpan::Cells { lo: y0, .. },
                    AxisSpan::Cells { lo: z0, .. },
                ) => morton3d(x0, y0, z0),
                _ => unreachable!(),
            };
            uf_find(&mut uf, node)
        })
        .collect()
}

/// Simple stable reference for the spatial front-to-back sort: quads partitioned by
/// part, axis-facing buckets sorted outside-in by canonical plane and connected-component
/// 2D Morton key, and `OTHER` sorted by connected-component 3D Morton key.
fn reference(solid: &[TerrainVertex], grouped: bool) -> Vec<TerrainVertex> {
    let quads = solid.as_chunks::<4>().0;
    let mut sorted = Vec::new();
    for n in 0..14 {
        let (b, cutout) = slot(grouped, n);
        let mut part: Vec<[TerrainVertex; 4]> = quads
            .iter()
            .filter(|q| bucket(q) == b && (q[0].layer & OPAQUE_LAYER == 0) == cutout)
            .copied()
            .collect();
        match BUCKETS[b] {
            Bucket::Side(axis, positive) => {
                part.sort_by(|a, b| {
                    let pa = canonical_plane(a[0].pos[axis]);
                    let pb = canonical_plane(b[0].pos[axis]);
                    if positive {
                        pb.total_cmp(&pa)
                    } else {
                        pa.total_cmp(&pb)
                    }
                });
                let mut start = 0;
                while start < part.len() {
                    let plane_bits = canonical_plane(part[start][0].pos[axis]).to_bits();
                    let mut end = start + 1;
                    while end < part.len()
                        && canonical_plane(part[end][0].pos[axis]).to_bits() == plane_bits
                    {
                        end += 1;
                    }
                    let run = &mut part[start..end];
                    if run.len() > 1 {
                        let keys = reference_plane_keys(run, axis);
                        let mut indices: Vec<usize> = (0..run.len()).collect();
                        indices.sort_by_key(|&idx| keys[idx]);
                        let reordered: Vec<_> = indices.into_iter().map(|idx| run[idx]).collect();
                        run.copy_from_slice(&reordered);
                    }
                    start = end;
                }
            }
            Bucket::Other => {
                if part.len() > 1 {
                    let keys = reference_other_keys(&part);
                    let mut indices: Vec<usize> = (0..part.len()).collect();
                    indices.sort_by_key(|&idx| keys[idx]);
                    part = indices.into_iter().map(|idx| part[idx]).collect();
                }
            }
        }
        sorted.extend(part);
    }
    sorted.into_flattened()
}

#[test]
fn integer_keys_sort_as_the_stable_sort_did() {
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for round in 0..120u32 {
        let grouped = !round.is_multiple_of(2);
        let int_only = round.is_multiple_of(4);
        let mut solid = Vec::new();
        for q_idx in 0..(next() % 300) {
            let origin = if int_only {
                [0, 1, 2].map(|_| (next() % 16) as f32)
            } else {
                let o = [0, 1, 2].map(|_| (next() % 34) as f32 / 2.0 - 0.5);
                // Some negative and signed-zero planes too.
                if next().is_multiple_of(9) {
                    o.map(|v| -v)
                } else {
                    o
                }
            };
            let opaque = if round.is_multiple_of(3) {
                OPAQUE_LAYER
            } else {
                (next() % 2) as u16 * OPAQUE_LAYER
            };
            // Tag each quad's low layer bits so tie preservation is verified byte-for-byte.
            let layer = opaque | ((q_idx as u16) & 0x7FFF);
            if next().is_multiple_of(10) {
                let [x, y, z] = origin;
                let slope = [
                    [x, y, z],
                    [x + 1.0, y, z],
                    [x + 1.0, y + 1.0, z + 1.0],
                    [x, y + 1.0, z + 1.0],
                ];
                solid.extend(quad(slope, layer));
            } else {
                let faces = cube(origin, layer);
                let face = (next() % 6) as usize;
                solid.extend_from_slice(&faces[face * 4..face * 4 + 4]);
            }
        }
        let expected = reference(&solid, grouped);
        let sides = sort_parts(&mut solid, grouped);
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&solid),
            bytemuck::cast_slice::<_, u8>(&expected),
            "round {round}"
        );
        assert!(sides.is_split());
        assert_eq!(sides.quads() as usize * 4, solid.len());

        // Geometric invariant: within every axis-facing part, no two coplanar quads whose
        // 2D open footprints overlap are ever inverted relative to emission order.
        let sorted_quads = solid.as_chunks::<4>().0;
        let mut prev_end = 0usize;
        for n in 0..14 {
            let end = sides.part_end(n) as usize;
            let (b, _) = slot(grouped, n);
            if let Bucket::Side(axis, _) = BUCKETS[b] {
                let (u_axis, v_axis) = plane_axes(axis);
                let part = &sorted_quads[prev_end..end];
                let mut run_start = 0;
                while run_start < part.len() {
                    let plane_bits = canonical_plane(part[run_start][0].pos[axis]).to_bits();
                    let mut run_end = run_start + 1;
                    while run_end < part.len()
                        && canonical_plane(part[run_end][0].pos[axis]).to_bits() == plane_bits
                    {
                        run_end += 1;
                    }
                    let run = &part[run_start..run_end];
                    for (i, q_a) in run.iter().enumerate() {
                        let (u0a, u1a) = axis_bounds(q_a, u_axis).unwrap();
                        let (v0a, v1a) = axis_bounds(q_a, v_axis).unwrap();
                        let id_a = q_a[0].layer & 0x7FFF;
                        for q_b in &run[(i + 1)..] {
                            let (u0b, u1b) = axis_bounds(q_b, u_axis).unwrap();
                            let (v0b, v1b) = axis_bounds(q_b, v_axis).unwrap();
                            if u0a < u1b && u0b < u1a && v0a < v1b && v0b < v1a {
                                let id_b = q_b[0].layer & 0x7FFF;
                                assert!(
                                    id_a < id_b,
                                    "round {round}: overlapping coplanar quads inverted ({id_a} before {id_b})"
                                );
                            }
                        }
                    }
                    run_start = run_end;
                }
            }
            prev_end = end;
        }
    }
}

fn quad(corners: [[f32; 3]; 4], layer: u16) -> [TerrainVertex; 4] {
    corners.map(|p| TerrainVertex::new(p, [0.0; 2], layer, 0, 0))
}

/// A unit block's six faces at `origin`, wound counter-clockwise seen
/// from outside, as block models are.
fn cube(origin: [f32; 3], layer: u16) -> Vec<TerrainVertex> {
    let [x, y, z] = origin;
    let (a, b, c) = (x + 1.0, y + 1.0, z + 1.0);
    [
        [[a, y, z], [a, b, z], [a, b, c], [a, y, c]], // +X
        [[x, y, z], [x, y, c], [x, b, c], [x, b, z]], // -X
        [[x, b, z], [x, b, c], [a, b, c], [a, b, z]], // +Y
        [[x, y, z], [a, y, z], [a, y, c], [x, y, c]], // -Y
        [[x, y, c], [a, y, c], [a, b, c], [x, b, c]], // +Z
        [[x, y, z], [x, b, z], [a, b, z], [a, y, z]], // -Z
    ]
    .into_iter()
    .flat_map(|q| quad(q, layer))
    .collect()
}

/// Where each bucket ends, in a mesh sorted for one pass.
fn bucket_ends(sides: &Sides) -> [u32; 7] {
    assert!(!sides.grouped);
    std::array::from_fn(|b| sides.ends[b * 2 + 1])
}

fn runs(sides: &Sides, eye: [f32; 3]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    sides.visible(eye, |first, count| out.push((first, count)));
    out
}

/// The quads of `solid` whose triangles face `eye`, by their layer.
fn front_facing(solid: &[TerrainVertex], eye: [f32; 3]) -> Vec<u16> {
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    solid
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|q| {
            [[0, 1, 2], [0, 2, 3]].iter().any(|t| {
                let (e1, e2) = (sub(q[t[1]].pos, q[t[0]].pos), sub(q[t[2]].pos, q[t[0]].pos));
                let n = [
                    e1[1] * e2[2] - e1[2] * e2[1],
                    e1[2] * e2[0] - e1[0] * e2[2],
                    e1[0] * e2[1] - e1[1] * e2[0],
                ];
                let to_eye = sub(eye, q[t[0]].pos);
                n[0] * to_eye[0] + n[1] * to_eye[1] + n[2] * to_eye[2] > 0.0
            })
        })
        .map(|q| q[0].layer)
        .collect()
}

#[test]
fn cube_faces_go_to_their_buckets_in_order() {
    let mut solid = cube([3.0, 4.0, 5.0], 0);
    for (i, v) in solid.iter_mut().enumerate() {
        v.layer = (i / 4) as u16;
    }
    let sides = sort(&mut solid);
    assert_eq!(bucket_ends(&sides), [1, 2, 2, 3, 4, 5, 6]);
    let layers: Vec<u16> = solid.iter().step_by(4).map(|v| v.layer).collect();
    // +X, +Z, +Y, -Z, -X, -Y.
    assert_eq!(layers, [0, 4, 2, 5, 1, 3]);
    assert_eq!(sides.planes[0], 4.0); // +X at x = 4
    assert_eq!(sides.planes[5], 3.0); // -X at x = 3
    assert_eq!(sides.planes[3], 5.0); // +Y at y = 5
}

#[test]
fn baked_faces_keep_their_draw_order_and_records_after_vertex_edits() {
    // All seven faces start with the same model. The two at the origin are a
    // base and overlay. A fractional plane comes after integral ones, and edits
    // turn the last two faces downward and off-axis respectively.
    let top = [[0., 1., 0.], [0., 1., 1.], [1., 1., 1.], [1., 1., 0.]];
    let tint = packed::CubeHint::bake(&top).with_tint(packed::WHITE);
    let uv = [[0., 0.], [0., 1.], [1., 1.], [1., 0.]];
    let mut solid = Vec::new();
    let mut sources = Vec::new();
    let mut looks = Vec::new();
    for (layer, x, y) in [
        (1u16, 7., 4.),
        (2, 0., 4.),
        (3, 0., 16.),
        (4, 0., 4.5),
        (5, 0., 4.),
        (6, 0., 8.),
        (7, 0., 8.),
    ] {
        let mut corners = top.map(|[u, _, v]| [x + u, y, v]);
        if layer == 6 {
            corners.reverse();
        } else if layer == 7 {
            corners[1][1] -= 1.;
            corners[2][1] -= 1.;
        }
        for (i, p) in corners.into_iter().enumerate() {
            let at = uv[(i + usize::from(layer)) % 4];
            solid.push(TerrainVertex::new(p, at, layer, 0xFF80_8080, 0xF0F0));
        }
        sources.push(TerrainSource::new(layer.into(), [0; 3], 0, false));
        looks.push(QuadLook([0, layer.into()]));
    }
    let emitted = solid.clone();
    let mut tints = [tint; 7];
    sort_sourced(
        &mut solid,
        &mut tints,
        &mut sources,
        &mut looks,
        &mut Vec::new(),
    );
    // Other, +Y outside-in then Morton order, -Y.
    let order = [7u16, 3, 4, 2, 5, 1, 6];
    assert_eq!(layer_ids(&solid), order);
    let records = packed::layout(&solid, &tints);
    for (i, layer) in order.into_iter().enumerate() {
        assert_eq!(sources[i].state, u32::from(layer));
        assert_eq!(looks[i].0[1], u32::from(layer));
        let words = &records[i];
        for corner in 0..4 {
            let decoded = if words[5] & packed::FULL == 0 {
                packed::packed_vertex(words, corner)
            } else if words[5] & packed::BOX != 0 {
                let ends = i + (words[5] & 0xFFFF) as usize;
                packed::box_vertex(words, &records[ends], corner)
            } else {
                bytemuck::cast(records[i + words[0] as usize + corner])
            };
            let expected = &emitted[4 * usize::from(layer - 1) + corner];
            assert_eq!(bytemuck::bytes_of(&decoded), bytemuck::bytes_of(expected));
        }
    }
}

#[test]
fn the_drawn_runs_hold_every_quad_that_faces_the_eye() {
    // Blocks across a section, with a sloped quad and a bowtie.
    let mut solid = Vec::new();
    let mut layer = 0;
    for origin in [
        [0.0, 0.0, 0.0],
        [7.0, 3.0, 12.0],
        [15.0, 15.0, 15.0],
        [2.0, 9.0, 4.0],
    ] {
        for q in cube(origin, 0).chunks(4) {
            solid.extend(q.iter().map(|v| TerrainVertex { layer, ..*v }));
            layer += 1;
        }
    }
    let slope = [
        [1.0, 1.0, 1.0],
        [2.0, 1.0, 1.0],
        [2.0, 2.0, 2.0],
        [1.0, 2.0, 2.0],
    ];
    let bowtie = [
        [5.0, 1.0, 1.0],
        [5.0, 2.0, 2.0],
        [5.0, 1.0, 2.0],
        [5.0, 2.0, 1.0],
    ];
    for corners in [slope, bowtie] {
        solid.extend(quad(corners, layer));
        layer += 1;
    }
    let sides = sort(&mut solid);
    assert_eq!(sides.quads(), u32::from(layer));
    let eyes = [-20.0f32, -0.5, 0.0, 3.5, 8.0, 15.99, 16.0, 30.0];
    for &x in &eyes {
        for &y in &eyes {
            for &z in &eyes {
                let eye = [x, y, z];
                let mut drawn = Vec::new();
                for (first, count) in runs(&sides, eye) {
                    drawn.extend(
                        solid[first as usize * 4..(first + count) as usize * 4]
                            .iter()
                            .step_by(4)
                            .map(|v| v.layer),
                    );
                }
                for layer in front_facing(&solid, eye) {
                    assert!(drawn.contains(&layer), "{eye:?} misses quad {layer}");
                }
            }
        }
    }
}

#[test]
fn runs_merge_across_hidden_and_empty_buckets() {
    let mut solid = cube([0.0; 3], 0);
    let sides = sort(&mut solid);
    // From above, +X and +Z: +X, +Z, (no other), +Y is one run.
    assert_eq!(runs(&sides, [8.0, 8.0, 8.0]), [(0, 3)]);
    // From below, -X and -Z: -Z, -X, -Y.
    assert_eq!(runs(&sides, [-8.0, -8.0, -8.0]), [(3, 3)]);
    // From above, -X and +Z: +Z, +Y, then -X.
    assert_eq!(runs(&sides, [-8.0, 8.0, 8.0]), [(1, 2), (4, 1)]);
    // Inside the block every face is seen from behind.
    assert!(runs(&sides, [0.5; 3]).is_empty());
    // Level with its top, the eye may see it: the margin keeps it.
    assert_eq!(runs(&sides, [0.5, 1.0, 0.5]), [(2, 1)]);
}

#[test]
fn an_eye_and_its_mirror_below_see_the_faces_of_both() {
    let mut solid = cube([0.0; 3], 0);
    let sides = sort(&mut solid);
    let both = |eye: [f32; 3], low: f32| {
        let mut out = Vec::new();
        sides.visible_from(eye, low, Part::All, |first, count| out.push((first, count)));
        out
    };
    // Above the block: +X, +Z and +Y; with the mirror's eye below it, -Y too.
    assert_eq!(runs(&sides, [8.0, 8.0, 8.0]), [(0, 3)]);
    assert_eq!(both([8.0, 8.0, 8.0], -8.0), [(0, 3), (5, 1)]);
    // A mirror above the block's bottom adds nothing.
    assert_eq!(both([8.0, 8.0, 8.0], 0.5), [(0, 3)]);
    // The sides depend on x and z alone.
    assert_eq!(both([-8.0, 8.0, -8.0], -8.0), [(2, 4)]);
}

/// Opaque and cutout quads of each bucket split: each pass's runs hold
/// exactly its own quads facing the eye, and all of them together the
/// same runs as one pass.
#[test]
fn each_part_draws_its_own_quads_facing_the_eye() {
    // Two blocks: one opaque, one cutout, then an opaque one again, so
    // every bucket holds both kinds out of order.
    let mut solid = Vec::new();
    let mut id = 0u16;
    for (origin, opaque) in [
        ([0.0, 0.0, 0.0], true),
        ([4.0, 2.0, 6.0], false),
        ([9.0, 5.0, 3.0], true),
    ] {
        for q in cube(origin, 0).chunks(4) {
            let layer = id | if opaque { OPAQUE_LAYER } else { 0 };
            solid.extend(q.iter().map(|v| TerrainVertex { layer, ..*v }));
            id += 1;
        }
    }
    let unsorted = solid;
    for grouped in [false, true] {
        let mut solid = unsorted.clone();
        let sides = sort_parts(&mut solid, grouped);
        let layers: Vec<u16> = solid
            .as_chunks::<4>()
            .0
            .iter()
            .map(|q| q[0].layer)
            .collect();
        for eye in [[20.0, 30.0, -10.0], [-5.0, 1.0, 4.0], [5.0, 3.0, 7.0]] {
            let quads = |part| {
                let mut out = Vec::new();
                sides.visible_from(eye, eye[1], part, |first, count| {
                    out.extend(
                        layers[first as usize..(first + count) as usize]
                            .iter()
                            .copied(),
                    )
                });
                out.sort_unstable();
                out
            };
            let mut facing = front_facing(&solid, eye);
            facing.sort_unstable();
            let opaque = quads(Part::Opaque);
            let cutout = quads(Part::Cutout);
            assert!(opaque.iter().all(|l| l & OPAQUE_LAYER != 0), "{eye:?}");
            assert!(cutout.iter().all(|l| l & OPAQUE_LAYER == 0), "{eye:?}");
            for l in &facing {
                let mine = if l & OPAQUE_LAYER != 0 {
                    &opaque
                } else {
                    &cutout
                };
                assert!(
                    mine.contains(l),
                    "{eye:?}: quad {l} facing the eye left out"
                );
            }
            let mut both = [opaque, cutout].concat();
            both.sort_unstable();
            assert_eq!(both, quads(Part::All), "{eye:?}");
        }
        // Every way: each part once, whole.
        let mut every = Vec::new();
        sides.every(Part::Opaque, |first, count| every.push((first, count)));
        sides.every(Part::Cutout, |first, count| every.push((first, count)));
        let total: u32 = every.iter().map(|r| r.1).sum();
        assert_eq!(total, sides.quads());

        // Two passes: from above a corner, each part is one or two runs.
        if grouped {
            let mut count = 0;
            sides.visible_from([20.0, 30.0, -10.0], 30.0, Part::Opaque, |_, _| count += 1);
            assert_eq!(count, 2);
        }
    }
}

/// A mesh that was not sorted has no parts: each pass draws all of it
/// (the shader leaves out the other pass's quads).
#[test]
fn unsorted_meshes_draw_everything_in_each_part() {
    let sides = Sides::unsorted(9);
    for part in [Part::Opaque, Part::Cutout] {
        let mut out = Vec::new();
        sides.every(part, |first, count| out.push((first, count)));
        assert_eq!(out, [(0, 9)]);
    }
}

#[test]
fn unsorted_meshes_draw_everything() {
    let sides = Sides::unsorted(9);
    assert_eq!(sides.quads(), 9);
    assert_eq!(runs(&sides, [-100.0; 3]), [(0, 9)]);
    assert!(runs(&Sides::unsorted(0), [0.0; 3]).is_empty());
}

#[test]
fn one_bucket_keeps_the_mesh_as_it_is() {
    let mut solid: Vec<_> = (0..3)
        .flat_map(|i| {
            quad(
                [
                    [1.0, 0.0, 0.0],
                    [1.0, 1.0, 0.0],
                    [1.0, 1.0, 1.0],
                    [1.0, 0.0, 1.0],
                ],
                i,
            )
        })
        .collect();
    let before = solid.clone();
    let sides = sort(&mut solid);
    assert_eq!(bucket_ends(&sides), [3; 7]);
    assert_eq!(
        solid.iter().map(|v| v.layer).collect::<Vec<_>>(),
        before.iter().map(|v| v.layer).collect::<Vec<_>>()
    );
}

#[test]
fn front_to_back_sort_orders_positive_faces_and_keeps_ties_stable() {
    let mut solid: Vec<_> = [(1.0, 10), (3.0, 30), (3.0, 31)]
        .into_iter()
        .flat_map(|(x, layer)| {
            quad(
                [[x, 0.0, 0.0], [x, 1.0, 0.0], [x, 1.0, 1.0], [x, 0.0, 1.0]],
                layer,
            )
        })
        .collect();
    sort(&mut solid);
    let layers: Vec<u16> = solid
        .as_chunks::<4>()
        .0
        .iter()
        .map(|q| q[0].layer)
        .collect();
    assert_eq!(layers, [30, 31, 10]);
}

#[test]
fn front_to_back_sort_orders_negative_faces_toward_the_eye() {
    let mut solid: Vec<_> = [(3.0, 30), (1.0, 10), (2.0, 20)]
        .into_iter()
        .flat_map(|(x, layer)| {
            quad(
                [[x, 0.0, 0.0], [x, 0.0, 1.0], [x, 1.0, 1.0], [x, 1.0, 0.0]],
                layer,
            )
        })
        .collect();
    sort(&mut solid);
    let layers: Vec<u16> = solid
        .as_chunks::<4>()
        .0
        .iter()
        .map(|q| q[0].layer)
        .collect();
    assert_eq!(layers, [10, 20, 30]);
}

fn layer_ids(vertices: &[TerrainVertex]) -> Vec<u16> {
    vertices
        .as_chunks::<4>()
        .0
        .iter()
        .map(|q| q[0].layer & !OPAQUE_LAYER)
        .collect()
}

fn sort_with_tints(solid: &mut [TerrainVertex], tints: &mut [u32], grouped: bool) {
    let sides = SORT_SCRATCH
        .with_borrow_mut(|scratch| sort_with(solid, tints, &mut [], &mut [], grouped, scratch));
    assert!(sides.is_split());
}

#[test]
fn pure_opaque_buckets_sort_outside_in_and_cluster_by_morton() {
    // Pure-opaque +X faces across multiple planes and cells: must sort outside-in by x
    // and by 2D Morton on (y, z) within each plane.
    let mut solid = Vec::new();
    let specs: &[(f32, f32, f32, u16)] = &[
        (2.0, 0.0, 0.0, 1),
        (10.0, 2.0, 0.0, 2),
        (10.0, 0.0, 1.0, 3),
        (10.0, 1.0, 0.0, 4),
        (10.0, 0.0, 0.0, 5),
        (10.0, 1.0, 1.0, 6),
        (15.0, 7.0, 7.0, 7),
    ];
    for &(x, y, z, id) in specs {
        solid.extend(quad(
            [
                [x, y, z],
                [x, y + 1.0, z],
                [x, y + 1.0, z + 1.0],
                [x, y, z + 1.0],
            ],
            OPAQUE_LAYER | id,
        ));
    }
    let sides = sort(&mut solid);
    assert!(sides.is_split());
    let ids = layer_ids(&solid);
    // Plane 15 first, then plane 10 in 2D Morton order: (0,0)->0, (1,0)->1, (0,1)->2, (1,1)->3, (2,0)->4, then plane 2.
    assert_eq!(ids, [7, 5, 4, 3, 6, 2, 1]);

    // Pure-opaque `OTHER` quads sort by 3D Morton cell order.
    let mut other = Vec::new();
    for (x, y, z, id) in [
        (9.0, 9.0, 9.0, 10u16),
        (0.0, 0.0, 1.0, 11),
        (0.0, 1.0, 0.0, 12),
        (1.0, 0.0, 0.0, 13),
        (0.0, 0.0, 0.0, 14),
    ] {
        other.extend(quad(
            [
                [x, y, z],
                [x + 1.0, y, z],
                [x + 1.0, y + 1.0, z + 1.0],
                [x, y + 1.0, z + 1.0],
            ],
            OPAQUE_LAYER | id,
        ));
    }
    sort(&mut other);
    let other_ids = layer_ids(&other);
    // 3D Morton: (0,0,0)->0, (1,0,0)->1, (0,1,0)->2, (0,0,1)->4, (9,9,9)->high.
    assert_eq!(other_ids, [14, 13, 12, 11, 10]);
}

#[test]
fn coplanar_overlay_draw_order_is_strictly_preserved() {
    // Test coplanar same-block base + overlay quads (including rotated vertex corners and
    // partial sub-block overlays) across opaque and cutout parts and both integer and
    // fractional plane paths.
    for (plane_x, grouped) in [(5.0f32, false), (5.0, true), (5.5, false), (5.5, true)] {
        for flag in [OPAQUE_LAYER, 0u16] {
            let mut solid = Vec::new();
            let mut tints = Vec::new();
            // Distractor block at a different cell on the same plane.
            solid.extend(quad(
                [
                    [plane_x, 8.0, 8.0],
                    [plane_x, 9.0, 8.0],
                    [plane_x, 9.0, 9.0],
                    [plane_x, 8.0, 9.0],
                ],
                flag | 99,
            ));
            tints.push(99);
            // Block (y=3, z=4): base quad (id 1), rotated-corner overlay (id 2), partial quarter overlay (id 3).
            solid.extend(quad(
                [
                    [plane_x, 3.0, 4.0],
                    [plane_x, 4.0, 4.0],
                    [plane_x, 4.0, 5.0],
                    [plane_x, 3.0, 5.0],
                ],
                flag | 1,
            ));
            tints.push(1);
            solid.extend(quad(
                [
                    [plane_x, 4.0, 5.0],
                    [plane_x, 3.0, 5.0],
                    [plane_x, 3.0, 4.0],
                    [plane_x, 4.0, 4.0],
                ],
                flag | 2,
            ));
            tints.push(2);
            solid.extend(quad(
                [
                    [plane_x, 3.5, 4.5],
                    [plane_x, 4.0, 4.5],
                    [plane_x, 4.0, 5.0],
                    [plane_x, 3.5, 5.0],
                ],
                flag | 3,
            ));
            tints.push(3);
            // Distractor on an outer plane.
            solid.extend(quad(
                [
                    [plane_x + 2.0, 0.0, 0.0],
                    [plane_x + 2.0, 1.0, 0.0],
                    [plane_x + 2.0, 1.0, 1.0],
                    [plane_x + 2.0, 0.0, 1.0],
                ],
                flag | 50,
            ));
            tints.push(50);

            sort_with_tints(&mut solid, &mut tints, grouped);
            let ids = layer_ids(&solid);
            assert_eq!(
                ids,
                [50, 1, 2, 3, 99],
                "plane_x={plane_x}, grouped={grouped}"
            );
            assert_eq!(tints, [50, 1, 2, 3, 99]);
        }
    }
}

#[test]
fn coplanar_overlay_order_preserved_across_cell_boundaries() {
    let plus_x_quad = |x: f32, y0: f32, y1: f32, z0: f32, z1: f32, layer: u16| {
        quad([[x, y0, z0], [x, y1, z0], [x, y1, z1], [x, y0, z1]], layer)
    };

    for (plane_x, grouped) in [(5.0f32, false), (5.0, true), (5.5, false), (5.5, true)] {
        for flag in [OPAQUE_LAYER, 0u16] {
            // 1. Base spans y=2.5..4.0 (centroid cell 3) with both a lower overlay y=2.5..3.0
            // (centroid cell 2) and an upper overlay y=3.5..4.0 (centroid cell 3), plus
            // independent quads on the same plane and on an outer plane.
            let mut solid = Vec::new();
            let mut tints = Vec::new();
            // Independent high-Morton quad on same plane emitted first.
            solid.extend(plus_x_quad(plane_x, 8.0, 9.0, 8.0, 9.0, flag | 90));
            tints.push(90);
            // Cell-crossing base (id 1), lower-cell overlay (id 2), upper-cell overlay (id 3).
            solid.extend(plus_x_quad(plane_x, 2.5, 4.0, 4.0, 5.0, flag | 1));
            tints.push(1);
            solid.extend(plus_x_quad(plane_x, 2.5, 3.0, 4.0, 5.0, flag | 2));
            tints.push(2);
            solid.extend(plus_x_quad(plane_x, 3.5, 4.0, 4.0, 5.0, flag | 3));
            tints.push(3);
            // Independent low-Morton quad on same plane emitted after (8,8).
            solid.extend(plus_x_quad(plane_x, 0.0, 1.0, 0.0, 1.0, flag | 10));
            tints.push(10);
            // Independent quads on an outer plane must still get full 2D Morton order.
            solid.extend(plus_x_quad(plane_x + 2.0, 2.0, 3.0, 0.0, 1.0, flag | 62));
            tints.push(62);
            solid.extend(plus_x_quad(plane_x + 2.0, 0.0, 1.0, 0.0, 1.0, flag | 60));
            tints.push(60);

            sort_with_tints(&mut solid, &mut tints, grouped);
            let ids = layer_ids(&solid);
            // Outer plane sorted by Morton ([60, 62]); inner plane keeps independent quads
            // Morton-ordered (10 < {1,2,3} < 90) while base 1 stays before both overlays 2, 3.
            assert_eq!(
                ids,
                [60, 62, 10, 1, 2, 3, 90],
                "plane_x={plane_x}, grouped={grouped}, flag={flag}"
            );
            assert_eq!(tints, [60, 62, 10, 1, 2, 3, 90]);

            // 2. Single-cell base in upper cell (y=3.5..4.0) followed by cell-crossing
            // overlay (y=2.5..4.0) must also keep [base, overlay] order.
            let mut rev = Vec::new();
            rev.extend(plus_x_quad(plane_x, 3.5, 4.0, 4.0, 5.0, flag | 11));
            rev.extend(plus_x_quad(plane_x, 2.5, 4.0, 4.0, 5.0, flag | 12));
            sort_parts(&mut rev, grouped);
            let rev_ids = layer_ids(&rev);
            assert_eq!(rev_ids, [11, 12]);
        }
    }

    // 3. `OTHER` bucket: sloped coplanar base spanning x=2.5..4.0 followed by partial
    // overlays in x=2.5..3.0 and x=3.5..4.0 stay in emission order while independent sloped
    // quads keep 3D Morton clustering.
    let mut other = Vec::new();
    other.extend(quad(
        [
            [9.0, 9.0, 9.0],
            [10.0, 9.0, 9.0],
            [10.0, 10.0, 10.0],
            [9.0, 10.0, 10.0],
        ],
        OPAQUE_LAYER | 90,
    ));
    other.extend(quad(
        [
            [2.5, 4.0, 4.0],
            [4.0, 4.0, 4.0],
            [4.0, 5.0, 5.0],
            [2.5, 5.0, 5.0],
        ],
        OPAQUE_LAYER | 1,
    ));
    other.extend(quad(
        [
            [2.5, 4.0, 4.0],
            [3.0, 4.0, 4.0],
            [3.0, 5.0, 5.0],
            [2.5, 5.0, 5.0],
        ],
        OPAQUE_LAYER | 2,
    ));
    other.extend(quad(
        [
            [3.5, 4.0, 4.0],
            [4.0, 4.0, 4.0],
            [4.0, 5.0, 5.0],
            [3.5, 5.0, 5.0],
        ],
        OPAQUE_LAYER | 3,
    ));
    other.extend(quad(
        [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            [0.0, 1.0, 1.0],
        ],
        OPAQUE_LAYER | 10,
    ));
    sort(&mut other);
    let other_ids = layer_ids(&other);
    assert_eq!(other_ids, [10, 1, 2, 3, 90]);
}

#[test]
fn signed_zero_planes_share_one_geometric_plane_and_keep_emission_order() {
    let plus_x = |x: f32, layer: u16| {
        quad(
            [[x, 3.0, 4.0], [x, 4.0, 4.0], [x, 4.0, 5.0], [x, 3.0, 5.0]],
            layer,
        )
    };
    let minus_x = |x: f32, layer: u16| {
        quad(
            [[x, 3.0, 4.0], [x, 3.0, 5.0], [x, 4.0, 5.0], [x, 4.0, 4.0]],
            layer,
        )
    };

    for grouped in [false, true] {
        for flag in [OPAQUE_LAYER, 0u16] {
            // 1. Integer-plane fast path (+X): -0.0 base followed by +0.0 overlay stays
            // [base, overlay] on plane 0, ordered after positive planes.
            let mut int_pos = Vec::new();
            int_pos.extend(plus_x(-0.0, flag | 1));
            int_pos.extend(plus_x(0.0, flag | 2));
            int_pos.extend(plus_x(2.0, flag | 20));
            int_pos.extend(plus_x(1.0, flag | 10));
            sort_parts(&mut int_pos, grouped);
            let ids = layer_ids(&int_pos);
            assert_eq!(ids, [20, 10, 1, 2], "int +X grouped={grouped} flag={flag}");

            // 2. Integer-plane fast path (-X): +0.0 base followed by -0.0 overlay stays
            // [base, overlay] on plane 0, ordered before positive planes.
            let mut int_neg = Vec::new();
            int_neg.extend(minus_x(1.0, flag | 10));
            int_neg.extend(minus_x(0.0, flag | 1));
            int_neg.extend(minus_x(-0.0, flag | 2));
            sort_parts(&mut int_neg, grouped);
            let ids = layer_ids(&int_neg);
            assert_eq!(ids, [1, 2, 10], "int -X grouped={grouped} flag={flag}");

            // 3. Compact-key fallback path (+X): fractional & negative planes force `u64`
            // keys; nonzero planes keep descending order while -0.0 base precedes +0.0 overlay.
            let mut frac_pos = Vec::new();
            frac_pos.extend(plus_x(-0.5, flag | 10));
            frac_pos.extend(plus_x(-0.0, flag | 1));
            frac_pos.extend(plus_x(0.0, flag | 2));
            frac_pos.extend(plus_x(0.5, flag | 20));
            sort_parts(&mut frac_pos, grouped);
            let ids = layer_ids(&frac_pos);
            assert_eq!(ids, [20, 1, 2, 10], "frac +X grouped={grouped} flag={flag}");

            // 4. Compact-key fallback path (-X): nonzero planes keep ascending order while
            // +0.0 base precedes -0.0 overlay.
            let mut frac_neg = Vec::new();
            frac_neg.extend(minus_x(0.5, flag | 20));
            frac_neg.extend(minus_x(0.0, flag | 1));
            frac_neg.extend(minus_x(-0.0, flag | 2));
            frac_neg.extend(minus_x(-0.5, flag | 10));
            sort_parts(&mut frac_neg, grouped);
            let ids = layer_ids(&frac_neg);
            assert_eq!(ids, [10, 1, 2, 20], "frac -X grouped={grouped} flag={flag}");

            // 5. Combined signed-zero plane + cell-crossing overlay on both paths:
            // -0.0 base spanning y=2.5..4.0 followed by +0.0 partial overlay y=2.5..3.0.
            for extra_plane in [None, Some(0.5f32)] {
                let mut combined = Vec::new();
                if let Some(px) = extra_plane {
                    combined.extend(plus_x(px, flag | 99));
                }
                combined.extend(quad(
                    [
                        [-0.0, 2.5, 4.0],
                        [-0.0, 4.0, 4.0],
                        [-0.0, 4.0, 5.0],
                        [-0.0, 2.5, 5.0],
                    ],
                    flag | 1,
                ));
                combined.extend(quad(
                    [
                        [0.0, 2.5, 4.0],
                        [0.0, 3.0, 4.0],
                        [0.0, 3.0, 5.0],
                        [0.0, 2.5, 5.0],
                    ],
                    flag | 2,
                ));
                sort_parts(&mut combined, grouped);
                let ids = layer_ids(&combined);
                let expected: &[u16] = if extra_plane.is_some() {
                    &[99, 1, 2]
                } else {
                    &[1, 2]
                };
                assert_eq!(
                    ids, expected,
                    "combined signed-zero+crosser extra={extra_plane:?} grouped={grouped} flag={flag}"
                );
            }
        }
    }
}

#[test]
fn compact_path_boundary_and_full_width_fallback_match_bit_for_bit() {
    // 1. Verify exact 24-bit boundary constants: `MAX_COMPACT_QUADS == 1 << 24` holds indices
    // `0..=0x00FF_FFFF` without overflowing into the Morton or plane bitfields.
    assert_eq!(MAX_COMPACT_QUADS, 1 << 24);
    assert_eq!(MAX_COMPACT_QUADS - 1, COMPACT_IDX_MASK as usize);
    assert_eq!(u64::from(COMPACT_IDX_MASK), COMPACT_IDX_MASK_U64);
    let max_idx = (MAX_COMPACT_QUADS - 1) as u32;
    let max_idx_u64 = u64::from(max_idx);

    let packed_int = (u32::from(u8::MAX) << 24) | max_idx;
    assert_eq!(packed_int & COMPACT_IDX_MASK, max_idx);
    assert_eq!(packed_int >> 24, u32::from(u8::MAX));

    let packed_axis = (u64::from(u32::MAX) << 32) | (u64::from(u8::MAX) << 24) | max_idx_u64;
    assert_eq!((packed_axis & COMPACT_IDX_MASK_U64) as u32, max_idx);
    assert_eq!((packed_axis >> 24) & 0xFF, u64::from(u8::MAX));
    assert_eq!(packed_axis >> 32, u64::from(u32::MAX));
    let cleared_m2 = packed_axis & COMPACT_PLANE_AND_IDX_MASK;
    assert_eq!((cleared_m2 & COMPACT_IDX_MASK_U64) as u32, max_idx);
    assert_eq!((cleared_m2 >> 24) & 0xFF, 0);
    assert_eq!(cleared_m2 >> 32, u64::from(u32::MAX));

    let packed_2d_crosser = (u64::from(OUTSIDE_2D) << 24) | max_idx_u64;
    assert_eq!((packed_2d_crosser & COMPACT_IDX_MASK_U64) as u32, max_idx);
    assert_eq!(packed_2d_crosser >> 24, u64::from(OUTSIDE_2D));

    let packed_3d = (u64::from(OUTSIDE_3D) << 24) | max_idx_u64;
    assert_eq!((packed_3d & COMPACT_IDX_MASK_U64) as u32, max_idx);
    assert_eq!(packed_3d >> 24, u64::from(OUTSIDE_3D));

    let assert_boundary_and_fallback = |base: &[TerrainVertex], grouped: bool, label: &str| {
        let quads_len = base.len() / 4;
        assert!(quads_len >= 2);
        let make_aux = || {
            let tints: Vec<u32> = (0..quads_len as u32).map(|i| i + 100).collect();
            let sources: Vec<TerrainSource> = (0..quads_len as u32)
                .map(|i| {
                    TerrainSource::new(
                        i + 1,
                        [(i % 16) as i32, ((i / 16) % 16) as i32, 0],
                        (i % 16) as u8,
                        i.is_multiple_of(2),
                    )
                })
                .collect();
            let looks: Vec<QuadLook> = (0..quads_len as u32)
                .map(|i| QuadLook([i, i.wrapping_mul(7)]))
                .collect();
            (tints, sources, looks)
        };

        let run_with_limit = |limit: usize| {
            let mut solid = base.to_vec();
            let (mut tints, mut sources, mut looks) = make_aux();
            let sides = SORT_SCRATCH.with_borrow_mut(|scratch| {
                sort_with_compact_limit(
                    &mut solid,
                    &mut tints,
                    &mut sources,
                    &mut looks,
                    &mut [],
                    grouped,
                    scratch,
                    limit,
                )
            });
            (solid, tints, sources, looks, sides)
        };

        let expected = reference(base, grouped);
        let prod = run_with_limit(MAX_COMPACT_QUADS);
        // Exact boundary: `quads_len == compact_limit` uses the compact 24-bit path.
        let boundary = run_with_limit(quads_len);
        // One past boundary: `quads_len == compact_limit + 1` uses the full-width fallback.
        let fallback = run_with_limit(quads_len - 1);
        // Zero limit also routes straight to the full-width fallback.
        let zero_limit = run_with_limit(0);

        for (name, res) in [
            ("prod", &prod),
            ("boundary", &boundary),
            ("fallback", &fallback),
            ("zero_limit", &zero_limit),
        ] {
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(&res.0),
                bytemuck::cast_slice::<_, u8>(&expected),
                "{label} ({name}, grouped={grouped}): vertex bytes diverged from reference"
            );
            assert_eq!(res.1, prod.1, "{label} ({name}): tints mismatch");
            assert_eq!(res.2, prod.2, "{label} ({name}): sources mismatch");
            assert_eq!(res.3, prod.3, "{label} ({name}): looks mismatch");
            assert_eq!(res.4, prod.4, "{label} ({name}): Sides mismatch");
            // Every original quad must appear exactly once (no duplicates, no drops).
            let mut seen = res.1.clone();
            seen.sort_unstable();
            let expected_tints: Vec<u32> = (0..quads_len as u32).map(|i| i + 100).collect();
            assert_eq!(seen, expected_tints, "{label} ({name}): permutation broken");
        }

        // Already-sorted input must remain untouched on the full-width fallback path too.
        let mut already = prod.0.clone();
        let (mut already_tints, mut already_sources, mut already_looks) =
            (prod.1.clone(), prod.2.clone(), prod.3.clone());
        let already_sides = SORT_SCRATCH.with_borrow_mut(|scratch| {
            sort_with_compact_limit(
                &mut already,
                &mut already_tints,
                &mut already_sources,
                &mut already_looks,
                &mut [],
                grouped,
                scratch,
                quads_len - 1,
            )
        });
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&already),
            bytemuck::cast_slice::<_, u8>(&prod.0),
            "{label}: already-sorted fallback changed vertices"
        );
        assert_eq!(already_tints, prod.1);
        assert_eq!(already_sources, prod.2);
        assert_eq!(already_looks, prod.3);
        assert_eq!(already_sides, prod.4);
    };

    // 2. Targeted pure-opaque and mixed meshes exercising integer planes, fractional/negative
    // planes, signed-zero planes, cell-boundary crossers, outside-[0, 16] quads, single-quad
    // parts, `OTHER` crossers, and unbounded (`2e38` tangent sum / `NaN`) quads.
    for opaque_only in [true, false] {
        for grouped in [false, true] {
            let mut solid = Vec::new();
            let mut id = 1u16;
            let mut push_quad = |corners: [[f32; 3]; 4], cutout: bool| {
                let flag = if opaque_only || !cutout {
                    OPAQUE_LAYER
                } else {
                    0
                };
                solid.extend(quad(corners, flag | id));
                id += 1;
            };
            let plus_x = |x: f32, y0: f32, y1: f32, z0: f32, z1: f32| {
                [[x, y0, z0], [x, y1, z0], [x, y1, z1], [x, y0, z1]]
            };
            // Integer planes with signed-zero + cell-crossing overlays + outside-only quad.
            push_quad(plus_x(-0.0, 2.5, 4.0, 4.0, 5.0), false);
            push_quad(plus_x(0.0, 2.5, 3.0, 4.0, 5.0), false);
            push_quad(plus_x(0.0, -2.0, -1.0, 0.0, 1.0), false);
            push_quad(plus_x(5.0, 8.0, 9.0, 8.0, 9.0), false);
            push_quad(plus_x(5.0, 1.0, 2.0, 1.0, 2.0), false);
            push_quad(plus_x(12.0, 0.0, 1.0, 0.0, 1.0), true);
            // Fractional & negative planes with crossers on a cutout part.
            push_quad(plus_x(-0.5, 2.5, 4.0, 4.0, 5.0), true);
            push_quad(plus_x(-0.5, 2.5, 3.0, 4.0, 5.0), true);
            push_quad(plus_x(5.5, 0.0, 1.0, 0.0, 1.0), true);
            // Pure integer-plane `+Y` part with a cell-boundary crosser so the integer-bin
            // fast path is exercised alongside the fractional `u64` key path even on pure-opaque
            // meshes.
            let plus_y = |y: f32, x0: f32, x1: f32, z0: f32, z1: f32| {
                [[x0, y, z0], [x0, y, z1], [x1, y, z1], [x1, y, z0]]
            };
            push_quad(plus_y(5.0, 2.5, 4.0, 4.0, 5.0), false);
            push_quad(plus_y(5.0, 2.5, 3.0, 4.0, 5.0), false);
            push_quad(plus_y(5.0, 0.0, 1.0, 0.0, 1.0), false);
            push_quad(plus_y(12.0, 8.0, 9.0, 8.0, 9.0), false);
            // Single-quad -X face (exercises single-quad part path).
            push_quad(
                [
                    [2.0, 0.0, 0.0],
                    [2.0, 0.0, 1.0],
                    [2.0, 1.0, 1.0],
                    [2.0, 1.0, 0.0],
                ],
                false,
            );
            // `OTHER` sloped quads with cell-boundary crosser and independent cells.
            push_quad(
                [
                    [9.0, 9.0, 9.0],
                    [10.0, 9.0, 9.0],
                    [10.0, 10.0, 10.0],
                    [9.0, 10.0, 10.0],
                ],
                false,
            );
            push_quad(
                [
                    [2.5, 4.0, 4.0],
                    [4.0, 4.0, 4.0],
                    [4.0, 5.0, 5.0],
                    [2.5, 5.0, 5.0],
                ],
                false,
            );
            push_quad(
                [
                    [2.5, 4.0, 4.0],
                    [3.0, 4.0, 4.0],
                    [3.0, 5.0, 5.0],
                    [2.5, 5.0, 5.0],
                ],
                false,
            );
            push_quad(
                [
                    [0.0, 0.0, 0.0],
                    [1.0, 0.0, 0.0],
                    [1.0, 1.0, 1.0],
                    [0.0, 1.0, 1.0],
                ],
                true,
            );
            assert_boundary_and_fallback(
                &solid,
                grouped,
                if opaque_only {
                    "targeted opaque"
                } else {
                    "targeted mixed"
                },
            );

            // Unbounded plane (overflowing tangent sum) and unbounded `OTHER` (`NaN` vertex).
            let mut unbounded = solid;
            unbounded.extend(quad(
                [
                    [5.0, 0.0, 0.0],
                    [5.0, 2.0e38, 0.0],
                    [5.0, 2.0e38, 1.0],
                    [5.0, 0.0, 1.0],
                ],
                OPAQUE_LAYER | id,
            ));
            id += 1;
            unbounded.extend(quad(
                [
                    [f32::NAN, 1.0, 1.0],
                    [2.0, 1.0, 1.0],
                    [2.0, 2.0, 2.0],
                    [1.0, 2.0, 2.0],
                ],
                OPAQUE_LAYER | id,
            ));
            assert_boundary_and_fallback(&unbounded, grouped, "targeted unbounded");
        }
    }

    // 3. Randomized fuzz comparison across pure-opaque, mixed, integer-only, and fractional
    // meshes checking exact compact boundary vs full-width fallback.
    let mut state = 0xD1B5_4A32_D192_ED03u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for round in 0..40u32 {
        let grouped = !round.is_multiple_of(2);
        let int_only = round.is_multiple_of(4);
        let pure_opaque = round.is_multiple_of(3);
        let count = 2 + (next() % 180);
        let mut solid = Vec::with_capacity(count as usize * 4);
        for q_idx in 0..count {
            let origin = if int_only {
                [0, 1, 2].map(|_| (next() % 16) as f32)
            } else {
                let o = [0, 1, 2].map(|_| (next() % 34) as f32 / 2.0 - 0.5);
                if next().is_multiple_of(9) {
                    o.map(|v| -v)
                } else {
                    o
                }
            };
            let opaque = if pure_opaque {
                OPAQUE_LAYER
            } else {
                (next() % 2) as u16 * OPAQUE_LAYER
            };
            let layer = opaque | ((q_idx as u16) & 0x7FFF);
            if next().is_multiple_of(8) {
                let [x, y, z] = origin;
                let slope = [
                    [x, y, z],
                    [x + 1.0, y, z],
                    [x + 1.0, y + 1.0, z + 1.0],
                    [x, y + 1.0, z + 1.0],
                ];
                solid.extend(quad(slope, layer));
            } else {
                let faces = cube(origin, layer);
                let face = (next() % 6) as usize;
                solid.extend_from_slice(&faces[face * 4..face * 4 + 4]);
            }
        }
        assert_boundary_and_fallback(&solid, grouped, "fuzz");
    }
}
