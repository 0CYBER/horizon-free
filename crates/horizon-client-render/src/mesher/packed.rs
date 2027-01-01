//! The compact layout of a section's solid quads in the arena: most of them are whole faces
//! of a block's cube on the block grid, and those take one 24-byte record each instead of
//! four 24-byte vertices. terrain.wgsl's `section_corner` expands a record into the very
//! vertex words `TerrainVertex` would hold (`packed_vertex` here is the same on the CPU, and
//! a record is kept only when it gives back the quad's four vertices bit for bit), so every
//! pass draws the same picture from either layout.
//!
//! While nothing reads per-slot side data, `narrow` rewrites the range with 12-byte records.
//!
//! A mesh's solid range is then one record per quad in mesh order (so `Sides` and the draws
//! count quads as before), padding to a multiple of 4 slots, the quads no record fits as
//! their four vertices, and the box quads' second slots, padded to a multiple of 4 again. A
//! quad's record holds the distance to its vertices or its second slot (`FULL`).
//!
//! A box quad (`FULL | BOX`) is one whose corners take, on each axis, one of two positions
//! at any `f32`: cross-model plants, and faces off the block's 1/16 grid or lit unevenly on
//! it. It takes two slots instead of five. Its second slot is the lower and then the upper
//! x, y and z. Its record:
//!
//! - word 0: the colour, or with `GRAYS` the tint and alpha as a cube face's word 0;
//! - word 1: with `GRAYS`, each corner's grey level before the tint;
//! - word 2: the UVs, as a cube face's word 2;
//! - word 3: the layer, corner 0's light (12 bits) and corner 3's upper 4;
//! - word 4: corners 1 and 2's light (12 bits each) and corner 3's lower 8;
//! - word 5: `FULL`, `BOX`, `GRAYS`, each corner's x, y, z side (3 bits each, from bit 16)
//!   and the distance to the second slot (16 bits).
//!
//! A cube face's record:
//!
//! - word 0: the tint (0xRRGGBB as the mesher multiplies it) and the colour's alpha byte;
//! - word 1: each corner's grey level before the tint;
//! - word 2: the UV rectangle in 1/32 of the sprite (u0, u1, v0, v1, 6 bits each) and, per
//!   corner, which edge of it its u and v take;
//! - word 3: the layer, corner 0's light (sky and block light over 4, 6 bits each), and
//!   corner 1's alpha code (`ALPHA_STEP` times it; 0: word 0's alpha);
//! - word 4: corners 1 and 2's light, and corners 2 and 3's alpha codes;
//! - word 5: corner 3's light, the face (block x, y, z, the axis it faces along, which side
//!   of the block, and where and which way its corners go round), and `FULL` clear.
//!
//! Rectangular faces up to one block wide and tall can use the same record size when their
//! positions are on the 1/16-block grid and their corners share RGBA. Bit 30 of word 5
//! marks these records. Word 0 holds RGBA, word 1 holds the plane and lower U and W (nine
//! bits each) followed by U's extent minus one (four bits), and word 2 uses the cube UV
//! layout. Word 3 holds the layer and light 0, word 4 lights 1 and 2, and word 5 light 3
//! followed by W's extent minus one, axis, starting corner and winding.
use super::TerrainVertex;
use glam::Vec3A;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// A solid quad's tint the mesher does not know (fluids): only untinted colours pack.
pub const UNKNOWN_TINT: u32 = u32::MAX;
/// The tint of an untinted quad, whose colour is its grey level.
pub const WHITE: u32 = 0xFF_FFFF;
/// Word 5's bit of a quad kept as four vertices; word 0 is then the slots from the record
/// to its first vertex.
pub const FULL: u32 = 1 << 31;
/// Word 5's bit of a compact 1/16-block-grid rectangle record.
pub const RECT: u32 = 1 << 30;
/// Word 5's bit paired with `RECT` for a greedy-merged whole-block rectangle record whose
/// `ext_u`/`ext_w` fields hold block counts (`1..=16`) and whose UVs repeat across the tile.
/// Bit 25 of word 5 stores `uv_swap`.
pub const GREEDY: u32 = 1 << 29;
/// With `FULL`, word 5's bit of a box quad's record, whose second slot is word 5's low 16
/// bits of slots on.
pub const BOX: u32 = 1 << 30;
/// With `FULL | BOX`, word 5's bit of a box quad whose corners have their own grey levels.
pub const GRAYS: u32 = 1 << 29;
const GRID: u32 = 16;
/// The step of a corner's own alpha (words 3 and 4's codes): 255 / 5.
pub const ALPHA_STEP: u32 = 51;
/// The draws' base vertex of a compact mesh: `PACKED_BASE + 4 * slot + corner` is a corner of
/// the quad whose record is at `slot`; below it, vertex indices name vertices.
pub const PACKED_BASE: u32 = 1 << 28;

/// Whether meshes sorted from now on get the compact layout: set by the renderer while its
/// passes read it (including flat shader packs).
static PACK: AtomicBool = AtomicBool::new(false);

pub fn pack_quads(on: bool) {
    PACK.store(on, Ordering::Relaxed);
}

pub fn packing() -> bool {
    PACK.load(Ordering::Relaxed)
}

/// How many views hold a [`GreedyVeto`].
static GREEDY_VETOES: AtomicUsize = AtomicUsize::new(0);

/// Whether every consumer can read `GREEDY`: no live view holds a [`GreedyVeto`]. The GLSL
/// decoder in `gfx/pack_atlas.rs` cannot, so a pack that draws solid terrain keeps individual
/// block faces.
pub fn greedy_decodable() -> bool {
    GREEDY_VETOES.load(Ordering::Relaxed) == 0
}

/// One view's say in `greedy_decodable`, held by its renderer and given up when dropped.
/// Meshing workers are shared by every view (splitscreen's players), so none merges faces
/// while any view cannot read them.
#[derive(Debug, Default)]
pub struct GreedyVeto(bool);

impl GreedyVeto {
    /// Whether this view cannot read merged faces.
    pub fn set(&mut self, vetoes: bool) {
        if vetoes == self.0 {
            return;
        }
        self.0 = vetoes;
        if vetoes {
            GREEDY_VETOES.fetch_add(1, Ordering::Relaxed);
        } else {
            GREEDY_VETOES.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl Drop for GreedyVeto {
    fn drop(&mut self) {
        self.set(false);
    }
}

/// The order corners go round a face: (du, dw) of each step.
const ROUND: [[u32; 2]; 4] = [[0, 0], [1, 0], [1, 1], [0, 1]];

/// A quad that is one whole side of a block of the section.
pub(super) struct WholeFace {
    pub(super) axis: usize,
    /// Lower corner of the face. The coordinate along `axis` is the plane (0..=16).
    pub(super) block: [u32; 3],
    /// Corner 0's place in [`ROUND`], along the axes after `axis`.
    start: u32,
    /// 1 where the corners go round the other way, and the face looks down its axis.
    pub(super) dir: u32,
}

/// A whole face has one of 24 corner orders. Bake which one into the spare byte of
/// `QuadShape` and carry it to sorting and packing in the tint's unused high byte.
/// Zero means no hint. The hint never replaces a check of the actual vertices.
#[derive(Clone, Copy)]
pub(crate) struct CubeHint(u8);

impl CubeHint {
    pub(crate) fn bake(positions: &[[f32; 3]; 4]) -> Self {
        Self(whole_face(*positions).map_or(0, |face| {
            1 + ((face.axis as u8) << 3 | (face.start as u8) << 1 | face.dir as u8)
        }))
    }

    pub(crate) fn with_tint(self, tint: u32) -> u32 {
        if tint == UNKNOWN_TINT {
            tint
        } else {
            tint & WHITE | u32::from(self.0) << 24
        }
    }
}

/// The four corners relative to the face's lower corner, and the greatest lower
/// corner that still fits in the section.
#[derive(Clone, Copy)]
struct CubeShape {
    corners: [[f32; 3]; 4],
    limit: [f32; 3],
}

impl CubeShape {
    const fn new(index: usize) -> Self {
        let axis = index >> 3;
        let start = (index >> 1 & 3) as u32;
        let mut corners = [[0.0; 3]; 4];
        let mut i = 0;
        while i < 4 {
            let [du, dw] = round_corner(i as u32, start, index as u32 & 1);
            corners[i][(axis + 1) % 3] = du as f32;
            corners[i][(axis + 2) % 3] = dw as f32;
            i += 1;
        }
        let mut limit = [15.0; 3];
        limit[axis] = 16.0;
        Self { corners, limit }
    }
}

/// Recognize a baked whole face at its final position. A model offset, a split
/// face, a merged rectangle or edits to the public vertex array may invalidate
/// the hint. Only an exact integer translation of all four corners qualifies.
#[inline]
pub(super) fn baked_face(quad: &[TerrainVertex; 4], tint: u32) -> Option<WholeFace> {
    const SHAPES: [CubeShape; 24] = {
        let mut shapes = [CubeShape::new(0); 24];
        let mut i = 1;
        while i < shapes.len() {
            shapes[i] = CubeShape::new(i);
            i += 1;
        }
        shapes
    };
    let index = (tint >> 24).wrapping_sub(1);
    let shape = SHAPES.get(index as usize)?;
    let [a, b, c, d] = quad.each_ref().map(|v| Vec3A::from_array(v.pos));
    let [a0, b0, c0, d0] = shape.corners.map(Vec3A::from_array);
    let at = a - a0;
    let fits = ((at + WHOLE) - WHOLE).cmpeq(at)
        & (at + a0).cmpeq(a)
        & (at + b0).cmpeq(b)
        & (at + c0).cmpeq(c)
        & (at + d0).cmpeq(d)
        & at.cmple(Vec3A::from_array(shape.limit));
    let signs = a.is_negative_bitmask()
        | b.is_negative_bitmask()
        | c.is_negative_bitmask()
        | d.is_negative_bitmask();
    if !fits.all() || signs != 0 {
        return None;
    }
    Some(WholeFace {
        axis: (index >> 3) as usize,
        block: (at + WHOLE).to_array().map(|x| x.to_bits() & 31),
        start: index >> 1 & 3,
        dir: index & 1,
    })
}

/// Added to a number below it, leaves its whole part in the low bits.
const WHOLE: Vec3A = Vec3A::splat(8_388_608.0);

/// A block's whole side, told by the two edges at corner 0: nearly every quad of a
/// section is one, and this is a fraction of what any quad's rectangle takes to find.
#[inline]
fn whole_face(positions: [[f32; 3]; 4]) -> Option<WholeFace> {
    let [a, b, c, d] = positions.map(Vec3A::from_array);
    let (to_b, to_d) = (b - a, d - a);
    let normal = to_b.cross(to_d);
    // Two edges of one block along two axes: the third has the normal. From whole numbers
    // and exact edges, so every sum here is exact and the corners are whole too.
    let fits = (to_b.abs() + to_d.abs() + normal.abs()).cmpeq(Vec3A::ONE)
        & (to_b * to_b).cmpeq(to_b.abs())
        & (to_d * to_d).cmpeq(to_d.abs())
        & (a + to_b).cmpeq(b)
        & (a + to_d).cmpeq(d)
        & (b + to_d).cmpeq(c)
        & ((a + WHOLE) - WHOLE).cmpeq(a)
        & a.max(c).cmple(Vec3A::splat(16.0));
    // Below 0, or -0.0, which a record would give back as 0.0.
    let signs = a.is_negative_bitmask()
        | b.is_negative_bitmask()
        | c.is_negative_bitmask()
        | d.is_negative_bitmask();
    let axis = match normal.cmpne(Vec3A::ZERO).bitmask() {
        1 => 0,
        2 => 1,
        4 => 2,
        _ => return None,
    };
    if !fits.all() || signs != 0 {
        return None;
    }
    let block = (a.min(c) + WHOLE).to_array().map(|x| x.to_bits() & 31);
    let high = a.cmpgt(c).bitmask();
    let (du, dw) = (high >> ((axis + 1) % 3) & 1, high >> ((axis + 2) % 3) & 1);
    Some(WholeFace {
        axis,
        block,
        start: dw << 1 | (du ^ dw),
        dir: normal.is_negative_bitmask() >> axis & 1,
    })
}

/// `quad`'s UVs as a record's word 2 (the rectangle and each corner's edges of it), with
/// each corner's UV in 1/32 of the sprite.
fn uv_word(quad: &[TerrainVertex; 4]) -> Option<(u32, [[u32; 2]; 4])> {
    // At most two values each way.
    let mut u_min = u32::MAX;
    let mut u_max = 0u32;
    let mut v_min = u32::MAX;
    let mut v_max = 0u32;
    let mut uvs = [[0u32; 2]; 4];
    for (uv, v) in uvs.iter_mut().zip(quad) {
        let ru = u32::from(v.uv[0]);
        let rv = u32::from(v.uv[1]);
        if (ru | rv) & 1023 != 0 {
            return None;
        }
        let u0 = ru >> 10;
        let v0 = rv >> 10;
        uv[0] = u0;
        uv[1] = v0;
        u_min = u_min.min(u0);
        u_max = u_max.max(u0);
        v_min = v_min.min(v0);
        v_max = v_max.max(v0);
    }
    let mut select = 0u32;
    for (i, &[u0, v0]) in uvs.iter().enumerate() {
        if u0 == u_max && u0 != u_min {
            select |= 1 << (2 * i);
        } else if u0 != u_min {
            return None;
        }
        if v0 == v_max && v0 != v_min {
            select |= 1 << (2 * i + 1);
        } else if v0 != v_min {
            return None;
        }
    }
    let rect = u_min | u_max << 6 | v_min << 12 | v_max << 18;
    Some((rect | select << 24, uvs))
}

/// Whole-sprite UVs only use the high bit of each fixed-point coordinate.
/// Both endpoints must occur on each axis, otherwise the rectangle collapses.
#[inline]
fn face_uv(quad: &[TerrainVertex; 4]) -> Option<u32> {
    let [a, b, c, d] = quad
        .each_ref()
        .map(|v| u32::from(v.uv[0]) | u32::from(v.uv[1]) << 16);
    if a | b | c | d == 0x8000_8000 && a & b & c & d == 0 {
        let select = |uv: u32| uv >> 15 & 1 | uv >> 30 & 2;
        Some(
            32 << 6
                | 32 << 18
                | select(a) << 24
                | select(b) << 26
                | select(c) << 28
                | select(d) << 30,
        )
    } else {
        uv_word(quad).map(|(word, _)| word)
    }
}

/// A quad's light in 12 bits, when it is on the steps of four smooth light averages to.
fn light12(light: u16) -> Option<u32> {
    let raw = u32::from(light);
    (raw & 0x0303 == 0).then_some(((raw & 0xFF) >> 2) | ((raw >> 10) << 6))
}

/// The low and high ends of `quad` along each axis, a box quad's second slot, and which
/// corners are at the high ones (3 bits a corner).
fn box_ends(quad: &[TerrainVertex; 4]) -> Option<([u32; 6], u32)> {
    let mut ends = [0u32; 6];
    let mut sides = 0u32;
    for axis in 0..3 {
        let lo = quad[0].pos[axis].to_bits();
        let mut hi = lo;
        for (i, v) in quad.iter().enumerate().skip(1) {
            let at = v.pos[axis].to_bits();
            if at != lo {
                if hi != lo && at != hi {
                    return None;
                }
                hi = at;
                sides |= 1 << (3 * i + axis);
            }
        }
        ends[axis] = lo;
        ends[axis + 3] = hi;
    }
    Some((ends, sides))
}

/// `quad` as a box quad's record (its distance to the second slot left 0) and second slot.
pub fn pack_box(quad: &[TerrainVertex; 4], tint: u32) -> Option<([u32; 6], [u32; 6])> {
    let layer = quad[0].layer;
    if quad[1].layer != layer || quad[2].layer != layer || quad[3].layer != layer {
        return None;
    }
    let (ends, sides) = box_ends(quad)?;
    let uv = face_uv(quad)?;
    let mut light = [0u32; 4];
    for (to, v) in light.iter_mut().zip(quad) {
        *to = light12(v.light)?;
    }
    let mut words = [
        quad[0].color,
        0,
        uv,
        u32::from(layer) | light[0] << 16 | (light[3] >> 8) << 28,
        light[1] | light[2] << 12 | (light[3] & 255) << 24,
        FULL | BOX | sides << 16,
    ];
    if quad[1..].iter().any(|v| v.color != quad[0].color) {
        // Tinted grey levels, as a cube face's; its alpha codes have no room here.
        let mut color = [0; 6];
        pack_cube_color(quad, tint, &mut color)?;
        if color[3] | color[4] != 0 {
            return None;
        }
        words[0] = color[0];
        words[1] = color[1];
        words[5] |= GRAYS;
    }
    debug_assert!((0..4).all(|c| {
        bytemuck::bytes_of(&box_vertex(&words, &ends, c)) == bytemuck::bytes_of(&quad[c])
    }));
    Some((words, ends))
}

/// Corner `corner` of a box quad, as terrain.wgsl's `box_corner` expands it.
pub fn box_vertex(words: &[u32; 6], ends: &[u32; 6], corner: usize) -> TerrainVertex {
    let [w0, w1, w2, w3, w4, w5] = *words;
    let i = corner as u32;
    let sides = w5 >> (16 + 3 * i);
    let pos =
        std::array::from_fn(|axis| f32::from_bits(ends[axis + 3 * (sides >> axis & 1) as usize]));
    let light = [
        w3 >> 16 & 0xFFF,
        w4 & 0xFFF,
        w4 >> 12 & 0xFFF,
        (w3 >> 28) << 8 | w4 >> 24,
    ][corner];
    let color = if w5 & GRAYS != 0 {
        let g = w1 >> (8 * i) & 255;
        let [r, gr, b] = channels(w0).map(|t| g * t / 255);
        r | gr << 8 | b << 16 | w0 & 0xFF00_0000
    } else {
        w0
    };
    TerrainVertex {
        pos,
        uv: uv_of(w2, i),
        layer: (w3 & 0xFFFF) as u16,
        light: ((light & 63) << 2 | (light >> 6 & 63) << 10) as u16,
        color,
    }
}

/// Corner `i`'s UV from a record's word 2.
fn uv_of(w2: u32, i: u32) -> [u16; 2] {
    let select = w2 >> 24;
    let us = select >> (2 * i) & 1;
    let vs = select >> (2 * i + 1) & 1;
    [w2 >> (6 * us) & 63, w2 >> (12 + 6 * vs) & 63].map(|k| (k << 10) as u16)
}

/// `quad`'s record, if one gives back its four vertices exactly. `tint`: what the mesher
/// multiplied its grey levels by (`UNKNOWN_TINT` when it does not say).
pub fn pack_quad(quad: &[TerrainVertex; 4], tint: u32) -> Option<[u32; 6]> {
    pack_quad_with_size(quad, tint, 1, 1)
}

/// `pack_quad` for a possibly greedy-merged rectangle of `size_u x size_w` whole blocks
/// (when `size_u > 1 || size_w > 1`, encoded as `RECT | GREEDY` with exact RGBA and block-unit
/// extents so UVs repeat cleanly on the GPU without overflowing `u16`).
pub fn pack_quad_with_size(
    quad: &[TerrainVertex; 4],
    tint: u32,
    size_u: u8,
    size_w: u8,
) -> Option<[u32; 6]> {
    let greedy = size_u > 1 || size_w > 1;
    if greedy && (size_u == 0 || size_u > 16 || size_w == 0 || size_w > 16) {
        return None;
    }
    let layer = quad[0].layer;
    if quad[1].layer != layer || quad[2].layer != layer || quad[3].layer != layer {
        return None;
    }
    if !greedy
        && let Some(face) =
            baked_face(quad, tint).or_else(|| whole_face(quad.each_ref().map(|v| v.pos)))
    {
        return pack_whole_face(quad, tint, face);
    }
    // Corners on the model's 1/16-block grid, within the section (rejects -0.0 and non-grid
    // values without libm).
    let mut p = [[0u32; 3]; 4];
    for (to, v) in p.iter_mut().zip(quad) {
        for (c, &x) in to.iter_mut().zip(&v.pos) {
            if !(0.0..=16.0).contains(&x) {
                return None;
            }
            let grid = x * GRID as f32;
            let n = grid as u32;
            if grid.to_bits() != (n as f32).to_bits() {
                return None;
            }
            *c = n;
        }
    }
    let axis = if p[1][0] == p[0][0] && p[2][0] == p[0][0] && p[3][0] == p[0][0] {
        0
    } else if p[1][1] == p[0][1] && p[2][1] == p[0][1] && p[3][1] == p[0][1] {
        1
    } else if p[1][2] == p[0][2] && p[2][2] == p[0][2] && p[3][2] == p[0][2] {
        2
    } else {
        return None;
    };
    let (u, w) = match axis {
        0 => (1, 2),
        1 => (2, 0),
        _ => (0, 1),
    };
    let lo_u = p[0][u].min(p[1][u]).min(p[2][u]).min(p[3][u]);
    let hi_u = p[0][u].max(p[1][u]).max(p[2][u]).max(p[3][u]);
    let lo_w = p[0][w].min(p[1][w]).min(p[2][w]).min(p[3][w]);
    let hi_w = p[0][w].max(p[1][w]).max(p[2][w]).max(p[3][w]);
    let ext_u = hi_u - lo_u;
    let ext_w = hi_w - lo_w;
    let plane = p[0][axis];
    if greedy {
        if ((plane | lo_u | lo_w) & (GRID - 1)) != 0
            || ext_u != u32::from(size_u) * GRID
            || ext_w != u32::from(size_w) * GRID
        {
            return None;
        }
    } else if ext_u == 0 || ext_u > GRID || ext_w == 0 || ext_w > GRID {
        return None;
    }
    if quad[1].color != quad[0].color
        || quad[2].color != quad[0].color
        || quad[3].color != quad[0].color
    {
        return None;
    }
    let mut steps = [0u32; 4];
    for (step, c) in steps.iter_mut().zip(&p) {
        let du = if c[u] == lo_u {
            0
        } else if c[u] == hi_u {
            1
        } else {
            return None;
        };
        let dw = if c[w] == lo_w {
            0
        } else if c[w] == hi_w {
            1
        } else {
            return None;
        };
        *step = (dw << 1) | (du ^ dw);
    }
    let start = steps[0];
    let dir = if steps[1] == ((start + 1) & 3)
        && steps[2] == ((start + 2) & 3)
        && steps[3] == ((start + 3) & 3)
    {
        0u32
    } else if steps[1] == ((start + 3) & 3)
        && steps[2] == ((start + 2) & 3)
        && steps[3] == ((start + 1) & 3)
    {
        1u32
    } else {
        return None;
    };
    let (rect, uvs) = uv_word(quad)?;
    let light = [0, 1, 2, 3].map(|i: usize| u32::from(quad[i].light));
    let mut words = [
        quad[0].color,
        0,
        rect,
        u32::from(layer) | light[0] << 16,
        light[1] | light[2] << 16,
        light[3],
    ];
    if greedy {
        let uv_swap = (p[1][u] == p[0][u]) == (uvs[1][0] != uvs[0][0]);
        words[1] = (plane / GRID)
            | (lo_u / GRID) << 9
            | (lo_w / GRID) << 18
            | (u32::from(size_u) - 1) << 27;
        words[5] |= (u32::from(size_w) - 1) << 16
            | (axis as u32) << 20
            | start << 22
            | dir << 24
            | u32::from(uv_swap) << 25
            | RECT
            | GREEDY;
    } else {
        words[1] = plane | lo_u << 9 | lo_w << 18 | (ext_u - 1) << 27;
        words[5] |= (ext_w - 1) << 16 | (axis as u32) << 20 | start << 22 | dir << 24 | RECT;
    }
    // The checks above store every vertex field losslessly for the quads that
    // reach here (grid positions with validated corners, 1/32 UVs held at their
    // min/max, stepped light and alpha, and grey levels found to re-multiply to
    // the exact colour), so the record expands back to `quad` bit for bit:
    // assert that reconstruction instead of paying for it on every quad.
    debug_assert!((0..4).all(|c| {
        let a = packed_vertex(&words, c);
        if greedy {
            a.pos == quad[c].pos
                && a.layer == quad[c].layer
                && a.light == quad[c].light
                && a.color == quad[c].color
        } else {
            bytemuck::bytes_of(&a) == bytemuck::bytes_of(&quad[c])
        }
    }));
    Some(words)
}

/// `pack_quad` for a block's whole side.
fn pack_whole_face(quad: &[TerrainVertex; 4], tint: u32, face: WholeFace) -> Option<[u32; 6]> {
    let rect = face_uv(quad)?;
    let mut light = [0u32; 4];
    for (to, v) in light.iter_mut().zip(quad) {
        *to = light12(v.light)?;
    }
    // Only the section boundary at 16 uses the high side of the previous block.
    let mut block = face.block;
    let side = block[face.axis] >> 4;
    block[face.axis] -= side;
    let orient = block[0]
        | block[1] << 4
        | block[2] << 8
        | (face.axis as u32) << 12
        | side << 14
        | face.start << 15
        | face.dir << 17;
    let mut words = [
        quad[0].color,
        0,
        rect,
        u32::from(quad[0].layer) | light[0] << 16,
        light[1] | light[2] << 12,
        light[3] | orient << 12,
    ];
    pack_cube_color(quad, tint, &mut words)?;
    debug_assert!((0..4).all(|c| {
        bytemuck::bytes_of(&packed_vertex(&words, c)) == bytemuck::bytes_of(&quad[c])
    }));
    Some(words)
}

fn pack_cube_color(quad: &[TerrainVertex; 4], tint: u32, words: &mut [u32; 6]) -> Option<()> {
    // Each colour channel is the grey level times the tint's channel, over 255.
    let tint = tint & WHITE;
    let alpha = quad[0].color & 0xFF00_0000;
    words[0] = tint | alpha;
    let mut grays = 0u32;
    if tint == WHITE {
        for (i, v) in quad.iter().enumerate() {
            let r = v.color & 255;
            let g = (v.color >> 8) & 255;
            let b = (v.color >> 16) & 255;
            if r != g || g != b {
                return None;
            }
            grays |= r << (8 * i);
        }
    } else {
        let t = channels(tint);
        let k = if t[1] > t[0] {
            if t[2] > t[1] { 2 } else { 1 }
        } else if t[2] > t[0] {
            2
        } else {
            0
        };
        let mut prev_rgb = u32::MAX;
        let mut prev_gray = 0u32;
        for (i, v) in quad.iter().enumerate() {
            let rgb = v.color & 0x00FF_FFFF;
            let g = if rgb == prev_rgb {
                prev_gray
            } else {
                let g = gray_of_precomputed(rgb, t, k)?;
                prev_rgb = rgb;
                prev_gray = g;
                g
            };
            grays |= g << (8 * i);
        }
    }
    words[1] = grays;
    // Corners 1 to 3's alpha (a shader pack's `separateAo`: each corner's ambient occlusion,
    // multiples of 51 on a whole face): `ALPHA_STEP` times the code, 0 for corner 0's.
    let mut codes = [0u32; 3];
    for (code, v) in codes.iter_mut().zip(&quad[1..]) {
        let a = v.color >> 24;
        if v.color & 0xFF00_0000 != alpha {
            if a == 0 || a % ALPHA_STEP != 0 {
                return None;
            }
            *code = a / ALPHA_STEP;
        }
    }
    words[3] |= codes[0] << 28;
    words[4] |= codes[1] << 24 | codes[2] << 27;
    Some(())
}

/// The tint's channels, as the mesher takes them for red, green and blue.
#[inline]
fn channels(tint: u32) -> [u32; 3] {
    [tint >> 16 & 255, tint >> 8 & 255, tint & 255]
}

/// A grey level that `t` (precomputed `channels(tint)`, dominant channel `k`) turns into `rgb`.
#[inline]
fn gray_of_precomputed(rgb: u32, t: [u32; 3], k: usize) -> Option<u32> {
    let want = [rgb & 255, (rgb >> 8) & 255, (rgb >> 16) & 255];
    let tk = t[k];
    if tk == 0 {
        return (rgb == 0).then_some(0);
    }
    let (k1, k2) = match k {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };
    let prod = want[k] * 255;
    let lo = prod.div_ceil(tk);
    let hi = ((prod + 254) / tk).min(255);
    (lo..=hi).find(|&g| g * t[k1] / 255 == want[k1] && g * t[k2] / 255 == want[k2])
}

/// Corner `corner` of the quad `words` holds, as terrain.wgsl's `packed_corner` expands it.
pub fn packed_vertex(words: &[u32; 6], corner: usize) -> TerrainVertex {
    let [w0, w1, w2, w3, w4, w5] = *words;
    let i = corner as u32;
    let rect = w5 & RECT != 0;
    let greedy = rect && (w5 & GREEDY != 0);
    let (pos, color) = if rect {
        let axis = (w5 >> 20 & 3) as usize;
        let [du, dw] = round_corner(i, w5 >> 22 & 3, w5 >> 24 & 1);
        let mut pos = [0; 3];
        pos[axis] = w1 & 511;
        pos[(axis + 1) % 3] = (w1 >> 9 & 511) + du * ((w1 >> 27 & 15) + 1);
        pos[(axis + 2) % 3] = (w1 >> 18 & 511) + dw * ((w5 >> 16 & 15) + 1);
        let scale = if greedy { 1.0 } else { GRID as f32 };
        (pos.map(|c| c as f32 / scale), w0)
    } else {
        cube_corner(words, i)
    };
    let uv = uv_of(w2, i);
    let light = if rect {
        [w3 >> 16, w4, w4 >> 16, w5][corner] as u16
    } else {
        let light = [w3 >> 16, w4, w4 >> 12, w5][corner];
        ((light & 63) << 2 | (light >> 6 & 63) << 10) as u16
    };
    TerrainVertex {
        pos,
        uv,
        layer: (w3 & 0xFFFF) as u16,
        light,
        color,
    }
}

const fn round_corner(i: u32, start: u32, dir: u32) -> [u32; 2] {
    ROUND[((start + if dir == 1 { 4 - i } else { i }) & 3) as usize]
}

fn cube_corner(words: &[u32; 6], i: u32) -> ([f32; 3], u32) {
    let [w0, w1, _, w3, w4, w5] = *words;
    let orient = w5 >> 12 & 0x3_FFFF;
    let block = [orient & 15, orient >> 4 & 15, orient >> 8 & 15];
    let axis = (orient >> 12 & 3) as usize;
    let side = orient >> 14 & 1;
    let (start, dir) = (orient >> 15 & 3, orient >> 17 & 1);
    let [du, dw] = round_corner(i, start, dir);
    let mut pos = block;
    pos[axis] += side;
    pos[(axis + 1) % 3] += du;
    pos[(axis + 2) % 3] += dw;
    let g = w1 >> (8 * i) & 255;
    let [r, gr, b] = channels(w0).map(|t| g * t / 255);
    let code = [0, w3 >> 28 & 7, w4 >> 24 & 7, w4 >> 27 & 7][i as usize];
    let alpha = if code == 0 {
        w0 & 0xFF00_0000
    } else {
        (code * ALPHA_STEP) << 24
    };
    (pos.map(|c| c as f32), r | gr << 8 | b << 16 | alpha)
}

/// The compact layout of sorted solid quads with their tints (`SectionMesh::packed`), or
/// nothing when it would be no smaller than their vertices.
pub fn layout(solid: &[TerrainVertex], tints: &[u32]) -> Vec<[u32; 6]> {
    let mut out = Vec::new();
    layout_into(solid, tints, &mut out);
    out
}

/// Writes the compact layout of sorted solid quads with their tints directly into `out`,
/// reusing `out`'s allocation with no intermediate scratch buffer and aborting early once
/// too many quads spill to beat the uncompressed vertex layout.
pub fn layout_into(solid: &[TerrainVertex], tints: &[u32], out: &mut Vec<[u32; 6]>) {
    layout_into_with_greedy(solid, tints, &[], out);
}

/// `layout_into`, with optional per-quad `[size_u, size_w]` dimensions for greedy-merged quads.
pub fn layout_into_with_greedy(
    solid: &[TerrainVertex],
    tints: &[u32],
    greedy: &[[u8; 2]],
    out: &mut Vec<[u32; 6]>,
) {
    out.clear();
    let quads = solid.as_chunks::<4>().0;
    let n = quads.len().min(tints.len());
    let has_greedy = greedy.iter().any(|&[su, sw]| su > 1 || sw > 1);
    let pad = n.next_multiple_of(4) - n;
    if !has_greedy && n + pad >= 4 * n {
        return;
    }
    // The slots past the records that still come to less than the vertices would.
    let max_extra = if has_greedy {
        usize::MAX
    } else {
        (3 * n).saturating_sub(pad + 1)
    };
    let had_cap = out.capacity() > 0;
    out.reserve(n + pad);
    let mut full = 0usize;
    let mut boxes = 0usize;
    for (i, (q, &t)) in quads[..n].iter().zip(&tints[..n]).enumerate() {
        let [su, sw] = greedy.get(i).copied().unwrap_or([1, 1]);
        if let Some(words) = pack_quad_with_size(q, t, su, sw) {
            out.push(words);
            continue;
        }
        // The distance to a box quad's second slot has 16 bits: at most five slots a quad
        // lie before it.
        match pack_box(q, t).filter(|_| su <= 1 && sw <= 1 && 5 * n < 1 << 16) {
            Some((words, _)) => {
                boxes += 1;
                out.push(words);
            }
            None => {
                full += 1;
                out.push([0, 0, 0, 0, 0, FULL]);
            }
        }
        if 4 * full + boxes > max_extra {
            if had_cap {
                out.clear();
            } else {
                *out = Vec::new();
            }
            return;
        }
    }
    out.resize(n + pad, [0; 6]);
    if full + boxes == 0 {
        return;
    }
    out.reserve_exact((4 * full + boxes).next_multiple_of(4));
    // The vertices first: they start on a multiple of 4 slots.
    for (i, q) in quads[..n].iter().enumerate() {
        if out[i][5] == FULL {
            out[i][0] = (out.len() - i) as u32;
            for v in q {
                out.push(bytemuck::cast::<TerrainVertex, [u32; 6]>(*v));
            }
        }
    }
    if boxes == 0 {
        return;
    }
    for (i, q) in quads[..n].iter().enumerate() {
        if out[i][5] & (FULL | BOX) == FULL | BOX {
            out[i][5] |= (out.len() - i) as u32;
            // The record has packed once: its second slot is there.
            let ends = box_ends(q).map_or([0; 6], |(ends, _)| ends);
            out.push(ends);
        }
    }
    out.resize(out.len().next_multiple_of(4), [0; 6]);
    // The padding after the box quads can make up what they saved in a small mesh.
    if !has_greedy && out.len() >= 4 * n {
        out.clear();
    }
}

/// A mesh's solid range from a record per quad, `None` where no record fits:
/// the records in mesh order, padded to a multiple of 4 slots, then the four
/// vertices of each quad without one, whose record holds the distance to them
/// (`FULL`). Empty where that would not be smaller than the vertices, which is
/// what makes the layout never a loss.
///
/// Shared with `lod::packed`, whose records hold a far tile's quads instead but
/// spill and pad the same way.
pub fn place(records: &[Option<[u32; 6]>], quads: &[[TerrainVertex; 4]]) -> Vec<[u32; 6]> {
    let mut out = Vec::new();
    place_into(records, quads, &mut out);
    out
}

pub fn place_into(
    records: &[Option<[u32; 6]>],
    quads: &[[TerrainVertex; 4]],
    out: &mut Vec<[u32; 6]>,
) {
    out.clear();
    let n = quads.len();
    let packed = records.iter().filter(|r| r.is_some()).count();
    let full = n - packed;
    // Whole quads of slots: what follows (a quad's own vertices, the translucent ones after
    // the solid range) then starts a quad, as a shader pack's vertex stage reads its quad's
    // corners from the vertex index (`pack_atlas::PULL_FLAT`).
    let pad = n.next_multiple_of(4) - n;
    if n + pad + 4 * full >= 4 * n {
        return;
    }
    out.reserve(n + pad + 4 * full);
    let mut next = n + pad;
    for (i, record) in records.iter().enumerate() {
        out.push(record.unwrap_or_else(|| {
            let at = next;
            next += 4;
            [(at - i) as u32, 0, 0, 0, 0, FULL]
        }));
    }
    out.resize(n + pad, [0; 6]);
    if full == 0 {
        return;
    }
    for (q, record) in quads.iter().zip(records) {
        if record.is_none() {
            out.extend(
                q.iter()
                    .map(|v| bytemuck::cast::<TerrainVertex, [u32; 6]>(*v)),
            );
        }
    }
}

/// Quads `layout` gave a record of their own.
pub fn packed_quads(layout: &[[u32; 6]], quads: usize) -> usize {
    layout
        .iter()
        .take(quads)
        .filter(|w| w[5] & FULL == 0)
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TINT: u32 = 0x7F_B238;

    /// An opaque colour the mesher makes of grey level `g` times `tint`.
    fn tinted(g: u32, tint: u32) -> u32 {
        let [r, gr, b] = channels(tint).map(|t| g * t / 255);
        r | gr << 8 | b << 16 | 0xFF00_0000
    }

    /// The top face of block (3, 15, 5), corners in `order`: tinted, smooth lit, with
    /// ambient occlusion darkening its corners differently.
    fn top(order: [usize; 4]) -> [TerrainVertex; 4] {
        let pos = [
            [3.0, 16.0, 5.0],
            [3.0, 16.0, 6.0],
            [4.0, 16.0, 6.0],
            [4.0, 16.0, 5.0],
        ];
        let uv = [[0, 0], [16 << 10, 0], [16 << 10, 16 << 10], [0, 16 << 10]];
        let grays = [200, 180, 160, 200];
        order.map(|i| TerrainVertex {
            pos: pos[i],
            uv: uv[i],
            layer: 7,
            light: 0xF0 | 0x40 << 8,
            color: tinted(grays[i], TINT),
        })
    }

    fn same(a: &TerrainVertex, b: &TerrainVertex) -> bool {
        bytemuck::bytes_of(a) == bytemuck::bytes_of(b)
    }

    /// Every side of the section's first and last blocks, from each corner and both ways round,
    /// is a block's record that gives its corners back; what is almost one never is.
    #[test]
    fn only_whole_faces_take_a_blocks_record() {
        let vertex = |pos: [f32; 3], i: usize| {
            let uv = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]][i];
            TerrainVertex::new(pos, uv, 7, 0xFF80_8080, 0xF0F0)
        };
        let block_record = |corners: [[f32; 3]; 4]| {
            let quad: [TerrainVertex; 4] = std::array::from_fn(|i| vertex(corners[i], i));
            let words = pack_quad(&quad, WHITE).filter(|w| w[5] & (FULL | RECT) == 0)?;
            for (corner, v) in quad.iter().enumerate() {
                assert!(same(&packed_vertex(&words, corner), v), "{corners:?}");
            }
            Some(words)
        };
        let mut records = std::collections::HashSet::new();
        for axis in 0..3 {
            for (plane, u, w) in [(0, 0, 0), (1, 15, 0), (15, 0, 15), (16, 15, 15)] {
                for (start, step) in [0, 1, 2, 3].into_iter().flat_map(|s| [(s, 1), (s, 3)]) {
                    let face: [[f32; 3]; 4] = std::array::from_fn(|i| {
                        let [du, dw] = [[0, 0], [1, 0], [1, 1], [0, 1]][(start + step * i) % 4];
                        let mut pos = [plane as f32; 3];
                        pos[(axis + 1) % 3] = (u + du) as f32;
                        pos[(axis + 2) % 3] = (w + dw) as f32;
                        pos
                    });
                    records.insert(block_record(face).expect("a whole face"));
                    // Its last corner off by a hair, its corners crossed, or folded flat.
                    let mut bent = face;
                    bent[3][axis] += 1e-4;
                    let [a, b, c, d] = face;
                    for wrong in [bent, [a, c, b, d], [a, b, a, d], [a, b, c, c]] {
                        assert_eq!(block_record(wrong), None, "{wrong:?}");
                    }
                    // Off the grid, out of the section, and with a zero a record can't hold.
                    let moved = |by: f32| face.map(|p| p.map(|x| x + by));
                    assert_eq!(block_record(moved(0.5)), None);
                    assert_eq!(block_record(moved(16.0)), None);
                    let negative = face.map(|p| p.map(|x| if x == 0.0 { -0.0 } else { x }));
                    if face.iter().flatten().any(|&x| x == 0.0) {
                        assert_eq!(block_record(negative), None);
                    }
                }
            }
        }
        assert_eq!(records.len(), 3 * 4 * 8, "no two faces share a record");
    }

    #[test]
    fn a_whole_cube_face_takes_one_record_either_way_round() {
        for order in [[0, 1, 2, 3], [2, 3, 0, 1], [0, 3, 2, 1]] {
            let quad = top(order);
            let words = pack_quad(&quad, TINT).expect("a whole face on the block grid packs");
            for (corner, v) in quad.iter().enumerate() {
                assert!(
                    same(&packed_vertex(&words, corner), v),
                    "{order:?} corner {corner}"
                );
            }
        }
    }

    #[test]
    fn each_corners_ambient_occlusion_alpha_packs_on_its_steps() {
        // A shader pack's `separateAo`: the alpha byte is each corner's occlusion.
        let mut quad = top([0, 1, 2, 3]);
        for (v, a) in quad.iter_mut().zip([153u32, 255, 51, 204]) {
            v.color = v.color & 0x00FF_FFFF | a << 24;
        }
        let words = pack_quad(&quad, TINT).expect("occlusion on the 51 steps packs");
        for (corner, v) in quad.iter().enumerate() {
            assert!(same(&packed_vertex(&words, corner), v), "corner {corner}");
        }
        // A partial face's blended occlusion falls between the steps.
        quad[2].color = quad[2].color & 0x00FF_FFFF | 140 << 24;
        assert!(pack_quad(&quad, TINT).is_none());
    }

    #[test]
    fn flat_colored_partial_faces_share_one_record_each() {
        for axis in 0..3 {
            for order in [[0, 1, 2, 3], [2, 3, 0, 1], [0, 3, 2, 1]] {
                let mut quad = top(order);
                for (corner, v) in quad.iter_mut().enumerate() {
                    let [x, _, z] = v.pos;
                    v.pos[axis] = 16.0;
                    v.pos[(axis + 1) % 3] = 14.5 + (z - 5.0) * 0.25;
                    v.pos[(axis + 2) % 3] = 15.5 + (x - 3.0) * 0.5;
                    v.color = 0x7FA2_170F;
                    v.light = [0x3411, 0x011F, 0xC7EF, 0xD23B][corner];
                }
                let record = pack_quad(&quad, UNKNOWN_TINT).expect("partial rectangle packs");
                for (corner, v) in quad.iter().enumerate() {
                    assert!(same(&packed_vertex(&record, corner), v));
                }
                let quads = [quad; 4];
                let packed = layout(quads.as_flattened(), &[UNKNOWN_TINT; 4]);
                assert_eq!(std::mem::size_of_val(packed.as_slice()), 96);
                assert_eq!(std::mem::size_of_val(&quads), 384);
            }
        }
    }

    #[test]
    fn quads_off_the_grid_or_the_steps_keep_their_vertices() {
        // An otherwise eligible rectangle displaced off the 1/16-block grid.
        let mut slab = top([0, 1, 2, 3]);
        for v in &mut slab {
            v.pos[1] = 8.51;
            v.color = 0xFF09_4271;
        }
        assert!(pack_quad(&slab, TINT).is_none());
        // A UV between the 1/32 steps.
        let mut uv = top([0, 1, 2, 3]);
        uv[2].uv[0] += 1;
        assert!(pack_quad(&uv, TINT).is_none());
        // Light between the steps of 4.
        let mut light = top([0, 1, 2, 3]);
        light[1].light += 1;
        assert!(pack_quad(&light, TINT).is_none());
    }

    /// A face no record and no box fits: its corners take three heights.
    fn bent() -> [TerrainVertex; 4] {
        let mut quad = top([0, 1, 2, 3]);
        quad[1].pos[1] = 8.5;
        quad[2].pos[1] = 9.5;
        quad
    }

    /// A cross-model plant's plane, off the grid at its block's random offset.
    fn plant() -> [TerrainVertex; 4] {
        let mut quad = top([0, 1, 2, 3]);
        let pos = [
            [3.173_4, 9.0, 5.061_2],
            [3.173_4, 8.0, 5.061_2],
            [3.971_1, 8.0, 5.858_9],
            [3.971_1, 9.0, 5.858_9],
        ];
        for (v, pos) in quad.iter_mut().zip(pos) {
            v.pos = pos;
            v.color = tinted(204, TINT);
        }
        quad
    }

    #[test]
    fn plants_and_unevenly_lit_slabs_take_two_slots() {
        let mut slab = top([0, 1, 2, 3]);
        for (i, v) in slab.iter_mut().enumerate() {
            v.pos[1] = 8.5;
            v.light = [0x00F0, 0x80A4, 0x40FC, 0xF000][i];
        }
        for quad in [plant(), slab] {
            let (words, ends) = pack_box(&quad, TINT).expect("two positions an axis");
            for (corner, v) in quad.iter().enumerate() {
                assert!(same(&box_vertex(&words, &ends, corner), v), "{corner}");
            }
        }
        assert!(pack_box(&bent(), TINT).is_none());
        // A face, the plant, a bent quad and the slab: records, then the bent quad's
        // vertices on a multiple of 4, then the second slots.
        let quads = [top([0, 1, 2, 3]), plant(), bent(), slab];
        let solid: Vec<TerrainVertex> = quads.into_iter().flatten().collect();
        let out = layout(&solid, &[TINT; 4]);
        assert_eq!(out.len(), 12);
        assert_eq!(out[2][5], FULL);
        assert_eq!(2 + out[2][0], 4);
        for (at, second) in [(1usize, 8usize), (3, 9)] {
            assert_eq!(out[at][5] & (FULL | BOX), FULL | BOX);
            assert_eq!(at + (out[at][5] & 0xFFFF) as usize, second);
            for (corner, v) in quads[at].iter().enumerate() {
                assert!(same(&box_vertex(&out[at], &out[second], corner), v));
            }
        }
    }

    #[test]
    fn a_quad_without_a_record_points_at_its_own_vertices() {
        let odd = bent();
        let mut solid: Vec<TerrainVertex> = Vec::new();
        for _ in 0..4 {
            solid.extend(top([0, 1, 2, 3]));
        }
        solid.extend(odd);
        let out = layout(&solid, &[TINT; 5]);
        // Five records, padded to eight slots, then the odd quad's four vertices.
        assert_eq!(out.len(), 12);
        assert_eq!(packed_quads(&out, 5), 4);
        assert_eq!(out[4][5], FULL);
        let at = 4 + out[4][0] as usize;
        for (slot, v) in out[at..at + 4].iter().zip(&odd) {
            assert!(same(&bytemuck::cast::<[u32; 6], TerrainVertex>(*slot), v));
        }
        // Nothing smaller to gain: no layout at all.
        assert!(layout(&odd, &[TINT]).is_empty());
    }

    #[test]
    fn the_records_end_on_a_whole_quad_of_slots() {
        // Five whole faces, every one a record: the translucent vertices after them start a quad.
        let solid: Vec<TerrainVertex> = (0..5).flat_map(|_| top([0, 1, 2, 3])).collect();
        let out = layout(&solid, &[TINT; 5]);
        assert_eq!(packed_quads(&out, 5), 5);
        assert_eq!(out.len(), 8);
    }

    #[test]
    fn rejected_layout_drops_fresh_capacity_but_keeps_reused_buffer() {
        let odd = bent();
        let solid: Vec<TerrainVertex> = (0..16).flat_map(|_| odd).collect();
        let tints = [TINT; 16];
        let mut fresh = Vec::new();
        layout_into(&solid, &tints, &mut fresh);
        assert!(fresh.is_empty());
        assert_eq!(fresh.capacity(), 0);
        let mut reused = Vec::with_capacity(64);
        layout_into(&solid, &tints, &mut reused);
        assert!(reused.is_empty());
        assert!(reused.capacity() >= 64);
    }

    #[test]
    fn spilled_quads_reserve_exact_slots() {
        let quad = top([0, 1, 2, 3]);
        let odd = bent();
        let mut solid: Vec<TerrainVertex> = Vec::with_capacity(4096 * 4);
        for _ in 0..4095 {
            solid.extend_from_slice(&quad);
        }
        solid.extend_from_slice(&odd);
        let tints = vec![TINT; 4096];
        let mut out = Vec::new();
        layout_into(&solid, &tints, &mut out);
        assert_eq!(out.len(), 4100);
        assert_eq!(out.capacity(), 4100);
        assert_eq!(packed_quads(&out, 4096), 4095);
        assert_eq!(out[4095][5], FULL);
    }

    #[test]
    fn greedy_rect_packs_and_unpacks_dimensions_without_conflicting_with_rect() {
        let v = |pos: [f32; 3], uv: [u16; 2]| TerrainVertex {
            pos,
            uv,
            layer: 12 | crate::mesher::OPAQUE_LAYER,
            light: (15 << 12) | (8 << 4),
            color: 0xFF_88_AA_CC,
        };
        let q = [
            v([0.0, 2.0, 0.0], [0, 0]),
            v([2.0, 2.0, 0.0], [32768, 0]),
            v([2.0, 2.0, 3.0], [32768, 32768]),
            v([0.0, 2.0, 3.0], [0, 32768]),
        ];
        // axis = 1 (y), u = 2 (z), w = 0 (x) => size_u = 3, size_w = 2
        let words = pack_quad_with_size(&q, WHITE, 3, 2).expect("greedy quad packs");
        assert_eq!(words[5] & (RECT | GREEDY), RECT | GREEDY);
        assert_eq!(words[5] & FULL, 0);
        for (c, expected) in q.iter().enumerate() {
            let got = packed_vertex(&words, c);
            assert_eq!(got.pos, expected.pos);
            assert_eq!(got.layer, expected.layer);
            assert_eq!(got.light, expected.light);
            assert_eq!(got.color, expected.color);
        }
        // Single greedy quad must still pack rather than bail out to vertices.
        let mut out = Vec::new();
        layout_into_with_greedy(&q, &[WHITE], &[[3, 2]], &mut out);
        assert_eq!(out[0][5] & (RECT | GREEDY), RECT | GREEDY);
    }
}
