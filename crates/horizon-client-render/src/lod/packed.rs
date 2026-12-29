//! The compact layout of a far tile's solid quads in the arena: one 24-byte
//! record each instead of four 24-byte vertices.
//!
//! A far tile's quads are not blocks' faces -- they are merged rectangles of a
//! voxel column's exposed side, hundreds of blocks wide -- so none of them fits
//! `mesher::packed`'s record, whose coordinates are a block grid of 16. They
//! are far more regular than a chunk's quads instead: a rectangle in an
//! axis-aligned plane, with one colour, one light and one sprite layer across
//! all four corners, and UVs that `lod::mesh::emit_quad` derives from the
//! positions. So a record holds what that function was given, and
//! terrain.wgsl's `far_corner` does what it did:
//!
//! - word 0: the colour (RGBA8), the same for all four corners;
//! - word 1: the sprite layer, and the light in the high half;
//! - word 2: the plane, the coordinate all four corners share, as an `i32`;
//! - word 3: the rectangle's low edge along the face's first axis, as an `i32`;
//! - word 4: its low edge along the second, as an `i32`;
//! - word 5: the plane's axis, whether the corners are reversed, the
//!   rectangle's width and height, a reflected texture (bit 25) and `FULL` clear.
//!
//! Nothing here reasons about which record is right for a quad: `pack` builds
//! one, rebuilds the four vertices from it with the same code the shader
//! mirrors, and keeps it only if they come back bit for bit. A quad no record
//! reproduces -- a fractional coordinate, a rectangle too wide, a face whose
//! UVs were scaled down to fit (`lod::mesh::MAX_PIECES`) -- is kept as its four
//! vertices, exactly as `mesher::packed` keeps one.

use std::cell::RefCell;

use crate::mesher::{TerrainVertex, packed};

// Each worker keeps only temporary records. The packed slots travel with the mesh.
struct Scratch {
    records: Vec<Option<[u32; 6]>>,
    picks: Vec<Option<[u32; 3]>>,
    indirect: Vec<[u32; 6]>,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = const {
        RefCell::new(Scratch {
            records: Vec::new(),
            picks: Vec::new(),
            indirect: Vec::new(),
        })
    };
}

/// Word 5's bit of a quad kept as four vertices; word 0 is then the slots from
/// the record to its first vertex. The same bit `mesher::packed` uses, so the
/// two layouts place their records and spilled vertices alike.
pub use crate::mesher::packed::FULL;

/// The draws' base vertex of a compact far mesh, above `packed::PACKED_BASE`:
/// `FAR_BASE + 4 * slot + corner` is a corner of the quad whose record is at
/// `slot`. terrain.wgsl's `section_corner` reads the layout off the index, so
/// a far tile and a chunk section can share one arena and one pipeline.
pub const FAR_BASE: u32 = 1 << 29;

/// The draws' base vertex of a 12-byte far mesh (two records per 24-byte arena
/// slot): `FAR_NARROW_BASE + 4 * r + corner` is a corner of the quad whose
/// 12-byte record is the `r`th of the page's (`2 * slot` on). Strictly between
/// `FAR_BASE` (`0x2000_0000`) and `NARROW_BASE` (`0x4000_0000`).
pub const FAR_NARROW_BASE: u32 = 0x3000_0000;

/// Word 1's top 3 bits (`tag`) marking an indirect 12-byte far record whose
/// word 0 is the slot distance from `r / 2` to its 24-byte `lod::packed` record
/// (which may itself be `FULL`).
pub const INDIRECT_TAG: u32 = 7;

/// Bias applied to `v0` (world Y) in 10-bit X/Z 12-byte far records (`-256..=767`).
const XZ_V0_BIAS: i32 = 256;

/// Whether far tiles meshed from now on get the 12-byte half-slot layout:
/// set by the renderer alongside `mesher::narrow`.
static FAR_NARROW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn far_narrow_quads(on: bool) {
    FAR_NARROW.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn far_narrowing() -> bool {
    FAR_NARROW.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether far tiles meshed from now on get this layout: `HORIZON_FAR_PACK=0`
/// stops them and leaves chunk sections' own layout alone, so the two can be
/// told apart in one build. `HORIZON_PACKED_QUADS=0` stops both.
pub fn far_packing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("HORIZON_FAR_PACK").as_deref() != Ok("0"))
}

/// The widest rectangle a record's 11-bit width and height hold. `lod::mesh`
/// splits a face at `MAX_FACE` = 1024 blocks unless it scales its UVs instead,
/// and a scaled face does not pack, so this is never the binding limit.
const MAX_EXTENT: i64 = (1 << 11) - 1;

/// Which axis a face's plane lies on, and what `lod::mesh::emit_quad` makes of
/// the other two. The names are that function's: `u` is the rectangle's first
/// axis and `v` its second. Without reflection the UV is `[u, -v]`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Axis {
    /// Up and Down: the plane is y, u is x and v is z.
    Y,
    /// North and South: the plane is z, u is x and v is y.
    Z,
    /// West and East: the plane is x, u is z and v is y.
    X,
}

impl Axis {
    const ALL: [Self; 3] = [Self::Y, Self::Z, Self::X];

    fn bits(self) -> u32 {
        match self {
            Self::Y => 0,
            Self::Z => 1,
            Self::X => 2,
        }
    }

    #[cfg(test)]
    fn from_bits(bits: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.bits() == bits)
    }
}

/// A face as `lod::mesh::emit_quad` was given it, which is all a record holds.
#[derive(Clone, Copy, Debug)]
struct Face {
    axis: Axis,
    /// Whether the corners go round the other way, as they do for Down, South
    /// and East (that function's `points.reverse()`).
    reversed: bool,
    /// Reflect V on horizontal faces, U on vertical faces. Winding is unchanged.
    mirror: bool,
    plane: i32,
    u0: i32,
    v0: i32,
    du: u32,
    dv: u32,
    layer: u16,
    light: u16,
    color: u32,
}

impl Face {
    /// The four vertices of it, as `lod::mesh::emit_quad` writes them. Kept
    /// here and not shared with that function because it is what the shader
    /// mirrors: the two have to agree, and `a_record_rebuilds_what_the_mesher_
    /// emitted` is what holds them to it.
    fn vertices(self) -> [TerrainVertex; 4] {
        let (p, u0, v0) = (self.plane as f32, self.u0 as f32, self.v0 as f32);
        let u1 = u0 + self.du as f32;
        let v1 = v0 + self.dv as f32;
        let mut points = match self.axis {
            Axis::Y => [[u0, p, v1], [u1, p, v1], [u1, p, v0], [u0, p, v0]],
            Axis::Z => [[u0, v1, p], [u1, v1, p], [u1, v0, p], [u0, v0, p]],
            Axis::X => [[p, v1, u1], [p, v1, u0], [p, v0, u0], [p, v0, u1]],
        };
        if self.reversed {
            points.reverse();
        }
        let uvs = points.map(|pos| match self.axis {
            Axis::Y if self.mirror => [pos[0], pos[2]],
            Axis::Z if self.mirror => [-pos[0], -pos[1]],
            Axis::X if self.mirror => [-pos[2], -pos[1]],
            Axis::Y => [pos[0], -pos[2]],
            Axis::Z => [pos[0], -pos[1]],
            Axis::X => [pos[2], -pos[1]],
        });
        let corner = [0, 1].map(|i| {
            crate::fast_round::floor_f32(uvs.iter().map(|uv| uv[i]).fold(f32::INFINITY, f32::min))
        });
        let mut out = [TerrainVertex::tiled([0.0; 3], [0.0; 2], 0, 0, 0); 4];
        for ((to, pos), uv) in out.iter_mut().zip(points).zip(uvs) {
            *to = TerrainVertex::tiled(
                pos,
                [uv[0] - corner[0], uv[1] - corner[1]],
                self.layer,
                self.color,
                self.light,
            );
        }
        out
    }

    fn words(self) -> [u32; 6] {
        [
            self.color,
            u32::from(self.layer) | u32::from(self.light) << 16,
            self.plane as u32,
            self.u0 as u32,
            self.v0 as u32,
            self.axis.bits()
                | u32::from(self.reversed) << 2
                | self.du << 3
                | self.dv << 14
                | u32::from(self.mirror) << 25,
        ]
    }

    /// The face a record names, or `None` for a record that spills its quad's
    /// vertices (`FULL`) or that does not name an axis.
    #[cfg(test)]
    fn from_words(w: [u32; 6]) -> Option<Self> {
        if w[5] & FULL != 0 {
            return None;
        }
        Some(Self {
            axis: Axis::from_bits(w[5] & 3)?,
            reversed: (w[5] >> 2) & 1 != 0,
            mirror: w[5] & (1 << 25) != 0,
            plane: w[2] as i32,
            u0: w[3] as i32,
            v0: w[4] as i32,
            du: (w[5] >> 3) & 0x7ff,
            dv: (w[5] >> 14) & 0x7ff,
            layer: w[1] as u16,
            light: (w[1] >> 16) as u16,
            color: w[0],
        })
    }
}

/// A whole number in `i32`, or `None`.
fn whole(v: f32) -> Option<i32> {
    ((f32::from(i16::MIN) * 16.0..=f32::from(i16::MAX) * 16.0).contains(&v)
        && v == (v as i32) as f32)
        .then_some(v as i32)
}

/// `quad`'s record, if one gives back its four vertices exactly.
pub fn pack(quad: &[TerrainVertex; 4]) -> Option<[u32; 6]> {
    let first = quad[0];
    // One colour, one light and one layer across the four corners, which is
    // what lets a record hold them once.
    if quad
        .iter()
        .any(|v| (v.color, v.light, v.layer) != (first.color, first.light, first.layer))
    {
        return None;
    }
    let lo = [0, 1, 2].map(|k| quad.iter().map(|v| v.pos[k]).fold(f32::INFINITY, f32::min));
    let hi = [0, 1, 2].map(|k| {
        quad.iter()
            .map(|v| v.pos[k])
            .fold(f32::NEG_INFINITY, f32::max)
    });
    // Every axis and winding the mesher can have emitted; the round trip below
    // says which one it was, so nothing here has to work it out.
    for axis in Axis::ALL {
        let (plane, u, v) = match axis {
            Axis::Y => (1, 0, 2),
            Axis::Z => (2, 0, 1),
            Axis::X => (0, 2, 1),
        };
        if lo[plane] != hi[plane] {
            continue;
        }
        let (Some(plane), Some(u0), Some(v0)) = (whole(lo[plane]), whole(lo[u]), whole(lo[v]))
        else {
            continue;
        };
        let (Some(u1), Some(v1)) = (whole(hi[u]), whole(hi[v])) else {
            continue;
        };
        let (du, dv) = (i64::from(u1 - u0), i64::from(v1 - v0));
        if du > MAX_EXTENT || dv > MAX_EXTENT {
            continue;
        }
        for reversed in [false, true] {
            // Reversing the corners swaps the top and bottom edges.
            // The X plane walks the first edge in the opposite direction.
            let mirror = match axis {
                Axis::Y => (quad[0].uv[1] > quad[2].uv[1]) != reversed,
                _ => (quad[0].uv[0] > quad[1].uv[0]) != (axis == Axis::X),
            };
            let face = Face {
                axis,
                reversed,
                mirror,
                plane,
                u0,
                v0,
                du: du as u32,
                dv: dv as u32,
                layer: first.layer,
                light: first.light,
                color: first.color,
            };
            let words = face.words();
            // The record is kept only where it gives the quad back exactly, so
            // a quad this layout cannot hold is spilled rather than altered.
            if bytemuck::cast::<_, [[u32; 6]; 4]>(face.vertices())
                == bytemuck::cast::<_, [[u32; 6]; 4]>(*quad)
            {
                return Some(words);
            }
        }
    }
    None
}

/// The four corners a record names, as the shader rebuilds them; `None` for a
/// record that spills its quad's vertices. For the tests that hold this layout
/// and `lod::mesh` to each other.
#[cfg(test)]
pub fn corners(words: [u32; 6]) -> Option<[TerrainVertex; 4]> {
    Face::from_words(words).map(Face::vertices)
}

/// Lays a far tile's solid quads out compactly in `mesh.packed`, where the
/// renderer reads that layout. Call it after `SectionMesh::sort_solid`, which
/// reorders the quads and clears whatever layout was there.
pub fn lay_out(mesh: &mut crate::mesher::SectionMesh) {
    if !packed::packing() || !far_packing() {
        return;
    }
    let quads = mesh.solid.len() / 4;
    layout_into(&mesh.solid, &mut mesh.packed);
    mesh.packed_far = !mesh.packed.is_empty();
    mesh.narrow = mesh.packed_far && far_narrowing() && narrow(&mut mesh.packed, quads);
}

/// Packs a 24-byte far record (`FULL == 0`) into a 12-byte (3-word) half-slot
/// record `[w0, w1, w2]`, or `None` if it must go through an `INDIRECT` 24-byte
/// record.
///
/// - `w0`: `color` (exact RGBA8)
/// - `w1`: `layer` (bits 0..16) | `light8` (bits 16..24, requires `light & 0x0f0f == 0`)
///   | `shift` (bits 24..28) | `mirror` (bit 28) | `tag` (bits 29..32, `(axis << 1) | reversed`,
///   with `7` reserved for `INDIRECT`)
/// - `w2`:
///   - `Axis::Y`: `(u0 >> shift)` (0..4) | `(v0 >> shift)` (4..8)
///     | `((du >> shift) - 1)` (8..12) | `((dv >> shift) - 1)` (12..16)
///     | `(plane as i16 as u16)` (16..32)
///   - `Axis::Z` / `Axis::X`: `(plane >> shift)` (0..5) | `(u0 >> shift)` (5..9)
///     | `((du >> shift) - 1)` (9..13) | `(v0 + 256)` (13..23) | `(dv - 1)` (23..32)
fn pack_narrow_record(w: [u32; 6]) -> Option<[u32; 3]> {
    if w[5] & FULL != 0 {
        return None;
    }
    let axis = w[5] & 3;
    let rev = (w[5] >> 2) & 1;
    if axis > 2 {
        return None;
    }
    let light = w[1] >> 16;
    if light & 0x0f0f != 0 {
        return None;
    }
    let light8 = ((light >> 4) & 0x0f) | ((light >> 8) & 0xf0);
    let layer = w[1] & 0xffff;
    let plane = w[2] as i32;
    let u0 = w[3] as i32;
    let v0 = w[4] as i32;
    let du = (w[5] >> 3) & 0x7ff;
    let dv = (w[5] >> 14) & 0x7ff;
    if du == 0 || dv == 0 {
        return None;
    }
    let tag = (axis << 1) | rev;
    let (shift, w2) = if axis == 0 {
        if !(i32::from(i16::MIN)..=i32::from(i16::MAX)).contains(&plane) || u0 < 0 || v0 < 0 {
            return None;
        }
        let (u0, v0) = (u0 as u32, v0 as u32);
        let shift = (u0 | v0 | du | dv).trailing_zeros();
        let (uc, vc) = (u0 >> shift, v0 >> shift);
        let (duc, dvc) = (du >> shift, dv >> shift);
        if uc >= 16 || vc >= 16 || duc == 0 || duc > 16 || dvc == 0 || dvc > 16 {
            return None;
        }
        let w2 = uc
            | (vc << 4)
            | ((duc - 1) << 8)
            | ((dvc - 1) << 12)
            | ((plane as i16 as u16 as u32) << 16);
        (shift, w2)
    } else {
        if plane < 0 || u0 < 0 || !(-XZ_V0_BIAS..=1023 - XZ_V0_BIAS).contains(&v0) || dv > 512 {
            return None;
        }
        let (plane, u0) = (plane as u32, u0 as u32);
        let shift = (plane | u0 | du).trailing_zeros();
        let (pc, uc, duc) = (plane >> shift, u0 >> shift, du >> shift);
        if pc > 16 || uc >= 16 || duc == 0 || duc > 16 {
            return None;
        }
        let w2 = pc
            | (uc << 5)
            | ((duc - 1) << 9)
            | (((v0 + XZ_V0_BIAS) as u32) << 13)
            | ((dv - 1) << 23);
        (shift, w2)
    };
    // Both shifts include the nonzero 11-bit width, so four bits suffice.
    // Use the remaining bit for the reflection even on 12-byte records.
    let mirror = (w[5] & (1 << 25)) << 3;
    let w1 = layer | (light8 << 16) | (shift << 24) | mirror | (tag << 29);
    Some([w[0], w1, w2])
}

/// Rewrites `layout`, a far tile's 24-byte compact layout of `quads` quads
/// (`lod::packed::layout`), into 12-byte half-slot records in place. Leaves
/// `layout` unchanged and returns `false` where the 12-byte form would not be
/// strictly smaller.
pub fn narrow(layout: &mut Vec<[u32; 6]>, quads: usize) -> bool {
    if quads == 0 || layout.len() < quads {
        return false;
    }
    SCRATCH.with_borrow_mut(|scratch| narrow_with(layout, quads, scratch))
}

fn narrow_with(layout: &mut Vec<[u32; 6]>, quads: usize, scratch: &mut Scratch) -> bool {
    let Scratch {
        picks, indirect, ..
    } = scratch;
    picks.clear();
    picks.reserve(quads);
    indirect.clear();
    for &w in &layout[..quads] {
        let p = pack_narrow_record(w);
        if p.is_none() {
            indirect.push(w);
        }
        picks.push(p);
    }
    // Where the wide layout's spilled vertices start, after its padded records.
    let tail = quads.next_multiple_of(4).min(layout.len());
    let records = quads.div_ceil(2);
    let wide = records;
    // Keep the total slot count a multiple of 4 (as `mesher::packed::place` and
    // `mesher::narrow` do) so unsplit translucent quads placed at `start + solid_slots`
    // stay 4-slot aligned for `pack_atlas::PULL_FLAT`'s `hz_qv & ~3u`.
    let moved = (wide + indirect.len()).next_multiple_of(4);
    let len = moved + (layout.len() - tail);
    if len >= layout.len() {
        return false;
    }
    // Re-base FULL spilled vertex offsets from the indirect 24-byte record's new slot.
    let mut next = 0usize;
    for (i, pick) in picks.iter().enumerate() {
        if pick.is_none() {
            let w = &mut indirect[next];
            if w[5] & FULL != 0 {
                let to = moved + (i + w[0] as usize - tail) - (wide + next);
                w[0] = to as u32;
            }
            next += 1;
        }
    }
    // In-place forward write: record `i` sits at words `3*i..3*i+3`, never past
    // unread `layout[i+1..]` (words `6*(i+1)..`).
    let words: &mut [u32] = bytemuck::cast_slice_mut(layout);
    let mut next = wide;
    for (i, pick) in picks.iter().enumerate() {
        let slot = i / 2;
        let rec = match *pick {
            Some(r) => r,
            None => {
                let at = next;
                next += 1;
                [(at - slot) as u32, INDIRECT_TAG << 29, 0]
            }
        };
        words[3 * i..3 * i + 3].copy_from_slice(&rec);
    }
    words[3 * quads..6 * wide].fill(0);
    layout[wide..wide + indirect.len()].copy_from_slice(indirect);
    layout[wide + indirect.len()..moved].fill([0; 6]);
    layout.copy_within(tail.., moved);
    layout.truncate(len);
    true
}

/// The 24-byte far record of quad `q` of a 12-byte far layout, and the slot its
/// `FULL` distance counts from, mirroring terrain.wgsl's `far_narrow_record`.
#[cfg(test)]
pub fn wide_record(layout: &[[u32; 6]], q: usize) -> ([u32; 6], usize) {
    let words: &[u32] = bytemuck::cast_slice(layout);
    let [w0, w1, w2] = [words[3 * q], words[3 * q + 1], words[3 * q + 2]];
    let slot = q / 2;
    let tag = w1 >> 29;
    if tag == INDIRECT_TAG {
        let at = slot + w0 as usize;
        return (layout[at], at);
    }
    let axis = tag >> 1;
    let rev = tag & 1;
    let shift = (w1 >> 24) & 0xf;
    let mirror = (w1 >> 3) & (1 << 25);
    let light = ((w1 >> 12) & 0x00f0) | ((w1 >> 8) & 0xf000);
    let lo_y = (w1 & 0xffff) | (light << 16);
    let (plane, u0, v0, du, dv) = if axis == 0 {
        let plane = ((w2 >> 16) as i32) - if w2 & 0x8000_0000 != 0 { 65_536 } else { 0 };
        let u0 = (w2 & 0xf) << shift;
        let v0 = ((w2 >> 4) & 0xf) << shift;
        let du = (((w2 >> 8) & 0xf) + 1) << shift;
        let dv = (((w2 >> 12) & 0xf) + 1) << shift;
        (plane as u32, u0, v0, du, dv)
    } else {
        let plane = (w2 & 0x1f) << shift;
        let u0 = ((w2 >> 5) & 0xf) << shift;
        let v0 = (((w2 >> 13) & 0x3ff) as i32 - XZ_V0_BIAS) as u32;
        let du = (((w2 >> 9) & 0xf) + 1) << shift;
        let dv = ((w2 >> 23) & 0x1ff) + 1;
        (plane, u0, v0, du, dv)
    };
    let hi_z = axis | (rev << 2) | (du << 3) | (dv << 14) | mirror;
    ([w0, lo_y, plane, u0, v0, hi_z], slot)
}

/// A far tile's solid quads laid out compactly: a record each in mesh order,
/// then the vertices of the quads no record fits. Empty where that would not
/// be smaller than the vertices.
pub fn layout(solid: &[TerrainVertex]) -> Vec<[u32; 6]> {
    let mut out = Vec::new();
    layout_into(solid, &mut out);
    out
}

fn layout_into(solid: &[TerrainVertex], out: &mut Vec<[u32; 6]>) {
    let quads = solid.as_chunks::<4>().0;
    SCRATCH.with_borrow_mut(|scratch| {
        scratch.records.clear();
        scratch.records.extend(quads.iter().map(pack));
        packed::place_into(&scratch.records, quads, out);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four corners as bits: `TerrainVertex` has no `PartialEq`, and bit
    /// identity is the guarantee the layout makes in any case.
    fn words_of(quad: [TerrainVertex; 4]) -> [[u32; 6]; 4] {
        bytemuck::cast(quad)
    }

    fn face() -> Face {
        Face {
            axis: Axis::Y,
            reversed: false,
            mirror: false,
            plane: 71,
            u0: -48,
            v0: 112,
            du: 16,
            dv: 7,
            layer: 3,
            light: 0xF0F0,
            color: 0xFF_80_40_20,
        }
    }

    /// Every axis and winding survives the words, so `from_words` and the
    /// shader's `far_corner` read what `words` wrote.
    #[test]
    fn a_face_survives_its_record() {
        for axis in Axis::ALL {
            for reversed in [false, true] {
                let want = Face {
                    axis,
                    reversed,
                    ..face()
                };
                let got = Face::from_words(want.words()).expect("a record names a face");
                assert_eq!(
                    words_of(got.vertices()),
                    words_of(want.vertices()),
                    "{axis:?} {reversed}"
                );
                assert_eq!((got.axis, got.reversed), (axis, reversed));
                assert_eq!((got.plane, got.u0, got.v0), (want.plane, want.u0, want.v0));
                assert_eq!((got.du, got.dv), (want.du, want.dv));
                assert_eq!(
                    (got.layer, got.light, got.color),
                    (want.layer, want.light, want.color)
                );
            }
        }
    }

    /// The widest and the most distant rectangle a record claims to hold comes
    /// back exactly, so the bit fields are wide enough for what they say.
    #[test]
    fn the_extremes_a_record_claims_come_back() {
        let want = Face {
            du: MAX_EXTENT as u32,
            dv: MAX_EXTENT as u32,
            plane: i32::from(i16::MAX),
            u0: -8_000_000,
            v0: 8_000_000,
            layer: u16::MAX,
            light: u16::MAX,
            color: u32::MAX,
            ..face()
        };
        let got = Face::from_words(want.words()).expect("a record names a face");
        assert_eq!((got.du, got.dv), (want.du, want.dv));
        assert_eq!((got.plane, got.u0, got.v0), (want.plane, want.u0, want.v0));
        assert_eq!(
            (got.layer, got.light, got.color),
            (want.layer, want.light, want.color)
        );
    }

    /// Any quad the mesher could have emitted packs, and unpacks to the very
    /// vertices it emitted: this is the whole guarantee the layout makes.
    #[test]
    fn a_record_rebuilds_what_the_mesher_emitted() {
        let mut packed = 0;
        for axis in Axis::ALL {
            for reversed in [false, true] {
                for (du, dv) in [(1, 1), (16, 1), (1, 16), (37, 91), (1024, 1024)] {
                    let want = Face {
                        axis,
                        reversed,
                        du,
                        dv,
                        ..face()
                    };
                    let quad = want.vertices();
                    let words = pack(&quad).expect("the mesher's own quad packs");
                    let back = Face::from_words(words).expect("a record names a face");
                    assert_eq!(
                        words_of(back.vertices()),
                        words_of(quad),
                        "{axis:?} {reversed} {du}x{dv}"
                    );
                    packed += 1;
                }
            }
        }
        assert_eq!(packed, 30, "every case packed");
    }

    /// A quad this layout cannot hold is refused rather than altered: the
    /// corners disagreeing on a colour, a fractional coordinate, and a
    /// rectangle wider than the width field.
    #[test]
    fn a_quad_no_record_fits_is_refused() {
        let mut uneven = face().vertices();
        uneven[2].color ^= 1;
        assert!(pack(&uneven).is_none(), "corners differ in colour");

        let mut fraction = face().vertices();
        fraction[0].pos[0] += 0.5;
        assert!(pack(&fraction).is_none(), "a fractional coordinate");

        let wide = Face {
            du: MAX_EXTENT as u32 + 1,
            ..face()
        };
        assert!(pack(&wide.vertices()).is_none(), "wider than the field");
    }

    /// A tile of quads that all pack takes a quarter of the slots its vertices
    /// would, which is the point of the layout.
    #[test]
    fn a_tile_that_packs_takes_a_quarter_of_the_slots() {
        let mut solid = Vec::new();
        for n in 0..64 {
            solid.extend(
                Face {
                    u0: n * 4,
                    ..face()
                }
                .vertices(),
            );
        }
        let out = layout(&solid);
        assert_eq!(out.len(), solid.len() / 4, "a slot a quad, none spilled");
        for (quad, record) in solid.as_chunks::<4>().0.iter().zip(&out) {
            let face = Face::from_words(*record).expect("a record names a face");
            assert_eq!(words_of(face.vertices()), words_of(*quad),);
        }
    }

    /// A tile whose quads mostly spill keeps the vertices and gives up on the
    /// layout rather than growing: `place` is what decides, and this holds it
    /// to the same rule `mesher::packed` follows.
    #[test]
    fn a_tile_that_mostly_spills_keeps_its_vertices() {
        let mut solid = Vec::new();
        for n in 0..64 {
            let mut quad = Face {
                u0: n * 4,
                ..face()
            }
            .vertices();
            quad[1].color ^= 1;
            solid.extend(quad);
        }
        assert!(layout(&solid).is_empty(), "no layout smaller than vertices");
    }

    #[test]
    fn narrow_round_trips_all_axes_and_l0_to_l4_levels() {
        let mut solid = Vec::new();
        for level in 0u32..=4 {
            let stride = 1i32 << level;
            let extent = stride as u32;
            for axis in Axis::ALL {
                for reversed in [false, true] {
                    let (plane, u0, v0, du, dv) = match axis {
                        Axis::Y => (
                            71 - level as i32 * 20,
                            3 * stride,
                            5 * stride,
                            4 * extent,
                            2 * extent,
                        ),
                        Axis::Z | Axis::X => (
                            16 * stride,
                            2 * stride,
                            -64 + level as i32 * 40,
                            3 * extent,
                            17 + level * 60,
                        ),
                    };
                    let f = Face {
                        axis,
                        reversed,
                        mirror: false,
                        plane,
                        u0,
                        v0,
                        du,
                        dv,
                        layer: 0x8000 | (level as u16 * 37 + 5),
                        light: ((level as u16 * 3) << 4) | ((15 - level as u16) << 12),
                        color: 0xFE_11_22_33u32.wrapping_add(level * 0x01_05_03_01),
                    };
                    solid.extend(f.vertices());
                    solid.extend(Face { mirror: true, ..f }.vertices());
                }
            }
        }
        let quads = solid.as_chunks::<4>().0;
        let mut buf = layout(&solid);
        let wide_len = buf.len();
        assert_eq!(wide_len, quads.len().next_multiple_of(4));
        assert!(narrow(&mut buf, quads.len()));
        assert_eq!(
            buf.len(),
            quads.len().div_ceil(2).next_multiple_of(4),
            "all L0..L4 quads fit in 12-byte half-slots with zero indirect records"
        );
        for (q, quad) in quads.iter().enumerate() {
            let (rec, _) = wide_record(&buf, q);
            let face = Face::from_words(rec).expect("direct 12-byte record");
            assert_eq!(words_of(face.vertices()), words_of(*quad), "quad {q}");
        }
    }

    #[test]
    fn narrow_handles_boundary_values_and_odd_quad_padding() {
        let faces = [
            // Y face at i16::MIN / i16::MAX, max 4-bit cell indices and shift=4 (L4).
            Face {
                axis: Axis::Y,
                reversed: false,
                mirror: false,
                plane: i32::from(i16::MIN),
                u0: 15 << 4,
                v0: 15 << 4,
                du: 1 << 4,
                dv: 1 << 4,
                layer: u16::MAX,
                light: 0xF0F0,
                color: u32::MAX,
            },
            Face {
                axis: Axis::Y,
                reversed: true,
                mirror: false,
                plane: i32::from(i16::MAX),
                u0: 0,
                v0: 0,
                du: 16 << 4,
                dv: 16 << 4,
                layer: 0,
                light: 0x0000,
                color: 0,
            },
            // X/Z faces at min/max v0 (-256..=767), min/max dv (1..=512), plane = 16 << shift.
            Face {
                axis: Axis::Z,
                reversed: false,
                mirror: false,
                plane: 16 << 4,
                u0: 15 << 4,
                v0: -XZ_V0_BIAS,
                du: 1 << 4,
                dv: 512,
                layer: 0x7FFF,
                light: 0xF000,
                color: 0xAA_BB_CC_DD,
            },
            Face {
                axis: Axis::X,
                reversed: true,
                mirror: false,
                plane: 0,
                u0: 0,
                v0: 1023 - XZ_V0_BIAS,
                du: 16 << 4,
                dv: 1,
                layer: 0x8001,
                light: 0x00F0,
                color: 0x12_34_56_78,
            },
            // 5th quad -> odd count, checks zeroed trailing half-slot.
            Face {
                axis: Axis::Y,
                reversed: false,
                mirror: false,
                plane: 64,
                u0: 16,
                v0: 32,
                du: 48,
                dv: 64,
                layer: 9,
                light: 0x00E0,
                color: 0xFF_00_80_FF,
            },
        ];
        let solid: Vec<_> = faces.iter().flat_map(|f| f.vertices()).collect();
        let quads = solid.as_chunks::<4>().0;
        let mut buf = layout(&solid);
        assert!(narrow(&mut buf, quads.len()));
        assert_eq!(
            buf.len(),
            4,
            "5 quads take 3 slots, padded to multiple of 4"
        );
        let words: &[u32] = bytemuck::cast_slice(&buf);
        assert_eq!(&words[15..18], &[0, 0, 0], "trailing half-slot is zeroed");
        assert_eq!(buf[3], [0; 6], "alignment pad slot is zeroed");
        for (q, quad) in quads.iter().enumerate() {
            let (rec, _) = wide_record(&buf, q);
            let face = Face::from_words(rec).expect("direct 12-byte record");
            assert_eq!(words_of(face.vertices()), words_of(*quad), "quad {q}");
        }
    }

    #[test]
    fn narrow_spills_out_of_range_and_full_quads_via_indirect() {
        let mut solid = Vec::new();
        // Quad 0: fractional Y -> FULL spilled 4 vertices placed BEFORE the direct quads
        // so rebasing genuinely shifts the slot offset relative to the wide layout.
        let mut frac = face().vertices();
        for v in &mut frac {
            v.pos[1] += 0.25;
        }
        solid.extend(frac);
        // Quads 1..17: 16 normal L0..L4 quads so the narrowed layout is strictly smaller.
        for n in 0..16 {
            solid.extend(
                Face {
                    u0: n * 16,
                    du: 16,
                    dv: 16,
                    ..face()
                }
                .vertices(),
            );
        }
        // Quad 17: non-zero low nibble in light -> indirect 24-byte record.
        let low_light = Face {
            light: 0x1234,
            ..face()
        };
        solid.extend(low_light.vertices());
        // Quad 18: X/Z v0 below -256 -> indirect 24-byte record.
        let deep_xz = Face {
            axis: Axis::Z,
            plane: 16,
            u0: 0,
            v0: -300,
            du: 16,
            dv: 32,
            ..face()
        };
        solid.extend(deep_xz.vertices());
        // Quad 19: unaligned cut L5 border strip (duc = 31 > 16) -> indirect.
        let unaligned_l5 = Face {
            axis: Axis::Y,
            plane: 70,
            u0: 16,
            v0: 0,
            du: 496,
            dv: 16,
            ..face()
        };
        solid.extend(unaligned_l5.vertices());

        let quads = solid.as_chunks::<4>().0;
        let orig_buf = layout(&solid);
        let orig_full_dist = orig_buf[0][0];
        let mut buf = orig_buf.clone();
        let wide_len = buf.len();
        assert!(narrow(&mut buf, quads.len()));
        assert_eq!(buf.len() % 4, 0, "total slots stay 4-aligned");
        assert!(
            buf.len() < wide_len,
            "narrowed {} < wide {wide_len}",
            buf.len()
        );

        for (q, quad) in quads.iter().enumerate() {
            let (rec, at) = wide_record(&buf, q);
            if rec[5] & FULL != 0 {
                assert_ne!(
                    rec[0], orig_full_dist,
                    "FULL spill offset must be rebased to the new indirect slot"
                );
                let first = at + rec[0] as usize;
                let got: [TerrainVertex; 4] =
                    bytemuck::cast([buf[first], buf[first + 1], buf[first + 2], buf[first + 3]]);
                assert_eq!(words_of(got), words_of(*quad), "FULL spill quad {q}");
            } else {
                let face = Face::from_words(rec).expect("far record");
                assert_eq!(words_of(face.vertices()), words_of(*quad), "quad {q}");
            }
        }
        // Confirm quads 0 and 17..20 actually took the indirect path.
        let words: &[u32] = bytemuck::cast_slice(&buf);
        for q in [0, 17, 18, 19] {
            assert_eq!(words[3 * q + 1] >> 29, INDIRECT_TAG, "quad {q} is indirect");
        }
    }

    #[test]
    fn narrow_refuses_when_not_smaller() {
        // 4 direct quads -> wide is 4 slots, narrow rounded to multiple of 4 is 4 slots.
        let mut four = Vec::new();
        for n in 0..4 {
            four.extend(
                Face {
                    u0: n * 16,
                    du: 16,
                    dv: 16,
                    ..face()
                }
                .vertices(),
            );
        }
        let mut buf = layout(&four);
        assert_eq!(buf.len(), 4);
        let orig = buf.clone();
        assert!(!narrow(&mut buf, 4));
        assert_eq!(buf, orig);

        // 4 quads that all spill to indirect -> wide is 4 slots, narrow is 8 slots.
        let mut all_indirect = Vec::new();
        for n in 0..4 {
            all_indirect.extend(
                Face {
                    u0: n * 16,
                    light: 0x0101,
                    ..face()
                }
                .vertices(),
            );
        }
        let mut buf = layout(&all_indirect);
        let orig = buf.clone();
        assert!(!narrow(&mut buf, 4));
        assert_eq!(buf, orig);
    }

    #[test]
    fn narrow_base_constants_are_disjoint() {
        const {
            assert!(FAR_BASE == 0x2000_0000);
            assert!(FAR_NARROW_BASE == 0x3000_0000);
            assert!(FAR_BASE < FAR_NARROW_BASE);
            assert!(FAR_NARROW_BASE < crate::mesher::narrow::NARROW_BASE);
            assert!(INDIRECT_TAG == 7);
            assert!(XZ_V0_BIAS == 256);
        }
    }

    /// Mirrors `terrain.wgsl`'s `far_narrow_record` + `far_corner` integer math
    /// verbatim (including the explicit `i32` plane sign-extension) so any bit
    /// drift between encoder and shader decode fails on CPU too.
    #[test]
    fn narrow_shader_decode_equivalence() {
        for (axis, reversed, plane, u0, v0, du, dv) in [
            (Axis::Y, false, -64, 0, 0, 256, 256),
            (Axis::Y, true, 319, 16, 240, 16, 16),
            (Axis::Z, false, 256, 240, -64, 16, 384),
            (Axis::Z, true, 0, 0, 128, 128, 64),
            (Axis::X, false, 16, 32, -256, 64, 512),
            (Axis::X, true, 128, 0, 767, 16, 1),
        ] {
            let f = Face {
                axis,
                reversed,
                mirror: matches!(
                    (axis, reversed),
                    (Axis::Y | Axis::Z, false) | (Axis::X, true)
                ),
                plane,
                u0,
                v0,
                du,
                dv,
                layer: 0x802A,
                light: 0xA0B0,
                color: 0xF1_23_45_67,
            };
            let w = pack_narrow_record(f.words()).expect("packs into 12 bytes");
            // Exact `far_narrow_record` / `hz_far_narrow_expand` decode:
            let tag = w[1] >> 29;
            assert_ne!(tag, 7);
            let dec_axis = tag >> 1;
            let dec_rev = tag & 1;
            let shift = (w[1] >> 24) & 0xf;
            let mirror = (w[1] >> 3) & 0x0200_0000;
            let light = ((w[1] >> 12) & 0x00f0) | ((w[1] >> 8) & 0xf000);
            let lo_y = (w[1] & 0xffff) | (light << 16);
            let (dec_plane, dec_u0, dec_v0, dec_du, dec_dv) = if dec_axis == 0 {
                (
                    ((w[2] >> 16) as i32 - if (w[2] & 0x8000_0000) != 0 { 65_536 } else { 0 })
                        as u32,
                    (w[2] & 0xf) << shift,
                    ((w[2] >> 4) & 0xf) << shift,
                    (((w[2] >> 8) & 0xf) + 1) << shift,
                    (((w[2] >> 12) & 0xf) + 1) << shift,
                )
            } else {
                (
                    (w[2] & 0x1f) << shift,
                    ((w[2] >> 5) & 0xf) << shift,
                    (((w[2] >> 13) & 0x3ff) as i32 - 256) as u32,
                    (((w[2] >> 9) & 0xf) + 1) << shift,
                    ((w[2] >> 23) & 0x1ff) + 1,
                )
            };
            let hi_z = dec_axis | (dec_rev << 2) | (dec_du << 3) | (dec_dv << 14) | mirror;
            assert_eq!(
                [w[0], lo_y, dec_plane, dec_u0, dec_v0, hi_z],
                f.words(),
                "{axis:?} {reversed}"
            );
        }
    }
}
