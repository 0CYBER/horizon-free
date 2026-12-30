//! Section meshing on worker threads. Faces follow the baked blockstate models
//! with vanilla's neighbour culling; vertex light and colour follow
//! `ModelBlockRenderer`/`BlockModelLighter` (smooth light, ambient occlusion,
//! cardinal shading, tint sources, block offsets; see `lighting`). Fluids
//! follow `FluidRenderer` (see `fluid`).
mod block_layers;
pub use crate::render_geometry::Vertex;
pub use block_layers::BlockLayerTable;
pub use mod_api::client::mesher::TintSource;
mod fluid;
pub mod fluid_records;
pub mod greedy_policy;
mod leaf_culling;
mod lighting;
pub mod meshlet;
mod mod_geometry;
mod mod_sprites;
mod mod_tint;
pub mod narrow;
pub mod packed;
mod pane;
pub mod part_tables;
#[cfg(test)]
mod part_tables_tests;
mod sides;
#[cfg(test)]
pub(crate) mod source_tests;
use crate::connected::{Pick, TileLayer};
use crate::{
    assets::{Assets, RenderAssets},
    biome::{Biomes, GrassModifier},
    blocks::{BlockFacts, RenderShape, StateFacts},
    chunk::{Chunk, MIN_Y},
    graphics::LeafCullingMode,
    models::catalog::{BakedFace, CullFlags},
};
use horizon_assets::model::Direction as ModelDirection;
use horizon_core::{biome::BiomeZoom, geometry::Direction, position::BlockPos};
use horizon_optifine::ctm::connect::{Axes as CtmAxes, Face as CtmFace};
use horizon_world::{
    block_render::FaceVisibility,
    fluid::{FluidKind, FluidState},
    registry::BlockStateId,
};
pub use mod_geometry::{ModelData, has_section_geometry, register_section_geometry};
pub(crate) use mod_sprites::face_sprite_picker_sprites;
pub use mod_sprites::{has_face_sprite_pickers, register_face_sprite_pickers};
use mod_tint::ModLayer;
pub use mod_tint::{
    ModTintValues, has_custom_block_tint_sources, register_block_tint_sources,
    register_color_resolvers,
};
#[cfg(test)]
pub(crate) use sides::sort_tinted;
pub use sides::{Part, Sides, group_parts};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

static GREEDY_MESHING: AtomicBool = AtomicBool::new(false);

/// Enables or disables opt-in near-terrain coplanar greedy meshing for future section meshes.
pub fn set_greedy_meshing(on: bool) {
    GREEDY_MESHING.store(on, Ordering::Relaxed);
}

/// Whether opt-in near-terrain coplanar greedy meshing is enabled.
pub fn greedy_meshing() -> bool {
    GREEDY_MESHING.load(Ordering::Relaxed)
}

static DISTANT_MERGING: AtomicBool = AtomicBool::new(false);

/// Whether Simplify Chunks Past or Simplify Lighting Past is on, whose sections merge their faces.
pub fn set_distant_merging(on: bool) {
    DISTANT_MERGING.store(on, Ordering::Relaxed);
}

/// Whether some sections' faces are merged where the renderer can read that.
pub(crate) fn merges_faces() -> bool {
    greedy_meshing() || DISTANT_MERGING.load(Ordering::Relaxed)
}

/// `Vertex::normal` of a baked-colour quad of an `entitySolid` model: the render type culls
/// back faces, which the entity pipelines here do not, so `entity.wgsl` discards them.
pub const CULL_BACK: [i8; 4] = [0, 0, 0, 1];
/// `Vertex::normal.w` of a shaded quad of an `entityCutoutCull` model (the bat): shaded by the
/// normal like -127, and `entity.wgsl` also discards its back-facing pixels.
pub const SHADED_CULL_W: i8 = -126;
/// `Vertex::normal` of a quad of an `entitySolid` model, which culls its back faces: a quad
/// the shader shades by its normal keeps it ([`SHADED_CULL_W`]), a baked-colour one (no
/// normal) gets [`CULL_BACK`].
pub fn cull_back(normal: [i8; 4]) -> [i8; 4] {
    if normal == [0; 4] {
        CULL_BACK
    } else {
        [normal[0], normal[1], normal[2], SHADED_CULL_W]
    }
}
/// Whether `entity.wgsl` drops the back-facing pixels of a quad with this `Vertex::normal`: a
/// baked culling w in 1..64 ([`CULL_BACK`]) or a shaded one in -126..0 ([`SHADED_CULL_W`]). Every
/// other quad (-127, 0, 127: `NoCull` render types) draws both sides.
pub fn culls_back(normal: [i8; 4]) -> bool {
    let w = normal[3];
    (1..64).contains(&w) || (-126..0).contains(&w)
}
/// A section vertex: vanilla's `DefaultVertexFormat.BLOCK` (position, colour,
/// UV0, UV2) with the sprite's array layer beside the light, in 24 bytes
/// rather than vanilla's 28: the UV is fixed point, which holds model UVs
/// (multiples of 1/16 and their halves) exactly. The position stays a float:
/// fixed point would move the edges of offset plants and rotated elements by
/// a fraction of a pixel. Terrain has no normal: `ModelBlockRenderer` bakes
/// the face shade into the colour and `terrain.vsh` only multiplies it by the
/// lightmap.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct TerrainVertex {
    /// Section-relative position.
    pub pos: [f32; 3],
    /// UV within the sprite, `UV_STEPS` per unit (`TerrainVertex::new`,
    /// `terrain.wgsl`'s `terrain_uv`).
    pub(crate) uv: [u16; 2],
    /// Sprite array layer, with `OPAQUE_LAYER` for opaque leaves and quads over opaque texels.
    pub layer: u16,
    /// Smooth light, 16x fixed point: sky in the low byte, block in the high one.
    pub light: u16,
    /// RGBA8: tint multiplied by directional shade and ambient occlusion.
    pub color: u32,
}
/// `v.round().clamp(0.0, 65535.0) as u16`, without the `roundf` call x86-64's
/// baseline instruction set makes of `f32::round`: clamped first (the same
/// result), the fraction is exact below 2^23, and every float above is whole.
#[inline]
fn round_to_u16(v: f32) -> u16 {
    crate::fast_round::round_f32_to_u16(v)
}
/// Fixed-point steps per unit of `TerrainVertex` UVs, which span `[0, 2)`.
pub const UV_STEPS: f32 = 32768.0;
/// A model quad's own UVs in `TerrainVertex` fixed point, the packing
/// `TerrainVertex::new` does, baked once per face (`BakedFace::uv_fixed`).
pub(crate) fn baked_uv(uv: [[f32; 2]; 4]) -> [[u16; 2]; 4] {
    uv.map(|uv| uv.map(|v| round_to_u16(v * UV_STEPS)))
}
/// Fixed-point steps per block of distant-terrain UVs (`TerrainVertex::tiled`),
/// which span `[0, 2048)`: merged faces repeat their sprite once per block.
pub const TILED_UV_STEPS: f32 = 32.0;
impl TerrainVertex {
    pub fn new(pos: [f32; 3], uv: [f32; 2], layer: u16, color: u32, light: u16) -> Self {
        Self {
            pos,
            uv: uv.map(|v| round_to_u16(v * UV_STEPS)),
            layer,
            light,
            color,
        }
    }
    /// A vertex whose UV is already in `UV_STEPS` fixed point (a model face's
    /// own UVs, baked in `BakedFace::uv_fixed`).
    pub(crate) fn packed_uv(
        pos: [f32; 3],
        uv: [u16; 2],
        layer: u16,
        color: u32,
        light: u16,
    ) -> Self {
        Self {
            pos,
            uv,
            layer,
            light,
            color,
        }
    }
    /// A vertex of a merged distant-terrain face, its UV in blocks from the
    /// face's corner. Drawn with an instance UV scale of `1 / TILED_UV_STEPS`.
    pub fn tiled(pos: [f32; 3], uv: [f32; 2], layer: u16, color: u32, light: u16) -> Self {
        Self {
            pos,
            uv: uv.map(|v| round_to_u16(v * TILED_UV_STEPS)),
            layer,
            light,
            color,
        }
    }
    /// The UV the GPU samples.
    pub fn uv(&self) -> [f32; 2] {
        self.uv.map(|v| f32::from(v) / UV_STEPS)
    }
}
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
/// A shader terrain quad's unmodified source state and owning section cell. Two words
/// per quad, kept beside (not in) the native 24-byte vertex format. Word 1 has cell XYZ
/// in three nibbles, a fluid flag, a valid flag, then the emitted light (0..15).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct TerrainSource {
    state: u32,
    cell: u32,
}
impl TerrainSource {
    /// The same model/fluid pair lookup as the pack's storage shader, when the
    /// device needs the resolved material in a vertex attribute instead.
    pub(crate) fn material(self, ids: &[i32]) -> (i32, u32) {
        let fluid = ((self.cell >> 12) & 1) as usize;
        let id = ids
            .as_chunks::<2>()
            .0
            .get(self.state as usize)
            .filter(|_| self.cell & (1 << 13) != 0)
            .map_or(-1, |pair| pair[fluid]);
        (id, self.cell)
    }
    pub(crate) fn new(state: u32, pos: [i32; 3], emission: u8, fluid: bool) -> Self {
        debug_assert!(pos.iter().all(|&v| (0..16).contains(&v)));
        Self {
            state,
            cell: pos[0] as u32
                | (pos[1] as u32) << 4
                | (pos[2] as u32) << 8
                | u32::from(fluid) << 12
                | 1 << 13
                | u32::from(emission.min(15)) << 14,
        }
    }
}

/// What a shader pack's terrain inputs need beside the vertex, whose colour holds vanilla's
/// product of them: one per quad while the running pack takes them (`Mesher::looks`), and in the
/// arena either one per slot (a compact record's, or each of a quad's four vertices) or
/// shared by narrow records (`narrow::with_looks`).
///
/// - word 0: the tint (0xBBGGRR, as the vertex colour holds it), bits 24..27 the face's shade
///   (`SHADES`' index + 1; 0: no look), bits 27..30 the face (`Direction` order),
///   bits 30..32 the source-verified centre selector (0 unavailable, 1 positive, 2 negative);
/// - word 1: each corner's ambient occlusion before the shade (`floor(ao * 255)`), corner 0 low.
///
/// The light level the surface gives off is the vertex's (`giving_off`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct QuadLook(pub [u32; 2]);
/// The directional shades a face can have, by `QuadLook`'s code 1..5.
/// (A fluid's side takes the top's shade times its own: 0.72 and 0.54 under Nether shading.)
pub const SHADES: [f32; 7] = [0.5, 0.6, 0.8, 0.9, 1.0, 0.72, 0.54];
impl QuadLook {
    /// The shader can recover the cell from a face centre only if the mesher verified
    /// it against the actual source. Bias towards either side of a boundary, leaving
    /// a 1/64 block margin for packed positions and different summation orders.
    fn owner_tag(quad: &[TerrainVertex; 4], cell: [i32; 3]) -> u32 {
        let [a, b, c, d] = quad.each_ref().map(|v| glam::Vec3A::from_array(v.pos));
        let midpoint = (a + b + c + d) * 0.25;
        let delta = midpoint - glam::Vec3A::from_array(cell.map(|n| n as f32)) - 0.5;
        if (delta + 0.03125).abs().max_element() < 0.484375 {
            1
        } else if (delta - 0.03125).abs().max_element() < 0.484375 {
            2
        } else {
            0
        }
    }

    /// `tint` as 0xRRGGBB, `shade` one of `SHADES` (another reads as 1), `ao` each corner's
    /// brightness 0..1.
    pub(crate) fn new(tint: u32, shade: f32, face: u32, ao: [f32; 4]) -> Self {
        let code = SHADES
            .iter()
            .position(|&s| (s - shade).abs() < 1e-4)
            .map_or(5, |i| i as u32 + 1);
        let rgb = (tint >> 16 & 255) | (tint & 0xFF00) | (tint & 255) << 16;
        let ao = ao
            .iter()
            .enumerate()
            .map(|(i, &b)| (lighting::gray(b).clamp(0, 255) as u32) << (8 * i))
            .sum();
        Self([rgb | code << 24 | (face & 7) << 27, ao])
    }
    /// This quad's look on a piece of it whose corners are at `(s, t)` of the quad (`bilinear`).
    fn piece(self, at: [(f32, f32); 4]) -> Self {
        let ao = |i: usize| (self.0[1] >> (8 * i) & 255) as f32;
        let corners = at.map(|(s, t)| {
            let w = bilinear_weights(s, t);
            crate::fast_round::round_f32_to_u32((0..4).map(|i| w[i] * ao(i)).sum::<f32>())
        });
        let ao = corners
            .iter()
            .enumerate()
            .map(|(i, &a)| a.min(255) << (8 * i));
        Self([self.0[0], ao.sum()])
    }
    /// The same look with another tint (0xRRGGBB): an overlay's.
    fn tinted(self, tint: u32) -> Self {
        let rgb = (tint >> 16 & 255) | (tint & 0xFF00) | (tint & 255) << 16;
        Self([self.0[0] & !0xFF_FFFF | rgb, self.0[1]])
    }
}

pub struct SectionMesh {
    pub solid: Vec<TerrainVertex>,
    /// One source per quad when a shader pack meshes terrain; independent of its sprite
    /// and geometry. Empty on native/default meshes and on distant terrain.
    pub solid_sources: Vec<TerrainSource>,
    /// The buckets `solid` is sorted in by the side its quads face: empty
    /// until `sort_solid`, which the meshing workers call; `solid` is in
    /// model order before.
    pub sides: Sides,
    pub translucent: Vec<TerrainVertex>,
    pub translucent_sources: Vec<TerrainSource>,
    /// One look a quad (`QuadLook`) while the mesher writes them (`Mesher::looks`); empty
    /// otherwise.
    pub solid_looks: Vec<QuadLook>,
    pub translucent_looks: Vec<QuadLook>,
    /// Whether `packed` holds far tile records (`lod::packed`) rather than
    /// section records (`mesher::packed`): the two are read apart, by the base
    /// vertex their draws use.
    pub packed_far: bool,
    /// `solid` in the compact layout (`packed`), when the renderer reads it and it is
    /// smaller; empty otherwise. Made by `sort_solid`.
    pub packed: Vec<[u32; 6]>,
    /// `packed` is in the narrow form (`narrow`).
    pub narrow: bool,
    /// The narrow records carry each quad's source (`narrow::source_quads`).
    pub narrow_sourced: bool,
    /// The solid quads' looks in the narrow records' palette (`narrow::with_looks`).
    pub(crate) narrow_looks: Vec<QuadLook>,
    /// The translucent quads as records (`fluid_records`), where they are smaller.
    /// These carry their sources whenever `translucent_sources` is nonempty.
    pub translucent_packed: Vec<[u32; 6]>,
    /// Pre-built sub-section meshlets (`meshlet`) when hardware mesh shaders are enabled
    /// (`meshlet::packing_meshlets()`), built on the meshing worker thread in `sort_solid`.
    pub meshlets: Vec<meshlet::MeshletDesc>,
    /// Each solid quad's RGB tint and, in the high byte, its baked corner order
    /// (`packed::CubeHint`), or `packed::UNKNOWN_TINT` where unknown. Dropped after packing.
    pub(crate) solid_tints: Vec<u32>,
    /// Per-quad `[size_u, size_w]` dimensions for greedy-merged solid quads; empty when no
    /// quads were merged.
    pub(crate) solid_greedy: Vec<[u8; 2]>,
    /// Merge this mesh's faces in `sort_solid` without the Greedy Meshing option: a distant
    /// section of Simplify Chunks Past.
    pub(crate) merge: bool,
    /// VisGraph: bit `a * 6 + b` is set when faces `a` and `b` (Direction
    /// order) are connected through non-opaque blocks.
    pub visibility: u64,
    /// Blocks with a block-entity renderer (world position, state id), drawn
    /// each frame by `block_entity_render` like vanilla's per-section
    /// `SectionCompiler.Results.blockEntities`.
    pub block_entities: Vec<([i32; 3], u32)>,
    /// Blocks that give off light (world position, state id), for the colour of block light
    /// Horizon's shader packs read (`gfx::block_light`).
    pub lights: Vec<([i32; 3], u32)>,
    /// Sprite layers emitted while building this mesh. Kept distinct before
    /// upload so the renderer does not rescan every terrain vertex.
    pub sprite_layers: Vec<u16>,
    /// Axis-aligned bounding box [min, max] of actual terrain mesh vertices in section-local space [0, 16].
    pub bounds: Option<[glam::Vec3; 2]>,
    /// A far mesh was clipped around finer tiles or resident chunks. Keep
    /// the previous GPU mesh while its replacements fade in.
    pub keep: bool,
    /// Visibility only: the section's geometry is meshed once cave culling
    /// reaches it (`gfx::deferred`).
    pub deferred: bool,
}
impl Default for SectionMesh {
    fn default() -> Self {
        Self {
            solid: Vec::new(),
            solid_sources: Vec::new(),
            sides: Sides::default(),
            translucent: Vec::new(),
            translucent_sources: Vec::new(),
            solid_looks: Vec::new(),
            translucent_looks: Vec::new(),
            packed: Vec::new(),
            meshlets: Vec::new(),
            packed_far: false,
            narrow: false,
            narrow_sourced: false,
            narrow_looks: Vec::new(),
            translucent_packed: Vec::new(),
            solid_tints: Vec::new(),
            solid_greedy: Vec::new(),
            merge: false,
            visibility: ALL_VISIBLE,
            block_entities: Vec::new(),
            lights: Vec::new(),
            sprite_layers: Vec::new(),
            bounds: None,
            keep: false,
            deferred: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct GreedyMergeKey {
    layer: u16,
    light: u16,
    color: u32,
    tint: u32,
    uv_key: u8,
}

impl GreedyMergeKey {
    const EMPTY: Self = Self {
        layer: 0,
        light: 0,
        color: 0,
        tint: 0,
        uv_key: 0,
    };
}

#[derive(Clone, Copy)]
struct GreedyEntry {
    slice_id: u8,
    quad_idx: u32,
    u: u8,
    w: u8,
    key: GreedyMergeKey,
}

impl GreedyEntry {
    const EMPTY: Self = Self {
        slice_id: 0,
        quad_idx: 0,
        u: 0,
        w: 0,
        key: GreedyMergeKey::EMPTY,
    };
}

#[derive(Clone, Copy)]
struct GreedyPair {
    rep: u32,
    partner: u32,
    u_axis: u8,
    w_axis: u8,
    u: u8,
    w: u8,
    width: u8,
    height: u8,
}

/// A mesh worker's reusable buffers for `SectionMesh::greedy_merge_solid_inner`.
struct GreedyScratch {
    entries: Vec<GreedyEntry>,
    ordered: Vec<GreedyEntry>,
    keep: Vec<bool>,
    dims: Vec<[u8; 2]>,
    pairs: Vec<GreedyPair>,
}

thread_local! {
    static GREEDY_SCRATCH: std::cell::RefCell<GreedyScratch> = const {
        std::cell::RefCell::new(GreedyScratch {
            entries: Vec::new(),
            ordered: Vec::new(),
            keep: Vec::new(),
            dims: Vec::new(),
            pairs: Vec::new(),
        })
    };
}

impl SectionMesh {
    /// Record a sprite layer used by a quad. Opaque is a vertex-only flag and
    /// is removed here so the renderer can compare the actual atlas layer.
    pub fn note_sprite_layer(&mut self, layer: u16) {
        let layer = layer & !crate::mesher::OPAQUE_LAYER;
        if self.sprite_layers.last() == Some(&layer) {
            return;
        }
        if !self.sprite_layers.contains(&layer) {
            self.sprite_layers.push(layer);
        }
    }
    /// Finish the compact layer list after meshing has emitted all faces.
    pub fn finish_sprite_layers(&mut self) {
        self.sprite_layers.sort_unstable();
        self.sprite_layers.dedup();
    }

    /// Padding applied to mesh vertex bounds to prevent clipping at the frustum
    /// boundary when shader packs with vertex displacement (e.g. waving foliage, water) are active.
    pub const BOUNDS_PAD: f32 = 0.5;

    /// Retain geometry capacity after an upload, but none of its old contents.
    pub fn clear(&mut self) {
        self.solid.clear();
        self.solid_sources.clear();
        self.translucent.clear();
        self.translucent_sources.clear();
        self.solid_looks.clear();
        self.translucent_looks.clear();
        self.packed.clear();
        self.meshlets.clear();
        self.packed_far = false;
        self.narrow = false;
        self.narrow_sourced = false;
        self.narrow_looks.clear();
        self.translucent_packed.clear();
        self.solid_tints.clear();
        self.solid_greedy.clear();
        self.merge = false;
        self.block_entities.clear();
        self.lights.clear();
        self.sprite_layers.clear();
        self.sides = Sides::default();
        self.visibility = ALL_VISIBLE;
        self.bounds = None;
        self.keep = false;
        self.deferred = false;
    }
    pub(crate) fn capacity_bytes(&self) -> usize {
        self.solid.capacity() * std::mem::size_of::<TerrainVertex>()
            + self.translucent.capacity() * std::mem::size_of::<TerrainVertex>()
            + (self.solid_sources.capacity() + self.translucent_sources.capacity())
                * std::mem::size_of::<TerrainSource>()
            + (self.solid_looks.capacity()
                + self.translucent_looks.capacity()
                + self.narrow_looks.capacity())
                * std::mem::size_of::<QuadLook>()
            + (self.packed.capacity() + self.translucent_packed.capacity())
                * std::mem::size_of::<[u32; 6]>()
            + self.meshlets.capacity() * std::mem::size_of::<meshlet::MeshletDesc>()
            + self.solid_tints.capacity() * std::mem::size_of::<u32>()
            + self.solid_greedy.capacity() * std::mem::size_of::<[u8; 2]>()
            + self.block_entities.capacity() * std::mem::size_of::<([i32; 3], u32)>()
            + self.lights.capacity() * std::mem::size_of::<([i32; 3], u32)>()
            + self.sprite_layers.capacity() * std::mem::size_of::<u16>()
    }
    /// Sorts the solid quads by the side they face, for the renderer to
    /// leave out those facing away from the eye (`sides`).
    /// Then lays them out compactly (`packed`) while the renderer reads that.
    pub fn sort_solid(&mut self) {
        self.sort_solid_for_frame(!self.solid_looks.is_empty());
    }
    /// Only the raster passes use the look palette. A ray scene takes its looks
    /// directly from `solid_looks` and needs no room for them on the arena page.
    pub(crate) fn sort_solid_for_frame(&mut self, raster_looks: bool) {
        self.solid_greedy.clear();
        if (self.merge || greedy_meshing()) && packed::packing() && packed::greedy_decodable() {
            // A pack here leaves solid terrain to Horizon. Block layer routing has
            // already used the sources, and merged faces have no single owner.
            if narrow::sourcing() {
                self.solid_sources.clear();
            }
            // Keep the same merged faces a pack's vertex and material stages saw before
            // narrow records could carry their separate shading inputs.
            self.greedy_merge_solid_inner(narrow::narrowing() && !raster_looks);
        }
        let quads = self.solid.len() / 4;
        // Quads past the last block's have none; the sort needs one a quad.
        if !self.solid_sources.is_empty() {
            self.solid_sources.resize(quads, TerrainSource::default());
        }
        if !self.solid_tints.is_empty() {
            self.solid_tints.resize(quads, packed::UNKNOWN_TINT);
        }
        self.sides = sides::sort_sourced(
            &mut self.solid,
            &mut self.solid_tints,
            &mut self.solid_sources,
            &mut self.solid_looks,
            &mut self.solid_greedy,
        );
        self.packed.clear();
        self.packed_far = false;
        self.narrow = false;
        self.narrow_sourced = false;
        self.narrow_looks.clear();
        if packed::packing() && quads > 0 && self.solid_tints.len() == quads {
            packed::layout_into_with_greedy(
                &self.solid,
                &self.solid_tints,
                &self.solid_greedy,
                &mut self.packed,
            );
        }
        self.solid_tints.clear();
        self.solid_greedy.clear();
        self.meshlets.clear();
        let solid_bounds = if meshlet::packing_meshlets() && quads > 0 {
            meshlet::build_section_meshlets_with_bounds(
                &self.sides,
                &self.solid,
                &self.packed,
                &mut self.meshlets,
            )
        } else {
            None
        };
        self.bounds = match solid_bounds {
            Some((min, max)) => Some(self.finish_bounds(min, max)),
            None => self.compute_bounds(),
        };
        // After the meshlets, which read the 24-byte records.
        if narrow::narrowing() && !self.packed.is_empty() {
            let sources = if narrow::sourcing() {
                &self.solid_sources[..]
            } else {
                &[]
            };
            self.narrow = if sources.is_empty() && raster_looks {
                narrow::with_looks(
                    &mut self.packed,
                    quads,
                    &self.solid_looks,
                    &mut self.narrow_looks,
                )
            } else {
                narrow::narrow(&mut self.packed, quads, sources)
            };
            self.narrow_sourced = self.narrow && !sources.is_empty();
        }
        self.translucent_packed.clear();
        if narrow::narrowing() {
            fluid_records::pack_sourced(
                &self.translucent,
                &self.translucent_sources,
                &mut self.translucent_packed,
            );
        }
    }

    /// Finishes section bounds by folding `translucent` vertices and `BOUNDS_PAD`
    /// onto precomputed solid vertex extrema.
    fn finish_bounds(&self, min: [f32; 3], max: [f32; 3]) -> [glam::Vec3; 2] {
        let mut min = glam::Vec3::from(min);
        let mut max = glam::Vec3::from(max);
        for v in &self.translucent {
            let p = glam::Vec3::from(v.pos);
            min = min.min(p);
            max = max.max(p);
        }
        let pad = glam::Vec3::splat(Self::BOUNDS_PAD);
        [min - pad, max + pad]
    }

    /// Sorts the solid quads by the side they face for far-terrain (LOD) tiles,
    /// without building near-section compact records or sub-section meshlets:
    /// `Renderer::upload_lod` never registers LOD tiles in the mesh-shader
    /// section store, and `lod::packed::lay_out` lays out the far-terrain
    /// compact layout immediately after.
    pub fn sort_solid_for_lod(&mut self) {
        self.solid_tints.clear();
        self.solid_greedy.clear();
        self.sides = sides::sort_sourced(
            &mut self.solid,
            &mut self.solid_tints,
            &mut self.solid_sources,
            &mut self.solid_looks,
            &mut self.solid_greedy,
        );
        self.bounds = self.compute_bounds();
        self.packed.clear();
        self.meshlets.clear();
        self.packed_far = false;
        self.narrow = false;
        self.narrow_sourced = false;
        self.narrow_looks.clear();
        self.translucent_packed.clear();
    }

    /// Merges coplanar opaque unit-cube faces into maximal rectangles within each
    /// `(axis * 2 + dir, plane)` slice when they share identical layer, light, color,
    /// tint and UV orientation. Coplanar overlay pairs (such as biome-tinted grass block
    /// sides) are detected via stack bitsets and kept 1x1 so depth interpolation stays
    /// bit-identical and never z-fights.
    pub fn greedy_merge_solid(&mut self) {
        self.greedy_merge_solid_inner(false);
    }

    /// Merges coplanar opaque unit-cube faces into maximal rectangles within each
    /// `(axis * 2 + dir, plane)` slice.
    ///
    /// When `narrow_mode` is `false`, every rectangle of area `>= 2` is merged (wide
    /// 24-byte `packed` records always save `24 * (area - 1)` bytes).
    ///
    /// When `narrow_mode` is `true`, each `RECT | GREEDY` quad spills to a 12-byte
    /// indirect pointer plus a 24-byte wide record (36 bytes), whereas an unmerged
    /// cube face takes 12 bytes direct:
    /// - `area >= 3` is always committed: `area == 3` is byte-neutral in narrow
    ///   (`3 * 12 = 36` B, 2 fewer quads) and saves 48 B in wide fallback; `area >= 4`
    ///   strictly shrinks both layouts (subject to `narrow::narrow_with`'s 4-slot
    ///   section alignment padding).
    /// - `area == 2` costs +12 B in narrow (`24 -> 36` B) but saves 24 B in wide
    ///   (`48 -> 24` B). Candidate pairs are deferred in `GREEDY_SCRATCH.pairs`
    ///   (retiring only the starting cell so adjacent `area >= 3` strips stay intact).
    ///   Comparing narrow with pairs unmerged (`12 * (u_cube + 2 * n_pairs) + 36 *
    ///   (u_noncube + merged_3plus) + P`) against wide with pairs merged (`24 *
    ///   (u_cube + u_noncube + n_pairs + merged_3plus)`), the `24 * n_pairs` term
    ///   cancels out: wide beats narrow whenever `u_cube <= u_noncube + merged_3plus
    ///   + palette_margin`, in which case disjoint pairs are committed too.
    fn greedy_merge_solid_inner(&mut self, narrow_mode: bool) {
        // Approximate narrow palette + 4-slot section alignment overhead (~6 slots = 144 B = 12 cube faces).
        const NARROW_PALETTE_MARGIN: usize = 12;

        let quads_len = self.solid.len() / 4;
        if quads_len < 2 || !self.solid_sources.is_empty() {
            return;
        }
        let has_tints = !self.solid_tints.is_empty();
        if has_tints {
            self.solid_tints.resize(quads_len, packed::UNKNOWN_TINT);
        }
        let has_looks = !self.solid_looks.is_empty();
        if has_looks {
            self.solid_looks.resize(quads_len, QuadLook::default());
        }

        GREEDY_SCRATCH.with_borrow_mut(|scratch| {
            let GreedyScratch {
                entries,
                ordered,
                keep,
                dims,
                pairs,
            } = scratch;
            entries.clear();
            pairs.clear();

            // Single pass over solid quads:
            // 1. Decode unit-grid coplanar geometry once and mark any (slice_id, cell)
            //    occupied by more than one coplanar unit quad (including non-opaque
            //    overlay faces such as biome-tinted grass block sides) so overlay pairs
            //    stay bit-identical 1x1 and never z-fight with a merged base.
            // 2. When `narrow_mode` is set, count unit-cube faces whose color/tint can
            //    pack as 12-byte direct narrow records so the final narrow-vs-wide check
            //    distinguishes narrow sections from wide-fallback sections.
            // 3. Collect eligible opaque uniform-corner quads whose cell is not yet
            //    overlapped; entries overlapped by a later quad are filtered out in the
            //    counting/bucketing step below.
            let mut seen_once = [[0u64; 4]; 102];
            let mut has_overlap = [[0u64; 4]; 102];
            let mut cube_like_quads = 0usize;
            for (idx, q) in self.solid.as_chunks::<4>().0.iter().enumerate() {
                let mut p = [[0u32; 3]; 4];
                let mut ok = true;
                for (dst, v) in p.iter_mut().zip(q) {
                    for (c, &x) in dst.iter_mut().zip(&v.pos) {
                        if !(0.0..=16.0).contains(&x) {
                            ok = false;
                            break;
                        }
                        let n = x as u32;
                        if x.to_bits() != (n as f32).to_bits() {
                            ok = false;
                            break;
                        }
                        *c = n;
                    }
                    if !ok {
                        break;
                    }
                }
                if !ok {
                    continue;
                }
                let axis = if p[1][0] == p[0][0] && p[2][0] == p[0][0] && p[3][0] == p[0][0] {
                    0usize
                } else if p[1][1] == p[0][1] && p[2][1] == p[0][1] && p[3][1] == p[0][1] {
                    1usize
                } else if p[1][2] == p[0][2] && p[2][2] == p[0][2] && p[3][2] == p[0][2] {
                    2usize
                } else {
                    continue;
                };
                let (u_axis, w_axis) = ((axis + 1) % 3, (axis + 2) % 3);
                let lo_u = p[0][u_axis]
                    .min(p[1][u_axis])
                    .min(p[2][u_axis])
                    .min(p[3][u_axis]);
                let lo_w = p[0][w_axis]
                    .min(p[1][w_axis])
                    .min(p[2][w_axis])
                    .min(p[3][w_axis]);
                if lo_u > 15 || lo_w > 15 {
                    continue;
                }
                let mut steps = [0u32; 4];
                for (c, step) in steps.iter_mut().enumerate() {
                    let du = p[c][u_axis] - lo_u;
                    let dw = p[c][w_axis] - lo_w;
                    if (du | dw) > 1 {
                        ok = false;
                        break;
                    }
                    *step = (dw << 1) | (du ^ dw);
                }
                if !ok {
                    continue;
                }
                let start = steps[0];
                let dir = if steps[1] == ((start + 1) & 3)
                    && steps[2] == ((start + 2) & 3)
                    && steps[3] == ((start + 3) & 3)
                {
                    0u8
                } else if steps[1] == ((start + 3) & 3)
                    && steps[2] == ((start + 2) & 3)
                    && steps[3] == ((start + 1) & 3)
                {
                    1u8
                } else {
                    continue;
                };
                let tint = if has_tints {
                    let t = self.solid_tints[idx];
                    if t == packed::UNKNOWN_TINT {
                        t
                    } else {
                        t & packed::WHITE
                    }
                } else {
                    packed::UNKNOWN_TINT
                };
                if narrow_mode {
                    let a0 = q[0].color & 0xFF00_0000;
                    if (q[1].color & 0xFF00_0000) == a0
                        && (q[2].color & 0xFF00_0000) == a0
                        && (q[3].color & 0xFF00_0000) == a0
                    {
                        let rgb0 = q[0].color & 0x00FF_FFFF;
                        let r = rgb0 & 255;
                        let g = (rgb0 >> 8) & 255;
                        let b = (rgb0 >> 16) & 255;
                        if tint == packed::WHITE {
                            if r == g && r == b {
                                cube_like_quads += 1;
                            }
                        } else if tint != packed::UNKNOWN_TINT {
                            let tr = (tint >> 16) & 255;
                            let tg = (tint >> 8) & 255;
                            let tb = tint & 255;
                            if (r == 0 || tr > 0)
                                && (g == 0 || tg > 0)
                                && (b == 0 || tb > 0)
                                && (r * tg).abs_diff(g * tr) <= tr.max(tg)
                                && (r * tb).abs_diff(b * tr) <= tr.max(tb)
                            {
                                cube_like_quads += 1;
                            }
                        }
                    }
                }

                let plane = p[0][axis] as usize;
                let slice_id = (axis * 2 + usize::from(dir)) * 17 + plane;
                let cell = (lo_w as usize) * 16 + (lo_u as usize);
                let word = cell >> 6;
                let bit = 1u64 << (cell & 63);
                if (seen_once[slice_id][word] & bit) != 0 {
                    has_overlap[slice_id][word] |= bit;
                    continue;
                }
                seen_once[slice_id][word] |= bit;

                let layer = q[0].layer;
                if (layer & OPAQUE_LAYER) == 0 {
                    continue;
                }
                let light = q[0].light;
                let color = q[0].color;
                if q[1].layer != layer
                    || q[2].layer != layer
                    || q[3].layer != layer
                    || q[1].light != light
                    || q[2].light != light
                    || q[3].light != light
                    || q[1].color != color
                    || q[2].color != color
                    || q[3].color != color
                {
                    continue;
                }
                // `steps` is a cyclic permutation of 0..4: 0=(0,0), 1=(1,0), 2=(1,1), 3=(0,1).
                let mut corner_uv = [[0u16; 2]; 4];
                for c in 0..4 {
                    let u_val = q[c].uv[0];
                    let v_val = q[c].uv[1];
                    if (u_val != 0 && u_val != 32768) || (v_val != 0 && v_val != 32768) {
                        ok = false;
                        break;
                    }
                    corner_uv[steps[c] as usize] = [u_val, v_val];
                }
                if !ok {
                    continue;
                }
                let [c00, c10, c11, c01] = corner_uv;
                let unswapped = c00[0] == c01[0]
                    && c10[0] == c11[0]
                    && c00[0] != c10[0]
                    && c00[1] == c10[1]
                    && c01[1] == c11[1]
                    && c00[1] != c01[1];
                let swapped = c00[0] == c10[0]
                    && c01[0] == c11[0]
                    && c00[0] != c01[0]
                    && c00[1] == c01[1]
                    && c10[1] == c11[1]
                    && c00[1] != c10[1];
                if !unswapped && !swapped {
                    continue;
                }
                let uv_key = ((start as u8) << 4)
                    | (dir << 3)
                    | (u8::from(swapped) << 2)
                    | (u8::from(c00[0] != 0) << 1)
                    | u8::from(c00[1] != 0);
                entries.push(GreedyEntry {
                    slice_id: slice_id as u8,
                    quad_idx: idx as u32,
                    u: lo_u as u8,
                    w: lo_w as u8,
                    key: GreedyMergeKey {
                        layer,
                        light,
                        color,
                        tint,
                        uv_key,
                    },
                });
            }

            if entries.len() < 2 {
                return;
            }

            // O(n) 102-bucket counting scatter over slice_id in 0..102, dropping any
            // entry whose cell became overlapped by a later coplanar quad.
            let mut counts = [0usize; 102];
            for e in entries.iter() {
                let s = usize::from(e.slice_id);
                let cell = usize::from(e.w) * 16 + usize::from(e.u);
                if (has_overlap[s][cell >> 6] & (1u64 << (cell & 63))) == 0 {
                    counts[s] += 1;
                }
            }
            let mut offsets = [0usize; 102];
            let mut total = 0usize;
            for s in 0..102 {
                let c = counts[s];
                if c >= 2 {
                    offsets[s] = total;
                    total += c;
                }
            }
            if total == 0 {
                return;
            }
            ordered.clear();
            ordered.resize(total, GreedyEntry::EMPTY);
            let mut write_pos = offsets;
            for &e in entries.iter() {
                let s = usize::from(e.slice_id);
                if counts[s] < 2 {
                    continue;
                }
                let cell = usize::from(e.w) * 16 + usize::from(e.u);
                if (has_overlap[s][cell >> 6] & (1u64 << (cell & 63))) != 0 {
                    continue;
                }
                ordered[write_pos[s]] = e;
                write_pos[s] += 1;
            }

            let immediate_min = if narrow_mode { 3 } else { 2 };
            let mut any_merged = false;
            let mut merged_3plus = 0usize;
            let mut consumed_3plus = 0usize;

            for (slice_id, &count) in counts.iter().enumerate() {
                if count < 2 {
                    continue;
                }
                let start = offsets[slice_id];
                let bucket = &ordered[start..start + count];
                let dir6 = slice_id / 17;
                let axis = dir6 / 2;
                let (u_axis, w_axis) = ((axis + 1) % 3, (axis + 2) % 3);
                let mut grid = [u32::MAX; 256];
                let mut keys = [GreedyMergeKey::EMPTY; 256];
                for e in bucket {
                    let cell = usize::from(e.w) * 16 + usize::from(e.u);
                    grid[cell] = e.quad_idx;
                    keys[cell] = e.key;
                }
                for w in 0..16usize {
                    for u in 0..16usize {
                        let cell = w * 16 + u;
                        let rep = grid[cell];
                        if rep == u32::MAX {
                            continue;
                        }
                        let key = keys[cell];
                        let mut width = 1usize;
                        while u + width < 16 {
                            let c = w * 16 + u + width;
                            if grid[c] == u32::MAX || keys[c] != key {
                                break;
                            }
                            width += 1;
                        }
                        let mut height = 1usize;
                        'outer: while w + height < 16 {
                            for du in 0..width {
                                let c = (w + height) * 16 + u + du;
                                if grid[c] == u32::MAX || keys[c] != key {
                                    break 'outer;
                                }
                            }
                            height += 1;
                        }
                        let area = width * height;
                        if area >= immediate_min {
                            if !any_merged {
                                any_merged = true;
                                keep.clear();
                                keep.resize(quads_len, true);
                                dims.clear();
                                dims.resize(quads_len, [1u8; 2]);
                            }
                            merged_3plus += 1;
                            consumed_3plus += area;
                            let rep_idx = rep as usize;
                            dims[rep_idx] = [width as u8, height as u8];
                            let u_end = (u + width) as f32;
                            let w_end = (w + height) as f32;
                            let u_hi_orig = (u + 1) as f32;
                            let w_hi_orig = (w + 1) as f32;
                            for v in &mut self.solid[rep_idx * 4..rep_idx * 4 + 4] {
                                if v.pos[u_axis] == u_hi_orig {
                                    v.pos[u_axis] = u_end;
                                }
                                if v.pos[w_axis] == w_hi_orig {
                                    v.pos[w_axis] = w_end;
                                }
                            }
                            for dw in 0..height {
                                for du in 0..width {
                                    let c = (w + dw) * 16 + u + du;
                                    if du != 0 || dw != 0 {
                                        keep[grid[c] as usize] = false;
                                    }
                                    grid[c] = u32::MAX;
                                }
                            }
                        } else if narrow_mode && area == 2 {
                            // Defer 1x2 pairs and retire only the starting cell so an
                            // adjacent cell can still start an `area >= 3` strip.
                            let partner_cell = if width == 2 { cell + 1 } else { cell + 16 };
                            pairs.push(GreedyPair {
                                rep,
                                partner: grid[partner_cell],
                                u_axis: u_axis as u8,
                                w_axis: w_axis as u8,
                                u: u as u8,
                                w: w as u8,
                                width: width as u8,
                                height: height as u8,
                            });
                            grid[cell] = u32::MAX;
                        } else {
                            grid[cell] = u32::MAX;
                        }
                    }
                }
            }

            if narrow_mode && !pairs.is_empty() {
                let valid_pairs = if any_merged {
                    pairs
                        .iter()
                        .filter(|p| {
                            let r = p.rep as usize;
                            let q = p.partner as usize;
                            keep[r] && keep[q] && dims[r] == [1, 1] && dims[q] == [1, 1]
                        })
                        .count()
                } else {
                    pairs.len()
                };
                let non_cube = quads_len.saturating_sub(cube_like_quads);
                let unmerged_cube = cube_like_quads
                    .saturating_sub(consumed_3plus)
                    .saturating_sub(valid_pairs * 2);
                if valid_pairs > 0
                    && unmerged_cube <= non_cube + merged_3plus + NARROW_PALETTE_MARGIN
                {
                    if !any_merged {
                        any_merged = true;
                        keep.clear();
                        keep.resize(quads_len, true);
                        dims.clear();
                        dims.resize(quads_len, [1u8; 2]);
                    }
                    for p in pairs.iter() {
                        let r = p.rep as usize;
                        let q = p.partner as usize;
                        if !keep[r] || !keep[q] || dims[r] != [1, 1] || dims[q] != [1, 1] {
                            continue;
                        }
                        dims[r] = [p.width, p.height];
                        keep[q] = false;
                        let u_end = (usize::from(p.u) + usize::from(p.width)) as f32;
                        let w_end = (usize::from(p.w) + usize::from(p.height)) as f32;
                        let u_hi_orig = (usize::from(p.u) + 1) as f32;
                        let w_hi_orig = (usize::from(p.w) + 1) as f32;
                        let ua = usize::from(p.u_axis);
                        let wa = usize::from(p.w_axis);
                        for v in &mut self.solid[r * 4..r * 4 + 4] {
                            if v.pos[ua] == u_hi_orig {
                                v.pos[ua] = u_end;
                            }
                            if v.pos[wa] == w_hi_orig {
                                v.pos[wa] = w_end;
                            }
                        }
                    }
                }
            }

            if !any_merged {
                return;
            }

            let mut write = 0usize;
            for read in 0..quads_len {
                if !keep[read] {
                    continue;
                }
                if write != read {
                    self.solid.copy_within(read * 4..read * 4 + 4, write * 4);
                    if has_tints {
                        self.solid_tints[write] = self.solid_tints[read];
                    }
                    if has_looks {
                        self.solid_looks[write] = self.solid_looks[read];
                    }
                }
                if has_looks && dims[read] != [1, 1] {
                    self.solid_looks[write].0[0] &= 0x3fff_ffff;
                }
                dims[write] = dims[read];
                write += 1;
            }
            self.solid.truncate(write * 4);
            if has_tints {
                self.solid_tints.truncate(write);
            }
            if has_looks {
                self.solid_looks.truncate(write);
            }
            self.solid_greedy.clear();
            self.solid_greedy.extend_from_slice(&dims[..write]);
        });
    }

    /// Every face emitted since `start` belongs to this block, including multipart,
    /// connected-texture pieces, overlays and duplicated/back-facing fluid faces.
    fn mark_owners(&mut self, start: [usize; 2], cell: [i32; 3]) {
        for (vertices, looks, first) in [
            (&self.solid, &mut self.solid_looks, start[0]),
            (&self.translucent, &mut self.translucent_looks, start[1]),
        ] {
            if vertices.len() == first || looks.len() * 4 != vertices.len() {
                continue;
            }
            let quads = vertices[first..].as_chunks::<4>().0;
            for (look, quad) in looks[first / 4..].iter_mut().zip(quads) {
                look.0[0] = (look.0[0] & 0x3fff_ffff) | QuadLook::owner_tag(quad, cell) << 30;
            }
        }
    }

    /// Record the state and source cell for the translated shader layout.
    fn record_source(&mut self, start: [usize; 2], source: TerrainSource) {
        for (vertices, sources, start) in [
            (&self.solid, &mut self.solid_sources, start[0]),
            (&self.translucent, &mut self.translucent_sources, start[1]),
        ] {
            if vertices.len() > start {
                sources.resize(start / 4, TerrainSource::default());
                sources.resize(vertices.len() / 4, source);
            }
        }
    }

    /// Computes the tight axis-aligned bounding box [min, max] of actual terrain geometry vertices.
    pub fn compute_bounds(&self) -> Option<[glam::Vec3; 2]> {
        if self.solid.is_empty() && self.translucent.is_empty() {
            return None;
        }
        // Four lanes at once: `Vec3`'s three scalar comparisons a vertex were 4 % of meshing.
        let mut min = glam::Vec3A::splat(f32::INFINITY);
        let mut max = glam::Vec3A::splat(f32::NEG_INFINITY);
        for v in self.solid.iter().chain(&self.translucent) {
            let p = glam::Vec3A::from_array(v.pos);
            min = min.min(p);
            max = max.max(p);
        }
        let pad = glam::Vec3::splat(Self::BOUNDS_PAD);
        Some([glam::Vec3::from(min) - pad, glam::Vec3::from(max) + pad])
    }
}
pub const ALL_VISIBLE: u64 = (1 << 36) - 1;
/// VisGraph.resolve: flood fill non-opaque cells and connect the faces each region touches.
#[cfg(test)]
fn visibility(pad: &Padded, info: &[Info]) -> u64 {
    let solid: Vec<bool> = info.iter().map(|i| i.solid).collect();
    let mut rows = Vec::new();
    solid_rows(pad, &solid, &mut rows);
    visibility_rows(&open_rows(&rows))
}
/// The section's cells that are not `isSolidRender`, by row (`y << 4 | z`, bit
/// x), from the padded rows of `MeshScratch::solid_rows`.
#[cfg(test)]
fn open_rows(solid: &[u32]) -> [u16; 256] {
    std::array::from_fn(|r| {
        let (y, z) = ((r >> 4) as i32, (r & 15) as i32);
        !(solid[((y + B) as usize) * P + (z + B) as usize] >> B) as u16
    })
}
/// The cells of `open` connected to `seeds` (a subset) within the row: an
/// occluded fill each way, doubling its reach at each step.
#[inline]
fn fill_row(seeds: u16, open: u16) -> u16 {
    let (mut up, mut through_up) = (seeds, open);
    let (mut down, mut through_down) = (seeds, open);
    for step in [1, 2, 4, 8] {
        up |= through_up & up << step;
        through_up &= through_up << step;
        down |= through_down & down >> step;
        through_down &= through_down >> step;
    }
    up | down
}
/// `visibility` on bit rows, one region at a time: a region grows a row at
/// a time (each row filled along its open runs at once) by sweeps over the
/// rows it can reach, until a sweep adds nothing.
fn visibility_rows(open: &[u16; 256]) -> u64 {
    let open_count: u32 = open.iter().map(|r| r.count_ones()).sum();
    if open_count == 4096 {
        return ALL_VISIBLE;
    }
    if open_count == 0 {
        return 0;
    }
    let mut unvisited = *open;
    let mut region = [0u16; 256];
    let mut result = 0u64;
    for start in 0..256 {
        while unvisited[start] != 0 {
            let seed = unvisited[start] & unvisited[start].wrapping_neg();
            region[start] = fill_row(seed, unvisited[start]);
            let (mut lo, mut hi) = (start, start);
            loop {
                let mut grown = false;
                let (first, last) = (lo.saturating_sub(16), (hi + 16).min(255));
                for r in (first..=last).chain((first..=last).rev()) {
                    let mut near = region[r];
                    if r >= 16 {
                        near |= region[r - 16];
                    }
                    if r + 16 < 256 {
                        near |= region[r + 16];
                    }
                    if r & 15 != 0 {
                        near |= region[r - 1];
                    }
                    if r & 15 != 15 {
                        near |= region[r + 1];
                    }
                    let reached = near & unvisited[r];
                    if reached & !region[r] != 0 {
                        region[r] = fill_row(reached, unvisited[r]);
                        (lo, hi) = (lo.min(r), hi.max(r));
                        grown = true;
                    }
                }
                if !grown {
                    break;
                }
            }
            let mut faces = 0u8;
            for r in lo..=hi {
                let row = std::mem::take(&mut region[r]);
                if row == 0 {
                    continue;
                }
                unvisited[r] &= !row;
                let (y, z) = (r >> 4, r & 15);
                faces |= u8::from(y == 0)
                    | u8::from(y == 15) << 1
                    | u8::from(z == 0) << 2
                    | u8::from(z == 15) << 3
                    | u8::from(row & 1 != 0) << 4
                    | u8::from(row & 0x8000 != 0) << 5;
            }
            // A single connected region touching all six faces sets every
            // pair (including the diagonal); unvisited cavities cannot add more.
            if faces == 0b11_1111 {
                return ALL_VISIBLE;
            }
            for a in 0..6 {
                if faces & (1 << a) != 0 {
                    for b in 0..6 {
                        if faces & (1 << b) != 0 {
                            result |= 1 << (a * 6 + b);
                        }
                    }
                }
            }
            if result == ALL_VISIBLE {
                return result;
            }
        }
    }
    result
}
#[cfg(test)]
mod mod_geometry_tests;
#[cfg(test)]
mod mod_sprites_tests;
#[cfg(test)]
mod mod_tint_tests;
#[cfg(test)]
mod particle_tests;
#[cfg(test)]
mod visibility_tests;
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Tint {
    None,
    Grass,
    /// `BlockTintSources.grassBlock`: grass in the world, none on its particles.
    GrassBlock,
    TallGrassUpper,
    SugarCane,
    LilyPad,
    Foliage,
    DryFoliage,
    Water,
    Constant(u32),
    Redstone(u8),
    Stem(u8),
    /// A block a mod registered tint sources for: its state's layers, by slot in
    /// `MeshTables::mod_tints`.
    Mod(u32),
}
/// Per-state data the mesher needs on every block, flattened for speed.
#[derive(Clone, Copy)]
struct Info {
    /// `isSolidRender`.
    solid: bool,
    /// `isCollisionShapeFullBlock`: AO faces flush with a full block sample outside it.
    full: bool,
    /// `isLightPermeable`: diagonal AO samples are taken through such side blocks.
    permeable: bool,
    /// `getShadeBrightness` (ambient occlusion contribution).
    shade: f32,
    emission: u8,
    /// `hdr_tier`.
    tier: u8,
    /// `emissiveRendering`: drawn and sampled at full brightness.
    emissive: bool,
    fluid: FluidState,
    model: bool,
    /// The state has a block entity (candidates for block-entity renderers).
    block_entity: bool,
    tints: [Tint; 2],
    tint_count: u8,
    /// A resource pack's Polytone colormap over its tints (an index in `MeshTables::colormaps`).
    colormap: Option<u16>,
    /// `OffsetType` as (max horizontal, max vertical): vertical 0 for XZ.
    offset: Option<(f32, f32)>,
    /// `isSolid()` (legacy), for fluid corner heights.
    legacy_solid: bool,
    /// `HalfTransparentBlock`/`LeavesBlock`: water sides show the overlay sprite.
    overlay: bool,
    /// `LeavesBlock`: with opaque leaves the faces between two leaf blocks are skipped.
    leaves: bool,
    /// A glass pane: connected-texture tiles take the cube's UVs on it (OptiFine's pane models
    /// drop vanilla's mirrored faces).
    pane: bool,
    /// A full opaque cube: `RenderShape::Model`, `can_occlude`, `solid_render`
    /// and a full collision shape. The only block leaf culling treats as solid.
    opaque_cube: bool,
    blocks_flow: bool,
    /// `instanceof IceBlock` (frosted ice too): fluids read it.
    ice: bool,
    /// A plant of no consequence far away: see [`small_plant`].
    small_plant: bool,
    /// Regular ice, the block the Opaque Ice option draws opaque; frosted ice
    /// keeps its see-through, cracking look.
    opaque_ice: bool,
    /// `MangroveRootsBlock`: vanilla skips only the up and down faces two of them share; leaf
    /// culling takes the sides too.
    roots: bool,
    sturdy: u8,
    /// Occlusion face per direction: 0 empty, 1 the full-block singleton, 2 partial.
    face: [u8; 6],
    /// Height from the bottom over which face `d`, flush with the `d` side, covers
    /// the full width (vertical faces: 1 when the whole square is covered).
    cover: [f32; 6],
}
/// The distinct [`Info`] rows, one `u32` per state: most states of a block read the row their
/// neighbours do (a million states, a few tens of thousands of distinct rows).
type InfoTable = horizon_core::interned_table::InternedTable<Info>;
impl horizon_core::interned_table::Interned for Info {
    type Key = InfoKey;
    fn key(&self) -> InfoKey {
        // Every field is named, so a new one does not compile until it is part of the key.
        let Info {
            solid,
            full,
            permeable,
            shade,
            emission,
            tier,
            emissive,
            fluid,
            model,
            block_entity,
            tints,
            tint_count,
            colormap,
            offset,
            legacy_solid,
            overlay,
            leaves,
            pane,
            opaque_cube,
            blocks_flow,
            ice,
            opaque_ice,
            small_plant,
            roots,
            sturdy,
            face,
            cover,
        } = *self;
        InfoKey(
            [
                solid,
                full,
                permeable,
                emissive,
                model,
                block_entity,
                legacy_solid,
                overlay,
                leaves,
                pane,
                opaque_cube,
                blocks_flow,
                ice,
                opaque_ice,
                small_plant,
                roots,
            ],
            (shade.to_bits(), emission, tier, tint_count, sturdy),
            fluid,
            tints,
            colormap,
            offset.map(|(h, v)| (h.to_bits(), v.to_bits())),
            face,
            cover.map(f32::to_bits),
        )
    }
}
#[derive(PartialEq, Eq, Hash)]
struct InfoKey(
    [bool; 16],
    (u32, u8, u8, u8, u8),
    FluidState,
    [Tint; 2],
    Option<u16>,
    Option<(u32, u32)>,
    [u8; 6],
    [u32; 6],
);
/// Whether Simplify Chunks Past leaves the state out: grass, ferns, flowers, bushes, saplings,
/// mushrooms and nether plants, by vanilla class. Nothing with a block entity, light, fluid or
/// full collision, and no crop, stem, cane, vine or tall flower.
fn small_plant(s: &StateFacts, fluid: FluidState, tint_count: u8) -> bool {
    const CLASSES: [&str; 9] = [
        "TallGrassBlock",
        "DryVegetationBlock",
        "BushBlock",
        "FlowerBlock",
        "MushroomBlock",
        "SaplingBlock",
        "NetherRootsBlock",
        "NetherSproutsBlock",
        "NetherFungusBlock",
    ];
    // Tall grass and large ferns are plain `DoublePlantBlock`s, as the pitcher plant is,
    // which has no tint.
    let tall_grass = s
        .classes
        .first()
        .is_some_and(|c| &**c == "DoublePlantBlock")
        && tint_count > 0;
    !s.block_entity
        && s.emission == 0
        && !s.full_collision
        && fluid.kind() == FluidKind::Empty
        && (tall_grass || CLASSES.iter().any(|c| s.has_class(c)))
}
/// Per-state flags read in hot meshing and leaf-culling loops, packed into one
/// byte (~30 KiB total) so the table stays in L1D instead of striding across
/// the ~3 MiB [`Info`] table.
#[derive(Clone, Copy, Debug)]
struct StateFlags(u8);
impl StateFlags {
    const LEAF: u8 = 1 << 0;
    const OPAQUE_CUBE: u8 = 1 << 1;
    const BLOCK_ENTITY: u8 = 1 << 2;
    const EMITS_LIGHT: u8 = 1 << 3;
    const OPAQUE_ICE: u8 = 1 << 4;
    const SMALL_PLANT: u8 = 1 << 5;
    const ROOTS: u8 = 1 << 6;
    const SPECIAL: u8 = Self::BLOCK_ENTITY | Self::EMITS_LIGHT;
    const LEAF_OR_OPAQUE: u8 = Self::LEAF | Self::OPAQUE_CUBE;

    #[inline]
    fn from_info(info: &Info) -> Self {
        let mut bits = 0;
        if info.leaves {
            bits |= Self::LEAF;
        }
        if info.opaque_cube {
            bits |= Self::OPAQUE_CUBE;
        }
        if info.block_entity {
            bits |= Self::BLOCK_ENTITY;
        }
        if info.emission > 0 {
            bits |= Self::EMITS_LIGHT;
        }
        if info.opaque_ice {
            bits |= Self::OPAQUE_ICE;
        }
        if info.small_plant {
            bits |= Self::SMALL_PLANT;
        }
        if info.roots {
            bits |= Self::ROOTS;
        }
        Self(bits)
    }

    fn build_table(info: &[Info]) -> Vec<Self> {
        info.iter().map(Self::from_info).collect()
    }

    #[inline]
    const fn is_leaf(self) -> bool {
        self.0 & Self::LEAF != 0
    }

    #[inline]
    const fn is_block_entity(self) -> bool {
        self.0 & Self::BLOCK_ENTITY != 0
    }

    #[inline]
    const fn emits_light(self) -> bool {
        self.0 & Self::EMITS_LIGHT != 0
    }

    #[inline]
    const fn is_small_plant(self) -> bool {
        self.0 & Self::SMALL_PLANT != 0
    }

    #[inline]
    const fn is_opaque_ice(self) -> bool {
        self.0 & Self::OPAQUE_ICE != 0
    }

    #[inline]
    const fn is_roots(self) -> bool {
        self.0 & Self::ROOTS != 0
    }

    #[inline]
    const fn is_special(self) -> bool {
        self.0 & Self::SPECIAL != 0
    }

    #[inline]
    const fn is_leaf_or_opaque(self) -> bool {
        self.0 & Self::LEAF_OR_OPAQUE != 0
    }

    /// Classifies the state for [`leaf_culling::LeafMask`]: `leaves` takes
    /// precedence over `opaque_cube` if both bits are ever set.
    #[inline]
    const fn leaf_cell(self) -> leaf_culling::Cell {
        const CELLS: [leaf_culling::Cell; 4] = [
            leaf_culling::Cell::Open,
            leaf_culling::Cell::Leaf,
            leaf_culling::Cell::Opaque,
            leaf_culling::Cell::Leaf,
        ];
        CELLS[(self.0 & Self::LEAF_OR_OPAQUE) as usize]
    }
}
/// Derived per-state facts, exposed for the section-mesh parity gate.
#[derive(Clone, Copy, Debug)]
pub struct MeshFacts {
    pub shade: f32,
    pub emissive: bool,
    pub legacy_solid: bool,
    pub light_permeable: bool,
    pub solid_render: bool,
    pub full_collision: bool,
    pub emission: u8,
    pub overlay: bool,
    pub tint_sources: u8,
}
pub struct MeshTables {
    info: InfoTable,
    /// `Info::solid` by state, packed apart: the opacity mask of a section
    /// reads 8,000 states, and a few bytes each stay in cache where `Info`
    /// does not.
    solid: Vec<bool>,
    /// By state, bit `d` set where its occlusion face toward direction `d` is the
    /// full block (`Info::face` 1): a face looking at it never shows.
    full_faces: Vec<u8>,
    /// Per-state AO and light facts packed into one byte each (`lighting::AoInfo`),
    /// keeping `lighting::ambient_occlusion`'s random neighbour lookups in L1D cache.
    /// Empty if any state cannot be represented losslessly (falls back to `info`).
    ao_info: Vec<lighting::AoInfo>,
    /// Per-state flags packed into one byte each (`StateFlags`) so hidden-block
    /// checks, leaf culling, and neighbour face culling stay in L1D cache.
    state_flags: Vec<StateFlags>,
    pub visibility: FaceVisibility,
    water_still: u16,
    water_flow: u16,
    water_overlay: u16,
    lava_still: u16,
    lava_flow: u16,
    /// Each mod fluid's sprites, in registration order; none draws it as water.
    mod_fluids: Vec<Option<ModFluidLayers>>,
    /// Vanilla's water and lava, where a mod restyles them.
    vanilla_water: Option<ModFluidLayers>,
    vanilla_lava: Option<ModFluidLayers>,
    animated_layers: Vec<bool>,
    /// The layers of the states mods colour (`register_block_tint_sources`).
    mod_tints: mod_tint::ModTints,
    /// The mods' section geometry renderers (`add_section_geometry`), in registration order.
    section_geometry: Arc<[mod_geometry::Renderer]>,
    /// The states mods pick face sprites for (`register_face_sprite_pickers`).
    face_pickers: mod_sprites::FacePickers,
    /// Resource packs' Polytone block and fluid colormaps (#11486), and the water's.
    colormaps: Vec<Arc<crate::environment::Colormap>>,
    water_colormap: Option<u16>,
}
/// What a mod's fluid, or a vanilla fluid a mod restyles, draws with ([`crate::fluid_models`]).
#[derive(Clone, Copy)]
struct ModFluidLayers {
    still: u16,
    flow: u16,
    overlay: Option<u16>,
    /// `0xRRGGBB`, or none for the biome's water colour.
    tint: Option<u32>,
    /// Whether its quads go with the translucent ones, as water's always do.
    translucent: bool,
}
/// Vanilla's four biome colour functions (`BiomeColors`) with what the packs replace them by:
/// `biome_colors` (a colormap or a flat colour), else the colormap a block modifier gives
/// `grass_block`, `oak_leaves` or `leaf_litter`, or a fluid modifier gives water, which Polytone
/// spreads to every block of that function. Each with the tints that read it.
fn biome_functions(
    pack_root: &horizon_assets::resource_source::ResourceSource,
    modifiers: &[(bool, horizon_polytone::Targets, String)],
) -> Vec<(&'static [Tint], crate::environment::Colormap)> {
    use crate::environment::Colormap;
    use horizon_polytone::colors::BiomeColor;
    const FUNCTIONS: [(&str, &str, &[Tint]); 4] = [
        (
            "grass",
            "minecraft:grass_block",
            &[
                Tint::Grass,
                Tint::GrassBlock,
                Tint::TallGrassUpper,
                Tint::SugarCane,
            ],
        ),
        ("foliage", "minecraft:oak_leaves", &[Tint::Foliage]),
        ("dry_foliage", "minecraft:leaf_litter", &[Tint::DryFoliage]),
        ("water", "minecraft:water", &[Tint::Water]),
    ];
    let colors = horizon_polytone::colors::PackColors::from_files(
        pack_root.namespaces("assets").into_iter().map(|namespace| {
            let base = format!("assets/{namespace}/polytone");
            (
                pack_root
                    .read_to_string(&format!("{base}/color.properties"))
                    .ok(),
                pack_root
                    .read_to_string(&format!("{base}/colors.json"))
                    .ok(),
            )
        }),
    );
    FUNCTIONS
        .into_iter()
        .filter_map(|(function, block, tints)| {
            let colormap = match colors.biome_color(function) {
                Some(BiomeColor::Flat(rgb)) => Some(Colormap::flat(rgb)),
                Some(BiomeColor::Colormap(id)) => Colormap::load(pack_root, &id),
                None => modifiers
                    .iter()
                    .find(|(fluid, targets, _)| {
                        *fluid == (function == "water") && targets.matches(block, |_| false)
                    })
                    .and_then(|(_, _, id)| Colormap::load(pack_root, id)),
            }?;
            Some((tints, colormap))
        })
        .collect()
}
fn redstone_color(power: u8) -> u32 {
    // RedstoneWireBlock.COLORS, or a pack's.
    if let Some(color) = crate::pack_palette::redstone(power) {
        return color;
    }
    let f = f32::from(power) / 15.0;
    let r = f * 0.6 + if f > 0.0 { 0.4 } else { 0.3 };
    let g = (f * f * 0.7 - 0.5).clamp(0.0, 1.0);
    let b = (f * f * 0.6 - 0.7).clamp(0.0, 1.0);
    ((r * 255.0) as u32) << 16 | ((g * 255.0) as u32) << 8 | (b * 255.0) as u32
}

fn stem_color(age: u8) -> u32 {
    let a = u32::from(age);
    (a * 32) << 16 | (255 - a * 8) << 8 | (a * 4)
}
/// `BlockTintSource.color(state)` of a vanilla tint: `grass` is `GrassColor.getDefaultColor()`.
fn default_color(tint: Tint, grass: u32) -> Option<u32> {
    Some(match tint {
        Tint::None | Tint::SugarCane | Tint::Water | Tint::Mod(_) => return None,
        Tint::Grass | Tint::GrassBlock | Tint::TallGrassUpper => grass & 0xFF_FFFF,
        Tint::Foliage => 0x48_B518,
        Tint::DryFoliage => 0x5C_3C32,
        Tint::LilyPad => 0x71_C35C,
        Tint::Constant(c) => c,
        Tint::Redstone(p) => redstone_color(p),
        Tint::Stem(age) => stem_color(age),
    })
}
/// The [`TintSource`] a vanilla tint colours a face with in the world.
fn source_of(tint: Tint) -> Option<TintSource> {
    Some(match tint {
        Tint::None | Tint::Mod(_) => return None,
        Tint::Grass | Tint::GrassBlock | Tint::TallGrassUpper | Tint::SugarCane => {
            TintSource::Grass
        }
        Tint::Foliage => TintSource::Foliage,
        Tint::DryFoliage => TintSource::DryFoliage,
        Tint::Water => TintSource::Water,
        Tint::LilyPad => TintSource::Fixed(0x20_8030),
        Tint::Constant(c) => TintSource::Fixed(c),
        Tint::Redstone(p) => TintSource::Fixed(redstone_color(p)),
        Tint::Stem(age) => TintSource::Fixed(stem_color(age)),
    })
}
/// `BlockTintSource.colorInWorld` of a vanilla tint at section-local `[x, y, z]`, or `None`
/// for an untinted (-1) layer.
fn world_tint(tint: Tint, tints: &mut Tints, [x, y, z]: [i32; 3]) -> Option<u32> {
    Some(match tint {
        Tint::None | Tint::Mod(_) => return None,
        Tint::Grass | Tint::GrassBlock | Tint::SugarCane => tints.get(Resolver::Grass, x, y, z),
        Tint::TallGrassUpper => tints.get(Resolver::Grass, x, y, z),
        Tint::Foliage => tints.get(Resolver::Foliage, x, y, z),
        Tint::DryFoliage => tints.get(Resolver::Dry, x, y, z),
        Tint::Water => tints.water(x, y, z),
        Tint::Constant(c) => c,
        Tint::LilyPad => 0x20_8030,
        Tint::Redstone(p) => redstone_color(p),
        Tint::Stem(age) => stem_color(age),
    })
}
impl MeshTables {
    /// Whether a mod section-geometry renderer would add quads to a mesh, even an
    /// all-air section's (`Mesher::mesh_reusing`): such sections cannot be resolved
    /// with an empty mesh off the meshing workers.
    pub(crate) fn has_section_geometry(&self) -> bool {
        !self.section_geometry.is_empty()
    }

    pub fn new(
        assets: &Assets,
        render: &RenderAssets,
        facts: &BlockFacts,
        visibility: FaceVisibility,
        mod_tint_values: Option<ModTintValues>,
    ) -> crate::Result<Self> {
        // Terrain vertices keep the sprite layer below `OPAQUE_LAYER`.
        let layers = render.sprite_layers.values().max().map_or(0, |l| l + 1);
        if layers > u32::from(OPAQUE_LAYER) {
            return Err(
                format!("{layers} block sprites, terrain vertices index {OPAQUE_LAYER}").into(),
            );
        }
        let layer = |name: &str| -> crate::Result<u16> {
            render
                .sprite_layers
                .get(name)
                .map(|&l| l as u16)
                .ok_or_else(|| format!("missing fluid sprite {name}").into())
        };
        let fluid_models = crate::fluid_models::resolved();
        let mod_fluids = horizon_world::fluid::mod_fluids()
            .into_iter()
            .map(|(_, fluid)| {
                let model = fluid_models.iter().find(|model| model.fluid == fluid.id)?;
                Some(ModFluidLayers {
                    still: layer(&model.still).ok()?,
                    flow: layer(&model.flowing).ok()?,
                    overlay: model.overlay.as_deref().and_then(|name| layer(name).ok()),
                    tint: match model.tint {
                        crate::fluid_models::FluidTint::Biome => None,
                        crate::fluid_models::FluidTint::Fixed(tint) => Some(tint),
                    },
                    translucent: true,
                })
            })
            .collect();
        // Vanilla's fluid with a mod's changes: each sprite the mod leaves out, or no pack has,
        // stays vanilla's.
        let restyled = |ids, still: u16, flow: u16, overlay: Option<u16>| {
            let over = crate::fluid_models::vanilla_override(ids)?;
            // (a name can hold a layer that is only the missing texture's)
            let sprite = |name: Option<String>| {
                name.filter(|name| !render.missing_sprites.contains(name))
                    .and_then(|name| layer(&name).ok())
            };
            let still = sprite(over.still).unwrap_or(still);
            let flow = sprite(over.flowing).unwrap_or(flow);
            let overlay = sprite(over.overlay).or(overlay);
            let translucent = [Some(still), Some(flow), overlay]
                .into_iter()
                .flatten()
                .any(|layer| render.translucent_layers.get(usize::from(layer)) == Some(&true));
            Some(ModFluidLayers {
                still,
                flow,
                overlay,
                tint: over.tint,
                translucent,
            })
        };
        let vanilla_water = restyled(
            crate::fluid_models::VANILLA_WATER,
            layer("minecraft:block/water_still")?,
            layer("minecraft:block/water_flow")?,
            Some(layer("minecraft:block/water_overlay")?),
        );
        let vanilla_lava = restyled(
            crate::fluid_models::VANILLA_LAVA,
            layer("minecraft:block/lava_still")?,
            layer("minecraft:block/lava_flow")?,
            None,
        );
        let max_animated = render.animations.iter().map(|a| a.layer).max().unwrap_or(0);
        let mut animated_layers = vec![false; max_animated as usize + 1];
        for animation in &render.animations {
            animated_layers[animation.layer as usize] = true;
        }
        let mut covers = std::collections::HashMap::new();
        let mut info = Vec::with_capacity(facts.states.len());
        for (id, s) in facts.states.iter().enumerate() {
            let state = assets
                .registry
                .state(BlockStateId(id as u32))
                .ok_or("missing registry state")?;
            let props = &state.properties;
            let prop = |k: &str| -> u8 { props.get(k).and_then(|v| v.parse().ok()).unwrap_or(0) };
            let name = s.name.strip_prefix("minecraft:").unwrap_or(&s.name);
            // BlockColors.createDefault: tint sources by block.
            let (tints, tint_count) = match name {
                "large_fern" | "tall_grass" => {
                    if props.get("half").map(String::as_str) == Some("upper") {
                        ([Tint::TallGrassUpper; 2], 1)
                    } else {
                        ([Tint::Grass; 2], 1)
                    }
                }
                "fern" | "short_grass" | "potted_fern" | "bush" => ([Tint::Grass; 2], 1),
                "grass_block" => ([Tint::GrassBlock; 2], 1),
                "sugar_cane" => ([Tint::SugarCane; 2], 1),
                "pink_petals" | "wildflowers" => ([Tint::None, Tint::Grass], 2),
                "spruce_leaves" => ([Tint::Constant(0x61_9961); 2], 1),
                "birch_leaves" => ([Tint::Constant(0x80_A755); 2], 1),
                "oak_leaves" | "jungle_leaves" | "acacia_leaves" | "dark_oak_leaves" | "vine"
                | "mangrove_leaves" => ([Tint::Foliage; 2], 1),
                "leaf_litter" => ([Tint::DryFoliage; 2], 1),
                "water_cauldron" => ([Tint::Water; 2], 1),
                // Their in-world colour is the particle-only source's -1.
                "water" | "bubble_column" => ([Tint::None; 2], 1),
                "redstone_wire" => ([Tint::Redstone(prop("power")); 2], 1),
                "attached_melon_stem" | "attached_pumpkin_stem" => {
                    ([Tint::Constant(0xE0_C71C); 2], 1)
                }
                "melon_stem" | "pumpkin_stem" => ([Tint::Stem(prop("age")); 2], 1),
                "lily_pad" => ([Tint::LilyPad; 2], 1),
                _ => ([Tint::None; 2], 0),
            };
            // getShadeBrightness overrides; the default is 0.2 for full collision shapes.
            let overrides = [
                "TransparentBlock",
                "BarrierBlock",
                "LightBlock",
                "StructureVoidBlock",
            ];
            let shade = if overrides.iter().any(|c| s.has_class(c)) {
                1.0
            } else if s.has_class("SoulSandBlock") || s.has_class("MudBlock") {
                0.2
            } else if s.has_class("SnowLayerBlock") {
                if prop("layers") == 8 { 0.2 } else { 1.0 }
            } else if s.full_collision {
                0.2
            } else {
                1.0
            };
            let emissive = name == "magma_block"
                || (matches!(name, "sculk_sensor" | "calibrated_sculk_sensor")
                    && props.get("sculk_sensor_phase").map(String::as_str) == Some("active"));
            // OffsetType.XZ/XYZ with getMaxHorizontalOffset/getMaxVerticalOffset.
            let offset = s.max_offset();
            let mut face = [0u8; 6];
            let mut cover = [0f32; 6];
            // A server's visibility knows no state (`FaceVisibility::empty`):
            // it meshes no fluid, so these stay unset.
            for d in Direction::ALL
                .into_iter()
                .filter(|_| !visibility.is_empty())
            {
                let (face_id, shape) = visibility
                    .occlusion_face(BlockStateId(id as u32), d)
                    .ok_or("missing occlusion face")?;
                face[d as usize] = face_id.min(2) as u8;
                cover[d as usize] = *covers
                    .entry((face_id, d as u8))
                    .or_insert_with(|| fluid::coverage(shape, d));
            }
            let fluid = FluidState::from_block(state)?;
            let small_plant = small_plant(s, fluid, tint_count);
            info.push(Info {
                solid: s.solid_render,
                full: s.full_collision,
                permeable: !s.solid_render || s.dampening == 0,
                shade,
                emission: s.emission,
                tier: hdr_tier(name, s.emission),
                emissive,
                fluid,
                model: s.render_shape == RenderShape::Model,
                block_entity: s.block_entity,
                tints,
                tint_count,
                colormap: None,
                offset,
                legacy_solid: s.legacy_solid,
                overlay: s.has_class("HalfTransparentBlock") || s.has_class("LeavesBlock"),
                leaves: s.has_class("LeavesBlock"),
                pane: pane::is_pane(s),
                opaque_cube: leaf_culling::opaque_cube(
                    s.render_shape,
                    s.can_occlude,
                    s.solid_render,
                    s.full_collision,
                ),
                blocks_flow: assets.blocks_fluid_flow.contains(&*s.name),
                ice: s.has_class("IceBlock"),
                opaque_ice: s.has_class("IceBlock") && !s.has_class("FrostedIceBlock"),
                small_plant,
                roots: s.has_class("MangroveRootsBlock"),
                sturdy: s.sturdy_full,
                face,
                cover,
            });
        }
        let mut tables = Self {
            solid: info.iter().map(|i| i.solid).collect(),
            full_faces: info
                .iter()
                .map(|i| (0..6).fold(0, |bits, d| bits | u8::from(i.face[d] == 1) << d))
                .collect(),
            ao_info: lighting::AoInfo::build_table(&info),
            state_flags: StateFlags::build_table(&info),
            info: info.into_iter().collect(),
            visibility,
            water_still: layer("minecraft:block/water_still")?,
            water_flow: layer("minecraft:block/water_flow")?,
            water_overlay: layer("minecraft:block/water_overlay")?,
            lava_still: layer("minecraft:block/lava_still")?,
            lava_flow: layer("minecraft:block/lava_flow")?,
            mod_fluids,
            vanilla_water,
            vanilla_lava,
            animated_layers,
            colormaps: Vec::new(),
            water_colormap: None,
            mod_tints: mod_tint::ModTints::default(),
            section_geometry: mod_geometry::registered(),
            face_pickers: mod_sprites::FacePickers::new(
                &assets.registry,
                &render.sprite_layers,
                mod_sprites::registered(),
            ),
        };
        if let Some(registered) = mod_tint::registered() {
            tables.apply_tint_layers(&assets.registry, registered, mod_tint_values)?;
        } else if !tables.section_geometry.is_empty() || !tables.face_pickers.is_empty() {
            tables.mod_tints.values =
                Some(mod_tint_values.ok_or(
                    "section geometry or a face sprite picker needs game-prepared metadata",
                )?);
        }
        Ok(tables)
    }
    /// These tables with the colormaps of the Polytone block and fluid modifiers of the packs
    /// merged at `pack_root` (wiki "Colormaps"): a tinted block they target takes its colour
    /// from the colormap, and its own tint where the colormap's pixel is transparent. Vanilla's
    /// four biome colour functions take the packs' `biome_colors` first (wiki "Custom Colors").
    #[must_use]
    pub fn with_polytone_colormaps(
        mut self,
        pack_root: &horizon_assets::resource_source::ResourceSource,
        registry: &horizon_world::registry::BlockRegistry,
    ) -> Self {
        let modifiers = crate::environment::polytone_colormap_modifiers(pack_root);
        let biome_functions = biome_functions(pack_root, &modifiers);
        if modifiers.is_empty() && biome_functions.is_empty() {
            return self;
        }
        let mut loaded: std::collections::HashMap<String, Option<u16>> = Default::default();
        let mut index = |id: &str, colormaps: &mut Vec<Arc<crate::environment::Colormap>>| {
            *loaded.entry(id.to_owned()).or_insert_with(|| {
                let colormap = crate::environment::Colormap::load(pack_root, id)?;
                colormaps.push(Arc::new(colormap));
                Some((colormaps.len() - 1) as u16)
            })
        };
        for (tints, colormap) in biome_functions {
            self.colormaps.push(Arc::new(colormap));
            let i = Some((self.colormaps.len() - 1) as u16);
            if tints == [Tint::Water] {
                self.water_colormap = i;
            }
            self.rewrite_info(|_, info| {
                let own = &info.tints[..usize::from(info.tint_count).min(2)];
                if own.iter().any(|t| tints.contains(t)) {
                    info.colormap = i;
                }
            });
        }
        let water_function = self.water_colormap;
        for (fluid, targets, id) in &modifiers {
            if *fluid && water_function.is_some() {
                continue;
            }
            if *fluid {
                if targets.matches("minecraft:water", |_| false) {
                    self.water_colormap = index(id, &mut self.colormaps);
                }
                continue;
            }
            let Some(i) = index(id, &mut self.colormaps) else {
                continue;
            };
            self.rewrite_info(|state, info| {
                let Some(block) = registry.state(BlockStateId(state as u32)) else {
                    return;
                };
                if info.tint_count > 0 && targets.matches(&block.name, |_| false) {
                    info.colormap = Some(i);
                }
            });
        }
        self
    }
    /// Every state's row, changed by `edit(state, row)`; equal rows are kept once again.
    fn rewrite_info(&mut self, mut edit: impl FnMut(usize, &mut Info)) {
        let mut builder =
            horizon_core::interned_table::InternedBuilder::with_capacity(self.info.len());
        for (state, row) in self.info.iter().enumerate() {
            let mut row = *row;
            edit(state, &mut row);
            builder.push(row);
        }
        self.info = builder.finish();
    }
    /// Whether a terrain sprite layer has an animated clip.
    pub fn is_animated(&self, layer: u16) -> bool {
        self.animated_layers
            .get(layer as usize)
            .copied()
            .unwrap_or(false)
    }
    /// HDR output's tier of a state (`hdr_tier`), for what meshes it elsewhere (the LOD tiles).
    pub fn hdr_tier(&self, state: BlockStateId) -> u8 {
        self.info.get(state.0 as usize).map_or(0, |i| i.tier)
    }
    pub fn facts(&self, state: BlockStateId) -> Option<MeshFacts> {
        let i = self.info.get(state.0 as usize)?;
        Some(MeshFacts {
            shade: i.shade,
            emissive: i.emissive,
            legacy_solid: i.legacy_solid,
            light_permeable: i.permeable,
            solid_render: i.solid,
            full_collision: i.full,
            emission: i.emission,
            overlay: i.overlay,
            tint_sources: i.tint_count,
        })
    }
    /// Whether `state` is a full opaque cube: the only block leaf culling
    /// treats as a solid neighbour. Glass, fluids, slabs, stairs and models
    /// that only partly fill their block are not.
    pub fn opaque_cube(&self, state: BlockStateId) -> bool {
        self.info
            .get(state.0 as usize)
            .is_some_and(|i| i.opaque_cube)
    }
    /// `BlockTintSource.color(state)`: block-model colour without a level.
    /// `grass` is `GrassColor.getDefaultColor()` from the active pack's colormap.
    /// Untinted faces, blank sources and invalid tint indices return `None`.
    pub fn default_tint(&self, state: BlockStateId, index: i32, grass: u32) -> Option<u32> {
        let info = self.info.get(state.0 as usize)?;
        if index < 0 || index >= i32::from(info.tint_count) {
            return None;
        }
        let Tint::Mod(slot) = info.tints[0] else {
            return default_color(info.tints[index as usize], grass);
        };
        match &self.mod_tints.layers[slot as usize][index as usize] {
            ModLayer::Tint(tint) => default_color(*tint, grass),
            ModLayer::Split { hand, .. } => Some(*hand),
            ModLayer::WaterParticles => None,
            ModLayer::Source(source) => Some(
                source.color(
                    &self.mod_tints.values().states[state.0 as usize],
                    self.mod_tints.values().metadata.as_ref(),
                ) & 0xFF_FFFF,
            ),
        }
    }
    /// What tint source `index` (a face's `tintindex`) of `state` colours a face with in the
    /// world, for drawing the block elsewhere ([`crate::block_sprites`]): `None` for an untinted
    /// face. Grass blocks, tall grass and sugar cane are `Grass`; redstone and stems are their
    /// colour at the state's power and age. A mod's own source has no position here: its
    /// `color(state)`.
    pub fn tint_source(&self, state: BlockStateId, index: i32) -> Option<TintSource> {
        let info = self.info.get(state.0 as usize)?;
        if index < 0 || index >= i32::from(info.tint_count) {
            return None;
        }
        let Tint::Mod(slot) = info.tints[0] else {
            return source_of(info.tints[index as usize]);
        };
        match &self.mod_tints.layers[slot as usize][index as usize] {
            ModLayer::Tint(tint) => source_of(*tint),
            ModLayer::Split { world, .. } => Some(TintSource::Fixed(*world)),
            ModLayer::WaterParticles => None,
            ModLayer::Source(source) => Some(TintSource::Fixed(
                source.color(
                    &self.mod_tints.values().states[state.0 as usize],
                    self.mod_tints.values().metadata.as_ref(),
                ) & 0xFF_FFFF,
            )),
        }
    }
    /// `TerrainParticle`'s colour: tint source 0's `colorAsTerrainParticle`,
    /// which is the in-world (biome-blended) colour except on grass blocks,
    /// whose dirt crumbs stay untinted. `None` when the state has no source.
    /// `region[dz][dx]` are the chunks around `pos`'s chunk (centre 1,1); `nether_shading` is
    /// the level's `CardinalLighting.NETHER`, for a mod's source that reads it.
    pub fn terrain_particle_tint(
        &self,
        state: BlockStateId,
        pos: [i32; 3],
        region: &[[Option<&Chunk>; 3]; 3],
        biomes: &Biomes,
        zoom: BiomeZoom,
        blend_radius: i32,
        nether_shading: bool,
    ) -> Option<u32> {
        let info = self.info.get(state.0 as usize)?;
        let [x, y, z] = pos;
        let origin = [x >> 4, z >> 4, y & !15];
        let mut tints =
            Tints::new(region, biomes, zoom, blend_radius, origin, &[]).with_colormaps(self);
        let local = [x & 15, y & 15, z & 15];
        let tinted = (state.0, info);
        self.tint_at(tinted, 0, &mut tints, local, nether_shading, true)
    }
    /// The water colour at `pos` as the fluid mesher tints water there: the packs' water
    /// colormap, else the biome's water colour blended over `blend_radius`. Water has no
    /// model tint (`block_tints` answers none for it); its faces take this.
    pub fn water_tint(
        &self,
        pos: [i32; 3],
        region: &[[Option<&Chunk>; 3]; 3],
        biomes: &Biomes,
        zoom: BiomeZoom,
        blend_radius: i32,
    ) -> u32 {
        let [x, y, z] = pos;
        let origin = [x >> 4, z >> 4, y & !15];
        let mut tints =
            Tints::new(region, biomes, zoom, blend_radius, origin, &[]).with_colormaps(self);
        tints.water(x & 15, y & 15, z & 15)
    }
    /// `BlockColors` for each of the state's tint indices at `pos`, as the
    /// chunk mesher tints them (grass blocks included): `None` for an
    /// untinted (-1) layer. For block models drawn outside the chunk mesh; `nether_shading` as
    /// for [`MeshTables::terrain_particle_tint`].
    pub fn block_tints(
        &self,
        state: BlockStateId,
        pos: [i32; 3],
        region: &[[Option<&Chunk>; 3]; 3],
        biomes: &Biomes,
        zoom: BiomeZoom,
        blend_radius: i32,
        nether_shading: bool,
    ) -> impl Fn(i32) -> Option<u32> + use<> {
        let colors: Vec<Option<u32>> =
            self.info
                .get(state.0 as usize)
                .map_or_else(Vec::new, |info| {
                    let [x, y, z] = pos;
                    let origin = [x >> 4, z >> 4, y & !15];
                    let mut tints = Tints::new(region, biomes, zoom, blend_radius, origin, &[])
                        .with_colormaps(self);
                    let local = [x & 15, y & 15, z & 15];
                    (0..i32::from(info.tint_count))
                        .map(|i| {
                            self.tint_at(
                                (state.0, info),
                                i,
                                &mut tints,
                                local,
                                nether_shading,
                                false,
                            )
                        })
                        .collect()
                });
        move |index| {
            usize::try_from(index)
                .ok()
                .and_then(|i| colors.get(i).copied().flatten())
        }
    }
    /// Tint source `index` of a state (its id and info) at section-local `pos` of `tints`'
    /// section: its `colorInWorld`, or with `particle` its `colorAsTerrainParticle`; `None` for
    /// an untinted (-1) layer. `nether` is the level's `CardinalLighting.NETHER`.
    fn tint_at(
        &self,
        (id, info): (u32, &Info),
        index: i32,
        tints: &mut Tints,
        pos @ [x, y, z]: [i32; 3],
        nether: bool,
        particle: bool,
    ) -> Option<u32> {
        if index < 0 || index >= i32::from(info.tint_count) {
            return None;
        }
        if let Some(colormap) = info.colormap
            && let Some(colour) = tints.colormap(colormap, x, y, z)
        {
            return Some(colour);
        }
        let Tint::Mod(slot) = info.tints[0] else {
            let tint = info.tints[(index as usize).min(1)];
            if particle && tint == Tint::GrassBlock {
                return None;
            }
            return world_tint(tint, tints, pos);
        };
        match &self.mod_tints.layers[slot as usize][index as usize] {
            ModLayer::Tint(Tint::GrassBlock) if particle => None,
            ModLayer::Tint(tint) => world_tint(*tint, tints, pos),
            ModLayer::Split { world, .. } => Some(*world),
            ModLayer::WaterParticles if particle => Some(tints.get(Resolver::Water, x, y, z)),
            ModLayer::WaterParticles => None,
            ModLayer::Source(source) => Some(mod_tint::ask(
                self,
                &**source,
                (id, index),
                tints,
                pos,
                nether,
                particle,
            )),
        }
    }
    /// `ModelBlockRenderer.tesselateFlat`'s light coords (`LightCoordsUtil`
    /// packing, the quad's own emission included) for `quad` of `state`
    /// drawn as the only block at `pos`, as `MovingBlockRenderState` gives
    /// it: `light` is the world's stored light (sky << 4 | block) at a
    /// position. For block models drawn outside the chunk mesh.
    pub fn flat_light<M>(
        &self,
        state: BlockStateId,
        pos: [i32; 3],
        quad: &horizon_assets::bake::ModelQuad<M>,
        light: impl Fn([i32; 3]) -> u8,
    ) -> u32 {
        let own = self.info.get(state.0 as usize);
        let full = own.is_some_and(|i| i.full);
        let at = lighting::flat_position(pos, &quad.positions, quad.facing, quad.cull, full);
        let packed = light(at);
        let coords = match own {
            Some(own) => lighting::packed_coords(own, packed),
            None => u32::from(packed & 15) << 4 | u32::from(packed >> 4) << 20,
        };
        lighting::with_min(coords, quad.light)
    }
    /// `BlockState.getOffset` for blocks with a random model offset.
    pub fn offset(&self, state: BlockStateId, x: i32, z: i32) -> Option<[f64; 3]> {
        offset(self.info.get(state.0 as usize)?, x, z)
    }
}
/// `OffsetType.XZ`/`XYZ`: a per-column jitter from `Mth.getSeed(x, 0, z)`.
fn offset(info: &Info, x: i32, z: i32) -> Option<[f64; 3]> {
    Some(horizon_items::blocks::column_offset(info.offset?, x, z))
}
/// Border width: smooth lighting samples up to two blocks out along a face normal.
const B: i32 = 2;
const P: usize = 16 + 2 * B as usize;
#[inline]
fn pi(x: i32, y: i32, z: i32) -> usize {
    ((y + B) as usize * P + (z + B) as usize) * P + (x + B) as usize
}
/// `pi`'s index offset of a step `n`: `pi(p + n) - pi(p)`, so the samples
/// around a cell are `base + step_index(n)` rather than another `pi`.
#[inline]
const fn step_index(n: [i32; 3]) -> isize {
    (n[0] + P as i32 * n[2] + (P * P) as i32 * n[1]) as isize
}
/// Blocks and light of one section plus a `B`-block border.
#[derive(Default)]
struct Padded {
    blocks: Vec<u32>,
    light: Vec<u8>,
}
impl Padded {
    #[cfg(test)]
    fn new(region: &[[Option<&Chunk>; 3]; 3], sy: i32) -> Self {
        let mut pad = Self::default();
        pad.fill(region, sy, &mut Box::new([0; 4096]));
        pad
    }
    fn fill(&mut self, region: &[[Option<&Chunk>; 3]; 3], sy: i32, own: &mut [u32; 4096]) {
        self.blocks.resize(P * P * P, 0);
        self.light.resize(P * P * P, 0);
        let base_y = region[1][1].map_or(MIN_Y, Chunk::min_y) + sy * 16;
        let center = region[1][1];
        if let Some(c) = center {
            c.sections[sy as usize].unpack(own);
        } else {
            own.fill(0);
        }
        // The section's cells, then the border's, one neighbouring section at a time: each is
        // found once, and its rows are read together.
        for ys in SPANS {
            let wy = base_y + ys.0;
            for (rz, zs) in SPANS.into_iter().enumerate() {
                for (rx, (x0, width)) in SPANS.into_iter().enumerate() {
                    let source = match region[rz][rx] {
                        None => Source::Missing,
                        Some(c) => match c.section_at(wy) {
                            Ok(section) => Source::Section(section),
                            Err(light) => Source::Outside(light),
                        },
                    };
                    let own = (rx == 1 && rz == 1 && ys.0 == 0).then_some(&*own);
                    if width == 16 {
                        self.fill_box::<16>(&source, own, x0, ys, zs, (center, base_y));
                    } else {
                        self.fill_box::<{ B as usize }>(&source, own, x0, ys, zs, (center, base_y));
                    }
                }
            }
        }
    }
    /// Fills the cells `x0..x0 + W` of the rows `ys` by `zs` (each a start and a length), which
    /// all lie in one section, from `source`. `own` is the centre section, already unpacked.
    fn fill_box<const W: usize>(
        &mut self,
        source: &Source,
        own: Option<&[u32; 4096]>,
        x0: i32,
        ys: (i32, usize),
        (z0, rows): (i32, usize),
        (center, base_y): (Option<&Chunk>, i32),
    ) {
        for y in ys.0..ys.0 + ys.1 as i32 {
            let wy = base_y + y;
            let row = pi(x0, y, z0);
            let blocks = &mut self.blocks[row..][..(rows - 1) * P + W];
            let light = &mut self.light[row..][..(rows - 1) * P + W];
            let at = crate::chunk::index(x0, wy, z0);
            let Source::Section(section) = source else {
                let runs = blocks.chunks_mut(P).zip(light.chunks_mut(P));
                for (z, (blocks, light)) in (z0..).zip(runs) {
                    let edge = (center, wy, z);
                    fill_run(
                        &mut blocks[..W],
                        &mut light[..W],
                        source,
                        None,
                        at,
                        x0,
                        edge,
                    );
                }
                continue;
            };
            match own {
                Some(own) => {
                    let own = own[at..][..256].as_chunks::<16>().0;
                    for (row, own) in blocks.chunks_mut(P).zip(own) {
                        row[..W].copy_from_slice(&own[..W]);
                    }
                }
                None => section.blocks.get_rows::<W>(at, rows, blocks, P),
            }
            section.light.copy_rows::<W>(at, rows, light, P);
        }
    }
}
/// The padded coordinates along one axis by the section they lie in: start and length.
const SPANS: [(i32, usize); 3] = [(-B, B as usize), (0, 16), (16, B as usize)];
/// Where the cells of one chunk column at one height come from (`Padded::fill`).
enum Source<'a> {
    /// A neighbour not loaded.
    Missing,
    /// Above or below the column's sections: air with this light.
    Outside(u8),
    Section(&'a crate::chunk::Section),
}
/// Fills one run of a padded row, `blocks.len()` cells from x = `x0`, starting
/// at section index `at`; `own` is the centre section's row, already unpacked.
#[inline(always)]
fn fill_run(
    blocks: &mut [u32],
    light: &mut [u8],
    source: &Source,
    own: Option<&[u32]>,
    at: usize,
    x0: i32,
    (center, wy, z): (Option<&Chunk>, i32, i32),
) {
    match source {
        Source::Section(section) => {
            match own {
                Some(own) => blocks.copy_from_slice(own),
                None => section.blocks.get_run(at, blocks),
            }
            section.light.copy_run(at, light);
        }
        Source::Outside(v) => {
            blocks.fill(0);
            light.fill(*v);
        }
        // A neighbour not loaded continues this chunk's edge column. As lit
        // air, the outermost chunks' water drew a wall toward it (fluids show
        // both sides), a light sheet in the water where far terrain carries
        // on. Vanilla draws no chunk without its neighbours.
        Source::Missing => match center {
            Some(c) => {
                let ez = z.clamp(0, 15);
                for (k, (block, light)) in blocks.iter_mut().zip(light.iter_mut()).enumerate() {
                    let ex = (x0 + k as i32).clamp(0, 15);
                    *block = c.get(ex, wy, ez);
                    *light = c.light(ex, wy, ez);
                }
            }
            None => {
                blocks.fill(0);
                light.fill(0xF0);
            }
        },
    }
}
// Direction order is the same as Direction::ALL; all values are evaluated at compile time.
const DIRECTIONS: [(Direction, [i32; 3], u8); 6] = [
    direction_info(Direction::Down),
    direction_info(Direction::Up),
    direction_info(Direction::North),
    direction_info(Direction::South),
    direction_info(Direction::West),
    direction_info(Direction::East),
];
const fn direction_info(d: Direction) -> (Direction, [i32; 3], u8) {
    (d, d.normal(), d.opposite() as u8)
}
const _: () = {
    assert!(Direction::Down as u8 == ModelDirection::Down as u8);
    assert!(Direction::Up as u8 == ModelDirection::Up as u8);
    assert!(Direction::North as u8 == ModelDirection::North as u8);
    assert!(Direction::South as u8 == ModelDirection::South as u8);
    assert!(Direction::West as u8 == ModelDirection::West as u8);
    assert!(Direction::East as u8 == ModelDirection::East as u8);
};
/// `step_index` of each direction's normal, indexed like `DIRECTIONS`: the
/// padded index of a block's neighbour is its own plus one of these.
const OFFSETS: [isize; 6] = {
    let mut out = [0isize; 6];
    let mut i = 0;
    while i < 6 {
        out[i] = step_index(DIRECTIONS[i].1);
        i += 1;
    }
    out
};
/// Per-worker temporary arrays. They never hold resource-pack references or
/// geometry still owned by the renderer, and total about 150 KiB per worker
/// (the leaf mask adds 8,000 cells, depths and a queue).
#[derive(Default)]
pub struct MeshScratch {
    padded: Padded,
    own: Option<Box<[u32; 4096]>>,
    leaf: leaf_culling::LeafMask,
    /// Per padded row (`pi(-B, y, z) / P`), bit `x + B` set where the block
    /// is `isSolidRender` (`MeshTables::solid`).
    solid_rows: Vec<u32>,
    tints: TintScratch,
    pub(crate) better_grass_mode: horizon_optifine::better_grass::Mode,
    /// Leave out small plants, for a distant section.
    pub drop_small_plants: bool,
    /// Give every block its state's same model, for a distant section: randomly turned
    /// textures would keep its faces from merging.
    pub one_variant: bool,
    /// Without cutout leaves, keep the faces toward leaves outside the section: the
    /// neighbour there may draw cutout ones.
    pub seal_leaf_borders: bool,
}
impl MeshTables {
    /// `SectionMesh::visibility` alone: it depends on the section's own blocks only,
    /// so it needs no neighbours and no geometry.
    pub fn section_visibility(
        &self,
        section: &crate::chunk::Section,
        hidden_states: &[bool],
    ) -> u64 {
        let opaque = |id: u32| {
            self.solid[id as usize] && !hidden_states.get(id as usize).is_some_and(|&h| h)
        };
        if section.blocks.bits() == 0 {
            return if opaque(section.blocks.get(0)) {
                0
            } else {
                ALL_VISIBLE
            };
        }
        let mut blocks = [0; 4096];
        section.unpack(&mut blocks);
        let mut open = [0; 256];
        for (row, cells) in open.iter_mut().zip(blocks.as_chunks::<16>().0) {
            for (x, &id) in cells.iter().enumerate() {
                *row |= u16::from(!opaque(id)) << x;
            }
        }
        visibility_rows(&open)
    }
    /// Whether a section's mesh may wait: not one with block entities, which
    /// some draw from outside their section (beacon beams), nor with mods'
    /// section geometry.
    pub(crate) fn may_defer(&self, section: &crate::chunk::Section) -> bool {
        !self.has_section_geometry()
            && !section.blocks.is_global()
            && !section.blocks.maybe_has(|id| {
                self.info
                    .get(id as usize)
                    .is_some_and(|info| info.block_entity)
            })
    }
}

/// Fills `rows` with the padded section's `isSolidRender` blocks, one bit each (`MeshScratch::solid_rows`).
fn solid_rows(pad: &Padded, solid: &[bool], rows: &mut Vec<u32>) {
    rows.clear();
    for row in pad.blocks.as_chunks::<P>().0 {
        let mut bits = 0;
        for (x, &id) in row.iter().enumerate() {
            bits |= u32::from(solid[id as usize]) << x;
        }
        rows.push(bits);
    }
}
/// Open and fully surrounded cells in each inner row.
fn row_masks(rows: &[u32]) -> ([u16; 256], [u16; 256]) {
    let mut open = [0; 256];
    let mut hidden = [0; 256];
    for y in 0..16 {
        for z in 0..16 {
            let i = (y + B as usize) * P + z + B as usize;
            let r = rows[i];
            let around =
                r & r << 1 & r >> 1 & rows[i - P] & rows[i + P] & rows[i - 1] & rows[i + 1];
            open[y * 16 + z] = !(r >> B) as u16;
            hidden[y * 16 + z] = (around >> B) as u16;
        }
    }
    (open, hidden)
}
/// Bitmask of non-air (`id != 0`) cells in a 16-block inner X row.
#[inline]
fn non_air_row(blocks: &[u32; 16]) -> u16 {
    let mut mask = 0u16;
    for (x, &id) in blocks.iter().enumerate() {
        mask |= u16::from(id != 0) << x;
    }
    mask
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
#[cfg(test)]
mod leaf_culling_tests;
#[cfg(test)]
pub(crate) mod look_tests;
#[cfg(test)]
mod opaque_ice_tests;
#[cfg(test)]
mod reuse_tests;
#[cfg(test)]
mod tint_tests;
/// Set on a terrain vertex's sprite layer when its texture alpha must be ignored.
pub const OPAQUE_LAYER: u16 = 1 << 15;
/// `TerrainVertex::color`'s alpha byte, stored inverted so the usual 0xFF means nothing: bits
/// 0..2 (`TIER_BITS`) 7 minus how brightly the face shines in HDR output (`gfx/hdr.rs`), the
/// tier plus 4 for one that shines all over (`WHOLE`); bit 3 (`FLUID_BIT`) clear on a fluid
/// quad; bits 4..7 (`LEVEL_BITS`) 15 minus the light level the surface gives off
/// (`MaterialInput.emission`). The shaders take the vertex alpha for none of its colour, so
/// all three travel to the HDR marks and the material stage untouched.
pub const TIER_BITS: u32 = 0x0700_0000;
pub const FLUID_BIT: u32 = 0x0800_0000;
pub const LEVEL_BITS: u32 = 0xF000_0000;
/// HDR tiers, by the kind of light rather than its level: a candle's flame is as bright as
/// a torch's, it only lights less around it. 0 stays as in SDR.
pub const LOW: u8 = 1;
pub const INCANDESCENT: u8 = 2;
pub const BRIGHT: u8 = 3;
/// The sun and lightning.
pub const VERY_BRIGHT: u8 = 4;
/// Added to a tier: the light source shines all over (a froglight), not only where its
/// sprite is brightest (a torch's flame, not its handle). See `gfx/hdr.rs` `Masks`.
pub const WHOLE: u8 = 8;
/// `color` marked as shining at `tier` (0 to `VERY_BRIGHT`, plus `WHOLE` below it), on a quad
/// that isn't a fluid's (`as_fluid` marks one after).
pub fn emitting(color: u32, tier: u8) -> u32 {
    let base = (tier & !WHOLE).min(VERY_BRIGHT);
    let code = if base > 0 && tier & WHOLE != 0 {
        base + 4
    } else {
        base
    };
    // Terrain has three bits for it: `VERY_BRIGHT` all over is the sun's, never a block's.
    debug_assert!(code < 8, "tier {tier} doesn't fit a terrain vertex");
    color & !(TIER_BITS | FLUID_BIT) | u32::from(15 - code) << 24
}
/// `color` marked as giving off light `level` (0..15).
pub fn giving_off(color: u32, level: u8) -> u32 {
    color & !LEVEL_BITS | u32::from(15 - level.min(15)) << 28
}
/// `color` marked as a fluid quad's (`FLUID_BIT`).
pub fn as_fluid(color: u32) -> u32 {
    color & !FLUID_BIT
}
/// `color` as a `shaders/` pack takes it (`Mesher::shader_pack`): the alpha byte as it was before
/// the light level and the fluid flag were in it, since that path reads the HDR tier from its low
/// four bits and, with `separateAo`, a far tile's whole byte as occlusion. The low nibble is
/// `emitting`'s; the high one 0xF, or on a fluid quad of face `fluid_face` (`Direction` as
/// usize) 8 plus that face.
pub fn for_shaders_format(color: u32, fluid_face: Option<usize>) -> u32 {
    let color = color | FLUID_BIT;
    match fluid_face {
        None => color | LEVEL_BITS,
        Some(face) => {
            debug_assert!(face < 6);
            color & !LEVEL_BITS | (8 | face as u32) << 28
        }
    }
}
/// The HDR tier of block `name` (no namespace), which emits light `level`.
pub fn hdr_tier(name: &str, level: u8) -> u8 {
    match name {
        _ if level == 0 => 0,
        "glowstone"
        | "soul_lantern"
        | "soul_torch"
        | "soul_wall_torch"
        | "beacon"
        | "end_rod"
        | "furnace"
        | "redstone_lamp"
        | "brewing_stand"
        | "enchanting_table"
        | "medium_amethyst_bud"
        | "small_amethyst_bud" => BRIGHT,
        "campfire" | "soul_campfire" | "soul_fire" | "lava_cauldron" | "crying_obsidian"
        | "amethyst_cluster" | "large_amethyst_bud" => BRIGHT | WHOLE,
        "torch" | "wall_torch" | "lantern" | "sea_lantern" => INCANDESCENT,
        "fire" | "lava" => INCANDESCENT | WHOLE,
        // Glowing at every charge, not only the brighter ones.
        "respawn_anchor" => INCANDESCENT,
        "ochre_froglight" | "verdant_froglight" | "pearlescent_froglight" | "jack_o_lantern" => {
            LOW | WHOLE
        }
        "redstone_torch" | "redstone_wall_torch" | "magma_block" | "shroomlight" => LOW,
        // Its flame is a particle; the cake's frosting must not shine in daylight.
        _ if name.ends_with("candle_cake") => 0,
        _ if name.ends_with("candle") => LOW,
        // One tier at every oxidation stage, waxed or not.
        _ if name.ends_with("copper_bulb") => LOW,
        // A faint glow in the dark, as in SDR.
        "glow_lichen" | "sea_pickle" | "brown_mushroom" | "dragon_egg" | "end_portal_frame"
        | "ender_chest" => 0,
        _ if level >= 10 => INCANDESCENT,
        _ => LOW,
    }
}
const UNSET: u32 = u32::MAX;
const NO_BIOME: u16 = u16::MAX;
/// The `ColorResolver`s `ClientLevel` caches block tints for: vanilla's four and the mods' own
/// (`register_color_resolvers`), by registration index.
#[derive(Clone, Copy, Debug)]
enum Resolver {
    Grass,
    Foliage,
    Dry,
    Water,
    Mod(u32),
}
/// One mod resolver's caches in a [`Layer`], as `cells` and `colors` hold vanilla's.
struct ModCells {
    cells: Vec<u32>,
    colors: Box<[u32; 256]>,
    ready: bool,
}
impl Default for ModCells {
    fn default() -> Self {
        Self {
            cells: Vec::new(),
            colors: Box::new([UNSET; 256]),
            ready: true,
        }
    }
}
/// Biome tints of one block layer: the zoomed biome of every block of the
/// layer plus the blend radius around it, and the blended colours per column.
struct Layer {
    zoomed: Vec<u16>,
    /// Each resolver's colour of every cell of `zoomed`, filled on first use:
    /// a cell is in the blend square of up to `(2r+1)^2` columns.
    cells: [Vec<u32>; 4],
    /// `BiomeZoom::corner_jitter` of the quart cells `zoomed` reaches, by
    /// their offset from the first: each is shared by up to 16 cells of the layer.
    jitter: Vec<Option<[[f64; 3]; 8]>>,
    colors: [[u32; 256]; 4],
    /// The mods' resolvers' caches, by registration index, made when one is first asked.
    mods: Vec<ModCells>,
    /// Bit `i` (0..4) is set once vanilla resolver `i` has been cleared for the
    /// current section on this layer.
    vanilla_ready: u8,
}
impl Layer {
    /// The `cells` and `colors` caches of `resolver`. Takes the fields it lends, so `get` keeps
    /// the zoomed biomes and jitter while it holds them.
    fn caches<'l>(
        cells: &'l mut [Vec<u32>; 4],
        colors: &'l mut [[u32; 256]; 4],
        mods: &'l mut Vec<ModCells>,
        vanilla_ready: &mut u8,
        resolver: Resolver,
    ) -> (&'l mut Vec<u32>, &'l mut [u32; 256]) {
        let vanilla = match resolver {
            Resolver::Grass => 0,
            Resolver::Foliage => 1,
            Resolver::Dry => 2,
            Resolver::Water => 3,
            Resolver::Mod(index) => {
                let index = index as usize;
                if mods.len() <= index {
                    mods.resize_with(index + 1, ModCells::default);
                }
                let caches = &mut mods[index];
                if !caches.ready {
                    caches.ready = true;
                    caches.cells.clear();
                    caches.colors.fill(UNSET);
                }
                return (&mut caches.cells, &mut caches.colors);
            }
        };
        let bit = 1u8 << vanilla;
        if *vanilla_ready & bit == 0 {
            *vanilla_ready |= bit;
            cells[vanilla].clear();
            colors[vanilla].fill(UNSET);
        }
        (&mut cells[vanilla], &mut colors[vanilla])
    }
}
/// Reusable heap buffers for [`Tints`], kept in [`MeshScratch`] so `mesh_reusing`
/// does not allocate or reinitialize per-layer tint caches on every section.
#[derive(Default)]
struct TintScratch {
    layers: [Option<Box<Layer>>; 16],
    asked_colors: Vec<(i32, u32)>,
    sampled: crate::fast_hash::FxHashMap<(u16, [i32; 3]), Option<u32>>,
    cells: crate::fast_hash::FxHashMap<(u16, [i32; 3]), Option<u32>>,
}
/// `ClientLevel.calculateBlockTint` behind a per-layer `BlockTintCache`: each
/// block averages the colours of the biomes `BiomeManager.getBiome` picks (the
/// eight-corner zoom) over a `(2r+1)^2` square at the block's own height.
/// Layers and columns are only computed when a tinted block asks for them.
struct Tints<'a> {
    region: &'a [[Option<&'a Chunk>; 3]; 3],
    biomes: &'a Biomes,
    model_data: &'a ModelData,
    zoom: BiomeZoom,
    /// All loaded sections in the blend neighbourhood store a biome per block.
    blocks: bool,
    /// The neighbourhood contains both per-block and quart palettes.
    mixed: bool,
    radius: i32,
    plains: u16,
    /// Chunk x, chunk z and the section's lowest block y.
    origin: [i32; 3],
    layers: [Option<Box<Layer>>; 16],
    /// Bit `y` (0..16) is set once `layers[y]` has been reset for the current section.
    layer_ready: u16,
    /// `uniform_biome`, once computed.
    uniform: Option<Option<u16>>,
    /// The block a mod's own source last coloured (section-local position and state) and its
    /// colours by tint index: vanilla asks a source once per block and index while it meshes
    /// (`ModelBlockRenderer.computeTintColor`).
    asked: Option<([i32; 3], u32)>,
    asked_colors: Vec<(i32, u32)>,
    /// The packs' colormaps (`MeshTables::colormaps`), the water's, and their colours so far
    /// by colormap and section-local block.
    colormaps: &'a [Arc<crate::environment::Colormap>],
    water_colormap: Option<u16>,
    sampled: crate::fast_hash::FxHashMap<(u16, [i32; 3]), Option<u32>>,
    /// Each colormap's own colour by block, before the blend averages them.
    cells: crate::fast_hash::FxHashMap<(u16, [i32; 3]), Option<u32>>,
}

/// A blend square can reach columns with different section palettes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BiomeSampling {
    Quart,
    Block,
    Mixed,
}
impl BiomeSampling {
    fn for_section(region: &[[Option<&Chunk>; 3]; 3], y: i32) -> Self {
        let mut block = false;
        let mut quart = false;
        for column in region.iter().flatten().flatten() {
            if column.block_biomes_at_y(y) {
                block = true;
            } else {
                quart = true;
            }
        }
        match (block, quart) {
            (true, true) => Self::Mixed,
            (true, false) => Self::Block,
            (false, _) => Self::Quart,
        }
    }
}

impl<'a> Tints<'a> {
    fn new(
        region: &'a [[Option<&'a Chunk>; 3]; 3],
        biomes: &'a Biomes,
        zoom: BiomeZoom,
        radius: i32,
        origin: [i32; 3],
        model_data: &'a ModelData,
    ) -> Self {
        let sampling = BiomeSampling::for_section(region, origin[2]);
        Self {
            region,
            biomes,
            model_data,
            zoom,
            blocks: sampling == BiomeSampling::Block,
            mixed: sampling == BiomeSampling::Mixed,
            radius: radius.clamp(0, 7),
            plains: biomes.id("minecraft:plains"),
            origin,
            layers: Default::default(),
            layer_ready: 0,
            uniform: None,
            asked: None,
            asked_colors: Vec::new(),
            colormaps: &[],
            water_colormap: None,
            sampled: Default::default(),
            cells: Default::default(),
        }
    }
    /// Constructs a [`Tints`] reusing `scratch`'s heap buffers without allocating.
    /// Call [`Self::return_to`] when done to hand the buffers back to `scratch`.
    fn take_from(
        scratch: &mut TintScratch,
        region: &'a [[Option<&'a Chunk>; 3]; 3],
        biomes: &'a Biomes,
        zoom: BiomeZoom,
        radius: i32,
        origin: [i32; 3],
        model_data: &'a ModelData,
    ) -> Self {
        let mut asked_colors = std::mem::take(&mut scratch.asked_colors);
        asked_colors.clear();
        let mut sampled = std::mem::take(&mut scratch.sampled);
        if !sampled.is_empty() {
            sampled.clear();
        }
        let mut cells = std::mem::take(&mut scratch.cells);
        if !cells.is_empty() {
            cells.clear();
        }
        let sampling = BiomeSampling::for_section(region, origin[2]);
        Self {
            region,
            biomes,
            model_data,
            zoom,
            blocks: sampling == BiomeSampling::Block,
            mixed: sampling == BiomeSampling::Mixed,
            radius: radius.clamp(0, 7),
            plains: biomes.id("minecraft:plains"),
            origin,
            layers: std::mem::take(&mut scratch.layers),
            layer_ready: 0,
            uniform: None,
            asked: None,
            asked_colors,
            colormaps: &[],
            water_colormap: None,
            sampled,
            cells,
        }
    }
    fn sampling(&self) -> BiomeSampling {
        if self.mixed {
            BiomeSampling::Mixed
        } else if self.blocks {
            BiomeSampling::Block
        } else {
            BiomeSampling::Quart
        }
    }
    /// Moves this [`Tints`]'s heap buffers back into `scratch` for the next section.
    fn return_to(self, scratch: &mut TintScratch) {
        scratch.layers = self.layers;
        scratch.asked_colors = self.asked_colors;
        scratch.sampled = self.sampled;
        scratch.cells = self.cells;
    }
    /// With the packs' colormaps of `tables`.
    fn with_colormaps(mut self, tables: &'a MeshTables) -> Self {
        self.colormaps = &tables.colormaps;
        self.water_colormap = tables.water_colormap;
        self
    }
    /// Colormap `index`'s colour at block `(x, y, z)` (section-local), `None` where its pixel
    /// is transparent.
    fn colormap(&mut self, index: u16, x: i32, y: i32, z: i32) -> Option<u32> {
        let biome_blend = self.colormaps.get(usize::from(index))?.biome_blend;
        let column = self.colormaps[usize::from(index)].column;
        // A colormap that ignores the height, over one biome: one colour per column.
        let y = if column && self.uniform_biome().is_some() {
            0
        } else {
            y
        };
        if let Some(&known) = self.sampled.get(&(index, [x, y, z])) {
            return known;
        }
        // ClientLevel.calculateBlockTint: the mean of the (2r+1)^2 colours around the block, each
        // channel summed and divided. A transparent pixel in the square leaves the block's own.
        let r = if biome_blend { self.radius } else { 0 };
        let mut sum = [0u32; 3];
        let mut blended = true;
        'square: for dz in -r..=r {
            for dx in -r..=r {
                let Some(c) = self.colormap_cell(index, [x + dx, y, z + dz]) else {
                    blended = false;
                    break 'square;
                };
                sum = [
                    sum[0] + (c >> 16 & 255),
                    sum[1] + (c >> 8 & 255),
                    sum[2] + (c & 255),
                ];
            }
        }
        let colour = if blended {
            let n = ((2 * r + 1) * (2 * r + 1)) as u32;
            Some((sum[0] / n) << 16 | (sum[1] / n) << 8 | (sum[2] / n))
        } else {
            self.colormap_cell(index, [x, y, z])
        };
        self.sampled.insert((index, [x, y, z]), colour);
        colour
    }
    /// Colormap `index`'s own colour at block `at` (section-local, x and z may reach into the
    /// neighbours), before any blend.
    fn colormap_cell(&mut self, index: u16, at: [i32; 3]) -> Option<u32> {
        if let Some(&known) = self.cells.get(&(index, at)) {
            return known;
        }
        // One biome over the section and its blend margin: no zoom per block.
        let id = match self.uniform_biome() {
            Some(biome) => biome,
            None => Self::biome_id(
                &self.zoom,
                self.sampling(),
                self.region,
                self.plains,
                self.origin,
                at,
            ),
        };
        let [cx, cz, base_y] = self.origin;
        let block = [cx * 16 + at[0], base_y + at[1], cz * 16 + at[2]];
        let mut host = crate::environment::BlockHost::new(block, self.biomes.get(id));
        let colour = self.colormaps[usize::from(index)]
            .sample(&mut host)
            .map(|c| c & 0xFF_FFFF);
        self.cells.insert((index, at), colour);
        colour
    }
    /// The water's tint at block `(x, y, z)`: the packs' water colormap, else the biome's.
    fn water(&mut self, x: i32, y: i32, z: i32) -> u32 {
        if let Some(index) = self.water_colormap
            && let Some(colour) = self.colormap(index, x, y, z)
        {
            return colour;
        }
        self.get(Resolver::Water, x, y, z)
    }
    /// The biome of block `(x, y, z)` (section-local x/z, y in 0..16), as `BiomeManager.getBiome`
    /// picks it.
    fn biome(&self, x: i32, y: i32, z: i32) -> &'a str {
        let id = Self::biome_id(
            &self.zoom,
            self.sampling(),
            self.region,
            self.plains,
            self.origin,
            [x, y, z],
        );
        &self.biomes.get(id).name
    }
    /// `BiomeManager.getBiome` over the loaded chunks (plains where there is none), for block
    /// `(x, y, z)` of the section at `origin`. Takes the fields it reads, so `get` can call it
    /// while it holds a layer.
    fn biome_id(
        zoom: &BiomeZoom,
        sampling: BiomeSampling,
        region: &[[Option<&Chunk>; 3]; 3],
        plains: u16,
        [cx, cz, base_y]: [i32; 3],
        [x, y, z]: [i32; 3],
    ) -> u16 {
        let block = [cx * 16 + x, base_y + y, cz * 16 + z];
        if let Some(biome) = Self::block_biome(sampling, region, plains, [cx, cz], block) {
            return biome;
        }
        let q = zoom.quart_at_block(BlockPos::new(block[0], block[1], block[2]));
        Self::quart_biome(region, plains, [cx, cz], q)
    }
    /// The biome of block `b` when the sampled section stores one per block.
    /// Legacy sections use the quart lookup instead.
    fn block_biome(
        sampling: BiomeSampling,
        region: &[[Option<&Chunk>; 3]; 3],
        plains: u16,
        [cx, cz]: [i32; 2],
        b: [i32; 3],
    ) -> Option<u16> {
        if sampling == BiomeSampling::Quart {
            return None;
        }
        let (rx, rz) = ((b[0] >> 4) - cx + 1, (b[2] >> 4) - cz + 1);
        let column = region
            .get(rz as usize)
            .and_then(|row| row.get(rx as usize))
            .copied()
            .flatten();
        match column {
            Some(c) if sampling == BiomeSampling::Block || c.block_biomes_at_y(b[1]) => {
                Some(c.biome(b[0], b[1], b[2]))
            }
            _ if sampling == BiomeSampling::Block => Some(plains),
            _ => None,
        }
    }
    /// The biome of quart cell `q` in the loaded chunks around chunk `(cx, cz)`, plains where
    /// there is none.
    fn quart_biome(
        region: &[[Option<&Chunk>; 3]; 3],
        plains: u16,
        [cx, cz]: [i32; 2],
        q: [i32; 3],
    ) -> u16 {
        let (rx, rz) = ((q[0] >> 2) - cx + 1, (q[2] >> 2) - cz + 1);
        if (0..3).contains(&rx) && (0..3).contains(&rz) {
            region[rz as usize][rx as usize].map_or(plains, |c| {
                c.biome((q[0] & 3) * 4, q[1] * 4, (q[2] & 3) * 4)
            })
        } else {
            plains
        }
    }
    /// The biome every block of the section's blend squares zooms to, when they
    /// all do: `quart_at_block` picks one of the eight quart cells at its base
    /// cell plus 0 or 1 on each axis, so if every such cell the section reaches
    /// holds one biome, every zoomed cell is that biome.
    fn uniform_biome(&mut self) -> Option<u16> {
        if let Some(uniform) = self.uniform {
            return uniform;
        }
        if self.mixed {
            self.uniform = Some(None);
            return None;
        }
        if self.blocks {
            // Every column's section at this height holding one biome, the same (a missing
            // column counts as plains): the blend squares reach no other.
            let base_y = self.origin[2];
            let mut seen = None;
            let uniform = self.region.iter().flatten().all(|c| {
                let biome = match c {
                    None => Some(u32::from(self.plains)),
                    Some(c) => c.section_at(base_y).ok().and_then(|s| s.biomes.uniform()),
                };
                biome.is_some_and(|id| *seen.get_or_insert(id) == id)
            });
            let uniform = seen.filter(|_| uniform).map(|b| b as u16);
            self.uniform = Some(uniform);
            return uniform;
        }
        let (r, [cx, cz, base_y]) = (self.radius, self.origin);
        // The base cells of blocks lo..=hi, and the cell past the last.
        let span = |lo: i32, hi: i32| (lo.wrapping_sub(2) >> 2)..=(hi.wrapping_sub(2) >> 2) + 1;
        let (xs, ys, zs) = (
            span(cx * 16 - r, cx * 16 + 15 + r),
            span(base_y, base_y + 15),
            span(cz * 16 - r, cz * 16 + 15 + r),
        );
        let first = Self::quart_biome(
            self.region,
            self.plains,
            [cx, cz],
            [*xs.start(), *ys.start(), *zs.start()],
        );
        let uniform = ys
            .flat_map(|y| zs.clone().map(move |z| (y, z)))
            .flat_map(|(y, z)| xs.clone().map(move |x| [x, y, z]))
            .all(|q| Self::quart_biome(self.region, self.plains, [cx, cz], q) == first)
            .then_some(first);
        self.uniform = Some(uniform);
        uniform
    }
    /// The blended tint of block `(x, y, z)` (section-local x/z, y in 0..16).
    fn get(&mut self, resolver: Resolver, x: i32, y: i32, z: i32) -> u32 {
        if let Resolver::Mod(index) = resolver
            && !mod_tint::resolver_exists(index)
        {
            return 0xFF_FFFF;
        }
        // One biome over every blend square: the mean of (2r+1)^2 equal
        // colours is that colour, unless it varies by position (swamp grass).
        if let Some(biome) = self.uniform_biome() {
            let info = self.biomes.get(biome);
            match resolver {
                Resolver::Grass if !matches!(info.modifier, GrassModifier::Swamp) => {
                    return self.biomes.grass(biome, 0.0, 0.0) & 0xFF_FFFF;
                }
                // Grass by position and a mod's colours may vary within the biome.
                Resolver::Grass | Resolver::Mod(_) => {}
                Resolver::Foliage => return info.foliage & 0xFF_FFFF,
                Resolver::Dry => return info.dry_foliage & 0xFF_FFFF,
                Resolver::Water => return info.water & 0xFF_FFFF,
            }
        }
        let sampling = self.sampling();
        let r = self.radius;
        let dim = (16 + 2 * r) as usize;
        let yi = y as usize;
        let layer_bit = 1u16 << yi;
        let layer = if self.layer_ready & layer_bit == 0 {
            self.layer_ready |= layer_bit;
            match &mut self.layers[yi] {
                Some(layer) => {
                    layer.zoomed.clear();
                    layer.zoomed.resize(dim * dim, NO_BIOME);
                    layer.jitter.clear();
                    layer.vanilla_ready = 0;
                    for m in &mut layer.mods {
                        m.ready = false;
                    }
                    &mut **layer
                }
                slot @ None => &mut **slot.insert(Box::new(Layer {
                    zoomed: vec![NO_BIOME; dim * dim],
                    cells: Default::default(),
                    jitter: Vec::new(),
                    colors: [[UNSET; 256]; 4],
                    mods: Vec::new(),
                    vanilla_ready: 0x0F,
                })),
            }
        } else {
            self.layers[yi].as_deref_mut().expect("layer marked ready")
        };
        let (cells, colors) = Layer::caches(
            &mut layer.cells,
            &mut layer.colors,
            &mut layer.mods,
            &mut layer.vanilla_ready,
            resolver,
        );
        let slot = (z * 16 + x) as usize;
        let cached = colors[slot];
        if cached != UNSET {
            return cached;
        }
        let [cx, cz, base_y] = self.origin;
        let (bx, by, bz) = (cx * 16, base_y + y, cz * 16);
        let first_x = (bx - r).wrapping_sub(2) >> 2;
        let first_z = (bz - r).wrapping_sub(2) >> 2;
        let span = dim / 4 + 2;
        let (mut red, mut green, mut blue) = (0u32, 0u32, 0u32);
        let was_empty = cells.is_empty();
        if was_empty {
            cells.resize(dim * dim, UNSET);
        }
        let mut cell_color = |cell: usize, wx: i32, wz: i32| {
            let mut biome = layer.zoomed[cell];
            if biome == NO_BIOME
                && let Some(id) =
                    Self::block_biome(sampling, self.region, self.plains, [cx, cz], [wx, by, wz])
            {
                biome = id;
                layer.zoomed[cell] = biome;
            }
            if biome == NO_BIOME {
                // BiomeManager.getBiome over the loaded chunks (plains
                // where there is none): `quart_at_block`, its cell's
                // corner jitter mixed once per layer.
                let block = BlockPos::new(wx, by, wz);
                let base = [block.x, block.y, block.z].map(|v| v.wrapping_sub(2) >> 2);
                let at = (base[2] - first_z) as usize * span + (base[0] - first_x) as usize;
                if layer.jitter.is_empty() {
                    layer.jitter.resize(span * span, None);
                }
                let jitter = layer.jitter[at].get_or_insert_with(|| self.zoom.corner_jitter(base));
                let corner = BiomeZoom::select_corner(block, jitter);
                let q = [
                    base[0].wrapping_add((corner >> 2 & 1) as i32),
                    base[1].wrapping_add((corner >> 1 & 1) as i32),
                    base[2].wrapping_add((corner & 1) as i32),
                ];
                biome = Self::quart_biome(self.region, self.plains, [cx, cz], q);
                layer.zoomed[cell] = biome;
            }
            match resolver {
                Resolver::Grass => self.biomes.grass(biome, f64::from(wx), f64::from(wz)),
                Resolver::Foliage => self.biomes.get(biome).foliage,
                Resolver::Dry => self.biomes.get(biome).dry_foliage,
                Resolver::Water => self.biomes.get(biome).water,
                Resolver::Mod(index) => {
                    mod_tint::resolve(index, self.biomes.get(biome), f64::from(wx), f64::from(wz))
                }
            }
        };
        if r > 0 && r <= 7 && !was_empty && !matches!(resolver, Resolver::Mod(_)) {
            let diam = (2 * r + 1) as usize;
            let n = (diam * diam) as u32;
            let mut horiz = [[0u32; 3]; 30 * 16];
            for rz in 0..dim {
                let row = rz * dim;
                let wz = bz + rz as i32 - r;
                for rx in 0..dim {
                    let cell = row + rx;
                    if cells[cell] == UNSET {
                        let wx = bx + rx as i32 - r;
                        cells[cell] = cell_color(cell, wx, wz);
                    }
                }
                let mut sum = [0u32; 3];
                for dx in 0..diam {
                    let c = cells[row + dx];
                    sum[0] += c >> 16 & 255;
                    sum[1] += c >> 8 & 255;
                    sum[2] += c & 255;
                }
                horiz[rz * 16] = sum;
                for x_col in 1..16 {
                    let drop = cells[row + x_col - 1];
                    let add = cells[row + x_col + diam - 1];
                    sum[0] = sum[0] + (add >> 16 & 255) - (drop >> 16 & 255);
                    sum[1] = sum[1] + (add >> 8 & 255) - (drop >> 8 & 255);
                    sum[2] = sum[2] + (add & 255) - (drop & 255);
                    horiz[rz * 16 + x_col] = sum;
                }
            }
            for x_col in 0..16 {
                let mut sum = [0u32; 3];
                for dz in 0..diam {
                    let h = horiz[dz * 16 + x_col];
                    sum[0] += h[0];
                    sum[1] += h[1];
                    sum[2] += h[2];
                }
                colors[x_col] = (sum[0] / n) << 16 | (sum[1] / n) << 8 | (sum[2] / n);
                for z_row in 1..16 {
                    let drop = horiz[(z_row - 1) * 16 + x_col];
                    let add = horiz[(z_row + diam - 1) * 16 + x_col];
                    sum[0] = sum[0] + add[0] - drop[0];
                    sum[1] = sum[1] + add[1] - drop[1];
                    sum[2] = sum[2] + add[2] - drop[2];
                    colors[z_row * 16 + x_col] =
                        (sum[0] / n) << 16 | (sum[1] / n) << 8 | (sum[2] / n);
                }
            }
            return colors[slot];
        }
        for dz in -r..=r {
            let row = ((z + dz + r) as usize) * dim;
            let wz = bz + z + dz;
            for dx in -r..=r {
                let cell = row + (x + dx + r) as usize;
                let known = cells[cell];
                if known != UNSET {
                    red += known >> 16 & 255;
                    green += known >> 8 & 255;
                    blue += known & 255;
                    continue;
                }
                let wx = bx + x + dx;
                let c = cell_color(cell, wx, wz);
                cells[cell] = c;
                red += c >> 16 & 255;
                green += c >> 8 & 255;
                blue += c & 255;
            }
        }
        let n = ((2 * r + 1) * (2 * r + 1)) as u32;
        let color = (red / n) << 16 | (green / n) << 8 | (blue / n);
        colors[slot] = color;
        color
    }
}
/// Packs 8-bit RGB into the vertex's RGBA8 (red in the low byte), opaque.
fn pack_rgb([r, g, b]: [u32; 3]) -> u32 {
    0xFF00_0000 | b << 16 | g << 8 | r
}
/// Vanilla light coords (block*16 in the low half, sky*16 in the high half) to
/// the vertex layout (sky*16 in bits 0..8, block*16 in bits 8..16).
fn pack_coords(coords: u32) -> u16 {
    ((coords >> 16 & 0xFF) | (coords & 0xFF) << 8) as u16
}
pub struct Mesher<'a> {
    /// CardinalLighting.NETHER: brighter up/down faces.
    pub nether_shading: bool,
    /// A shader pack lights the faces (its `oldLighting` off): no face shading in the colours,
    /// only the dimension's up-face brightness (`lighting::pack_flat`).
    pub shader_pack_lighting: bool,
    /// OptiFine/Iris separate ambient occlusion: vertex RGB does not include AO, and AO factor is passed in vertex alpha.
    pub separate_ao: bool,
    /// A `shaders/` pack draws the terrain (with or without its `oldLighting`): fluid tops are
    /// split into triangles as Iris splits them (`fluid::splits_north_east`), and the vertex
    /// alpha is the byte from before the light level and the fluid flag (`for_shaders_format`).
    pub shader_pack: bool,
    /// A shader API 0.2 pack reads the terrain's own inputs (`tint`, `shade`, `ao`, `face`,
    /// `emission`): each quad gets its `QuadLook`.
    pub looks: bool,
    pub assets: &'a Assets,
    pub render: &'a RenderAssets,
    pub tables: &'a MeshTables,
    pub biomes: &'a Biomes,
    pub visibility: FaceVisibility,
    /// The client's biome zoom (the hashed world seed `BiomeManager` holds).
    pub zoom: BiomeZoom,
    /// The `biomeBlendRadius` option, 0 to 7.
    pub blend_radius: i32,
    /// The `ao` option: smooth lighting for models that allow it.
    pub smooth_lighting: bool,
    /// The `cutoutLeaves` option (fancy graphics); off makes leaves opaque.
    pub cutout_leaves: bool,
    /// The `opaqueIce` option: regular ice draws opaque in the solid pass.
    pub opaque_ice: bool,
    /// Sprite layers a shader pack moves into the translucent pass, by layer.
    pub translucent_layers: &'a [bool],
    /// What the worker does with leaf faces inside a canopy.
    pub leaf_culling: LeafCullingMode,
    /// By state id, the states a mod hides (`block_render_visibility`): the mesher sees them as air, so
    /// a hidden block draws nothing, its neighbours' faces toward it show and it never occludes.
    /// Empty when no mod hides any.
    pub hidden_states: &'a [bool],
    /// The answers of the client `BlockPart` methods the fluid mesher reads; empty tables when
    /// no part subscribes.
    pub part_tables: &'a part_tables::PartTables,
    /// The mod block entity data the section meshes with, snapshotted for its job.
    pub model_data: &'a ModelData,
}
impl Mesher<'_> {
    /// `region[dz][dx]` are the chunks around the meshed column (centre 1,1).
    #[horizon_mod_api_macros::replaceable]
    pub fn mesh(&mut self, region: &[[Option<&Chunk>; 3]; 3], sy: i32) -> SectionMesh {
        self.mesh_reusing(
            region,
            sy,
            SectionMesh::default(),
            &mut MeshScratch::default(),
        )
    }
    /// The meshing workers' path: `out`'s buffers and `scratch` are reused
    /// rather than allocated per section.
    pub fn mesh_reusing(
        &mut self,
        region: &[[Option<&Chunk>; 3]; 3],
        sy: i32,
        mut out: SectionMesh,
        scratch: &mut MeshScratch,
    ) -> SectionMesh {
        out.clear();
        let center = region[1][1].expect("centre chunk");
        let section: &crate::chunk::Section = &center.sections[sy as usize];
        let base_y = center.min_y() + sy * 16;
        if section.is_uniform(0) {
            if !self.tables.section_geometry.is_empty() {
                let mut tints = Tints::take_from(
                    &mut scratch.tints,
                    region,
                    self.biomes,
                    self.zoom,
                    self.blend_radius,
                    [center.x, center.z, base_y],
                    self.model_data,
                );
                mod_geometry::add(self, &mut tints, &mut out);
                tints.return_to(&mut scratch.tints);
                out.finish_sprite_layers();
            }
            return out;
        }
        if self.hidden_states.is_empty() && section.blocks.bits() == 0 {
            let id = section.blocks.get(0);
            let state = &self.tables.info[id as usize];
            if !state.block_entity && state.emission == 0 {
                // Check the six orthogonal neighbour sections (a missing horizontal
                // chunk copies the centre's edge column, which is `section` itself).
                let neighbors = [
                    center.section_at(base_y - 1).ok(),
                    center.section_at(base_y + 16).ok(),
                    region[0][1].map_or(Some(section), |c| c.section_at(base_y).ok()),
                    region[2][1].map_or(Some(section), |c| c.section_at(base_y).ok()),
                    region[1][0].map_or(Some(section), |c| c.section_at(base_y).ok()),
                    region[1][2].map_or(Some(section), |c| c.section_at(base_y).ok()),
                ];
                let uniform_skip = if state.solid && state.fluid.kind() == FluidKind::Empty {
                    let surrounded = neighbors.into_iter().all(|n| {
                        n.is_some_and(|s| {
                            s.blocks.bits() == 0 && self.tables.solid[s.blocks.get(0) as usize]
                        })
                    });
                    surrounded.then_some(0u64)
                } else if !state.solid && !state.model && state.fluid.kind() != FluidKind::Empty {
                    let surrounded = neighbors
                        .into_iter()
                        .all(|n| n.is_some_and(|s| s.is_uniform(id)));
                    surrounded.then_some(ALL_VISIBLE)
                } else {
                    None
                };
                if let Some(visibility) = uniform_skip {
                    out.visibility = visibility;
                    if !self.tables.section_geometry.is_empty() {
                        let mut tints = Tints::take_from(
                            &mut scratch.tints,
                            region,
                            self.biomes,
                            self.zoom,
                            self.blend_radius,
                            [center.x, center.z, base_y],
                            self.model_data,
                        )
                        .with_colormaps(self.tables);
                        mod_geometry::add(self, &mut tints, &mut out);
                        tints.return_to(&mut scratch.tints);
                        out.finish_sprite_layers();
                    }
                    return out;
                }
            }
        }
        let own = scratch.own.get_or_insert_with(|| Box::new([0; 4096]));
        scratch.padded.fill(region, sy, own);
        if !self.hidden_states.is_empty() {
            for id in &mut scratch.padded.blocks {
                if self.hidden_states[*id as usize] {
                    *id = 0;
                }
            }
        }
        let pad = &scratch.padded;
        solid_rows(pad, &self.tables.solid, &mut scratch.solid_rows);
        let opaque = &scratch.solid_rows;
        let (open, hidden) = row_masks(opaque);
        out.visibility = visibility_rows(&open);
        let info = &self.tables.info;
        let state_flags = &self.tables.state_flags;
        let full_faces = &self.tables.full_faces;
        if self.leaf_culling.is_interior() {
            let is_global = section.blocks.is_global();
            let maybe_leaves = is_global
                || section
                    .blocks
                    .maybe_has(|id| state_flags.get(id as usize).is_some_and(|f| f.is_leaf()));
            if maybe_leaves {
                let assume_leaves = !is_global && self.hidden_states.is_empty();
                scratch.leaf.prepare(
                    self.leaf_culling,
                    pad,
                    state_flags,
                    region,
                    base_y,
                    assume_leaves,
                );
            } else {
                scratch.leaf.deactivate();
            }
        } else {
            scratch.leaf.deactivate();
        }
        let leaf = &scratch.leaf;
        let (drop_small_plants, seal_leaf_borders) =
            (scratch.drop_small_plants, scratch.seal_leaf_borders);
        let one_variant = scratch.one_variant;
        let has_special = section.blocks.is_global()
            || section
                .blocks
                .maybe_has(|id| state_flags.get(id as usize).is_some_and(|f| f.is_special()));
        let mut tints = Tints::take_from(
            &mut scratch.tints,
            region,
            self.biomes,
            self.zoom,
            self.blend_radius,
            [center.x, center.z, base_y],
            self.model_data,
        )
        .with_colormaps(self.tables);
        let catalog = &self.render.model_catalog;
        let better_grass = self.render.better_grass.as_ref().and_then(|rules| {
            let mode = rules.resolve(scratch.better_grass_mode);
            (mode != horizon_optifine::better_grass::Mode::Off).then_some((rules, mode))
        });
        let cull_flags = catalog.cull_flags();
        let mut model_slots: smallvec::SmallVec<[u32; 8]> = smallvec::SmallVec::new();
        for y in 0..16 {
            for z in 0..16 {
                let hidden_row = hidden[(y * 16 + z) as usize];
                // The padded index of the row's x = 0 cell: `pi(x, y, z)` is
                // `row + x` and a neighbour adds `OFFSETS[d]`.
                let row = pi(0, y, z);
                if hidden_row == 0xFFFF {
                    if has_special {
                        let row_blocks: &[u32; 16] = pad.blocks[row..row + 16]
                            .try_into()
                            .expect("inner row has 16 blocks");
                        for (x, &id) in row_blocks.iter().enumerate() {
                            if id == 0 {
                                continue;
                            }
                            let flags = state_flags[id as usize];
                            if flags.is_special() {
                                let pos = [center.x * 16 + x as i32, base_y + y, center.z * 16 + z];
                                if flags.is_block_entity() {
                                    out.block_entities.push((pos, id));
                                }
                                if flags.emits_light() {
                                    out.lights.push((pos, id));
                                }
                            }
                        }
                    }
                    continue;
                }
                let row_blocks: &[u32; 16] = pad.blocks[row..row + 16]
                    .try_into()
                    .expect("inner row has 16 blocks");
                let mut active = if has_special || hidden_row == 0 {
                    non_air_row(row_blocks)
                } else {
                    !hidden_row
                };
                while active != 0 {
                    let xi = active.trailing_zeros() as usize;
                    active &= active - 1;
                    let id = row_blocks[xi];
                    if id == 0 {
                        continue;
                    }
                    let x = xi as i32;
                    if has_special {
                        let flags = state_flags[id as usize];
                        if flags.is_special() {
                            let pos = [center.x * 16 + x, base_y + y, center.z * 16 + z];
                            if flags.is_block_entity() {
                                out.block_entities.push((pos, id));
                            }
                            if flags.emits_light() {
                                out.lights.push((pos, id));
                            }
                        }
                        if hidden_row >> xi & 1 != 0 {
                            continue;
                        }
                    }
                    let cell = row + xi;
                    let state = &info[id as usize];
                    if state.fluid.kind() != FluidKind::Empty {
                        let blocks = &pad.blocks;
                        // Fast path: a fluid cell surrounded on all 6 sides by the exact
                        // same block state shares its fluid family with every neighbour,
                        // so `fluid::tesselate` would cull every face and emit nothing.
                        let submerged_same = blocks[cell + P * P] == id
                            && blocks[cell - P * P] == id
                            && blocks[cell - P] == id
                            && blocks[cell + P] == id
                            && blocks[cell - 1] == id
                            && blocks[cell + 1] == id;
                        if !submerged_same {
                            let start = [out.solid.len(), out.translucent.len()];
                            let shade = fluid::Shading {
                                nether: self.nether_shading,
                                shader_pack_lighting: self.shader_pack_lighting,
                                separate_ao: self.separate_ao,
                                shader_pack: self.shader_pack,
                                looks: self.looks,
                                smooth_lighting: self.smooth_lighting,
                            };
                            fluid::tesselate(
                                self.tables,
                                self.part_tables,
                                shade,
                                pad,
                                || tints.water(x, y, z),
                                &mut out,
                                [x, y, z],
                            );
                            if self.looks {
                                out.mark_owners(start, [x, y, z]);
                            }
                            if self.shader_pack {
                                out.record_source(
                                    start,
                                    TerrainSource::new(id, [x, y, z], state.emission, true),
                                );
                            }
                        }
                    }
                    if !state.model
                        || drop_small_plants && state_flags[id as usize].is_small_plant()
                    {
                        continue;
                    }
                    let world = BlockPos::new(center.x * 16 + x, base_y + y, center.z * 16 + z);
                    if catalog
                        .model_slots_at_small(
                            BlockStateId(id),
                            if one_variant {
                                BlockPos::new(0, 0, 0)
                            } else {
                                world
                            },
                            &mut model_slots,
                        )
                        .is_err()
                    {
                        continue;
                    }
                    let Some(&first_slot) = model_slots.first() else {
                        continue;
                    };
                    let mut combined_flags = CullFlags::EMPTY;
                    for &slot in &model_slots {
                        combined_flags = combined_flags.union(cull_flags[slot as usize]);
                    }
                    let cull_mask = combined_flags.cull_mask();
                    let has_uncullable = combined_flags.has_uncullable();
                    let mut visible_mask = 0u8;
                    if cull_mask != 0 {
                        for (d, [dx, dy, dz], opposite) in DIRECTIONS {
                            let bit = 1u8 << (d as u8);
                            if cull_mask & bit == 0 {
                                continue;
                            }
                            let neighbor =
                                pad.blocks[(cell as isize + OFFSETS[d as usize]) as usize];
                            if neighbor == 0 {
                                visible_mask |= bit;
                                continue;
                            }
                            // `should_render_face`'s first test, without its lookups: a
                            // full occlusion face toward this block hides the face.
                            if full_faces[neighbor as usize] >> opposite & 1 != 0 {
                                continue;
                            }
                            // LeavesBlock.skipRendering with opaque leaves, leaf culling, and
                            // Opaque Ice — read from L1-resident `state_flags` only when the
                            // current block itself is leaves or ice.
                            let mut skip = false;
                            if state.leaves && state_flags[neighbor as usize].is_leaf() {
                                skip = !self.cutout_leaves
                                    && (!seal_leaf_borders
                                        || leaf_culling::in_section(x + dx, y + dy, z + dz))
                                    || match self.leaf_culling {
                                        LeafCullingMode::Hollow => {
                                            leaf_culling::in_section(x + dx, y + dy, z + dz)
                                        }
                                        LeafCullingMode::Hidden => {
                                            leaf_culling::in_section(x + dx, y + dy, z + dz)
                                                && leaf_culling::backed(
                                                    pad,
                                                    state_flags,
                                                    region,
                                                    base_y,
                                                    [x + 2 * dx, y + 2 * dy, z + 2 * dz],
                                                )
                                        }
                                        _ => false,
                                    };
                            } else if state.roots
                                && state_flags[neighbor as usize].is_roots()
                                && leaf_culling::in_section(x + dx, y + dy, z + dz)
                            {
                                // Mangrove roots, cutout cubes like leaves, by the same rules. The
                                // solid modes leave them alone: their texture is mostly holes.
                                skip = match self.leaf_culling {
                                    LeafCullingMode::Hollow => true,
                                    LeafCullingMode::Hidden => leaf_culling::roots_backed(
                                        pad,
                                        state_flags,
                                        region,
                                        base_y,
                                        [x + 2 * dx, y + 2 * dy, z + 2 * dz],
                                    ),
                                    _ => false,
                                };
                            }
                            if !skip
                                && self.opaque_ice
                                && state.opaque_ice
                                && state_flags[neighbor as usize].is_opaque_ice()
                            {
                                skip = true;
                            }
                            if skip {
                                continue;
                            }
                            let show = (state.leaves && state.face[d as usize] == 0)
                                || self
                                    .visibility
                                    .should_render_face(
                                        BlockStateId(id),
                                        BlockStateId(neighbor),
                                        d,
                                        true,
                                    )
                                    .unwrap_or(true);
                            if show {
                                visible_mask |= bit;
                            }
                        }
                    }
                    if visible_mask == 0 && !has_uncullable {
                        continue;
                    }
                    // ModelBlockRenderer: the first part decides smooth lighting
                    // for all; light-emitting blocks are always lit flat.
                    let Some(first) = catalog.model_by_slot(first_slot) else {
                        continue;
                    };
                    let ao = self.smooth_lighting && state.emission == 0 && first.ambient_occlusion;
                    let origin = match offset(state, world.x, world.z) {
                        Some(o) => [
                            x as f32 + o[0] as f32,
                            y as f32 + o[1] as f32,
                            z as f32 + o[2] as f32,
                        ],
                        None => [x as f32, y as f32, z as f32],
                    };
                    let interior_leaf = state.leaves
                        && self.leaf_culling.is_interior()
                        && leaf.interior(self.leaf_culling, x, y, z);
                    let connected = &self.render.connected;
                    let start = [out.solid.len(), out.translucent.len()];
                    let mut tint0: Option<Option<u32>> = None;
                    let ground = better_grass
                        .and_then(|(rules, mode)| Some((rules, mode, rules.ground(id)?)));
                    let mut replaced_sides = 0u8;
                    for &slot in &model_slots {
                        let flags = cull_flags[slot as usize];
                        if (flags.cull_mask() & visible_mask) == 0 && !flags.has_uncullable() {
                            continue;
                        }
                        let Some(model) = catalog.model_by_slot(slot) else {
                            continue;
                        };
                        for face in &model.faces {
                            if face
                                .quad
                                .cull
                                .is_some_and(|d| visible_mask & (1u8 << (d as u8)) == 0)
                            {
                                continue;
                            }
                            let side = ground.and_then(|(rules, mode, ground)| {
                                let facing = face.quad.cull?;
                                if facing != face.quad.facing
                                    || !ground.is_side(face.quad.positions, facing)
                                {
                                    return None;
                                }
                                let below = if mode == horizon_optifine::better_grass::Mode::Fast {
                                    0
                                } else {
                                    let step = OFFSETS[facing as usize]
                                        + OFFSETS[ModelDirection::Down as usize];
                                    pad.blocks[(cell as isize + step) as usize]
                                };
                                Some((facing, rules.side(ground, mode, below)?))
                            });
                            if let Some((facing, _)) = side {
                                // Grass's stock side has a base and a tinted overlay; the
                                // Better Grass side supplies its own layers exactly once.
                                let bit = 1 << facing as u8;
                                if replaced_sides & bit != 0 {
                                    continue;
                                }
                                replaced_sides |= bit;
                            }
                            // A pane's top and bottom strips between stacked panes, with
                            // connected textures.
                            if state.pane
                                && !connected.is_empty()
                                && let Some(dy) = match face.quad.facing {
                                    ModelDirection::Up => Some(1),
                                    ModelDirection::Down => Some(-1),
                                    _ => None,
                                }
                            {
                                let p = &face.quad.positions;
                                // Only on the block's top or bottom plane: a pack's own pane
                                // model may have ledges between.
                                let plane = if dy > 0 { 1.0 } else { 0.0 };
                                let on_edge = p.iter().all(|v| (v[1] - plane).abs() < 1e-4);
                                let centre =
                                    [0, 2].map(|k| p.iter().map(|v| v[k]).sum::<f32>() / 4.0);
                                let other =
                                    pad.blocks[(cell as isize + step_index([0, dy, 0])) as usize];
                                if on_edge && connected.stacked_pane_hides(id, other, centre) {
                                    continue;
                                }
                            }
                            self.face_with_tint(
                                pad,
                                &mut tints,
                                &mut tint0,
                                &mut out,
                                [x, y, z],
                                cell,
                                origin,
                                face,
                                ao,
                                (id, state),
                                world,
                                interior_leaf,
                                side.map(|(_, side)| side),
                            );
                        }
                    }
                    if self.looks {
                        out.mark_owners(start, [x, y, z]);
                    }
                    if self.shader_pack {
                        out.record_source(
                            start,
                            TerrainSource::new(id, [x, y, z], state.emission, false),
                        );
                    }
                }
            }
        }
        if !self.tables.section_geometry.is_empty() {
            mod_geometry::add(self, &mut tints, &mut out);
        }
        tints.return_to(&mut scratch.tints);
        out.finish_sprite_layers();
        out
    }
    #[allow(dead_code)]
    fn face(
        &self,
        pad: &Padded,
        tints: &mut Tints,
        out: &mut SectionMesh,
        pos: [i32; 3],
        cell: usize,
        origin: [f32; 3],
        face: &BakedFace,
        ao: bool,
        (id, state): (u32, &Info),
        world: BlockPos,
        interior_leaf: bool,
    ) {
        self.face_with_tint(
            pad,
            tints,
            &mut None,
            out,
            pos,
            cell,
            origin,
            face,
            ao,
            (id, state),
            world,
            interior_leaf,
            None,
        );
    }
    fn face_with_tint(
        &self,
        pad: &Padded,
        tints: &mut Tints,
        tint0: &mut Option<Option<u32>>,
        out: &mut SectionMesh,
        pos: [i32; 3],
        cell: usize,
        origin: [f32; 3],
        face: &BakedFace,
        ao: bool,
        (id, state): (u32, &Info),
        world: BlockPos,
        interior_leaf: bool,
        better_grass: Option<crate::better_grass::Side>,
    ) {
        let q = &face.quad;
        // A quad's own light (a model's glowing part) may raise the tier; whether it
        // shines all over stays the block's.
        let tier = (state.tier & !WHOLE).max(hdr_tier("", q.light[0])) | state.tier & WHOLE;
        // A quad's `neoforge_data` ambient occlusion replaces the model's; glowing blocks stay flat.
        let ao = match q.ambient_occlusion {
            Some(on) => on && self.smooth_lighting && state.emission == 0,
            None => ao,
        };
        let shade_face = q.shade_direction_override.unwrap_or(q.facing);
        let shade = lighting::Shade::of(
            self.nether_shading,
            shade_face,
            q.shade,
            self.shader_pack_lighting,
        );
        let shape = &face.shape;
        // Grey level per vertex before tinting, vanilla light coords, and ambient occlusion factor.
        let (gray, coords, ao_factor) = if ao {
            let lit = if self.tables.ao_info.len() == self.tables.info.len() {
                lighting::ambient_occlusion(
                    pad,
                    &self.tables.ao_info,
                    self.tables.ao_info[id as usize],
                    pos,
                    shape,
                    q.facing,
                    state.full,
                    shade,
                )
            } else {
                lighting::ambient_occlusion_full(
                    pad,
                    &self.tables.info,
                    state,
                    pos,
                    shape,
                    q.facing,
                    shade,
                )
            };
            let gray = if self.separate_ao {
                [shade.gray; 4]
            } else {
                lit.gray
            };
            (gray, lit.coords, lit.brightness)
        } else {
            let coords = match q.cull {
                Some(d) => lighting::coords(pad, state, lighting::step(pos, d)),
                None => lighting::flat_shaped(pad, state, pos, q.facing, shape),
            };
            ([shade.gray; 4], [coords; 4], [1.0f32; 4])
        };
        let tint_index = better_grass.map_or(q.tint_index, |side| side.tint);
        let tint = if tint_index < 0 {
            None
        } else if tint_index == 0 {
            *tint0.get_or_insert_with(|| {
                self.tables
                    .tint_at((id, state), 0, tints, pos, self.nether_shading, false)
            })
        } else {
            self.tables.tint_at(
                (id, state),
                tint_index,
                tints,
                pos,
                self.nether_shading,
                false,
            )
        };
        let tint = match q.color.filter(|_| better_grass.is_none()) {
            Some(c) => {
                let t = tint.unwrap_or(0xFF_FFFF);
                let channel = |s: u32| (t >> s & 255) * (c as u32 >> s & 255) / 255;
                Some(channel(16) << 16 | channel(8) << 8 | channel(0))
            }
            None => tint,
        };
        let look = match self.looks {
            true => QuadLook::new(
                tint.unwrap_or(packed::WHITE),
                shade.by,
                q.facing as u32,
                ao_factor,
            ),
            false => QuadLook::default(),
        };
        // Fusion's and then OptiFine's connected textures: another sprite, or one per quarter,
        // and the overlays drawn over it (a few per face at most; more are dropped).
        let (fusion, connected) = (&self.render.fusion, &self.render.connected);
        let mut overlays = [None; 8];
        let mut count = 0;
        let mut push = |overlay| {
            if let Some(slot) = overlays.get_mut(count) {
                *slot = Some(overlay);
                count += 1;
            }
        };
        // A mod's face sprite picker first: its faces skip the packs' connected textures.
        let modded = if better_grass.is_none() && !self.tables.face_pickers.is_empty() {
            self.tables.face_pickers.pick(
                self.tables,
                tints,
                (id, face.layer as u16),
                q.facing,
                [world.x, world.y, world.z],
                self.nether_shading,
            )
        } else {
            None
        };
        let neighbour = |n: [i32; 3]| pad.blocks[(cell as isize + step_index(n)) as usize];
        let fused = face
            .fusion
            .filter(|_| better_grass.is_none() && modded.is_none())
            .and_then(|rule| {
                fusion.pick(
                    rule,
                    id,
                    CtmFace::ALL[q.facing as usize],
                    q.tint_index,
                    neighbour,
                    |s| {
                        self.tables
                            .info
                            .get(s as usize)
                            .is_some_and(|i| i.opaque_cube)
                    },
                    &mut push,
                )
            });
        let pick = if let Some(side) = better_grass {
            if let Some(TileLayer::Layer {
                layer, translucent, ..
            }) = side.overlay
            {
                push(crate::connected::Overlay {
                    layer,
                    translucent,
                    tint: Some((0, None)),
                });
            }
            Pick::Tile(side.tile)
        } else if let Some((tile, _)) = modded {
            Pick::Tile(tile)
        } else if let Some(pick) = fused {
            pick
        } else if connected.is_empty() {
            Pick::Keep
        } else {
            let tints = &*tints;
            connected.pick(
                id,
                face.layer as u16,
                CtmFace::ALL[q.facing as usize],
                [world.x, world.y, world.z],
                neighbour,
                || Some(tints.biome(pos[0], pos[1], pos[2])),
                // A pane's tiles are drawn with the cube's UVs (below), so that is its texture.
                || {
                    if state.pane {
                        Some(CtmAxes::cube(CtmFace::ALL[q.facing as usize]))
                    } else {
                        CtmAxes::texture(&q.positions, &q.uv)
                    }
                },
                &mut push,
            )
        };
        // What the four corners hold besides their UVs, worked out once per face: a closure
        // returning one vertex at a time was not inlined, and copying each back through the
        // stack was a tenth of meshing.
        let position: [[f32; 3]; 4] = std::array::from_fn(|i| {
            let p = q.positions[i];
            [p[0] + origin[0], p[1] + origin[1], p[2] + origin[2]]
        });
        let light: [u16; 4] =
            std::array::from_fn(|i| pack_coords(lighting::with_min(coords[i], q.light)));
        let colors = |tint: Option<u32>| -> [u32; 4] {
            // White leaves a grey level as it is (`g * 255 / 255`).
            let tint = tint.unwrap_or(packed::WHITE);
            std::array::from_fn(|i| {
                let color = lighting::tinted(gray[i] as u32, tint);
                if self.separate_ao {
                    let ao_byte =
                        u32::from(crate::fast_round::round_f32_to_u8(ao_factor[i] * 255.0));
                    ao_byte << 24 | (color & 0x00FF_FFFF)
                } else if self.shader_pack {
                    for_shaders_format(emitting(color, tier), None)
                } else {
                    giving_off(emitting(color, tier), state.emission)
                }
            })
        };
        let face_colors = colors(tint);
        let fixed = |uv: [[f32; 2]; 4]| uv.map(|uv| uv.map(|v| round_to_u16(v * UV_STEPS)));
        // Vanilla's pane models mirror some faces' textures; OptiFine's don't, so a tile's borders
        // land where the neighbours are: on a pane, tiles take the cube's own UVs.
        let standard = || q.positions.map(|p| standard_uv(q.facing, p));
        let tiled = !matches!(pick, Pick::Keep);
        // The face's UVs in sprite units and in vertex fixed point.
        let (uv, uv_fixed) = if let Some((_, rect)) = modded {
            // The face's own texture, squeezed into the rectangle of the picked sprite.
            let uv = q.uv.map(|uv| mod_sprites::squeeze(uv, rect));
            (uv, fixed(uv))
        } else if better_grass.is_some() || state.pane && tiled {
            let uv = standard();
            (uv, fixed(uv))
        } else {
            // The face's own UVs, already packed: no per-vertex rounding.
            (q.uv, face.uv_fixed)
        };
        let vertices = |colors: [u32; 4], uv: [[u16; 2]; 4]| {
            std::array::from_fn::<_, 4, _>(|i| {
                TerrainVertex::packed_uv(position[i], uv[i], 0, colors[i], light[i])
            })
        };
        let with_uv = |vertices: [TerrainVertex; 4], uv: [[f32; 2]; 4]| {
            std::array::from_fn::<_, 4, _>(|i| (vertices[i], uv[i]))
        };
        // Opaque leaves (forceOpaque), leaves a leaf-culling mode proved internal and Opaque
        // Ice draw in the solid layer whatever their sprite.
        let force_solid = !self.cutout_leaves && state.leaves
            || interior_leaf
            || self.opaque_ice && state.opaque_ice;
        let own = TileLayer::Layer {
            layer: face.layer as u16,
            translucent: face.translucent,
            opaque: face.opaque,
        };
        let own_translucent = self.translucent(own);
        let tile = |t: TileLayer| in_face_pass(t, own, own_translucent);
        match pick {
            Pick::Keep => {
                let v = vertices(face_colors, uv_fixed);
                let tagged = shape.cube.with_tint(tint.unwrap_or(packed::WHITE));
                self.quad(out, force_solid, own, v, Some(tagged), look)
            }
            Pick::Tile(t) => {
                let v = vertices(face_colors, uv_fixed);
                self.quad_as(out, force_solid, tile(t), v, false, tint, look);
            }
            Pick::Quarters(tiles) => {
                let corners = with_uv(vertices(face_colors, uv_fixed), uv);
                let cuts = cuts(&corners);
                for s in cuts.windows(2) {
                    for t in cuts.windows(2) {
                        let at = [(s[0], t[0]), (s[1], t[0]), (s[1], t[1]), (s[0], t[1])];
                        let piece = at.map(|(s, t)| bilinear(&corners, s, t));
                        let quarter = quarter_of(&piece);
                        let piece = piece.map(|c| c.0);
                        let tile = tile(tiles[quarter]);
                        let look = look.piece(at);
                        self.quad_as(out, force_solid, tile, piece, false, tint, look);
                    }
                }
            }
            Pick::Nothing => {}
        }
        // Overlays: the face again, after it (equal depth passes), tinted as their rule says.
        // `layer=cutout` is an alpha cutout whatever the tile's alpha, but over a translucent
        // face it must be in the translucent pass too, or the face would draw over it.
        // Most faces have none: nothing below runs for them.
        if count == 0 {
            return;
        }
        let face_translucent = !matches!(pick, Pick::Nothing) && own_translucent;
        // Overlay tiles face the standard way too (Continuity: "overlay textures always have the
        // standard orientation"), whatever turns the model's own UVs (dirt's and sand's random
        // rotations).
        // Over a `ctm_compact` face, the same pieces: the same depths and sort centres.
        let cuts = match pick {
            Pick::Quarters(_) => cuts(&with_uv(vertices(face_colors, uv_fixed), uv)),
            _ => Cuts([0.0, 1.0, 1.0, 1.0], 2),
        };
        for overlay in overlays[..count].iter().flatten().copied() {
            let tint = overlay.tint.and_then(|(index, block)| {
                let tinted = block
                    .and_then(|b| self.tables.info.get(b as usize).map(|info| (b, info)))
                    .unwrap_or((id, state));
                self.tables
                    .tint_at(tinted, index, tints, pos, self.nether_shading, false)
            });
            let tile = TileLayer::Layer {
                layer: overlay.layer,
                translucent: overlay.translucent || face_translucent,
                opaque: false,
            };
            let uv = standard();
            let whole = with_uv(vertices(colors(tint), fixed(uv)), uv);
            let overlay_look = look.tinted(tint.unwrap_or(packed::WHITE));
            for s in cuts.windows(2) {
                for t in cuts.windows(2) {
                    let at = [(s[0], t[0]), (s[1], t[0]), (s[1], t[1]), (s[0], t[1])];
                    let piece = at.map(|(s, t)| bilinear(&whole, s, t).0);
                    let look = overlay_look.piece(at);
                    self.quad_as(out, false, tile, piece, false, tint, look);
                }
            }
        }
    }
    /// One terrain quad with sprite `tile`, in the pass its alpha needs (`force_solid`: no
    /// alpha cutout whatever the sprite).
    fn quad(
        &self,
        out: &mut SectionMesh,
        force_solid: bool,
        tile: TileLayer,
        v: [TerrainVertex; 4],
        tint: Option<u32>,
        look: QuadLook,
    ) {
        self.quad_as(out, force_solid, tile, v, true, tint, look);
    }
    /// Whether [`Mesher::quad`] draws `tile` in the translucent pass.
    fn translucent(&self, tile: TileLayer) -> bool {
        match tile {
            TileLayer::Layer {
                layer, translucent, ..
            } => {
                translucent
                    || self
                        .translucent_layers
                        .get(usize::from(layer))
                        .copied()
                        .unwrap_or(false)
            }
            TileLayer::Skip | TileLayer::Default => false,
        }
    }
    /// [`Mesher::quad`], with the sprite's own translucency (`translucent_layers`) counted only
    /// when `by_sprite`: an overlay's pass is its rule's. `tint`: what its grey levels were
    /// multiplied by, for the compact layout (`packed`). `look`: kept while `looks`.
    fn quad_as(
        &self,
        out: &mut SectionMesh,
        force_solid: bool,
        tile: TileLayer,
        mut v: [TerrainVertex; 4],
        by_sprite: bool,
        tint: Option<u32>,
        look: QuadLook,
    ) {
        let TileLayer::Layer {
            layer,
            translucent,
            opaque,
        } = tile
        else {
            return;
        };
        if self.tables.is_animated(layer) {
            out.note_sprite_layer(layer);
        }
        let translucent = if force_solid {
            false
        } else if by_sprite {
            self.translucent(tile)
        } else {
            translucent
        };
        // Quads over opaque texels draw in the solid layer: no alpha cutout (a dirt path's side
        // skips its clear top row). All four vertices share the layer.
        let layer = if opaque && !translucent || force_solid {
            layer | OPAQUE_LAYER
        } else {
            layer
        };
        let target = if translucent {
            &mut out.translucent
        } else {
            &mut out.solid
        };
        for vertex in &mut v {
            vertex.layer = layer;
        }
        target.extend(v);
        if self.looks {
            let (looks, quads) = match translucent {
                true => (&mut out.translucent_looks, out.translucent.len() / 4),
                false => (&mut out.solid_looks, out.solid.len() / 4),
            };
            let prior = quads - 1;
            if looks.len() != prior {
                looks.resize(prior, QuadLook::default());
            }
            looks.push(look);
        }
        if !translucent {
            // Quads other code put in `solid` (lava) have no tint known.
            let quad = out.solid.len() / 4 - 1;
            if out.solid_tints.len() != quad {
                out.solid_tints.resize(quad, packed::UNKNOWN_TINT);
            }
            out.solid_tints.push(tint.unwrap_or(packed::WHITE));
        }
    }
}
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
/// Snapshot of the 3x3 chunk neighbourhood used by a worker job.
pub type Region = [[Option<Arc<Chunk>>; 3]; 3];
pub fn borrow<const N: usize>(region: &[[Option<Arc<Chunk>>; N]; N]) -> [[Option<&Chunk>; N]; N] {
    std::array::from_fn(|z| std::array::from_fn(|x| region[z][x].as_deref()))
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
