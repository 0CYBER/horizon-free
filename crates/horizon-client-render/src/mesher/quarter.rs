// Compact CTM quarter-face subdivision, bilinear interpolation, and cardinal face shading.

/// The cuts of a `ctm_compact` face, in quad parameters, without allocating: the first `.1`
/// of `.0`.
struct Cuts([f32; 4], usize);
impl std::ops::Deref for Cuts {
    type Target = [f32];
    fn deref(&self) -> &[f32] {
        &self.0[..self.1]
    }
}
/// Where a quad's edge from corner 0 to corner `to` (1 for `s`, 3 for `t`) crosses the sprite's
/// middle line, the line its quarters meet on; `None` for an edge that stays on one side (a
/// slab's side).
fn crossing(c: &[(TerrainVertex, [f32; 2]); 4], to: usize) -> Option<f32> {
    let (a, b) = (c[0].1, c[to].1);
    // The UV the edge runs along.
    let k = usize::from((b[1] - a[1]).abs() > (b[0] - a[0]).abs());
    let at = (0.5 - a[k]) / (b[k] - a[k]);
    (at > 0.0 && at < 1.0).then_some(at)
}
/// The cuts of a `ctm_compact` face, the same along `s` and `t`: both edges' crossings. Pieces
/// on the quad's 0-2 diagonal are then square, so their own triangles lie on the quad's and a
/// split face shades exactly like the whole one; the others lie on one side of it.
fn cuts(c: &[(TerrainVertex, [f32; 2]); 4]) -> Cuts {
    let mut out = Cuts([0.0; 4], 1);
    let (mut s, mut t) = (crossing(c, 1), crossing(c, 3));
    if s > t {
        std::mem::swap(&mut s, &mut t);
    }
    for at in [s, t].into_iter().flatten().chain([1.0]) {
        if out.0[out.1 - 1] < at {
            out.0[out.1] = at;
            out.1 += 1;
        }
    }
    out
}
/// Tile `t` as drawn over a face whose own sprite is `own`, in the face's pass
/// (`own_translucent`): CTM picks a texture, not a render layer (OptiFine draws a tile in the
/// block's). The tile's texels only drop the alpha test when all are opaque. A Conquest grass
/// blade tile with 7 partly clear texels of 1024 blended, and wrote the depth of its clear
/// rectangle, which Bliss fogs. `<skip>` and `<default>` are the face's own sprite.
fn in_face_pass(t: TileLayer, own: TileLayer, own_translucent: bool) -> TileLayer {
    match t {
        TileLayer::Layer { layer, opaque, .. } => TileLayer::Layer {
            layer,
            translucent: own_translucent,
            opaque,
        },
        TileLayer::Skip | TileLayer::Default => own,
    }
}
/// The UV a vanilla cube's face gives the block-local point `p` (`BlockElement`'s default UVs),
/// in sprite units: up is north on the top face, south on the bottom one, and up on the sides.
fn standard_uv(facing: horizon_assets::model::Direction, [x, y, z]: [f32; 3]) -> [f32; 2] {
    use horizon_assets::model::Direction as D;
    match facing {
        D::Down => [x, 1.0 - z],
        D::Up => [x, z],
        D::North => [1.0 - x, 1.0 - y],
        D::South => [x, 1.0 - y],
        D::West => [z, 1.0 - y],
        D::East => [1.0 - z, 1.0 - y],
    }
}
/// The quarter of the sprite (top-left, top-right, bottom-left, bottom-right) a piece of a
/// quad lies in, by its UV centre (v grows downward).
fn quarter_of(piece: &[(TerrainVertex, [f32; 2]); 4]) -> usize {
    let [u, v] = [0, 1].map(|k| piece.iter().map(|c| c.1[k]).sum::<f32>() / 4.0);
    usize::from(v >= 0.5) * 2 + usize::from(u >= 0.5)
}
/// The vertex at `(s, t)` across a quad's corners (`s` from corner 0 to 1, `t` from 0 to 3),
/// with its UV in sprite units: a quarter of a `ctm_compact` face. Blended within the quad's
/// two triangles (0-1-2 and 0-2-3), as the GPU blends the whole quad, so a split face shades
/// like an unsplit one.
fn bilinear(c: &[(TerrainVertex, [f32; 2]); 4], s: f32, t: f32) -> (TerrainVertex, [f32; 2]) {
    let w = bilinear_weights(s, t);
    let mix = |f: &dyn Fn(&(TerrainVertex, [f32; 2])) -> f32| {
        (0..4).map(|i| w[i] * f(&c[i])).sum::<f32>()
    };
    // Packed bytes (colour, light) blend one by one.
    let bytes = |field: fn(&TerrainVertex) -> u32, count: u32| {
        (0..count)
            .map(|k| {
                crate::fast_round::round_f32_to_u32(mix(&|c| (field(&c.0) >> (8 * k) & 255) as f32))
                    << (8 * k)
            })
            .sum::<u32>()
    };
    let color = bytes(|v| v.color, 4);
    let light = bytes(|v| u32::from(v.light), 2) as u16;
    let pos = [0, 1, 2].map(|k| mix(&|c| c.0.pos[k]));
    let uv = [0, 1].map(|k| mix(&|c| c.1[k]));
    (TerrainVertex::new(pos, uv, 0, color, light), uv)
}
/// Each corner's weight at `(s, t)` of a quad, on the triangle of its 0-2 diagonal the point is
/// on, as the quad's triangles interpolate it.
fn bilinear_weights(s: f32, t: f32) -> [f32; 4] {
    if s >= t {
        [1.0 - s, s - t, t, 0.0]
    } else {
        [1.0 - t, 0.0, s, t - s]
    }
}
/// Vanilla's directional shade of a face pointing `face`, under Nether shading or not.
pub(crate) fn cardinal_shade(nether: bool, face: ModelDirection) -> f32 {
    lighting::cardinal(nether, face)
}

#[cfg(test)]
mod quarter_tests {
    use super::*;

    fn corner(pos: [f32; 3], uv: [f32; 2], red: u32, light: u16) -> (TerrainVertex, [f32; 2]) {
        (TerrainVertex::new(pos, uv, 0, 0xFF00_0000 | red, light), uv)
    }

    #[test]
    fn quarters_blend_the_corners_by_triangle() {
        // Only corner 2 is lit: the GPU's triangles (0-1-2, 0-2-3) put half of it in the
        // middle, where a bilinear blend would put a quarter and the other diagonal none.
        let c = [
            corner([0.0, 0.0, 0.0], [0.0, 0.0], 0, 0),
            corner([1.0, 0.0, 0.0], [1.0, 0.0], 0, 0),
            corner([1.0, 1.0, 0.0], [1.0, 1.0], 200, 0x2010),
            corner([0.0, 1.0, 0.0], [0.0, 1.0], 0, 0),
        ];
        let (centre, uv) = bilinear(&c, 0.5, 0.5);
        assert_eq!(centre.pos, [0.5, 0.5, 0.0]);
        assert_eq!(uv, [0.5, 0.5]);
        assert_eq!(centre.color, 0xFF00_0000 | 100);
        assert_eq!(centre.light, 0x1008, "sky and block light blend apart");
        // Off the diagonal, on the 0-1-2 triangle: corner 2 weighs t.
        assert_eq!(bilinear(&c, 0.75, 0.25).0.color & 255, 50);
        assert_eq!(bilinear(&c, 0.5, 0.0).0.pos, [0.5, 0.0, 0.0]);
    }

    #[test]
    fn compact_faces_cut_where_the_sprite_does() {
        // A full face: cut in the middle both ways.
        let full = [
            corner([0.0, 1.0, 0.0], [0.0, 0.0], 0, 0),
            corner([1.0, 1.0, 0.0], [1.0, 0.0], 0, 0),
            corner([1.0, 0.0, 0.0], [1.0, 1.0], 0, 0),
            corner([0.0, 0.0, 0.0], [0.0, 1.0], 0, 0),
        ];
        assert_eq!(*cuts(&full), [0.0, 0.5, 1.0]);
        // A dirt path's side, v from 1/16: the sprite's middle is 7/15 of the way down; both
        // directions are cut there and at the middle of u.
        let mut path = full;
        path[0].1 = [0.0, 1.0 / 16.0];
        path[1].1 = [1.0, 1.0 / 16.0];
        assert_eq!(
            *cuts(&path),
            [0.0, (0.5 - 1.0 / 16.0) / (15.0 / 16.0), 0.5, 1.0]
        );
        // A slab's lower side (v 0.5..1) crosses the middle only along u.
        let mut slab = full;
        slab[0].1 = [0.0, 0.5];
        slab[1].1 = [1.0, 0.5];
        assert_eq!(crossing(&slab, 3), None);
        assert_eq!(*cuts(&slab), [0.0, 0.5, 1.0]);
        // Quarters by UV centre: top-left, top-right, bottom-left, bottom-right.
        let piece = |s0: f32, t0: f32| {
            [
                (s0, t0),
                (s0 + 0.5, t0),
                (s0 + 0.5, t0 + 0.5),
                (s0, t0 + 0.5),
            ]
            .map(|(s, t)| bilinear(&full, s, t))
        };
        assert_eq!(
            [
                piece(0.0, 0.0),
                piece(0.5, 0.0),
                piece(0.0, 0.5),
                piece(0.5, 0.5)
            ]
            .map(|p| quarter_of(&p)),
            [0, 1, 2, 3]
        );
    }

    #[test]
    fn a_tile_draws_in_its_faces_pass() {
        // Conquest's grass blade tile: a few partly clear texels, over an opaque face.
        let blade = TileLayer::Layer {
            layer: 5,
            translucent: true,
            opaque: false,
        };
        let face = |translucent| TileLayer::Layer {
            layer: 1,
            translucent,
            opaque: !translucent,
        };
        let cut = TileLayer::Layer {
            layer: 5,
            translucent: false,
            opaque: false,
        };
        assert_eq!(in_face_pass(blade, face(false), false), cut);
        // Over stained glass the tile blends, as the face does.
        let blend = TileLayer::Layer {
            layer: 5,
            translucent: true,
            opaque: false,
        };
        assert_eq!(in_face_pass(blade, face(true), true), blend);
        assert_eq!(
            in_face_pass(TileLayer::Default, face(false), false),
            face(false)
        );
    }

    #[test]
    fn overlays_take_the_cubes_own_uvs() {
        use horizon_assets::model::Direction as D;
        // A top face: the north-west corner is the sprite's top-left, so a tile's top edge is
        // north whatever the model's turn.
        assert_eq!(standard_uv(D::Up, [0.0, 1.0, 0.0]), [0.0, 0.0]);
        assert_eq!(standard_uv(D::Up, [1.0, 1.0, 1.0]), [1.0, 1.0]);
        // A north face seen from the north: its top-left is the east top corner.
        assert_eq!(standard_uv(D::North, [1.0, 1.0, 0.0]), [0.0, 0.0]);
        assert_eq!(standard_uv(D::East, [1.0, 0.0, 1.0]), [0.0, 1.0]);
        assert_eq!(standard_uv(D::Down, [0.0, 0.0, 1.0]), [0.0, 0.0]);
    }

    #[test]
    fn note_sprite_layer_dedups_consecutive_and_nonconsecutive_layers() {
        let mut mesh = SectionMesh::default();
        mesh.note_sprite_layer(7);
        mesh.note_sprite_layer(7);
        mesh.note_sprite_layer(7 | OPAQUE_LAYER);
        mesh.note_sprite_layer(3 | OPAQUE_LAYER);
        mesh.note_sprite_layer(3);
        mesh.note_sprite_layer(7);
        mesh.note_sprite_layer(12);
        assert_eq!(mesh.sprite_layers, [7, 3, 12]);
    }

    fn terrain_quad([x, y, z]: [f32; 3], layer: u16, color: u32) -> [TerrainVertex; 4] {
        let vertex = |x, z, uv| TerrainVertex {
            pos: [x, y, z],
            uv,
            layer,
            light: 0xF000,
            color,
        };
        [
            vertex(x, z, [0, 0]),
            vertex(x + 1.0, z, [32768, 0]),
            vertex(x + 1.0, z + 1.0, [32768, 32768]),
            vertex(x, z + 1.0, [0, 32768]),
        ]
    }

    #[test]
    fn greedy_merge_solid_merges_coplanar_opaque_and_preserves_overlay_pairs() {
        let make_quad = |x, z, layer, color| terrain_quad([x, 1.0, z], layer, color);
        // Two adjacent opaque faces merge into a single 1x2 (u=z, w=x) greedy quad.
        let mut mesh = SectionMesh::default();
        mesh.solid
            .extend_from_slice(&make_quad(0.0, 0.0, OPAQUE_LAYER | 1, 0xFFFF_FFFF));
        mesh.solid
            .extend_from_slice(&make_quad(1.0, 0.0, OPAQUE_LAYER | 1, 0xFFFF_FFFF));
        mesh.solid_tints
            .extend_from_slice(&[packed::WHITE, packed::WHITE]);
        mesh.greedy_merge_solid();
        assert_eq!(mesh.solid.len(), 4);
        assert_eq!(mesh.solid_greedy, [[1, 2]]);

        // A coplanar non-opaque overlay on cell (0, 0) prevents both base quads at (0, 0)
        // from merging so grass-side overlays stay bit-identical 1x1.
        let mut overlay = SectionMesh::default();
        overlay
            .solid
            .extend_from_slice(&make_quad(0.0, 0.0, OPAQUE_LAYER | 1, 0xFFFF_FFFF));
        overlay
            .solid
            .extend_from_slice(&make_quad(0.0, 0.0, 2, 0xFF7F_BF55));
        overlay
            .solid
            .extend_from_slice(&make_quad(1.0, 0.0, OPAQUE_LAYER | 1, 0xFFFF_FFFF));
        overlay
            .solid
            .extend_from_slice(&make_quad(2.0, 0.0, OPAQUE_LAYER | 1, 0xFFFF_FFFF));
        overlay.solid_tints.extend_from_slice(&[packed::WHITE; 4]);
        overlay.greedy_merge_solid();
        // Cells (1, 0) and (2, 0) merge into 1 quad; (0, 0) base + overlay stay 2 separate 1x1 quads.
        assert_eq!(overlay.solid.len(), 3 * 4);
        assert_eq!(overlay.solid_greedy, [[1, 1], [1, 1], [1, 2]]);
    }

    #[test]
    fn greedy_merge_min_area_prevents_narrow_vram_regression_and_merges_2x2() {
        let make_quad = |x, y, z, layer| terrain_quad([x, y, z], layer, 0xFFFF_FFFF);
        let add_checkerboard_background = |mesh: &mut SectionMesh| {
            for x in 0..8 {
                for z in 0..8 {
                    if (x + z) % 2 == 0 {
                        mesh.solid.extend_from_slice(&make_quad(
                            x as f32,
                            1.0,
                            z as f32,
                            OPAQUE_LAYER | 1,
                        ));
                        mesh.solid_tints.push(packed::WHITE);
                    }
                }
            }
        };
        let pack_narrow = |mesh: &SectionMesh| {
            let mut layout = Vec::new();
            packed::layout_into_with_greedy(
                &mesh.solid,
                &mesh.solid_tints,
                &mesh.solid_greedy,
                &mut layout,
            );
            let quads = mesh.solid.len() / 4;
            let ok = narrow::narrow(&mut layout, quads, &[]);
            (ok, layout)
        };

        // 32 non-merging cube faces + 8 disconnected 1x2 pairs (48 quads).
        // Under narrow packing, keeping the 1x2 pairs unmerged avoids spilling them to
        // 36-byte indirect RECT|GREEDY records and uses fewer bytes.
        let mut pairs_unmerged = SectionMesh::default();
        add_checkerboard_background(&mut pairs_unmerged);
        for i in 0..8 {
            let x = ((i % 4) * 3) as f32;
            let z = ((i / 4) * 3) as f32;
            pairs_unmerged
                .solid
                .extend_from_slice(&make_quad(x, 2.0, z, OPAQUE_LAYER | 2));
            pairs_unmerged
                .solid
                .extend_from_slice(&make_quad(x + 1.0, 2.0, z, OPAQUE_LAYER | 2));
            pairs_unmerged
                .solid_tints
                .extend_from_slice(&[packed::WHITE; 2]);
        }
        let mut pairs_eager = SectionMesh {
            solid: pairs_unmerged.solid.clone(),
            solid_tints: pairs_unmerged.solid_tints.clone(),
            ..Default::default()
        };

        pairs_unmerged.greedy_merge_solid_inner(true);
        assert_eq!(pairs_unmerged.solid.len() / 4, 48);
        assert!(pairs_unmerged.solid_greedy.is_empty());

        pairs_eager.greedy_merge_solid_inner(false);
        assert_eq!(pairs_eager.solid.len() / 4, 40);

        let (unmerged_ok, unmerged_packed) = pack_narrow(&pairs_unmerged);
        let (eager_ok, eager_packed) = pack_narrow(&pairs_eager);
        assert!(unmerged_ok && eager_ok);
        assert!(
            unmerged_packed.len() < eager_packed.len(),
            "expected narrow_mode=true ({} slots) < narrow_mode=false ({} slots)",
            unmerged_packed.len(),
            eager_packed.len(),
        );

        // 32 non-merging cube faces + 8 disconnected 2x2 patches (64 quads).
        // Under narrow_mode = true, every 2x2 patch merges into 1 RECT|GREEDY quad and
        // strictly reduces both quad count and narrow packed size.
        let mut patches = SectionMesh::default();
        add_checkerboard_background(&mut patches);
        for i in 0..8 {
            let x0 = ((i % 4) * 3) as f32;
            let z0 = ((i / 4) * 3) as f32;
            for dx in 0..2 {
                for dz in 0..2 {
                    patches.solid.extend_from_slice(&make_quad(
                        x0 + dx as f32,
                        2.0,
                        z0 + dz as f32,
                        OPAQUE_LAYER | 2,
                    ));
                    patches.solid_tints.push(packed::WHITE);
                }
            }
        }
        let (base_ok, base_packed) = pack_narrow(&patches);
        patches.greedy_merge_solid_inner(true);
        assert_eq!(patches.solid.len() / 4, 40);
        assert_eq!(
            patches
                .solid_greedy
                .iter()
                .filter(|&&d| d == [2, 2])
                .count(),
            8
        );
        let (merged_ok, merged_packed) = pack_narrow(&patches);
        assert!(base_ok && merged_ok);
        assert!(
            merged_packed.len() < base_packed.len(),
            "expected merged 2x2 ({} slots) < unmerged ({} slots)",
            merged_packed.len(),
            base_packed.len(),
        );
        let greedy_records = (0..40)
            .filter(|&q| {
                let (w, _) = narrow::wide_record(&merged_packed, q, false);
                w[5] & (packed::RECT | packed::GREEDY) == (packed::RECT | packed::GREEDY)
            })
            .count();
        assert_eq!(greedy_records, 8);

        // 16 disconnected 1x2 pairs with no unmerged cube faces (32 quads -> 16 merged):
        // narrow would lose to wide even with pairs unmerged, so narrow_mode = true still
        // commits the pairs instead of regressing to unmerged narrow + palette overhead.
        let mut wide_pairs = SectionMesh::default();
        for i in 0..16 {
            let x = ((i % 4) * 3) as f32;
            let z = ((i / 4) * 3) as f32;
            wide_pairs
                .solid
                .extend_from_slice(&make_quad(x, 2.0, z, OPAQUE_LAYER | 2));
            wide_pairs
                .solid
                .extend_from_slice(&make_quad(x + 1.0, 2.0, z, OPAQUE_LAYER | 2));
            wide_pairs
                .solid_tints
                .extend_from_slice(&[packed::WHITE; 2]);
        }
        wide_pairs.greedy_merge_solid_inner(true);
        assert_eq!(wide_pairs.solid.len() / 4, 16);
        let (wide_narrow_ok, wide_packed) = pack_narrow(&wide_pairs);
        assert!(!wide_narrow_ok);
        assert_eq!(wide_packed.len(), 16);
    }

    #[test]
    fn greedy_merge_handles_both_overlay_orders_and_preserves_adjacent_strips() {
        let make_quad = |x, z, layer, color| terrain_quad([x, 1.0, z], layer, color);

        // Overlay emitted BEFORE base must exclude cell (0, 0) identically to base-before-overlay.
        for overlay_first in [false, true] {
            let mut mesh = SectionMesh::default();
            if overlay_first {
                mesh.solid
                    .extend_from_slice(&make_quad(0.0, 0.0, 2, 0xFF7F_BF55));
                mesh.solid
                    .extend_from_slice(&make_quad(0.0, 0.0, OPAQUE_LAYER | 1, 0xFFFF_FFFF));
            } else {
                mesh.solid
                    .extend_from_slice(&make_quad(0.0, 0.0, OPAQUE_LAYER | 1, 0xFFFF_FFFF));
                mesh.solid
                    .extend_from_slice(&make_quad(0.0, 0.0, 2, 0xFF7F_BF55));
            }
            mesh.solid
                .extend_from_slice(&make_quad(1.0, 0.0, OPAQUE_LAYER | 1, 0xFFFF_FFFF));
            mesh.solid
                .extend_from_slice(&make_quad(2.0, 0.0, OPAQUE_LAYER | 1, 0xFFFF_FFFF));
            mesh.solid_tints.extend_from_slice(&[packed::WHITE; 4]);
            mesh.greedy_merge_solid();
            assert_eq!(mesh.solid.len() / 4, 3, "overlay_first={overlay_first}");
            assert_eq!(
                mesh.solid_greedy,
                [[1, 1], [1, 1], [1, 2]],
                "overlay_first={overlay_first}"
            );
        }

        // For plane y = 1 (axis = 1), u = z and w = x.
        // Cell (u=0, w=0) forms a 2x1 horizontal candidate with (u=1, w=0) that is deferred
        // under narrow_mode = true. Only (u=0, w=0) is retired, leaving (u=1, w=0) free to
        // merge with (u=1, w=1..4) into a 1x4 vertical strip (which then invalidates the
        // deferred pair).
        let mut strip = SectionMesh::default();
        for (x, z) in [(0.0, 0.0), (0.0, 1.0), (1.0, 1.0), (2.0, 1.0), (3.0, 1.0)] {
            strip
                .solid
                .extend_from_slice(&make_quad(x, z, OPAQUE_LAYER | 1, 0xFFFF_FFFF));
            strip.solid_tints.push(packed::WHITE);
        }
        strip.greedy_merge_solid_inner(true);
        assert_eq!(strip.solid.len() / 4, 2);
        assert_eq!(strip.solid_greedy, [[1, 1], [1, 4]]);
    }
}
