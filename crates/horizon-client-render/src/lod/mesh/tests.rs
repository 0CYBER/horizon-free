use super::*;
fn span(min: i16, max: i16, state: u32) -> Span {
    Span {
        min,
        max,
        state: BlockStateId(state),
        biome: 0,
        light: 240,
    }
}
fn columns() -> Vec<Column> {
    (0..CELLS * CELLS)
        .map(|_| Column {
            surface: None,
            spans: Spans::new(),
        })
        .collect()
}
fn material(span: &Span, _: Direction, _: [i32; 2]) -> Material<()> {
    let water = span.state.0 == 2;
    Material {
        leaf: None,
        faces: [
            Some(Paint {
                layer: span.state.0 as u16,
                light: span.light,
                color: u32::MAX,
                translucent: water,
                look: (),
            }),
            None,
        ],
        fluid: u8::from(water),
        water_amount: if water { 8 } else { 0 },
        opaque: !water,
    }
}
fn mesh(columns: &[Column]) -> SectionMesh {
    mesh_columns(
        TileKey {
            x: 0,
            z: 0,
            level: 0,
        },
        columns,
        &FxHashSet::default(),
        None,
        material,
    )
}
fn tiled_uv(v: &TerrainVertex) -> [f32; 2] {
    v.uv.map(|u| f32::from(u) / crate::mesher::TILED_UV_STEPS)
}
#[test]
fn hidden_leaves_keep_exposed_faces_and_section_boundaries() {
    use crate::graphics::LeafCullingMode;
    let draw = |grid: &[Column]| {
        mesh_columns(
            TileKey {
                x: 0,
                z: 0,
                level: 0,
            },
            grid,
            &FxHashSet::default(),
            None,
            |s, d, at| {
                let mut m = material(s, d, at);
                m.leaf = Some(LeafFaces::for_view(true, LeafCullingMode::Hidden));
                m
            },
        )
    };
    let mut grid = columns();
    let i = 6 * CELLS + 5;
    grid[i].spans.push(span(10, 12, 3));
    grid[i + 1].spans.push(span(10, 12, 3));
    let shared = |m: &SectionMesh| {
        let mut heights = [0.; 2];
        for q in m.solid.as_chunks::<4>().0 {
            if q.iter().all(|v| v.pos[0] == 6.) {
                let x = normal(q).x;
                heights[usize::from(x > 0.)] += x.abs();
            }
        }
        heights
    };
    assert_eq!(shared(&draw(&grid)), [2., 2.]);
    // Only the lower half of the east-facing interior has a third leaf.
    grid[i + 2].spans.push(span(10, 11, 3));
    assert_eq!(shared(&draw(&grid)), [2., 1.]);
    grid[i + 2].spans[0].max = 12;
    assert_eq!(shared(&draw(&grid)), [2., 0.]);

    let mut grid = columns();
    grid[i].spans.push(span(14, 18, 3));
    let stack = draw(&grid);
    // Exact same-state leaves share a run. Keep both faces across
    // section Y=16 and one face next to each exposed end.
    for (plane, count) in [(15., 1), (16., 2), (17., 1)] {
        assert_eq!(
            stack
                .solid
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|q| q.iter().all(|v| v.pos[1] == plane))
                .count(),
            count
        );
    }
}

#[test]
fn distant_leaves_use_the_model_texture_axes_on_every_face() {
    let mut grid = columns();
    for z in 2..5 {
        for x in 2..5 {
            grid[z * CELLS + x].spans.push(span(-8, -6, 3));
        }
    }
    for leaves in [LeafFaces::Opaque, LeafFaces::Shell, LeafFaces::All] {
        let mesh = mesh_columns(
            TileKey {
                x: 0,
                z: 0,
                level: 0,
            },
            &grid,
            &FxHashSet::default(),
            None,
            |s, direction, at| {
                let mut mat = material(s, direction, at);
                mat.leaf = Some(leaves);
                if leaves == LeafFaces::Opaque {
                    mat.faces[0].as_mut().unwrap().layer |= OPAQUE_LAYER;
                }
                mat
            },
        );
        for (direction, axis, plane) in [
            (Direction::Up, 1, -6.),
            (Direction::Down, 1, -8.),
            (Direction::North, 2, 2.),
            (Direction::South, 2, 5.),
            (Direction::East, 0, 5.),
            (Direction::West, 0, 2.),
        ] {
            let quad = mesh
                .solid
                .as_chunks::<4>()
                .0
                .iter()
                .find(|q| q.iter().all(|v| v.pos[axis] == plane))
                .expect("an outer face of the merged canopy");
            for v in quad {
                let [x, y, z] = v.pos;
                // The cube model's local axes, repeated once per block.
                let uv = match direction {
                    Direction::Up => [x - 2., z - 2.],
                    Direction::Down => [x - 2., 5. - z],
                    Direction::North => [5. - x, -6. - y],
                    Direction::South => [x - 2., -6. - y],
                    Direction::East => [5. - z, -6. - y],
                    Direction::West => [z - 2., -6. - y],
                };
                assert_eq!(tiled_uv(v), uv, "{direction:?}");
            }
            let words = crate::lod::packed::pack(quad).unwrap();
            let decoded = crate::lod::packed::corners(words).unwrap();
            assert_eq!(bytemuck::bytes_of(quad), bytemuck::bytes_of(&decoded));
        }
    }
}

#[test]
fn wide_faces_split_and_keep_their_texture_phase() {
    let mut mesh = SectionMesh::default();
    let key = FaceKey {
        direction: Direction::Up,
        plane: 64.0f32.to_bits(),
        overlay: 0,
        layer: 1,
        light: 0,
        mirror: false,
        color: 0,
        kind: FaceKind::Solid,
    };
    emit(
        &mut mesh,
        (key, ()),
        Rect {
            u0: 0.0,
            v0: 0.5,
            u1: 2500.0,
            v1: 16.0,
        },
        false,
    );
    // 2500 blocks: 1024 + 1024 + 452.
    assert_eq!(mesh.solid.len(), 3 * 4);
    let mut area = 0.0;
    for q in mesh.solid.as_chunks::<4>().0 {
        let x = |f: fn(f32, f32) -> f32, i: usize| q.iter().map(|v| v.pos[i]).reduce(f).unwrap();
        area += (x(f32::max, 0) - x(f32::min, 0)) * (x(f32::max, 2) - x(f32::min, 2));
        for v in q {
            // UVs follow the world position modulo a block.
            let uv = tiled_uv(v);
            assert_eq!((uv[0] - v.pos[0]).rem_euclid(1.0), 0.0);
            assert_eq!((uv[1] + v.pos[2]).rem_euclid(1.0), 0.0);
            assert!(uv[0] <= MAX_FACE + 1.0 && uv[1] <= MAX_FACE + 1.0);
        }
    }
    assert_eq!(area, 2500.0 * 15.5);
}
#[test]
fn far_columns_are_heightmaps_of_their_surface_and_water() {
    let fluid = |s: &Span| s.state.0 == 2;
    let strata = Column {
        surface: None,
        spans: vec![span(0, 60, 1), span(60, 63, 3), span(63, 64, 4)].into(),
    };
    let flat = heightmap(&strata.spans, fluid);
    assert_eq!(flat, [span(-64, 64, 4)]);
    let sea = Column {
        surface: None,
        spans: vec![span(0, 50, 1), span(50, 62, 2)].into(),
    };
    let flat = heightmap(&sea.spans, fluid);
    assert_eq!(flat, [span(-64, 50, 1), span(50, 62, 2)]);
    assert!(heightmap(&columns()[0].spans, fluid).is_empty());
    // A rolling landscape of strata: far tiles need a fraction of the quads.
    let rolling: Vec<Column> = (0..CELLS * CELLS)
        .map(|i| {
            let top = 64 + (i * 7 % 5) as i16;
            Column {
                surface: None,
                spans: vec![
                    span(0, top - 4, 1),
                    span(top - 4, top - 1, 3),
                    span(top - 1, top, 4),
                ]
                .into(),
            }
        })
        .collect();
    let quads = |level| {
        let key = TileKey { x: 0, z: 0, level };
        let mesh = mesh_columns(key, &rolling, &FxHashSet::default(), None, material);
        mesh.solid.len() / 4
    };
    let (voxel, height) = (quads(HEIGHTMAP_LEVEL - 1), quads(HEIGHTMAP_LEVEL));
    assert!(height * 3 < voxel * 2, "{height} quads against {voxel}");
}
#[test]
fn world_sized_faces_are_one_quad_with_uvs_that_fit() {
    let mut mesh = SectionMesh::default();
    let key = FaceKey {
        direction: Direction::Up,
        plane: 64.0f32.to_bits(),
        overlay: 0,
        layer: 1,
        light: 0,
        mirror: false,
        color: 0,
        kind: FaceKind::Solid,
    };
    let size = 4_194_304.0;
    emit(
        &mut mesh,
        (key, ()),
        Rect {
            u0: 0.0,
            v0: 0.0,
            u1: size,
            v1: size / 2.0,
        },
        false,
    );
    assert_eq!(mesh.solid.len(), 4);
    let corners: Vec<[f32; 3]> = mesh.solid.iter().map(|v| v.pos).collect();
    assert!(
        corners.iter().any(|p| p[0] == size && p[2] == size / 2.0),
        "{corners:?}"
    );
    let top = mesh
        .solid
        .iter()
        .map(tiled_uv)
        .fold(0.0f32, |m, uv| m.max(uv[0]).max(uv[1]));
    assert!(top <= MAX_FACE + 1.0, "UV reaches {top}");
    assert!(
        top > MAX_FACE / 4.0,
        "the texture still repeats across the face"
    );
}
fn normal(q: &[TerrainVertex; 4]) -> glam::Vec3 {
    let p = |i: usize| glam::Vec3::from(q[i].pos);
    (p(1) - p(0)).cross(p(2) - p(0))
}
/// Far faces that differ only in their block's light level stay apart, each keeping its own:
/// the level is in the vertex colour, where a pack reads `emission` with no looks.
#[test]
fn far_faces_of_other_light_levels_stay_apart() {
    // A checkerboard of states 1 and 3: the same face, giving off `levels` by state.
    fn painted(span: &Span, levels: [u8; 2]) -> Material<()> {
        let level = levels[usize::from(span.state.0 == 3)];
        let paint = Paint {
            layer: 1,
            light: span.light,
            color: crate::mesher::giving_off(u32::MAX, level),
            translucent: false,
            look: (),
        };
        Material {
            leaf: None,
            faces: [Some(paint), None],
            fluid: 0,
            water_amount: 0,
            opaque: true,
        }
    }
    let mut columns = columns();
    for (i, column) in columns.iter_mut().enumerate() {
        let state = if (i % CELLS + i / CELLS).is_multiple_of(2) {
            3
        } else {
            1
        };
        column.spans = vec![span(0, 4, state)].into();
    }
    let refs: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
    let key = TileKey {
        x: 0,
        z: 0,
        level: 0,
    };
    let (no_edges, set) = (Default::default(), FxHashSet::default());
    let mesh = |levels: [u8; 2]| {
        mesh_columns_with_edges::<()>(key, &refs, &set, None, &no_edges, &[], |s, _, _| {
            painted(s, levels)
        })
    };
    // The top faces: each one's cell (from its centre) and level.
    let tops = |mesh: &SectionMesh| {
        let top = mesh.solid.iter().map(|v| v.pos[1]).fold(f32::MIN, f32::max);
        let (lo, hi) = mesh.solid.iter().fold((f32::MAX, f32::MIN), |(lo, hi), v| {
            (
                lo.min(v.pos[0]).min(v.pos[2]),
                hi.max(v.pos[0]).max(v.pos[2]),
            )
        });
        let cell = (hi - lo) / CELLS as f32;
        let quads = mesh.solid.as_chunks::<4>().0;
        quads
            .iter()
            .filter(|q| q.iter().all(|v| v.pos[1] == top))
            .map(|q| {
                let centre = |k: usize| q.iter().map(|v| v.pos[k]).sum::<f32>() / 4.0;
                let at = |k: usize| ((centre(k) - lo) / cell) as i32;
                ((at(0), at(2)), 15 - (q[0].color >> 28))
            })
            .collect::<FxHashMap<(i32, i32), u32>>()
    };
    // Both states at one level, unlit or lit, the top merges and keeps that level; at two,
    // every cell is its own face with its own state's: state 3's (x + z even) 12, state 1's 0.
    for level in [0, 5] {
        let alike = tops(&mesh([level, level]));
        assert!(alike.len() < CELLS * CELLS, "{level}: {alike:?}");
        assert!(
            alike.values().all(|&l| l == u32::from(level)),
            "{level}: {alike:?}"
        );
    }
    let lit = tops(&mesh([0, 12]));
    assert_eq!(lit.len(), CELLS * CELLS, "{lit:?}");
    for (&(x, z), &level) in &lit {
        let want = if (x + z) % 2 == 0 { 12 } else { 0 };
        assert_eq!(level, want, "cell {:?}", (x, z));
    }
}
/// A far tile's looks: each face's look gives back its vertex colour (the Overworld's
/// shades, no ambient occlusion; the Nether's shades differ only in its look), and the
/// looks stay with their quads through the merge, the solid sort and the compact layout.
#[test]
fn far_looks_follow_their_quads_and_give_back_their_colour() {
    let shade = |d: Direction| match d {
        Direction::Up => 1.0,
        Direction::Down => 0.5,
        Direction::North | Direction::South => 0.8,
        Direction::West | Direction::East => 0.6,
    };
    for rgb in [0xffffff, 0x91bd59, 0x3f76e4, 0x010203] {
        for d in Direction::ALL {
            let [a, ao] = far_look(1, rgb, d, false);
            assert_eq!((ao, a >> 27 & 7), (u32::MAX, d as u32));
            let s = crate::mesher::SHADES[(a >> 24 & 7) as usize - 1];
            let nether = far_look(2, rgb, d, false)[0];
            let n = crate::mesher::SHADES[(nether >> 24 & 7) as usize - 1];
            assert_eq!(n, crate::mesher::cardinal_shade(true, d));
            for shift in [0, 8, 16] {
                let vertex = (((rgb >> (16 - shift)) & 255) as f32 * shade(d)) as u32;
                let look = ((255.0 * s) as u32) * (a >> shift & 255) / 255;
                assert!(
                    vertex.abs_diff(look) <= 1,
                    "{rgb:06x} {d:?}: {vertex} {look}"
                );
            }
        }
        assert_eq!(far_look(0, rgb, Direction::Up, false), [0; 2]);
    }
    // Each paint's look names its layer and face.
    let looked = |span: &Span, direction: Direction, _: [i32; 2]| {
        let water = span.state.0 == 2;
        let paint = Paint {
            layer: span.state.0 as u16,
            light: span.light,
            color: u32::MAX,
            translucent: water,
            look: [span.state.0, direction as u32],
        };
        Material {
            leaf: None,
            faces: [Some(paint), None],
            fluid: u8::from(water),
            water_amount: if water { 8 } else { 0 },
            opaque: !water,
        }
    };
    let mut columns = columns();
    for (i, column) in columns.iter_mut().enumerate() {
        let (x, z) = (i % CELLS, i / CELLS);
        let top = 4 + (x as i16 % 5) * 2 + (z as i16 % 3);
        let state = if (x + z) % 7 == 0 { 3 } else { 1 };
        let light = if x % 4 == 0 { 16 } else { 240 };
        column.spans = vec![
            Span {
                light,
                ..span(0, top, state)
            },
            span(top, 12.max(top + 1), 2),
        ]
        .into();
    }
    let key = TileKey {
        x: 0,
        z: 0,
        level: 0,
    };
    let refs: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
    let no_edges = Default::default();
    let mut mesh = mesh_columns_with_edges::<[u32; 2]>(
        key,
        &refs,
        &FxHashSet::default(),
        None,
        &no_edges,
        &[],
        looked,
    );
    mesh.sort_solid();
    // As `lod::packed::lay_out` lays a tile out, whatever the switches here.
    let packed = crate::lod::packed::layout(&mesh.solid);
    let face = |q: &[TerrainVertex; 4]| {
        let n = normal(q);
        let d = [
            (n.y < 0.0, Direction::Down),
            (n.y > 0.0, Direction::Up),
            (n.z < 0.0, Direction::North),
            (n.z > 0.0, Direction::South),
            (n.x < 0.0, Direction::West),
            (n.x > 0.0, Direction::East),
        ];
        d.into_iter().find(|(on, _)| *on).unwrap().1 as u32
    };
    for (vertices, looks) in [
        (&mesh.solid, &mesh.solid_looks),
        (&mesh.translucent, &mesh.translucent_looks),
    ] {
        let quads = vertices.as_chunks::<4>().0;
        assert!(quads.len() > 20 && looks.len() == quads.len());
        for (q, look) in quads.iter().zip(looks) {
            let [layer, direction] = look.0;
            assert_eq!(layer, u32::from(q[0].layer));
            // A quad's winding gives its normal against the face it shows.
            let n = face(q);
            assert!(n == direction || n == direction ^ 1, "{n} {direction}");
        }
    }
    // Record r of the compact layout is quad r, which puts quad r's look at slot r.
    assert!(!packed.is_empty());
    for (r, words) in packed.iter().take(mesh.solid_looks.len()).enumerate() {
        if let Some(corners) = crate::lod::packed::corners(*words) {
            let quad = mesh.solid.as_chunks::<4>().0[r];
            assert_eq!(
                bytemuck::cast::<_, [[u32; 6]; 4]>(corners),
                bytemuck::cast::<_, [[u32; 6]; 4]>(quad)
            );
        }
    }
}
/// Tiles without looks keep their paints, materials, segments and face keys at their sizes
/// before looks (6904ad3cd5: 12, 28, 48 and 16 bytes), and mesh as they did: the same quads
/// as grouped with a look that is none, and no looks.
#[test]
fn tiles_without_looks_keep_their_sizes_and_their_mesh() {
    use std::mem::size_of;
    let sizes = [
        size_of::<Paint<()>>(),
        size_of::<Material<()>>(),
        size_of::<Segment<'_, ()>>(),
        size_of::<(FaceKey, ())>(),
    ];
    assert_eq!(sizes, [12, 28, 48, 16]);
    fn plain<L: Look>(span: &Span, _: Direction, _: [i32; 2]) -> Material<L> {
        let water = span.state.0 == 2;
        let paint = Paint {
            layer: span.state.0 as u16,
            light: span.light,
            color: u32::MAX,
            translucent: water,
            look: L::make(|| [0; 2]),
        };
        Material {
            leaf: None,
            faces: [Some(paint), None],
            fluid: u8::from(water),
            water_amount: if water { 8 } else { 0 },
            opaque: !water,
        }
    }
    let mut columns = columns();
    for (i, column) in columns.iter_mut().enumerate() {
        let top = 4 + (i as i16 % 5) * 2 + (i as i16 / 16 % 3);
        column.spans = vec![
            span(0, top, 1 + (i % 7 == 0) as u32),
            span(top, 12.max(top + 1), 2),
        ]
        .into();
    }
    let key = TileKey {
        x: 0,
        z: 0,
        level: 0,
    };
    let refs: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
    let no_edges = Default::default();
    let set = FxHashSet::default();
    let plain_mesh = mesh_columns_with_edges::<()>(key, &refs, &set, None, &no_edges, &[], plain);
    let looked = mesh_columns_with_edges::<[u32; 2]>(key, &refs, &set, None, &no_edges, &[], plain);
    assert!(plain_mesh.solid.len() > 80 && !plain_mesh.translucent.is_empty());
    for (a, b) in [
        (&plain_mesh.solid, &looked.solid),
        (&plain_mesh.translucent, &looked.translucent),
    ] {
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(a),
            bytemuck::cast_slice::<_, u8>(b)
        );
    }
    assert!(plain_mesh.solid_looks.is_empty() && plain_mesh.translucent_looks.is_empty());
}
/// Every solid quad the mesher emits packs into a far record, and the
/// record gives the quad back bit for bit (`lod::packed`).
///
/// `lod::packed`'s own tests check its records against its own copy of what
/// `emit_quad` does, which would pass just as well if the two had drifted
/// apart. This checks them against the real mesher, over terrain that makes
/// faces of every axis and winding: a hill of varied heights, a material
/// boundary, a light boundary and water.
#[test]
fn every_quad_the_mesher_emits_packs_and_comes_back() {
    let mut columns = columns();
    for (i, column) in columns.iter_mut().enumerate() {
        let (x, z) = (i % CELLS, i / CELLS);
        let top = 4 + (x as i16 % 5) * 2 + (z as i16 % 3);
        let state = if (x + z) % 7 == 0 { 3 } else { 1 };
        let light = if x % 4 == 0 { 16 } else { 240 };
        column.spans = vec![
            Span {
                light,
                ..span(0, top, state)
            },
            // Water over the lower ground, for the fluid faces too.
            span(top, 12.max(top + 1), 2),
        ]
        .into();
    }
    let mesh = mesh(&columns);
    let quads = mesh.solid.as_chunks::<4>().0;
    assert!(
        quads.len() > 50,
        "{} quads is too few to say much",
        quads.len()
    );
    for (i, quad) in quads.iter().enumerate() {
        let words = crate::lod::packed::pack(quad)
            .unwrap_or_else(|| panic!("quad {i} of {} did not pack", quads.len()));
        let back = crate::lod::packed::corners(words)
            .unwrap_or_else(|| panic!("quad {i}'s record names no face"));
        assert_eq!(
            bytemuck::cast::<_, [[u32; 6]; 4]>(back),
            bytemuck::cast::<_, [[u32; 6]; 4]>(*quad),
            "quad {i} came back changed"
        );
    }
}

#[test]
fn flat_solid_cube_merges_to_six_faces_with_block_scaled_uvs() {
    let mut columns = columns();
    for column in &mut columns {
        column.spans = vec![span(0, 16, 1)].into()
    }
    let mesh = mesh(&columns);
    assert_eq!(mesh.solid.len(), 6 * 4);
    assert!(mesh.translucent.is_empty());
    for q in mesh.solid.as_chunks::<4>().0.iter() {
        let center = q
            .iter()
            .map(|v| glam::Vec3::from(v.pos))
            .sum::<glam::Vec3>()
            / 4.0;
        assert!(normal(q).dot(center - glam::Vec3::splat(8.0)) > 0.0);
        assert_eq!(
            q.iter()
                .map(|v| tiled_uv(v)[0])
                .fold(f32::NEG_INFINITY, f32::max)
                - q.iter()
                    .map(|v| tiled_uv(v)[0])
                    .fold(f32::INFINITY, f32::min),
            16.0
        );
        assert_eq!(
            q.iter()
                .map(|v| tiled_uv(v)[1])
                .fold(f32::NEG_INFINITY, f32::max)
                - q.iter()
                    .map(|v| tiled_uv(v)[1])
                    .fold(f32::INFINITY, f32::min),
            16.0
        );
    }
}
#[test]
fn gaps_and_real_bottoms_remain_open_without_floor_curtains() {
    let mut columns = columns();
    columns[0].spans = vec![span(3, 5, 1), span(8, 9, 1)].into();
    let mesh = mesh(&columns);
    assert_eq!(mesh.solid.len(), 12 * 4);
    assert!(
        mesh.solid
            .iter()
            .all(|v| (3.0..=5.0).contains(&v.pos[1]) || (8.0..=9.0).contains(&v.pos[1]))
    );
    assert!(
        mesh.solid
            .as_chunks::<4>()
            .0
            .iter()
            .any(|q| q.iter().all(|v| v.pos[1] == 8.0) && normal(q).y < 0.0)
    );
}
#[test]
fn neighbor_hides_only_its_occupied_side_intervals() {
    let mut columns = columns();
    columns[0].spans = vec![span(0, 10, 1)].into();
    columns[1].spans = vec![span(0, 3, 1), span(7, 10, 1)].into();
    let mesh = mesh(&columns);
    let opening: Vec<_> = mesh
        .solid
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|q| q.iter().all(|v| v.pos[0] == 1.0) && normal(q).x > 0.0)
        .collect();
    assert_eq!(opening.len(), 1);
    assert_eq!(
        opening[0]
            .iter()
            .map(|v| v.pos[1])
            .fold(f32::INFINITY, f32::min),
        3.0
    );
    assert_eq!(
        opening[0]
            .iter()
            .map(|v| v.pos[1])
            .fold(f32::NEG_INFINITY, f32::max),
        7.0
    );
}
#[test]
fn exposed_buried_sides_take_the_sky_light_over_their_neighbor() {
    let mut columns = columns();
    let dark = |min, max| Span {
        light: 0,
        ..span(min, max, 1)
    };
    // A reduced column whose lower blocks were buried (no light), next to
    // a lower column, and to one with a cave below its top.
    columns[0].spans = vec![dark(0, 9), span(9, 10, 1)].into();
    columns[1].spans = vec![span(0, 4, 1)].into();
    columns[CELLS].spans = vec![span(0, 2, 1), span(6, 12, 1)].into();
    let mesh = mesh(&columns);
    let quads = mesh.solid.as_chunks::<4>().0;
    let bounds = |q: &[TerrainVertex; 4]| {
        let ys = q.iter().map(|v| v.pos[1]);
        (
            ys.clone().fold(f32::INFINITY, f32::min),
            ys.fold(0.0, f32::max),
        )
    };
    // Over the lower neighbour: open air, lit like its top.
    let open: Vec<_> = quads
        .iter()
        .filter(|q| q.iter().all(|v| v.pos[0] == 1.0 && v.pos[2] <= 1.0) && normal(q).x > 0.0)
        .collect();
    assert_eq!(open.len(), 1);
    assert_eq!(bounds(open[0]), (4.0, 10.0));
    assert!(open[0].iter().all(|v| v.light == 240));
    // Into the cave: its recorded light.
    let cave: Vec<_> = quads
        .iter()
        .filter(|q| q.iter().all(|v| v.pos[2] == 1.0 && v.pos[0] <= 1.0) && normal(q).z > 0.0)
        .collect();
    assert_eq!(cave.len(), 1);
    assert_eq!(bounds(cave[0]), (2.0, 6.0));
    assert!(cave[0].iter().all(|v| v.light == 0));
}
/// A cliff on its chunk's border, under an overhang in the next chunk: the
/// air it faces is that chunk's, so its own summary recorded no light for it.
#[test]
fn a_cliff_on_a_chunk_border_is_lit_under_the_next_chunks_overhang() {
    use crate::chunk::{Chunk, Light};
    use std::sync::Arc;
    // Two sections, y 64 to 96, of stone (1) from `ground` down and from
    // `roof` up, with `sky` in the air between.
    let summary = |ground: i32, roof: i32, sky: u8| {
        let mut chunk = Chunk::empty(0, 0);
        for (y, i) in (64..96).flat_map(|y| (0..256).map(move |i| (y, i))) {
            if y < ground || y >= roof {
                chunk.set(i % 16, y, i / 16, 1);
            }
        }
        for low in [64, 80] {
            let light = std::array::from_fn(|i| {
                let y = low + (i / 256) as i32;
                if y < ground || y >= roof { 0 } else { sky << 4 }
            });
            let section = ((low - chunk.min_y()) / 16) as usize;
            Arc::make_mut(&mut chunk.sections[section]).light = Light::from_slice(&light);
        }
        // Air, then a kept block (`state_kinds`).
        crate::lod::summarize(&chunk, &[4, 1])
    };
    let cliff = summary(96, 96, 0);
    for sky in [14, 0] {
        let next = summary(68, 90, sky);
        // West, east, north and south: the next chunk lies east.
        let mut around = vec![Column::default(); 4 * CELLS];
        for z in 0..CELLS {
            around[CELLS + z] = next[z * CELLS].clone();
        }
        let mesh = mesh_columns_with_neighbors(
            TileKey {
                x: 0,
                z: 0,
                level: 0,
            },
            &cliff[..],
            &FxHashSet::default(),
            None,
            &around,
            material,
        );
        let side: Vec<_> = mesh
            .solid
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|q| q.iter().all(|v| v.pos[0] == 16.0) && normal(q).x > 0.0)
            .flatten()
            .collect();
        let ys = side.iter().map(|v| v.pos[1]);
        assert_eq!(ys.clone().fold(f32::INFINITY, f32::min), 68.0);
        assert_eq!(ys.fold(0.0, f32::max), 90.0);
        // Lit as the air there is; in a cave, still dark.
        let light = u16::from(sky) << 4;
        assert!(side.iter().all(|v| v.light == light), "sky {sky}");
    }
}
#[test]
fn cutout_leaves_expose_enclosed_ground_through_the_roof_or_side() {
    let (x, z) = (7, 6);
    let i = z * CELLS + x;
    for level in [0, 1] {
        for roof in [false, true] {
            let mut grid = columns();
            for column in &mut grid {
                column.spans.push(span(0, 20, 1));
            }
            // The gap continues one cell past the window. Preserve its
            // whole floor, even through a single patch of leaves.
            for col in &mut grid[i..=i + 1] {
                col.spans = vec![span(0, 5, 1), span(10, 20, 1)].into();
            }
            if roof {
                grid[i].spans[1].state = BlockStateId(3);
            } else {
                grid[i - 1].spans[0].state = BlockStateId(3);
            }
            for cutout in [false, true] {
                let mesh = mesh_columns(
                    TileKey { x: 0, z: 0, level },
                    &grid,
                    &FxHashSet::default(),
                    None,
                    |s, dir, at| {
                        let mut m = material(s, dir, at);
                        if s.state.0 == 3 {
                            m.leaf = Some(if cutout {
                                LeafFaces::Shell
                            } else {
                                LeafFaces::Opaque
                            });
                        }
                        m
                    },
                );
                let floor = mesh
                    .solid
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .find(|q| q.iter().all(|v| v.pos[1] == 5.));
                assert_eq!(floor.is_some(), cutout, "roof={roof}, level={level}");
                if let Some(q) = floor {
                    assert_eq!(q[1].pos[0] - q[0].pos[0], (2 << level) as f32);
                }
            }
        }
    }
}
#[test]
fn air_under_a_canopy_stays_open_through_a_clearing() {
    let column = |spans: Vec<Span>| Column {
        surface: None,
        spans: spans.into(),
    };
    // The tile's neighbours are solid hills: no open air from the sides.
    let hill_column = column(vec![span(0, 20, 1)]);
    let hill = || EdgeColumn {
        start: 0,
        end: CELLS as i32,
        spans: hill_column.spans.as_slice(),
        unknown: false,
    };
    let neighbors = [vec![hill()], vec![hill()], vec![hill()], vec![hill()]];
    let fill = |columns: &[Column]| -> Vec<Vec<Span>> {
        let columns: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
        fill_buried_gaps(
            &columns,
            &neighbors,
            1,
            |_, _| true,
            |s| material(s, Direction::Up, [0; 2]),
        )
        .iter()
        .map(|filled| filled.as_slice().to_vec())
        .collect()
    };
    let mut forest = vec![column(vec![span(0, 5, 1), span(10, 14, 3)]); CELLS * CELLS];
    // A closed canopy hides the floor: filling it under there shows nowhere.
    assert!(fill(&forest).iter().all(|spans| spans[0].max == 10));
    // One clearing lets the sky in: the air under every tree stays air,
    // not a pillar of the floor block up to the leaves.
    forest[5 * CELLS + 5] = column(vec![span(0, 5, 1)]);
    let filled = fill(&forest);
    for (filled, column) in filled.iter().zip(&forest) {
        assert_eq!(filled.as_slice(), column.spans.as_slice());
    }
    // A cave two columns wide sealed in rock is still filled.
    let mut rock = vec![column(vec![span(0, 20, 1)]); CELLS * CELLS];
    for cave in [5 * CELLS + 5, 5 * CELLS + 6] {
        rock[cave] = column(vec![span(0, 8, 1), span(12, 20, 1)]);
    }
    assert!(
        fill(&rock)
            .iter()
            .all(|spans| spans.as_slice() == [span(0, 20, 1)])
    );
}
#[test]
fn caves_no_neighbor_sees_into_add_no_faces() {
    let mut columns = columns();
    for column in &mut columns {
        column.spans = vec![span(0, 20, 1)].into();
    }
    let cave = 5 * CELLS + 5;
    columns[cave].spans = vec![span(0, 8, 1), span(12, 20, 1)].into();
    let at = |mesh: &SectionMesh, y: f32| {
        mesh.solid
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|q| q.iter().all(|v| v.pos[1] == y))
            .count()
    };
    // Closed on every side: filled, no floor or ceiling.
    let closed = mesh(&columns);
    assert_eq!((at(&closed, 8.0), at(&closed, 12.0)), (0, 0));
    assert!(
        closed
            .solid
            .iter()
            .all(|v| v.pos[1] == 0.0 || v.pos[1] == 20.0)
    );
    // A lower neighbour's open air looks in: the cave stays.
    columns[cave + 1].spans = vec![span(0, 10, 1)].into();
    let open = mesh(&columns);
    assert_eq!((at(&open, 8.0), at(&open, 12.0)), (1, 1));
    // Kelp leaves a gap in water: water fills it, without inner faces.
    for column in &mut columns {
        column.spans = vec![span(0, 5, 1), span(5, 10, 2)].into();
    }
    columns[cave].spans = vec![span(0, 5, 1), span(5, 7, 2), span(8, 10, 2)].into();
    let water = mesh(&columns);
    assert!(
        water
            .translucent
            .iter()
            .all(|v| v.pos[1] != 7.0 && v.pos[1] != 8.0)
    );
    let uniform = mesh(&vec![columns[0].clone(); CELLS * CELLS]);
    assert_eq!(water.translucent.len(), uniform.translucent.len());
}
#[test]
fn greedy_faces_preserve_material_and_light_boundaries() {
    let mut columns = columns();
    columns[0].spans = vec![span(0, 1, 1)].into();
    columns[1].spans = vec![span(0, 1, 3)].into();
    columns[2].spans = vec![Span {
        light: 16,
        ..span(0, 1, 3)
    }]
    .into();
    let mesh = mesh(&columns);
    let tops: Vec<_> = mesh
        .solid
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|q| normal(q).y > 0.0)
        .collect();
    assert_eq!(tops.len(), 3);
    assert_eq!(tops.iter().filter(|q| q[0].layer == 3).count(), 2);
    assert_eq!(tops.iter().filter(|q| q[0].light == 16).count(), 1);
    assert!(
        !mesh.solid.as_chunks::<4>().0.iter().any(|q| {
            normal(q).x != 0.0 && q.iter().all(|v| v.pos[0] == 1.0 || v.pos[0] == 2.0)
        })
    );
}
#[test]
fn water_keeps_ground_surface_and_culls_shared_fluid_faces() {
    let mut columns = columns();
    columns[0].spans = vec![span(0, 3, 1), span(3, 6, 2)].into();
    columns[1].spans = columns[0].spans.clone();
    let mesh = mesh(&columns);
    assert!(
        mesh.solid
            .as_chunks::<4>()
            .0
            .iter()
            .any(|q| q.iter().all(|v| v.pos[1] == 3.0) && normal(q).y > 0.0)
    );
    assert!(
        mesh.translucent
            .as_chunks::<4>()
            .0
            .iter()
            .all(|q| !(q.iter().all(|v| v.pos[0] == 1.0) && normal(q).x != 0.0))
    );
    assert!(mesh.translucent.as_chunks::<4>().0.iter().any(|q| {
        q.iter()
            .all(|v| (v.pos[1] - (5.0 + 8.0 / 9.0 - 0.001)).abs() < 0.00001)
            && normal(q).y > 0.0
    }));
}
#[test]
fn shallow_water_exposes_only_the_step_between_levels() {
    let mut grid = columns();
    grid[0].spans = vec![span(0, 1, 1), span(1, 3, 2)].into();
    grid[1].spans = vec![span(0, 1, 1), span(1, 2, 2), span(2, 3, 3)].into();
    let mesh = mesh_columns(
        TileKey {
            x: 0,
            z: 0,
            level: 0,
        },
        &grid,
        &FxHashSet::default(),
        None,
        |s, dir, at| {
            if s.state.0 == 3 {
                Material {
                    water_amount: 1,
                    ..material(&span(2, 3, 2), dir, at)
                }
            } else {
                material(s, dir, at)
            }
        },
    );
    let quads = mesh.translucent.as_chunks::<4>().0;
    // The source beneath the stream has no internal cap.
    assert!(!quads.iter().any(|q| q.iter().all(|v| v.pos[1] == 2.)));
    let mut step = quads.iter().filter(|q| q.iter().all(|v| v.pos[0] == 1.));
    for _ in 0..2 {
        let wall = step.next().unwrap();
        let y = wall.map(|v| v.pos[1]);
        let low = y.into_iter().fold(f32::INFINITY, f32::min);
        let high = y.into_iter().fold(f32::NEG_INFINITY, f32::max);
        assert!((low - (2. + 1. / 9. - 0.001)).abs() < 0.00001);
        assert!((high - (2. + 8. / 9. - 0.001)).abs() < 0.00001);
    }
    assert!(step.next().is_none());
}
#[test]
fn merged_water_has_a_surface_from_below_and_flow_oriented_walls() {
    let mut grid = columns();
    for column in &mut grid[..2] {
        column.spans = vec![span(-3, -2, 1), span(-2, -1, 2)].into();
    }
    for level in [0, 1, 2] {
        let mesh = mesh_columns(
            TileKey { x: 0, z: 0, level },
            &grid,
            &FxHashSet::default(),
            None,
            material,
        );
        let quads = mesh.translucent.as_chunks::<4>().0;
        // One merged top, four outer walls, no bottom against the bed.
        if level == 2 {
            assert_eq!(quads.len(), 5);
            continue;
        }
        assert_eq!(quads.len(), 10);
        let width = (1 << level) as f32;
        for [front, back] in quads.as_chunks::<2>().0 {
            let n = normal(front);
            assert_eq!(n, -normal(back));
            for (v, other) in front.iter().zip([&back[0], &back[3], &back[2], &back[1]]) {
                // Both windings use the same diagonal and texture samples.
                assert_eq!(bytemuck::bytes_of(v), bytemuck::bytes_of(other));
                let [x, y, z] = v.pos;
                let expected = if n.y > 0. {
                    [x, z]
                } else {
                    let u = if n.z < 0. {
                        x
                    } else if n.z > 0. {
                        2. * width - x
                    } else if n.x < 0. {
                        2. - z
                    } else {
                        z
                    };
                    [u * 0.5, -y * 0.5]
                };
                for (uv, want) in tiled_uv(v).into_iter().zip(expected) {
                    assert!((uv - want).abs() <= 1. / 64.);
                }
            }
        }
    }
}
#[test]
fn flow_texture_phase_survives_light_splits_along_both_wall_axes() {
    for split in [false, true] {
        let mut grid = columns();
        for (x, column) in grid[..2].iter_mut().enumerate() {
            for y in 0..2 {
                let mut water = span(y, y + 1, 2);
                if split {
                    water.light |= (2 * x as u16 + y as u16) << 12;
                }
                column.spans.push(water);
            }
        }
        let mesh = mesh_columns(
            TileKey {
                x: -1,
                z: -1,
                level: 0,
            },
            &grid,
            &FxHashSet::default(),
            None,
            material,
        );
        // A single repeat on the north and south walls, merged or split at
        // x=1 and y=1. Check both windings after fixed-point UV conversion.
        let mut walls = 0;
        for q in mesh.translucent.as_chunks::<4>().0 {
            if normal(q).z == 0. {
                continue;
            }
            walls += 1;
            for vertex in q {
                let [x, y, z] = vertex.pos;
                let [u, v] = tiled_uv(vertex);
                assert_eq!(u, if z == 0. { x * 0.5 } else { 1. - x * 0.5 });
                assert!((v - (1. - y * 0.5)).abs() <= 1. / 64.);
            }
        }
        assert_eq!(walls, if split { 16 } else { 4 });
    }
}
#[test]
fn coarse_edge_clips_separate_fine_neighbor_heights() {
    let mut columns = columns();
    for column in &mut columns {
        column.spans = vec![span(0, 16, 1)].into();
    }
    let key = TileKey {
        x: -1,
        z: -1,
        level: 1,
    };
    let mut neighbors: [Vec<EdgeColumn<'_>>; 4] = std::array::from_fn(|_| {
        vec![EdgeColumn {
            start: 0,
            end: 32,
            spans: columns[0].spans.as_slice(),
            unknown: false,
        }]
    });
    // One fine column is lower than both the coarse cell and its sibling.
    // Sampling only the first neighbor would incorrectly hide this wall.
    let low = Column {
        surface: None,
        spans: vec![span(0, 8, 1)].into(),
    };
    neighbors[0] = vec![
        EdgeColumn {
            start: 0,
            end: 1,
            spans: columns[0].spans.as_slice(),
            unknown: false,
        },
        EdgeColumn {
            start: 1,
            end: 2,
            spans: low.spans.as_slice(),
            unknown: false,
        },
        EdgeColumn {
            start: 2,
            end: 32,
            spans: columns[0].spans.as_slice(),
            unknown: false,
        },
    ];
    let columns: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
    let mesh = mesh_columns_with_edges::<()>(
        key,
        &columns,
        &FxHashSet::default(),
        None,
        &neighbors,
        &[],
        material,
    );
    let walls: Vec<_> = mesh
        .solid
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|quad| normal(quad).x < 0.0)
        .collect();
    assert_eq!(walls.len(), 1);
    let wall = walls[0];
    assert!(wall.iter().all(|v| v.pos[0] == 0.0
        && (1.0..=2.0).contains(&v.pos[2])
        && (8.0..=16.0).contains(&v.pos[1])));
    assert_eq!(normal(wall).length(), 8.0);
}
#[test]
fn tile_halo_culls_shared_walls_but_keeps_steps_and_gaps() {
    let mut columns = columns();
    for column in &mut columns {
        column.spans = vec![span(0, 16, 1)].into();
    }
    let mut neighbors = columns[..4 * CELLS].to_vec();
    let key = TileKey {
        x: 0,
        z: 0,
        level: 0,
    };
    let covered = FxHashSet::default();
    let mesh = mesh_columns_with_neighbors(key, &columns, &covered, None, &neighbors, material);
    assert_eq!(
        mesh.solid.len(),
        2 * 4,
        "only the top and real bottom remain"
    );
    assert!(
        mesh.solid
            .as_chunks::<4>()
            .0
            .iter()
            .all(|q| normal(q).y != 0.0)
    );

    for column in &mut neighbors[CELLS..2 * CELLS] {
        column.spans = vec![span(0, 8, 1)].into();
    }
    for column in &mut neighbors[..CELLS] {
        column.spans = vec![span(0, 3, 1), span(7, 16, 1)].into();
    }
    let mesh = mesh_columns_with_neighbors(key, &columns, &covered, None, &neighbors, material);
    assert_eq!(mesh.solid.len(), 4 * 4);
    let sides: Vec<_> = mesh
        .solid
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|q| normal(q).y == 0.0)
        .collect();
    assert_eq!(sides.len(), 2);
    for q in sides {
        let min = q.iter().map(|v| v.pos[1]).fold(f32::INFINITY, f32::min);
        let max = q.iter().map(|v| v.pos[1]).fold(f32::NEG_INFINITY, f32::max);
        if normal(q).x > 0.0 {
            assert_eq!((min, max), (8.0, 16.0));
        } else {
            assert!(normal(q).x < 0.0);
            assert_eq!((min, max), (3.0, 7.0));
        }
    }
}
#[test]
fn negative_parent_clips_chunks_without_internal_piece_walls() {
    let mut columns = columns();
    for column in &mut columns {
        column.spans = vec![span(10, 12, 1)].into()
    }
    let key = TileKey {
        x: -1,
        z: -1,
        level: 5,
    };
    let [ox, _, oz] = key.origin();
    let mut covered = FxHashSet::default();
    covered.insert((ox.div_euclid(16), oz.div_euclid(16)));
    let mesh = mesh_columns(
        key,
        &columns,
        &covered,
        Some([ox, oz, ox + 16, oz + 16]),
        material,
    );
    assert!(mesh.solid.as_chunks::<4>().0.iter().all(|q| {
        if normal(q).y == 0.0 {
            return true;
        }
        let center = q
            .iter()
            .map(|v| glam::Vec3::from(v.pos))
            .sum::<glam::Vec3>()
            / 4.0;
        !(center.x < 16.0 && center.z < 16.0)
    }));
    let cuts: Vec<_> = mesh
        .solid
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|q| {
            (q.iter().all(|v| v.pos[0] == 16.0) && normal(q).x < 0.0)
                || (q.iter().all(|v| v.pos[2] == 16.0) && normal(q).z < 0.0)
        })
        .collect();
    assert_eq!(cuts.len(), 2);
    assert!(
        cuts.iter()
            .all(|q| q.iter().all(|v| (10.0..=12.0).contains(&v.pos[1]))),
        "cut faces keep finite voxel bounds"
    );
}
