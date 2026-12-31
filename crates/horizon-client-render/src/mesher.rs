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
mod sides;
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

include!("mesher/vertex.rs");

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

include!("mesher/section_mesh.rs");
include!("mesher/visibility.rs");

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

include!("mesher/info.rs");
include!("mesher/tables.rs");

/// Blocks and light of one section plus a `B`-block border.
#[derive(Default)]
struct Padded {
    blocks: Vec<u32>,
    light: Vec<u8>,
}

include!("mesher/padded.rs");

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

include!("mesher/tints.rs");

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

/// Snapshot of the 3x3 chunk neighbourhood used by a worker job.
pub type Region = [[Option<Arc<Chunk>>; 3]; 3];
pub fn borrow<const N: usize>(region: &[[Option<Arc<Chunk>>; N]; N]) -> [[Option<&Chunk>; N]; N] {
    std::array::from_fn(|z| std::array::from_fn(|x| region[z][x].as_deref()))
}

include!("mesher/quarter.rs");

#[cfg(test)]
mod leaf_culling_tests;
#[cfg(test)]
pub(crate) mod look_tests;
#[cfg(test)]
mod mesh_tests;
#[cfg(test)]
mod mod_geometry_tests;
#[cfg(test)]
mod mod_sprites_tests;
#[cfg(test)]
mod mod_tint_tests;
#[cfg(test)]
mod opaque_ice_tests;
#[cfg(test)]
mod part_tables_tests;
#[cfg(test)]
mod particle_tests;
#[cfg(test)]
mod reuse_tests;
#[cfg(test)]
pub(crate) mod source_tests;
#[cfg(test)]
mod tint_tests;
#[cfg(test)]
mod visibility_tests;
