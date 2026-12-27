use super::*;
#[test]
fn fallback_mesh_leaves_exactly_the_fine_tiles_footprints_empty() {
    let parent = TileKey {
        x: -1,
        z: -1,
        level: 5,
    };
    // Smaller than one coarse cell, away from the parent's outer edges.
    let fine = TileKey {
        x: -17,
        z: -17,
        level: 0,
    };
    let columns = vec![
        Column {
            surface: None,
            spans: vec![Span {
                min: 0,
                max: 8,
                state: BlockStateId(1),
                biome: 0,
                light: 240,
            }]
            .into()
        };
        256
    ];
    let columns: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
    let mesh = mesh_columns_with_edges::<()>(
        parent,
        &columns,
        &FxHashSet::default(),
        None,
        &[Vec::new(), Vec::new(), Vec::new(), Vec::new()],
        &[fine],
        |_, _, _| Material {
            leaf: None,
            faces: [
                Some(Paint {
                    layer: 1,
                    light: 240,
                    color: u32::MAX,
                    translucent: false,
                    look: (),
                }),
                None,
            ],
            fluid: 0,
            water_amount: 0,
            opaque: true,
        },
    );
    let [ox, _, oz] = parent.origin();
    let [fx, _, fz] = fine.origin();
    let mut area = 0.0;
    for quad in mesh.solid.as_chunks::<4>().0 {
        if !quad.iter().all(|v| v.pos[1] == 8.0) {
            continue;
        }
        let a = glam::Vec3::from(quad[0].pos);
        let b = glam::Vec3::from(quad[1].pos);
        let c = glam::Vec3::from(quad[2].pos);
        let normal = (b - a).cross(c - a);
        area += normal.y;
        let min_x = quad.iter().map(|v| v.pos[0]).fold(f32::INFINITY, f32::min) + ox as f32;
        let max_x = quad
            .iter()
            .map(|v| v.pos[0])
            .fold(f32::NEG_INFINITY, f32::max)
            + ox as f32;
        let min_z = quad.iter().map(|v| v.pos[2]).fold(f32::INFINITY, f32::min) + oz as f32;
        let max_z = quad
            .iter()
            .map(|v| v.pos[2])
            .fold(f32::NEG_INFINITY, f32::max)
            + oz as f32;
        assert!(
            !(min_x < (fx + 16) as f32
                && max_x > fx as f32
                && min_z < (fz + 16) as f32
                && max_z > fz as f32)
        );
    }
    assert_eq!(area, (parent.size() * parent.size() - 256) as f32);
}
/// A neighbour that is still to come draws no wall against it; an empty
/// one (out of range) does.
#[test]
fn unknown_neighbor_leaves_its_side_out() {
    let key = TileKey {
        x: 0,
        z: 0,
        level: 0,
    };
    let columns = vec![
        Column {
            surface: None,
            spans: vec![Span {
                min: 0,
                max: 8,
                state: BlockStateId(1),
                biome: 0,
                light: 240,
            }]
            .into()
        };
        256
    ];
    let columns: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
    let empty = Column::default();
    let east_quads = |unknown: bool| {
        let edge = EdgeColumn {
            start: 0,
            end: 16,
            spans: empty.spans.as_slice(),
            unknown,
        };
        let neighbors = [Vec::new(), vec![edge], Vec::new(), Vec::new()];
        let mesh = mesh_columns_with_edges::<()>(
            key,
            &columns,
            &FxHashSet::default(),
            None,
            &neighbors,
            &[],
            |_, _, _| Material {
                leaf: None,
                faces: [
                    Some(Paint {
                        layer: 1,
                        light: 240,
                        color: u32::MAX,
                        translucent: false,
                        look: (),
                    }),
                    None,
                ],
                fluid: 0,
                water_amount: 0,
                opaque: true,
            },
        );
        mesh.solid
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|quad| quad.iter().all(|v| v.pos[0] == 16.0))
            .count()
    };
    assert!(east_quads(false) > 0, "a wall faces the empty neighbour");
    assert_eq!(east_quads(true), 0, "none faces the unknown one");
}
