use super::*;

#[cfg(test)]
mod cull_back_tests {
    use super::{CULL_BACK, SHADED_CULL_W, cull_back};
    /// #15322: a shaded `entitySolid` quad keeps its normal and culls; a baked one has
    /// no normal and only culls.
    #[test]
    fn cull_back_keeps_a_shaded_normal() {
        assert_eq!(cull_back([0; 4]), CULL_BACK);
        assert_eq!(cull_back([0, 127, 0, 127]), [0, 127, 0, SHADED_CULL_W]);
    }
}
#[cfg(test)]
mod vertex_tests {
    use super::TerrainVertex;

    #[test]
    fn baked_face_keeps_shape_bounds_and_fixed_point_uvs() {
        use crate::models::catalog::BakedFace;
        use horizon_assets::{
            bake::ModelQuad,
            model::{Direction, Material},
        };

        let face = BakedFace::new(
            ModelQuad {
                positions: [
                    [-0.25, 0.5, 0.125],
                    [-0.25, 0.5, 0.875],
                    [0.625, 0.5, 0.875],
                    [0.625, 0.5, 0.125],
                ],
                uv: [
                    [-0.25, f32::NAN],
                    [1.0 / 65536.0, 3.0 / 65536.0],
                    [1.5, 2.0],
                    [f32::INFINITY, f32::NEG_INFINITY],
                ],
                facing: Direction::Up,
                cull: None,
                material: Material {
                    sprite: "test:face".into(),
                    force_translucent: false,
                },
                tint_index: -1,
                shade_direction_override: None,
                light_emission: 0,
                light: [0; 2],
                color: None,
                ambient_occlusion: None,
                render_type: None,
                shade: true,
            },
            0,
            true,
            false,
            None,
        );
        // Literal expectations: axis-ordered extrema and complements, plus
        // clamping and half-step rounding in 1/32768 UV units.
        let bounds: [f32; 12] = [
            0.5, 0.5, 0.125, 0.875, -0.25, 0.625, 0.5, 0.5, 0.875, 0.125, 1.25, 0.375,
        ];
        assert_eq!(
            face.shape.bounds.map(f32::to_bits),
            bounds.map(f32::to_bits)
        );
        assert!(face.shape.partial);
        assert!(!face.shape.cubic(false));
        assert!(face.shape.cubic(true));
        assert_eq!(face.uv_fixed, [[0, 0], [1, 2], [49152, 65535], [65535, 0]]);
    }

    #[test]
    fn model_uvs_pack_exactly() {
        for i in 0..=32 {
            let u = i as f32 / 32.0;
            let v = TerrainVertex::new([0.0; 3], [u, 1.0 - u], 0, 0, 0);
            assert_eq!(v.uv(), [u, 1.0 - u]);
        }
    }
    #[test]
    fn uv_rounding_matches_f32_round() {
        let reference = |v: f32| v.round().clamp(0.0, f32::from(u16::MAX)) as u16;
        let mut values = vec![
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -0.0,
            0.5,
            1.5,
            65534.5,
            1e9,
        ];
        for bits in (0..u32::MAX).step_by(9973) {
            values.push(f32::from_bits(bits));
        }
        for i in 0..=140_000 {
            values.push(i as f32 * 0.5 - 2.0);
            values.push(i as f32 * 0.5 - 2.0 + f32::EPSILON);
        }
        for v in values {
            assert_eq!(super::round_to_u16(v), reference(v), "{v:e}");
        }
    }
    #[test]
    fn other_uvs_round_within_a_step() {
        // A flowing fluid's rotated UV.
        let uv = [0.5 + 0.25 * 0.3f32.sin(), 0.5 - 0.25 * 0.3f32.cos()];
        let packed = TerrainVertex::new([0.0; 3], uv, 0, 0, 0).uv();
        for (a, b) in packed.iter().zip(uv) {
            assert!((a - b).abs() <= 0.5 / 32768.0, "{a} {b}");
        }
    }
    #[test]
    fn emission_keeps_the_colour_and_the_other_bits() {
        use super::{INCANDESCENT, LOW, VERY_BRIGHT, WHOLE, as_fluid, emitting, giving_off};
        let rgb = super::pack_rgb([0x12, 0x34, 0x56]);
        assert_eq!(emitting(rgb, 0), rgb);
        assert_eq!(giving_off(rgb, 0), rgb);
        assert_eq!(giving_off(emitting(rgb, INCANDESCENT), 14), 0x1D56_3412);
        assert_eq!(giving_off(emitting(rgb, VERY_BRIGHT), 15), 0x0B56_3412);
        assert_eq!(giving_off(emitting(rgb, LOW | WHOLE), 3), 0xCA56_3412);
        assert_eq!(emitting(rgb, WHOLE), rgb);
        // A light level without a tier: a glow lichen's.
        assert_eq!(giving_off(rgb, 7), 0x8F56_3412);
        let lava = as_fluid(giving_off(emitting(rgb, INCANDESCENT | WHOLE), 15));
        assert_eq!(lava, 0x0156_3412);
        assert_eq!(giving_off(emitting(lava, LOW), 3), 0xCE56_3412);
    }
    /// A `shaders/` pack gets main's bytes from before 6c: `emitting`'s alone off a fluid, and
    /// main's `fluid_face` on one (8 plus the face in the high nibble), whatever level and fluid
    /// flag 6c put in.
    #[test]
    fn a_shaders_format_pack_gets_mains_bytes() {
        use super::{INCANDESCENT, as_fluid, emitting, for_shaders_format, giving_off};
        let rgb = super::pack_rgb([0x12, 0x34, 0x56]);
        for level in [0, 3, 14, 15] {
            let lit = giving_off(emitting(rgb, INCANDESCENT), level);
            for color in [lit, as_fluid(lit)] {
                assert_eq!(for_shaders_format(color, None), 0xFD56_3412);
                // Main's `fluid_faces_keep_the_colour_and_the_emission`.
                assert_eq!(for_shaders_format(color, Some(0)), 0x8D56_3412);
                assert_eq!(for_shaders_format(color, Some(5)), 0xDD56_3412);
                assert_eq!(for_shaders_format(color, Some(1)), 0x9D56_3412);
            }
        }
        assert_eq!(for_shaders_format(rgb, None), rgb);
    }
    #[test]
    fn light_sources_shine_by_kind_not_light_level() {
        use super::{BRIGHT, INCANDESCENT, LOW, WHOLE, hdr_tier};
        assert_eq!(hdr_tier("glowstone", 15), BRIGHT);
        // A candle's flame is a particle: the block keeps only its wick.
        assert_eq!(hdr_tier("torch", 14), INCANDESCENT);
        assert_eq!(hdr_tier("red_candle", 3), LOW);
        assert_eq!(hdr_tier("glow_lichen", 7), 0);
        assert_eq!(hdr_tier("stone", 0), 0);
        assert_eq!(hdr_tier("ochre_froglight", 15), LOW | WHOLE);
        assert_eq!(hdr_tier("lava", 15), INCANDESCENT | WHOLE);
        assert_eq!(hdr_tier("red_candle_cake", 3), 0);
        assert_eq!(hdr_tier("respawn_anchor", 3), INCANDESCENT);
        assert_eq!(hdr_tier("waxed_copper_bulb", 15), LOW);
        assert_eq!(hdr_tier("sea_pickle", 15), 0);
        // Unlisted ones by their light level.
        assert_eq!(hdr_tier("vault", 12), INCANDESCENT);
        assert_eq!(hdr_tier("sculk_sensor", 1), LOW);
    }
    /// What `terrain.wgsl` (the tier), `gfx/native_material.rs` and `gfx/native_shadow.rs` (the
    /// fluid flag and the level) read back from the colour's alpha byte.
    fn decoded(color: u32) -> (u32, bool, u32) {
        let flags = color >> 24;
        (7 - (flags & 7), flags & 8 == 0, 15 - (flags >> 4))
    }
    #[test]
    fn the_shaders_read_back_what_the_mesher_encodes() {
        let rgb = super::pack_rgb([0x12, 0x34, 0x56]);
        // Every code a block has: 0, the three tiers alone and all over.
        let tiers = [
            0,
            1,
            2,
            3,
            1 | super::WHOLE,
            2 | super::WHOLE,
            3 | super::WHOLE,
        ];
        for (tier, code) in tiers.into_iter().zip([0, 1, 2, 3, 5, 6, 7]) {
            for level in 0..=15 {
                let lit = super::giving_off(super::emitting(rgb, tier), level);
                assert_eq!(lit & 0xFF_FFFF, rgb & 0xFF_FFFF);
                assert_eq!(decoded(lit), (code, false, u32::from(level)));
                let fluid = super::as_fluid(lit);
                assert_eq!(decoded(fluid), (code, true, u32::from(level)));
            }
        }
    }
}

#[cfg(test)]
mod section_mesh_tests {
    use super::*;

    #[test]
    fn coincident_faces_keep_distinct_source_cells() {
        let quad = [[1., 0., 0.], [1., 1., 0.], [1., 1., 1.], [1., 0., 1.]]
            .map(|pos| TerrainVertex::new(pos, [0.; 2], 0, 0, 0));
        assert_eq!(QuadLook::owner_tag(&quad, [0, 0, 0]), 2);
        assert_eq!(QuadLook::owner_tag(&quad, [1, 0, 0]), 1);
        assert_eq!(QuadLook::owner_tag(&quad, [2, 0, 0]), 0);
        let mut mesh = SectionMesh::default();
        mesh.solid.extend(quad);
        mesh.translucent.extend(quad);
        let look = QuadLook([0x25234567, 0xabcdef01]);
        mesh.solid_looks.push(look);
        mesh.translucent_looks.push(look);
        mesh.mark_owners([0, 0], [0, 0, 0]);
        for marked in [mesh.solid_looks[0], mesh.translucent_looks[0]] {
            assert_eq!(marked.0, [0xa5234567, 0xabcdef01]);
        }
    }

    #[test]
    fn owner_marks_only_new_model_and_fluid_quads_at_section_edges() {
        let look = QuadLook([0x25234567, 0xabcdef01]);
        for x in [0, 15] {
            let cell = [x, 1, 0];
            let corner = |dx, y, z| {
                TerrainVertex::new([x as f32 + dx, y, z], [0.; 2], 5, 0xff123456, 0x8070)
            };
            // Offset cross plane extends outside the block. The fluid cap and
            // its back face share the model's owner but have a different bias.
            let plant = [
                corner(-0.2, 1., 0.),
                corner(0.8, 1., 1.),
                corner(0.8, 2., 1.),
                corner(-0.2, 2., 0.),
            ];
            let cap = [
                corner(0., 2., 0.),
                corner(1., 2., 0.),
                corner(1., 2., 1.),
                corner(0., 2., 1.),
            ];
            let mut mesh = SectionMesh::default();
            mesh.solid.extend(cap);
            mesh.solid.extend(plant);
            mesh.solid_looks.extend([look; 2]);
            mesh.translucent.extend(cap);
            mesh.translucent.extend(cap.into_iter().rev());
            mesh.translucent_looks.extend([look; 2]);
            let before = bytemuck::cast_slice::<_, u8>(&mesh.solid).to_vec();
            mesh.mark_owners([4, 0], cell);
            assert_eq!(bytemuck::cast_slice::<_, u8>(&mesh.solid), before);
            assert_eq!(mesh.solid_looks[0], look);
            assert_eq!(mesh.solid_looks[1].0, [0x65234567, 0xabcdef01]);
            for fluid in mesh.translucent_looks {
                assert_eq!(fluid.0, [0xa5234567, 0xabcdef01]);
            }
        }
    }

    #[test]
    fn compute_bounds_empty_solid_and_translucent() {
        let mut mesh = SectionMesh::default();
        assert_eq!(mesh.compute_bounds(), None);

        let v1 = TerrainVertex::new([1.0, 2.0, 3.0], [0.0, 0.0], 0, 0, 0);
        let v2 = TerrainVertex::new([4.0, 5.0, 6.0], [0.0, 0.0], 0, 0, 0);
        mesh.solid.push(v1);
        mesh.solid.push(v2);

        let pad = glam::Vec3::splat(SectionMesh::BOUNDS_PAD);
        assert_eq!(
            mesh.compute_bounds(),
            Some([
                glam::Vec3::new(1.0, 2.0, 3.0) - pad,
                glam::Vec3::new(4.0, 5.0, 6.0) + pad,
            ])
        );

        let v3 = TerrainVertex::new([0.5, 7.0, 8.0], [0.0, 0.0], 0, 0, 0);
        mesh.translucent.push(v3);
        assert_eq!(
            mesh.compute_bounds(),
            Some([
                glam::Vec3::new(0.5, 2.0, 3.0) - pad,
                glam::Vec3::new(4.0, 7.0, 8.0) + pad,
            ])
        );
    }

    #[test]
    fn sort_solid_for_lod_matches_sort_solid_without_meshlets() {
        let quad = |positions: [[f32; 3]; 4], layer: u16, color: u32| {
            positions.map(|pos| TerrainVertex::tiled(pos, [0.0, 0.0], layer, color, 0xF0F0))
        };
        let mut solid = Vec::new();
        // +Y opaque face at y = 10
        solid.extend(quad(
            [
                [0.0, 10.0, 0.0],
                [0.0, 10.0, 4.0],
                [4.0, 10.0, 4.0],
                [4.0, 10.0, 0.0],
            ],
            OPAQUE_LAYER | 1,
            0xFF11_2233,
        ));
        // +X cutout face at x = 8
        solid.extend(quad(
            [
                [8.0, 0.0, 0.0],
                [8.0, 4.0, 0.0],
                [8.0, 4.0, 4.0],
                [8.0, 0.0, 4.0],
            ],
            2,
            0xFF44_5566,
        ));
        // -Z opaque face at z = 0
        solid.extend(quad(
            [
                [4.0, 0.0, 0.0],
                [4.0, 4.0, 0.0],
                [0.0, 4.0, 0.0],
                [0.0, 0.0, 0.0],
            ],
            OPAQUE_LAYER | 3,
            0xFF77_8899,
        ));
        let translucent = quad(
            [
                [0.0, 12.0, 0.0],
                [0.0, 12.0, 4.0],
                [4.0, 12.0, 4.0],
                [4.0, 12.0, 0.0],
            ],
            4,
            0x80AA_BBCC,
        )
        .to_vec();
        let solid_sources = vec![
            TerrainSource::new(1, [0, 10, 0], 0, false),
            TerrainSource::new(2, [8, 0, 0], 0, false),
            TerrainSource::new(3, [0, 0, 0], 0, false),
        ];
        let solid_looks = vec![QuadLook([1, 2]), QuadLook([3, 4]), QuadLook([5, 6])];

        let mut expected = SectionMesh {
            solid: solid.clone(),
            solid_sources: solid_sources.clone(),
            translucent: translucent.clone(),
            solid_looks: solid_looks.clone(),
            ..Default::default()
        };
        expected.sort_solid();

        let mut lod = SectionMesh {
            solid: solid.clone(),
            solid_sources,
            translucent,
            solid_looks,
            ..Default::default()
        };
        lod.sort_solid_for_lod();

        assert_eq!(
            bytemuck::cast_slice::<TerrainVertex, u32>(&lod.solid),
            bytemuck::cast_slice::<TerrainVertex, u32>(&expected.solid),
        );
        assert_eq!(
            bytemuck::cast_slice::<TerrainVertex, u32>(&lod.translucent),
            bytemuck::cast_slice::<TerrainVertex, u32>(&expected.translucent),
        );
        assert_eq!(lod.sides, expected.sides);
        assert_eq!(lod.bounds, expected.bounds);
        assert_eq!(lod.solid_sources, expected.solid_sources);
        assert_eq!(lod.solid_looks, expected.solid_looks);
        assert!(lod.packed.is_empty());
        assert!(!lod.packed_far);
        assert!(lod.solid_tints.is_empty());
        assert!(lod.meshlets.is_empty());
        assert_eq!(lod.meshlets.capacity(), 0);

        // Pre-populated stale meshlets, packed records, and tints are cleared.
        let mut recycled = SectionMesh {
            solid,
            translucent: expected.translucent.clone(),
            packed: vec![[1; 6]],
            packed_far: true,
            narrow: true,
            solid_tints: vec![0xFF_FFFF; 3],
            meshlets: meshlet::build_section_meshlets(&expected.sides, &expected.solid, &[]),
            ..Default::default()
        };
        assert!(!recycled.meshlets.is_empty());
        recycled.sort_solid_for_lod();
        assert!(recycled.meshlets.is_empty());
        assert!(recycled.packed.is_empty());
        assert!(!recycled.packed_far && !recycled.narrow);
        assert!(recycled.solid_tints.is_empty());
        assert_eq!(recycled.sides, expected.sides);
        assert_eq!(recycled.bounds, expected.bounds);
    }
}

#[cfg(test)]
#[test]
fn row_masks_match_cell_definition() {
    let mut seed = 42u32;
    for _ in 0..100 {
        let rows: Vec<u32> = (0..P * P)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed & ((1 << P) - 1)
            })
            .collect();
        let (open, hidden) = row_masks(&rows);
        for y in 0..16 {
            for z in 0..16 {
                let cell = |x: usize, y: usize, z: usize| (rows[y * P + z] >> x) & 1 != 0;
                for x in 0..16 {
                    let (x, py, pz) = (x + B as usize, y + B as usize, z + B as usize);
                    let occupied = cell(x, py, pz);
                    let enclosed = occupied
                        && cell(x - 1, py, pz)
                        && cell(x + 1, py, pz)
                        && cell(x, py - 1, pz)
                        && cell(x, py + 1, pz)
                        && cell(x, py, pz - 1)
                        && cell(x, py, pz + 1);
                    assert_eq!((open[y * 16 + z] >> (x - B as usize)) & 1 != 0, !occupied);
                    assert_eq!((hidden[y * 16 + z] >> (x - B as usize)) & 1 != 0, enclosed);
                }
            }
        }
    }
}
