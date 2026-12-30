//! Exposed voxel-column faces, merged without changing their block-scale UVs.
#[cfg(test)]
use super::Column;
use super::{SNOW_ON_TOP, Span, Spans, TileKey};
use crate::{
    fast_hash::{FxHashMap, FxHashSet},
    mesher::{OPAQUE_LAYER, SectionMesh, TerrainVertex, as_fluid},
    streaming::WorkerContext,
};
use horizon_assets::model::Direction;
use horizon_core::position::BlockPos;
use horizon_world::registry::BlockStateId;
use std::collections::BTreeMap;

mod tint;
use tint::TileTints;

const CELLS: usize = 16;

pub(super) struct EdgeColumn<'a> {
    pub start: i32,
    pub end: i32,
    pub spans: &'a [Span],
    /// The neighbour is planned but not drawn yet: its terrain is not known
    /// to be empty, so the sides facing it are left out, not drawn as walls.
    pub unknown: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tint {
    None,
    Grass,
    Foliage,
    Dry,
    Water,
    Constant(u32),
}
#[derive(Clone, Copy)]
struct Style {
    layer: u16,
    tint: Tint,
    translucent: bool,
}
#[derive(Clone, Copy)]
struct Styles {
    leaves: bool,
    faces: [Option<Style>; 2],
    fluid: u8,
    water_amount: u8,
    opaque: bool,
}
#[derive(Clone, Copy)]
struct Paint<L> {
    layer: u16,
    light: u16,
    color: u32,
    translucent: bool,
    /// The quad's look (`Look`): its `QuadLook`'s words while the pack reads them
    /// (`Mesher::looks`), else nothing.
    look: L,
}
#[derive(Clone, Copy)]
struct Material<L> {
    leaf: Option<LeafFaces>,
    faces: [Option<Paint<L>>; 2],
    fluid: u8,
    water_amount: u8,
    opaque: bool,
}
impl<L> Material<L> {
    fn cutout_leaf(&self) -> bool {
        matches!(
            self.leaf,
            Some(LeafFaces::Shell | LeafFaces::All | LeafFaces::Hidden)
        )
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum LeafFaces {
    #[default]
    Opaque = 0,
    Shell = 1,
    All = 2,
    Hidden = 3,
}
impl LeafFaces {
    pub(super) fn for_view(cutouts: bool, mode: crate::graphics::LeafCullingMode) -> Self {
        use crate::graphics::LeafCullingMode;
        match (cutouts, mode) {
            (false, _) => Self::Opaque,
            (true, LeafCullingMode::Off) => Self::All,
            (true, LeafCullingMode::Hidden) => Self::Hidden,
            _ => Self::Shell,
        }
    }
}

/// What a far face carries of its quad's look, chosen once per tile: nothing (`()`) where tiles
/// carry no looks, so the paints, materials and segments a tile keeps and the key its faces
/// merge by have their sizes before looks; the `QuadLook`'s words (`[u32; 2]`) where they do.
trait Look: Copy + Ord {
    fn make(look: impl FnOnce() -> [u32; 2]) -> Self;
    fn words(self) -> [u32; 2];
}
impl Look for () {
    fn make(_: impl FnOnce() -> [u32; 2]) -> Self {}
    fn words(self) -> [u32; 2] {
        [0; 2]
    }
}
impl Look for [u32; 2] {
    fn make(look: impl FnOnce() -> [u32; 2]) -> Self {
        look()
    }
    fn words(self) -> [u32; 2] {
        self
    }
}
struct TileContext<'a> {
    worker: &'a WorkerContext,
    tints: TileTints<'a>,
}
#[derive(Default)]
pub(super) struct Mesher {
    styles: FxHashMap<(BlockStateId, u8), Styles>,
    pub(super) biome_blend: u8,
    /// The block whose top is drawn where snow lies (`SNOW_ON_TOP`).
    snow: Option<BlockStateId>,
    /// Whether quads get their looks (`crate::mesher::QuadLook`), as the section mesher's
    /// `looks`: 0 not, 1 with the Overworld's face shades, 2 with the Nether's.
    pub(super) looks: u8,
    /// A `shaders/` pack draws the terrain: the vertex alpha as the section mesher's
    /// `shader_pack` gives it (`crate::mesher::for_shaders_format`).
    pub(super) shader_pack: bool,
    pub(super) leaf_faces: LeafFaces,
}
impl Mesher {
    pub(super) fn mesh(
        &mut self,
        key: TileKey,
        columns: &[&[Span]],
        covered: &FxHashSet<(i32, i32)>,
        covered_bounds: Option<[i32; 4]>,
        context: &WorkerContext,
        neighbors: &[Vec<EdgeColumn<'_>>; 4],
        finer: &[TileKey],
    ) -> SectionMesh {
        // Two-block cells still repeat the sprite once per block but don't
        // describe individual leaves. Wider cells keep their opaque canopy.
        let leaves = match (key.level, self.leaf_faces) {
            (0, faces) => faces,
            (1, LeafFaces::Shell | LeafFaces::All | LeafFaces::Hidden) => LeafFaces::Shell,
            _ => LeafFaces::Opaque,
        };
        let backs_leaf = |state| leaves == LeafFaces::Hidden && context.tables.opaque_cube(state);
        let (c, b) = (covered, covered_bounds);
        let context = &mut TileContext {
            worker: context,
            tints: TileTints::new(key, columns, neighbors, self.biome_blend),
        };
        match self.looks != 0 {
            false => {
                let material = |s: &Span, d, at| self.material(leaves, s, d, at, context);
                mesh_columns_with_backing::<()>(
                    key, columns, c, b, neighbors, finer, material, backs_leaf,
                )
            }
            true => {
                let material = |s: &Span, d, at| self.material(leaves, s, d, at, context);
                mesh_columns_with_backing::<[u32; 2]>(
                    key, columns, c, b, neighbors, finer, material, backs_leaf,
                )
            }
        }
    }
    /// `at`: the block column the face covers, for biome blending and swamp grass.
    fn material<L: Look>(
        &mut self,
        leaf_faces: LeafFaces,
        span: &Span,
        direction: Direction,
        at: [i32; 2],
        context: &mut TileContext<'_>,
    ) -> Material<L> {
        if span.light & SNOW_ON_TOP != 0 {
            let bare = Span {
                light: span.light & !SNOW_ON_TOP,
                ..*span
            };
            let ground = self.material(leaf_faces, &bare, direction, at, context);
            if direction != Direction::Up || ground.fluid != 0 {
                return ground;
            }
            let state = *self.snow.get_or_insert_with(|| {
                let snow = context
                    .worker
                    .assets
                    .registry
                    .default_state("minecraft:snow_block");
                snow.unwrap_or(span.state)
            });
            let faces = self
                .material(leaf_faces, &Span { state, ..bare }, direction, at, context)
                .faces;
            return Material { faces, ..ground };
        }
        let TileContext {
            worker: context,
            tints,
        } = context;
        let styles = *self
            .styles
            .entry((span.state, direction as u8))
            .or_insert_with(|| {
                let assets = &context.assets;
                let state = assets.registry.state(span.state);
                let name = state.map_or("", |s| s.name.as_str());
                let fluid = match name {
                    "minecraft:water" | "minecraft:bubble_column" => 1,
                    "minecraft:lava" => 2,
                    _ => 0,
                };
                if fluid != 0 {
                    let sprite = match (fluid, direction) {
                        (1, Direction::Up | Direction::Down) => "block/water_still",
                        (1, _) => "block/water_flow",
                        _ => "block/lava_still",
                    };
                    let render = &context.render;
                    let layer = render
                        .sprite_layers
                        .get(sprite)
                        .or_else(|| render.sprite_layers.get(&format!("minecraft:{sprite}")))
                        .copied()
                        .unwrap_or(0) as u16;
                    return Styles {
                        leaves: false,
                        faces: [
                            Some(Style {
                                layer,
                                tint: if fluid == 1 { Tint::Water } else { Tint::None },
                                translucent: fluid == 1,
                            }),
                            None,
                        ],
                        fluid,
                        // The top span retains the block's level, including
                        // shallow streams. Falling water has a full amount.
                        water_amount: if fluid == 1 {
                            state
                                .and_then(|s| horizon_world::fluid::FluidState::from_block(s).ok())
                                .map_or(8, |water| water.amount())
                        } else {
                            0
                        },
                        opaque: fluid == 2,
                    };
                }
                let leaves = name.ends_with("_leaves");
                let tint = match name.strip_prefix("minecraft:").unwrap_or(name) {
                    "spruce_leaves" => Tint::Constant(0x61_9961),
                    "birch_leaves" => Tint::Constant(0x80_A755),
                    // Cherry (and other pre-coloured) leaves: the texture is
                    // already pink; biome foliage tint turns a grove yellow (#4688).
                    "cherry_leaves"
                    | "azalea_leaves"
                    | "flowering_azalea_leaves"
                    | "pale_oak_leaves" => Tint::None,
                    "leaf_litter" => Tint::Dry,
                    _ if leaves => Tint::Foliage,
                    _ => Tint::Grass,
                };
                let models = context
                    .render
                    .model_catalog
                    .collect(span.state, BlockPos::new(0, 0, 0))
                    .ok();
                let opaque = leaves
                    || models
                        .iter()
                        .flatten()
                        .flat_map(|(_, model)| &model.faces)
                        .any(|face| !face.translucent);
                let mut matching = models
                    .iter()
                    .flatten()
                    .flat_map(|(_, model)| &model.faces)
                    .filter(|face| face.quad.facing == direction);
                let mut faces = [None; 2];
                for slot in &mut faces {
                    let Some(face) = matching.next() else { break };
                    *slot = Some(Style {
                        // A worker reuses this sprite across tile sizes. Apply
                        // the view's leaf setting when painting each tile.
                        layer: face.layer as u16 | if face.opaque { OPAQUE_LAYER } else { 0 },
                        tint: if face.quad.tint_index >= 0 {
                            tint
                        } else {
                            Tint::None
                        },
                        translucent: face.translucent && !leaves,
                    });
                    // Grass's tinted side overlay must follow its untinted base.
                    if name != "minecraft:grass_block"
                        || matches!(direction, Direction::Up | Direction::Down)
                    {
                        break;
                    }
                }
                Styles {
                    leaves,
                    opaque,
                    faces,
                    fluid,
                    water_amount: 0,
                }
            });
        let looks = self.looks;
        let fluid = styles.fluid != 0;
        let shade = match direction {
            Direction::Up => 1.0,
            Direction::Down => 0.5,
            Direction::North | Direction::South => 0.8,
            Direction::West | Direction::East => 0.6,
        };
        Material {
            leaf: styles.leaves.then_some(leaf_faces),
            faces: styles.faces.map(|face| {
                face.map(|face| {
                    let rgb = tints.resolve(face.tint, span, at, &context.biomes);
                    let level = context.tables.facts(span.state).map_or(0, |f| f.emission);
                    let color = far_color(
                        rgb,
                        shade,
                        (context.tables.hdr_tier(span.state), level),
                        fluid.then_some(direction),
                        self.shader_pack,
                    );
                    Paint {
                        look: L::make(|| far_look(looks, rgb, direction, fluid)),
                        layer: face.layer
                            | if styles.leaves && leaf_faces == LeafFaces::Opaque {
                                OPAQUE_LAYER
                            } else {
                                0
                            },
                        light: span.light,
                        color,
                        translucent: face.translucent,
                    }
                })
            }),
            fluid: styles.fluid,
            water_amount: styles.water_amount,
            opaque: styles.opaque,
        }
    }
}

/// A far face's vertex colour: tint 0xRRGGBB times `shade`, with its block's HDR tier and light
/// level (`light`, from `MeshTables::hdr_tier` and the block's emission) as the section mesher
/// writes them, so a light source keeps shining across the LOD boundary; and the same fluid flag
/// on a `fluid` face, so the material stage's water reaches the distant tiles too. A
/// `shader_pack` takes the `shaders/` format (`crate::mesher::for_shaders_format`).
fn far_color(
    rgb: u32,
    shade: f32,
    light: (u8, u8),
    fluid: Option<Direction>,
    shader_pack: bool,
) -> u32 {
    // The colour keeps the Overworld's shades in every dimension; a shader pack's `shade` is the
    // dimension's.
    let channel = |shift: u32| (((rgb >> shift) & 255u32) as f32 * shade) as u32;
    let color = crate::mesher::giving_off(
        crate::mesher::emitting(
            channel(16) | channel(8) << 8 | channel(0) << 16 | 0xff000000,
            light.0,
        ),
        light.1,
    );
    if shader_pack {
        crate::mesher::for_shaders_format(color, fluid.map(|d| d as usize))
    } else if fluid.is_some() {
        as_fluid(color)
    } else {
        color
    }
}

/// The top vertex of a far tile of one block whose HDR tier and light level are `light`, on
/// sprite `layer`, as the LOD mesher emits it for a pack that isn't `shaders/`.
#[cfg(test)]
pub(crate) fn far_top_vertex(light: (u8, u8), layer: u16) -> TerrainVertex {
    let span = Span {
        min: 0,
        max: 4,
        state: BlockStateId(1),
        biome: 0,
        light: 240,
    };
    let columns: Vec<[Span; 1]> = vec![[span]; CELLS * CELLS];
    let refs: Vec<&[Span]> = columns.iter().map(|s| s.as_slice()).collect();
    let key = TileKey {
        x: 0,
        z: 0,
        level: 0,
    };
    let paint = |s: &Span, _, _| Material::<()> {
        leaf: None,
        faces: [
            Some(Paint {
                layer,
                light: s.light,
                color: far_color(0xffffff, 1.0, light, None, false),
                translucent: false,
                look: (),
            }),
            None,
        ],
        fluid: 0,
        water_amount: 0,
        opaque: true,
    };
    let (no_edges, covered) = (Default::default(), FxHashSet::default());
    let mesh = mesh_columns_with_edges(key, &refs, &covered, None, &no_edges, &[], paint);
    let top = mesh.solid.iter().map(|v| v.pos[1]).fold(f32::MIN, f32::max);
    let quads = mesh.solid.as_chunks::<4>().0;
    quads
        .iter()
        .find(|q| q.iter().all(|v| v.pos[1] == top))
        .unwrap()[0]
}

/// A far face's `QuadLook` words (`Mesher::looks`: 0 none, 1 the Overworld's shades, 2 the
/// Nether's) for its tint 0xRRGGBB: no ambient occlusion. A `fluid`'s side has the top's shade
/// times the side's, as the section mesher gives it.
pub(crate) fn far_look(looks: u8, rgb: u32, direction: Direction, fluid: bool) -> [u32; 2] {
    if looks == 0 {
        return [0; 2];
    }
    let nether = looks == 2;
    let mut shade = crate::mesher::cardinal_shade(nether, direction);
    if fluid && !matches!(direction, Direction::Up | Direction::Down) {
        shade *= crate::mesher::cardinal_shade(nether, Direction::Up);
    }
    crate::mesher::QuadLook::new(rgb, shade, direction as u32, [1.0; 4]).0
}

struct Segment<'a, L> {
    span: &'a Span,
    min: f32,
    max: f32,
    material: Material<L>,
    backs_leaf: bool,
    top: bool,
    bottom: bool,
}
fn hides<L>(
    neighbor: &Span,
    material: Material<L>,
    current: &Span,
    current_material: Material<L>,
) -> bool {
    // A leaf cutout exposes the trunk, ground and (without culling)
    // the next layer of leaves, even when both have the same state.
    if material.cutout_leaf() {
        return current_material.leaf == Some(LeafFaces::Shell);
    }
    material.opaque
        || neighbor.state == current.state
        || (material.fluid != 0 && material.fluid == current_material.fluid)
}

/// Water uses different UVs and winding even when it shares a sprite with
/// another translucent material. Keep this distinction in the face key.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum FaceKind {
    Solid,
    Translucent,
    Water,
}

/// What faces merge by. The colour's alpha holds the HDR class and the block's light level
/// (`mesher::giving_off`), which a pack's `emission` reads, so faces of other levels stay apart.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct FaceKey {
    direction: Direction,
    plane: u32,
    overlay: u8,
    layer: u16,
    light: u16,
    mirror: bool,
    color: u32,
    kind: FaceKind,
}
impl FaceKey {
    /// At the two finest levels a player can see the surface from below
    /// and the exposed walls from inside a stream. Bottoms face outward.
    fn two_sided(self, level: u8) -> bool {
        level <= 1 && self.kind == FaceKind::Water && self.direction != Direction::Down
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
}
/// Faces by what they merge by: their key and their look (`Look`).
type Faces<L> = BTreeMap<(FaceKey, L), Vec<Rect>>;
fn add_face<L: Look>(
    faces: &mut Faces<L>,
    direction: Direction,
    plane: f32,
    rect: Rect,
    material: Material<L>,
) {
    for (overlay, paint) in material.faces.into_iter().enumerate() {
        let Some(paint) = paint else { continue };
        let key = FaceKey {
            direction,
            plane: plane.to_bits(),
            overlay: overlay as u8,
            layer: paint.layer,
            light: paint.light,
            // Leaf models use +Z on top and reverse U on north and east.
            mirror: material.leaf.is_some()
                && matches!(
                    direction,
                    Direction::Up | Direction::North | Direction::East
                ),
            color: paint.color,
            kind: if material.fluid == 1 {
                FaceKind::Water
            } else if paint.translucent {
                FaceKind::Translucent
            } else {
                FaceKind::Solid
            },
        };
        faces.entry((key, paint.look)).or_default().push(rect);
    }
}

#[cfg(test)]
fn mesh_columns(
    key: TileKey,
    columns: &[Column],
    covered: &FxHashSet<(i32, i32)>,
    covered_bounds: Option<[i32; 4]>,
    material: impl FnMut(&Span, Direction, [i32; 2]) -> Material<()>,
) -> SectionMesh {
    mesh_columns_with_neighbors(key, columns, covered, covered_bounds, &[], material)
}
#[cfg(test)]
fn mesh_columns_with_neighbors(
    key: TileKey,
    columns: &[Column],
    covered: &FxHashSet<(i32, i32)>,
    covered_bounds: Option<[i32; 4]>,
    neighbors: &[Column],
    material: impl FnMut(&Span, Direction, [i32; 2]) -> Material<()>,
) -> SectionMesh {
    assert!(neighbors.is_empty() || neighbors.len() == 4 * CELLS);
    let stride = key.size() / CELLS as i32;
    let columns: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
    let edges = std::array::from_fn(|side| {
        neighbors
            .get(side * CELLS..(side + 1) * CELLS)
            .unwrap_or(&[])
            .iter()
            .enumerate()
            .map(|(row, column)| EdgeColumn {
                start: row as i32 * stride,
                end: (row as i32 + 1) * stride,
                spans: column.spans.as_slice(),
                unknown: false,
            })
            .collect()
    });
    mesh_columns_with_edges::<()>(
        key,
        &columns,
        covered,
        covered_bounds,
        &edges,
        &[],
        material,
    )
}
/// From this tile level up a cell is 64 blocks wide or more: the strata
/// inside the ground cannot be told apart, so a column is its surface.
const HEIGHTMAP_LEVEL: u8 = 6;
/// `column` as a heightmap: its top solid span reaching down to the bottom of
/// the world (so the walls toward lower neighbours are one face of the
/// surface's material, merged along the cliff), and the fluid over it.
fn heightmap(column: &[Span], mut fluid: impl FnMut(&Span) -> bool) -> Spans {
    let Some((top, below)) = column.split_last() else {
        return Spans::new();
    };
    let ground = |span: &Span| Span {
        min: crate::chunk::MIN_Y as i16,
        ..*span
    };
    let mut spans = Spans::with_capacity(2);
    if !fluid(top) {
        spans.push(ground(top));
    } else if let Some(under) = below.iter().rev().find(|&span| !fluid(span)) {
        // The bed is under all of the water, however many spans the water
        // takes: a chunk's own columns shade it a span a light level, a
        // previewed far column one span for the run.
        spans.push(ground(under));
        spans.push(Span {
            min: under.max,
            ..*top
        });
    } else {
        spans.push(*top);
    }
    spans
}
#[cfg(test)]
fn mesh_columns_with_edges<L: Look>(
    key: TileKey,
    columns: &[&[Span]],
    covered: &FxHashSet<(i32, i32)>,
    covered_bounds: Option<[i32; 4]>,
    neighbors: &[Vec<EdgeColumn<'_>>; 4],
    finer: &[TileKey],
    material: impl FnMut(&Span, Direction, [i32; 2]) -> Material<L>,
) -> SectionMesh {
    mesh_columns_with_backing(
        key,
        columns,
        covered,
        covered_bounds,
        neighbors,
        finer,
        material,
        |_| false,
    )
}
fn mesh_columns_with_backing<L: Look>(
    key: TileKey,
    columns: &[&[Span]],
    covered: &FxHashSet<(i32, i32)>,
    covered_bounds: Option<[i32; 4]>,
    neighbors: &[Vec<EdgeColumn<'_>>; 4],
    finer: &[TileKey],
    mut material: impl FnMut(&Span, Direction, [i32; 2]) -> Material<L>,
    opaque_cube: impl Fn(BlockStateId) -> bool,
) -> SectionMesh {
    assert_eq!(columns.len(), CELLS * CELLS);
    let [ox, _, oz] = key.origin();
    // Neighbour and heightmap lookups only classify materials.
    let probe = [ox - 1, oz];
    // The heightmap columns are built here and borrowed like the tile's own.
    let heightmap_columns: Vec<Spans>;
    let heightmap_refs: Vec<&[Span]>;
    let heightmap_edges: [Vec<Spans>; 4];
    let heightmap_neighbors: [Vec<EdgeColumn<'_>>; 4];
    let (columns, neighbors) = if key.level >= HEIGHTMAP_LEVEL {
        let mut fluid = |span: &Span| material(span, Direction::Up, probe).fluid != 0;
        heightmap_columns = columns
            .iter()
            .map(|column| heightmap(column, &mut fluid))
            .collect();
        heightmap_edges = neighbors.each_ref().map(|side| {
            side.iter()
                .map(|edge| heightmap(edge.spans, &mut fluid))
                .collect()
        });
        heightmap_refs = heightmap_columns.iter().map(Spans::as_slice).collect();
        heightmap_neighbors = std::array::from_fn(|side| {
            neighbors[side]
                .iter()
                .zip(&heightmap_edges[side])
                .map(|(edge, spans)| EdgeColumn {
                    start: edge.start,
                    end: edge.end,
                    spans: spans.as_slice(),
                    unknown: edge.unknown,
                })
                .collect()
        });
        (&heightmap_refs[..], &heightmap_neighbors)
    } else {
        (columns, neighbors)
    };
    let mut count = CELLS * CELLS;
    let edge_offsets = std::array::from_fn::<_, 4, _>(|side| {
        let start = count;
        count += neighbors[side].len();
        start
    });
    let stride = key.size() / CELLS as i32;
    // A cell meets full-detail or finer terrain: it is meshed in smaller steps.
    let cell_step = |x: usize, z: usize| {
        let (wx, wz) = (ox + x as i32 * stride, oz + z as i32 * stride);
        let overlaps = covered_bounds.is_some_and(|[x0, z0, x1, z1]| {
            wx < x1 && wx + stride > x0 && wz < z1 && wz + stride > z0
        });
        let mut step = if overlaps { stride.min(16) } else { stride };
        for other in finer {
            let [x, _, z] = other.origin();
            if wx < x + other.size() && x < wx + stride && wz < z + other.size() && z < wz + stride
            {
                step = step.min(other.size());
            }
        }
        // The cells of the coarsest tiles are thousands of blocks wide: a
        // few steps each keep the work bounded, the cut around finer terrain
        // coarse for as long as such a tile stands in for its children.
        step.max(stride / MAX_STEPS)
    };
    let filled = fill_buried_gaps(
        columns,
        neighbors,
        stride,
        |x, z| cell_step(x, z) == stride,
        |span| material(span, Direction::Up, [ox, oz]),
    );
    // The tile's own faces sample at cell centres.
    let centre = |i: usize| {
        if i < CELLS * CELLS {
            [
                ox + (i % CELLS) as i32 * stride + stride / 2,
                oz + (i / CELLS) as i32 * stride + stride / 2,
            ]
        } else {
            probe
        }
    };
    let mut materials = Vec::new();
    // Every column's segments in one buffer: a list a column, grown as the
    // filter passed each span, was a tenth of the bytes a far build allocated.
    let sources = || {
        let edges = neighbors.iter().flatten().map(|edge| edge.spans);
        filled.iter().map(FilledSpans::as_slice).chain(edges)
    };
    let mut segments: Vec<Segment<'_, L>> = Vec::with_capacity(sources().map(<[_]>::len).sum());
    let mut ends = Vec::with_capacity(sources().count());
    for (index, column) in sources().enumerate() {
        let at = centre(index);
        materials.clear();
        materials.extend(column.iter().map(|s| material(s, Direction::Up, at)));
        segments.extend(
            column
                .iter()
                .enumerate()
                .filter(|(_, span)| span.min < span.max)
                .map(|(i, span)| {
                    let current = materials[i];
                    let top = !column.get(i + 1).is_some_and(|next| {
                        next.min == span.max && hides(next, materials[i + 1], span, current)
                    });
                    let bottom = i == 0
                        || !(column[i - 1].max == span.min
                            && hides(&column[i - 1], materials[i - 1], span, current));
                    let mut max = f32::from(span.max);
                    if top && current.fluid == 1 {
                        // Use FluidRenderer's exposed surface height for
                        // both the cap and the walls that meet it.
                        max = max - 1.0 + f32::from(current.water_amount) / 9.0 - 0.001;
                    } else if top && current.fluid != 0 {
                        max -= 1.0 / 9.0;
                    }
                    Segment {
                        span,
                        min: f32::from(span.min),
                        max,
                        material: current,
                        backs_leaf: current.leaf.is_some() || opaque_cube(span.state),
                        top,
                        bottom,
                    }
                }),
        );
        ends.push(segments.len());
    }
    let prepared = |i: usize| {
        let start = i.checked_sub(1).map_or(0, |before| ends[before]);
        &segments[start..ends[i]]
    };
    let mut faces = Faces::<L>::new();
    let finer_keys: FxHashSet<_> = finer.iter().copied().collect();
    let mut finer_levels: Vec<_> = finer.iter().map(|key| key.level).collect();
    finer_levels.sort_unstable();
    finer_levels.dedup();
    let is_covered = |x: i32, z: i32| {
        covered.contains(&(x.div_euclid(16), z.div_euclid(16)))
            || finer_levels.iter().any(|&level| {
                let size = 16 << level;
                finer_keys.contains(&TileKey {
                    x: x.div_euclid(size),
                    z: z.div_euclid(size),
                    level,
                })
            })
    };
    for z in 0..CELLS {
        for x in 0..CELLS {
            let (wx, wz) = (ox + x as i32 * stride, oz + z as i32 * stride);
            let step = cell_step(x, z);
            let column = prepared(z * CELLS + x);
            let at = centre(z * CELLS + x);
            // Hidden removes a shared face only when the next leaf is in
            // this section and a leaf or full opaque cube backs it.
            let hidden_cap = |plane: i32, up: bool| {
                if plane.rem_euclid(16) == 0 {
                    return false;
                }
                let at_y = |y: i32| {
                    column
                        .iter()
                        .find(|s| i32::from(s.span.min) <= y && y < i32::from(s.span.max))
                };
                let next = if up { plane } else { plane - 1 };
                at_y(next).is_some_and(|s| s.material.cutout_leaf())
                    && at_y(if up { next + 1 } else { next - 1 }).is_some_and(|s| s.backs_leaf)
            };
            let own_sky = column.last().map_or(0, |top| top.span.light & 0xf0);
            for dz in (0..stride).step_by(step as usize) {
                for dx in (0..stride).step_by(step as usize) {
                    if is_covered(wx + dx, wz + dz) {
                        continue;
                    }
                    let (x0, z0) = (
                        (x as i32 * stride + dx) as f32,
                        (z as i32 * stride + dz) as f32,
                    );
                    let (x1, z1) = (x0 + step as f32, z0 + step as f32);
                    for segment in column {
                        let rect = Rect {
                            u0: x0,
                            u1: x1,
                            v0: z0,
                            v1: z1,
                        };
                        let snowy = segment.span.light & SNOW_ON_TOP != 0;
                        // A run of identical leaves loses its internal caps.
                        // Restore visible faces at block scale and bound
                        // the expansion of custom vertical spans.
                        let hidden = segment.material.leaf == Some(LeafFaces::Hidden);
                        if (hidden || segment.material.leaf == Some(LeafFaces::All))
                            && (2.0..=32.0).contains(&(segment.max - segment.min))
                        {
                            let up = if snowy {
                                let bare = Span {
                                    light: segment.span.light & !SNOW_ON_TOP,
                                    ..*segment.span
                                };
                                material(&bare, Direction::Up, at)
                            } else {
                                segment.material
                            };
                            let down = material(segment.span, Direction::Down, at);
                            for plane in
                                i32::from(segment.span.min) + 1..i32::from(segment.span.max)
                            {
                                if !hidden || !hidden_cap(plane, true) {
                                    add_face(&mut faces, Direction::Up, plane as f32, rect, up);
                                }
                                if !hidden || !hidden_cap(plane, false) {
                                    add_face(&mut faces, Direction::Down, plane as f32, rect, down);
                                }
                            }
                        }
                        if segment.top
                            && (!hidden || !hidden_cap(i32::from(segment.span.max), true))
                        {
                            // A snow cover uses the snow block's own UV axes.
                            let mut top = segment.material;
                            if snowy {
                                top.leaf = None;
                            }
                            add_face(&mut faces, Direction::Up, segment.max, rect, top);
                        }
                        if segment.bottom
                            && (!hidden || !hidden_cap(i32::from(segment.span.min), false))
                        {
                            add_face(
                                &mut faces,
                                Direction::Down,
                                segment.min,
                                rect,
                                material(segment.span, Direction::Down, at),
                            );
                        }
                        for (direction, nx, nz, edge, nw, plane, u0, u1) in [
                            (
                                Direction::West,
                                x as i32 - 1,
                                z as i32,
                                dx == 0,
                                [wx + dx - 1, wz + dz],
                                x0,
                                z0,
                                z1,
                            ),
                            (
                                Direction::East,
                                x as i32 + 1,
                                z as i32,
                                dx + step == stride,
                                [wx + dx + step, wz + dz],
                                x1,
                                z0,
                                z1,
                            ),
                            (
                                Direction::North,
                                x as i32,
                                z as i32 - 1,
                                dz == 0,
                                [wx + dx, wz + dz - 1],
                                z0,
                                x0,
                                x1,
                            ),
                            (
                                Direction::South,
                                x as i32,
                                z as i32 + 1,
                                dz + step == stride,
                                [wx + dx, wz + dz + step],
                                z1,
                                x0,
                                x1,
                            ),
                        ] {
                            // Near meshes may have culled against the real neighbor.
                            // Keep a finite seal where their full-detail area begins:
                            // opaque only, as the near water carries on into the far
                            // water and a seal shows through it as a wall.
                            if is_covered(nw[0], nw[1]) {
                                if segment.material.opaque {
                                    add_side(
                                        &mut faces,
                                        direction,
                                        plane,
                                        u0,
                                        u1,
                                        segment,
                                        &[],
                                        &[],
                                        || material(segment.span, direction, at),
                                        own_sky,
                                    );
                                }
                            } else if !edge {
                                add_side(
                                    &mut faces,
                                    direction,
                                    plane,
                                    u0,
                                    u1,
                                    segment,
                                    column,
                                    &[],
                                    || material(segment.span, direction, at),
                                    own_sky,
                                );
                            } else if (0..CELLS as i32).contains(&nx)
                                && (0..CELLS as i32).contains(&nz)
                            {
                                let mut backing: &[Segment<'_, L>] = &[];
                                if hidden {
                                    let bx = 2 * nx - x as i32;
                                    let bz = 2 * nz - z as i32;
                                    if (0..CELLS as i32).contains(&bx)
                                        && (0..CELLS as i32).contains(&bz)
                                    {
                                        backing = prepared(bz as usize * CELLS + bx as usize);
                                    } else {
                                        // Only a known block-sized border sample can back a leaf.
                                        let (side, along) = match direction {
                                            Direction::West => (0, z),
                                            Direction::East => (1, z),
                                            Direction::North => (2, x),
                                            Direction::South => (3, x),
                                            _ => unreachable!(),
                                        };
                                        if let Some(i) = neighbors[side].iter().position(|e| {
                                            !e.unknown
                                                && e.start == along as i32
                                                && e.end == e.start + 1
                                        }) {
                                            backing = prepared(edge_offsets[side] + i);
                                        }
                                    }
                                }
                                add_side(
                                    &mut faces,
                                    direction,
                                    plane,
                                    u0,
                                    u1,
                                    segment,
                                    prepared(nz as usize * CELLS + nx as usize),
                                    backing,
                                    || material(segment.span, direction, at),
                                    own_sky,
                                );
                            } else {
                                let edge_side = match direction {
                                    Direction::West => 0,
                                    Direction::East => 1,
                                    Direction::North => 2,
                                    Direction::South => 3,
                                    _ => unreachable!(),
                                };
                                if neighbors[edge_side].is_empty() {
                                    add_side(
                                        &mut faces,
                                        direction,
                                        plane,
                                        u0,
                                        u1,
                                        segment,
                                        &[],
                                        &[],
                                        || material(segment.span, direction, at),
                                        own_sky,
                                    );
                                }
                                // A coarse face can meet several finer columns.
                                // Clip each interval independently to avoid missing walls.
                                for (i, edge) in neighbors[edge_side].iter().enumerate() {
                                    if edge.unknown {
                                        continue;
                                    }
                                    let start = u0.max(edge.start as f32);
                                    let end = u1.min(edge.end as f32);
                                    if start < end {
                                        add_side(
                                            &mut faces,
                                            direction,
                                            plane,
                                            start,
                                            end,
                                            segment,
                                            prepared(edge_offsets[edge_side] + i),
                                            &[],
                                            || material(segment.span, direction, at),
                                            own_sky,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let mut mesh = SectionMesh::default();
    // Merged first, to size the vertex lists once; only a face `emit` cuts
    // into pieces grows them.
    let mut quads = [0usize; 2];
    for ((face, _), rects) in &mut faces {
        merge(rects);
        let sides = if face.two_sided(key.level) { 2 } else { 1 };
        quads[usize::from(face.kind != FaceKind::Solid)] += sides * rects.len();
    }
    mesh.solid.reserve(quads[0] * 4);
    mesh.translucent.reserve(quads[1] * 4);
    for (group, rects) in faces {
        let back = group.0.two_sided(key.level);
        for rect in rects {
            emit(&mut mesh, group, rect, back)
        }
    }
    mesh.finish_sprite_layers();
    mesh
}

#[cfg(test)]
mod refinement_tests;

/// Result of [`fill_buried_gaps`]: borrows unchanged columns directly and
/// keeps changed short columns in inline [`Spans`] without per-column `Vec`
/// allocations.
enum FilledSpans<'a> {
    Borrowed(&'a [Span]),
    Owned(Spans),
}
impl FilledSpans<'_> {
    #[inline]
    fn as_slice(&self) -> &[Span] {
        match self {
            Self::Borrowed(spans) => spans,
            Self::Owned(spans) => spans.as_slice(),
        }
    }
}
/// The tile's columns with the gaps no open air reaches filled with the
/// material below them, or the fluid above them (kelp and seagrass leave gaps
/// in water): a cave seen from nowhere adds no faces. A gap is open when a
/// neighbouring column's top lies below the gap's top, so that column's open
/// air looks into it, when a gap of the tile's neighbour meets it, or when it
/// meets an open gap of a neighbouring column: the air under a canopy reaches
/// the sky through any clearing, where filling it raised pillars of the floor
/// block. Unknown neighbours, and cells that `whole` rejects (they meet
/// full-detail or finer terrain), count as open; those cells keep their gaps.
fn fill_buried_gaps<'a, L>(
    columns: &'a [&'a [Span]],
    neighbors: &'a [Vec<EdgeColumn<'a>>; 4],
    stride: i32,
    whole: impl Fn(usize, usize) -> bool,
    mut material: impl FnMut(&Span) -> Material<L>,
) -> Vec<FilledSpans<'a>> {
    let top = |spans: &[Span]| {
        spans
            .iter()
            .rev()
            .find(|span| span.min < span.max)
            .map_or(i16::MIN, |span| span.max)
    };
    // Each column's gaps: the index of the span above, the gap's bottom and top.
    let gaps_of = |spans: &[Span]| -> Vec<(usize, i16, i16)> {
        spans
            .windows(2)
            .enumerate()
            .filter(|(_, pair)| pair[0].max < pair[1].min)
            .map(|(k, pair)| (k + 1, pair[0].max, pair[1].min))
            .collect()
    };
    let meets =
        |(lo, hi): (i16, i16), (other_lo, other_hi): (i16, i16)| lo < other_hi && other_lo < hi;
    let tops: [i16; CELLS * CELLS] = std::array::from_fn(|i| {
        if whole(i % CELLS, i / CELLS) {
            top(columns[i])
        } else {
            i16::MIN
        }
    });
    let gaps: Vec<Vec<(usize, i16, i16)>> = (0..CELLS * CELLS)
        .map(|i| {
            if whole(i % CELLS, i / CELLS) {
                gaps_of(columns[i])
            } else {
                Vec::new()
            }
        })
        .collect();
    let touching = |side: usize, cell: usize| {
        let (start, end) = (cell as i32 * stride, (cell as i32 + 1) * stride);
        neighbors[side]
            .iter()
            .filter(move |edge| edge.start < end && start < edge.end)
    };
    let edge = |side: usize, cell: usize| {
        touching(side, cell)
            .map(|edge| top(edge.spans))
            .min()
            .unwrap_or(i16::MIN)
    };
    // A gap of the tile's neighbour may be open through tiles this one can't
    // see: it counts as open.
    let edge_gap = |side: usize, cell: usize, gap: (i16, i16)| {
        touching(side, cell).any(|edge| {
            gaps_of(edge.spans)
                .iter()
                .any(|&(_, lo, hi)| meets((lo, hi), gap))
        })
    };
    let around = |i: usize| {
        let (x, z) = (i % CELLS, i / CELLS);
        [
            (x > 0).then(|| i - 1),
            (x + 1 < CELLS).then(|| i + 1),
            (z > 0).then(|| i - CELLS),
            (z + 1 < CELLS).then(|| i + CELLS),
        ]
        .into_iter()
        .flatten()
    };
    let mut open: Vec<Vec<bool>> = gaps.iter().map(|g| vec![false; g.len()]).collect();
    let mut reached = Vec::new();
    for i in 0..CELLS * CELLS {
        let (x, z) = (i % CELLS, i / CELLS);
        let lowest = [
            if x > 0 { tops[i - 1] } else { edge(0, z) },
            if x + 1 < CELLS {
                tops[i + 1]
            } else {
                edge(1, z)
            },
            if z > 0 { tops[i - CELLS] } else { edge(2, x) },
            if z + 1 < CELLS {
                tops[i + CELLS]
            } else {
                edge(3, x)
            },
        ]
        .into_iter()
        .min()
        .unwrap_or(i16::MIN);
        for (g, &(above, lo, hi)) in gaps[i].iter().enumerate() {
            let gap = (lo, hi);
            // A closed canopy can admit light through its roof or sides.
            // Seed the same flood as a clearing so the whole floor survives.
            let mut through_leaves = || {
                let mut leaf = |span: &Span| material(span).cutout_leaf();
                if leaf(&columns[i][above]) || leaf(&columns[i][above - 1]) {
                    return true;
                }
                let mut across =
                    |column: &[Span]| column.iter().any(|s| s.min < hi && lo < s.max && leaf(s));
                around(i).any(|j| across(columns[j]))
                    || (x == 0 && touching(0, z).any(|e| across(e.spans)))
                    || (x + 1 == CELLS && touching(1, z).any(|e| across(e.spans)))
                    || (z == 0 && touching(2, x).any(|e| across(e.spans)))
                    || (z + 1 == CELLS && touching(3, x).any(|e| across(e.spans)))
            };
            if hi > lowest
                || (x == 0 && edge_gap(0, z, gap))
                || (x + 1 == CELLS && edge_gap(1, z, gap))
                || (z == 0 && edge_gap(2, x, gap))
                || (z + 1 == CELLS && edge_gap(3, x, gap))
                || (stride <= 2 && through_leaves())
            {
                open[i][g] = true;
                reached.push((i, g));
            }
        }
    }
    while let Some((i, g)) = reached.pop() {
        let (_, lo, hi) = gaps[i][g];
        for j in around(i) {
            for (h, &(_, other_lo, other_hi)) in gaps[j].iter().enumerate() {
                if !open[j][h] && meets((lo, hi), (other_lo, other_hi)) {
                    open[j][h] = true;
                    reached.push((j, h));
                }
            }
        }
    }
    columns
        .iter()
        .enumerate()
        .map(|(i, &spans)| {
            if open[i].iter().all(|&open| open) {
                return FilledSpans::Borrowed(spans);
            }
            let mut filled = Spans::with_capacity(spans.len());
            for (k, &span) in spans.iter().enumerate() {
                let mut span = span;
                let buried = gaps[i]
                    .iter()
                    .zip(&open[i])
                    .any(|(&(above, _, _), &open)| above == k && !open);
                if buried && let Some(below) = filled.last_mut() {
                    if material(&span).fluid != 0 {
                        span.min = below.max;
                    } else {
                        below.max = span.min;
                    }
                }
                if let Some(last) = filled.last_mut()
                    && last.max == span.min
                    && last.state == span.state
                    && last.biome == span.biome
                    && last.light == span.light
                {
                    last.max = span.max;
                } else {
                    filled.push(span);
                }
            }
            FilledSpans::Owned(filled)
        })
        .collect()
}

/// Adds the parts of `segment`'s side not hidden by `neighbor`, the column
/// it faces. Parts above the neighbour's top face open air: reduced columns
/// and the seals at full-detail edges expose sides that were buried (their
/// recorded light is a cave's or none), so those take at least the sky light
/// over the top of the neighbour (or of this column, with no neighbour).
///
/// A chunk's summary knows no light beyond the chunk (`summarize_sections`): a
/// side on its border recorded none of the air it faces, and a cliff under the
/// neighbour's overhang was black. There, parts below the neighbour's top take
/// at least the sky light the neighbour recorded: a fluid's or leaves' own, in
/// a gap the darker of the spans around it, which a cave leaves dark.
fn add_side<L: Look>(
    faces: &mut Faces<L>,
    direction: Direction,
    plane: f32,
    u0: f32,
    u1: f32,
    segment: &Segment<'_, L>,
    neighbor: &[Segment<'_, L>],
    backing: &[Segment<'_, L>],
    mut side: impl FnMut() -> Material<L>,
    own_sky: u16,
) {
    let (open, sky) = neighbor.last().map_or((f32::NEG_INFINITY, own_sky), |top| {
        (f32::from(top.span.max), top.span.light & 0xf0)
    });
    let mut cached = None;
    let mut add = |v0: f32, v1: f32| {
        let side = match cached {
            Some(side) => side,
            None => {
                let side = side();
                cached = Some(side);
                side
            }
        };
        let mut part = |v0: f32, v1: f32, sky: u16| {
            if v0 < v1 {
                let mut lit = side;
                for paint in lit.faces.iter_mut().flatten() {
                    paint.light = (paint.light & 0xff00) | (paint.light & 0xff).max(sky);
                }
                add_face(faces, direction, plane, Rect { u0, v0, u1, v1 }, lit);
            }
        };
        let split = open.clamp(v0, v1);
        let mut from = v0;
        let mut lit = 0;
        if plane.rem_euclid(16.0) == 0.0 {
            // A new part only where the light changes.
            let paints = side.faces.iter().flatten();
            let recorded = paints.map(|p| p.light & 0xff).min().unwrap_or(0);
            let (mut below, mut top) = (0, f32::NEG_INFINITY);
            for next in neighbor {
                let own = next.span.light & 0xf0;
                for (lo, sky) in [(top, own.min(below)), (next.min, own)] {
                    let sky = if sky > recorded { sky } else { 0 };
                    if sky != lit {
                        let to = lo.clamp(from, split);
                        part(from, to, lit);
                        (from, lit) = (to, sky);
                    }
                }
                (below, top) = (own, next.max);
            }
        }
        part(from, split, lit);
        part(split, v1, sky);
    };
    let mut floor = segment.min;
    for next in neighbor {
        if next.max <= floor || next.min >= segment.max {
            continue;
        }
        let mut hide = |lo: f32, hi: f32| {
            if lo < hi && hi > floor && lo < segment.max {
                if floor < lo {
                    add(floor, lo);
                }
                floor = floor.max(hi);
            }
        };
        if hides(next.span, next.material, segment.span, segment.material) {
            hide(next.min, next.max);
        } else if !backing.is_empty() && next.material.cutout_leaf() {
            // A run of leaves can be backed for only part of its height.
            for behind in backing.iter().filter(|s| s.backs_leaf) {
                hide(next.min.max(behind.min), next.max.min(behind.max));
            }
        }
        if floor >= segment.max {
            break;
        }
    }
    if floor < segment.max {
        add(floor, segment.max);
    }
}

fn merge(rects: &mut Vec<Rect>) {
    rects.sort_unstable_by(|a, b| {
        a.v0.total_cmp(&b.v0)
            .then(a.v1.total_cmp(&b.v1))
            .then(a.u0.total_cmp(&b.u0))
            .then(a.u1.total_cmp(&b.u1))
    });
    let mut end = 0;
    for i in 0..rects.len() {
        let rect = rects[i];
        if end > 0
            && rects[end - 1].v0 == rect.v0
            && rects[end - 1].v1 == rect.v1
            && rects[end - 1].u1 == rect.u0
        {
            rects[end - 1].u1 = rect.u1;
        } else {
            rects[end] = rect;
            end += 1
        }
    }
    rects.truncate(end);
    rects.sort_unstable_by(|a, b| {
        a.u0.total_cmp(&b.u0)
            .then(a.u1.total_cmp(&b.u1))
            .then(a.v0.total_cmp(&b.v0))
            .then(a.v1.total_cmp(&b.v1))
    });
    end = 0;
    for i in 0..rects.len() {
        let rect = rects[i];
        if end > 0
            && rects[end - 1].u0 == rect.u0
            && rects[end - 1].u1 == rect.u1
            && rects[end - 1].v1 == rect.v0
        {
            rects[end - 1].v1 = rect.v1;
        } else {
            rects[end] = rect;
            end += 1
        }
    }
    rects.truncate(end);
}
/// The widest face `emit` writes, in blocks: its UVs, counted from the face's
/// corner, must stay within `TerrainVertex::tiled`'s range.
const MAX_FACE: f32 = 1024.0;
/// A face that would be more than this many `MAX_FACE` pieces is one quad
/// whose UVs are scaled to fit: a cell of the coarsest tiles is thousands to
/// millions of blocks wide, and the texture repeats within it are far below a
/// pixel.
const MAX_PIECES: f32 = 4.0;
/// Steps along a cell of a tile cut around finer terrain, at most.
const MAX_STEPS: i32 = 32;
fn emit(mesh: &mut SectionMesh, key: (FaceKey, impl Look), rect: Rect, back: bool) {
    let u_pieces = crate::fast_round::ceil_f32_to_i32((rect.u1 - rect.u0) / MAX_FACE).max(0) as u64;
    let v_pieces = crate::fast_round::ceil_f32_to_i32((rect.v1 - rect.v0) / MAX_FACE).max(0) as u64;
    if u_pieces * v_pieces > MAX_PIECES as u64 {
        let extent = (rect.u1 - rect.u0).max(rect.v1 - rect.v0);
        emit_quad(mesh, key, rect, (MAX_FACE / extent).min(1.0), back);
        return;
    }
    let mut u0 = rect.u0;
    while u0 < rect.u1 {
        let u1 = rect.u1.min(u0 + MAX_FACE);
        let mut v0 = rect.v0;
        while v0 < rect.v1 {
            let v1 = rect.v1.min(v0 + MAX_FACE);
            emit_quad(mesh, key, Rect { u0, v0, u1, v1 }, 1.0, back);
            v0 = v1;
        }
        u0 = u1;
    }
}
/// `uv_scale` shrinks the UVs, in blocks from the face's corner, of a face
/// too wide for them.
fn emit_quad(
    mesh: &mut SectionMesh,
    grouped: (FaceKey, impl Look),
    rect: Rect,
    uv_scale: f32,
    back: bool,
) {
    let (key, look) = (grouped.0, grouped.1.words());
    mesh.note_sprite_layer(key.layer);
    let Rect { u0, v0, u1, v1 } = rect;
    let p = f32::from_bits(key.plane);
    let mut points = match key.direction {
        Direction::Up | Direction::Down => [[u0, p, v1], [u1, p, v1], [u1, p, v0], [u0, p, v0]],
        Direction::North | Direction::South => [[u0, v1, p], [u1, v1, p], [u1, v0, p], [u0, v0, p]],
        Direction::West | Direction::East => [[p, v1, u1], [p, v1, u0], [p, v0, u0], [p, v0, u1]],
    };
    if matches!(
        key.direction,
        Direction::Down | Direction::South | Direction::East
    ) {
        points.reverse()
    }
    let translucent = key.kind != FaceKind::Solid;
    if look != [0; 2] {
        let (looks, quads) = match translucent {
            true => (&mut mesh.translucent_looks, mesh.translucent.len() / 4),
            false => (&mut mesh.solid_looks, mesh.solid.len() / 4),
        };
        looks.resize(quads, crate::mesher::QuadLook::default());
        looks.push(crate::mesher::QuadLook(look));
        if back {
            looks.push(crate::mesher::QuadLook(look));
        }
    }
    let out = if translucent {
        &mut mesh.translucent
    } else {
        &mut mesh.solid
    };
    // Tile origins are multiples of 16, so local coordinates retain the
    // world texture phase. FluidRenderer maps +Z on horizontal faces and
    // reverses U on south and west walls.
    let water = key.kind == FaceKind::Water;
    let uvs = points.map(|pos| match key.direction {
        Direction::Up | Direction::Down if water => [pos[0], pos[2]],
        // A flow sprite spans two blocks. Convert to sprite units before
        // subtracting whole repeats so splits at odd X, Y or Z keep phase.
        Direction::North if water => [pos[0] * 0.5, -pos[1] * 0.5],
        Direction::South if water => [-pos[0] * 0.5, -pos[1] * 0.5],
        Direction::West if water => [-pos[2] * 0.5, -pos[1] * 0.5],
        Direction::East if water => [pos[2] * 0.5, -pos[1] * 0.5],
        Direction::Up | Direction::Down => [pos[0], -pos[2]],
        Direction::North | Direction::South => [pos[0], -pos[1]],
        Direction::West | Direction::East => [pos[2], -pos[1]],
    });
    // Reflect in texture space before finding the low corner so merged
    // leaves retain one repeat per block, including below zero.
    let uvs = if key.mirror {
        let axis = usize::from(key.direction == Direction::Up);
        uvs.map(|mut uv| {
            uv[axis] = -uv[axis];
            uv
        })
    } else {
        uvs
    };
    let corner = [0, 1].map(|i| {
        crate::fast_round::floor_f32(uvs.iter().map(|uv| uv[i]).fold(f32::INFINITY, f32::min))
    });
    out.extend(points.into_iter().zip(uvs).map(|(pos, uv)| {
        TerrainVertex::tiled(
            pos,
            [
                (uv[0] - corner[0]) * uv_scale,
                (uv[1] - corner[1]) * uv_scale,
            ],
            key.layer,
            key.color,
            key.light,
        )
    }));
    if back {
        // Keep the same 0–2 diagonal if a shader displaces the corners.
        let n = out.len();
        out.extend_from_within(n - 4..n);
        out[n + 1..].reverse();
    }
}

#[cfg(test)]
mod tests;
