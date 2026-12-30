//! The narrow form of a section's compact layout (`packed`): a cube face's record takes 12
//! bytes, two to an arena slot, with its sprite and its grey levels in palettes of the mesh.
//! terrain.wgsl's `narrow_record` gives back the 24-byte record, so every pass decodes it as
//! before. The visibility buffer needs whole slots. A Horizon pack's looks use their own
//! palette (`with_looks`), a `shaders/` pack's sources go in the records themselves, below.
//!
//! The range holds, in slots: the records in mesh order; the palettes; the 24-byte records of
//! the quads a narrow one does not fit; then the wide layout's vertices and box second slots.
//! A cube face's three words:
//!
//! - word 0: corner 0's and corner 1's light (12 bits each) and the material's index;
//! - word 1: corners 2 and 3's light, and the grey entry's low 8 bits;
//! - word 2: the face (18 bits, as a cube face's word 5), the grey entry's high 3, the
//!   palette's distance, and `INDIRECT`.
//!
//! With `INDIRECT` set, word 0 is the slots from its own to the quad's 24-byte record, or,
//! with its top bit set, a box quad's word 5: flags, sides and distance to its two positions.
//! A box here keeps all four lights: word 1 holds its word 4, word 2 the top half of its
//! word 3 and a 15-bit distance in pairs of words from the record's slot to a box material
//! (colour, grey levels, UV, layer). These go after the grey palette. Only records without
//! sources have room for this form.
//!
//! While a shader pack reads each quad's source (`TerrainSource`: block state, cell, fluid,
//! emitted light), the records carry it (`pack_atlas::PULL_FLAT` reads them). A cube face's
//! material is two entries, `m` even: `m`'s is as above and `m + 1`'s holds the state and
//! the cell without its place, which is the face's. An indirect record's words 1 and 2 hold
//! its quad's state and cell. So no per-slot buffer is needed.
//!
//! A pack's `separateAo` gives a face's corners their own alpha. With sources, a face holds
//! it too: its grey entry is two words, the second the corners' alphas (`alpha_word`), and
//! its material's tint has none. `narrow_record` reads the first word only, which is all
//! it needs: the pack's decoder draws these meshes.
//!
//! The palette's base slot is the record's slot rounded down to 4, plus 4 times the distance.
//! Grey entries (a word of four grey levels) go up from it; materials (tint with alpha, UV
//! word, layer) go down from it, material `m` three words at `3 * (m + 1)` below. A range
//! starts on a multiple of `arena::GRAIN` slots, so the rounding stays inside it.
use super::packed::{BOX, FULL, RECT};
use super::{QuadLook, TerrainSource};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether meshes sorted from now on get the narrow form: set by the renderer.
static NARROW: AtomicBool = AtomicBool::new(false);

pub fn narrow_quads(on: bool) {
    NARROW.store(on, Ordering::Relaxed);
}

pub fn narrowing() -> bool {
    NARROW.load(Ordering::Relaxed)
}

/// Whether the narrow form carries each quad's source: set by the renderer while a shader
/// pack draws.
static SOURCED: AtomicBool = AtomicBool::new(false);

pub fn source_quads(on: bool) {
    SOURCED.store(on, Ordering::Relaxed);
}

pub fn sourcing() -> bool {
    SOURCED.load(Ordering::Relaxed)
}

/// Word 2's bit of a record that points at a 24-byte one or a box material.
pub const INDIRECT: u32 = 1 << 31;
/// The draws' base vertex of a narrow mesh: `NARROW_BASE + 4 * r + corner` is a corner of the
/// quad whose record is the `r`th of the page's 12-byte ones (`2 * slot` on).
pub const NARROW_BASE: u32 = 1 << 30;
const MATERIALS: usize = 1 << 8;
const GRAYS: usize = 1 << 11;
const DISTANCES: usize = 1 << 10;
/// A narrow layout must reach its palette from its first record, at most this many
/// slots away. Also bounds the size of the look palette copied for displacement.
pub(crate) const MAX_RECORD_SLOTS: usize = 4 * DISTANCES;

/// Renames a cube face's record after `cell`, the block it came from, where it lies on that
/// block's side: the same plane is the low side of one block and the high side of the one
/// before. False where `cell` is no block the face touches.
#[inline]
fn own_face(w: &mut [u32; 6], cell: u32) -> bool {
    let face = w[5] >> 12;
    let shift = 4 * (face >> 12 & 3);
    let plane = (face >> shift & 15) + (face >> 14 & 1);
    let block = cell >> shift & 15;
    let others = !(15 << shift) & 0xFFF;
    if face & others != cell & others || !(block..=block + 1).contains(&plane) {
        return false;
    }
    let face = face & !(15 << shift | 1 << 14) | block << shift | (plane - block) << 14;
    w[5] = w[5] & 0xFFF | face << 12;
    true
}

/// An open-addressing set of palette entries, in the order first seen.
pub(super) struct Palette<const W: usize, const N: usize> {
    entries: Vec<[u32; W]>,
    /// Entry index plus one, or 0.
    table: [u16; N],
    /// The table's places in use: clearing them alone leaves the rest of the cache be.
    used: Vec<u16>,
    last: usize,
}

impl<const W: usize, const N: usize> Palette<W, N> {
    pub(super) const fn new() -> Self {
        Self {
            entries: Vec::new(),
            table: [0; N],
            used: Vec::new(),
            last: 0,
        }
    }

    pub(super) fn entries(&self) -> &[[u32; W]] {
        &self.entries
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        for at in self.used.drain(..) {
            self.table[usize::from(at)] = 0;
        }
        self.last = 0;
    }

    /// `entry`'s index, adding it while there are fewer than `limit`, at most `N / 2`.
    #[inline]
    pub(super) fn index(&mut self, entry: [u32; W], limit: usize) -> Option<usize> {
        // Neighbouring quads mostly repeat one.
        if self.entries.get(self.last) == Some(&entry) {
            return Some(self.last);
        }
        // Each word times its own constant, so that they multiply side by side.
        let hash = entry
            .iter()
            .enumerate()
            .fold(0u32, |hash, (i, &word)| {
                let by = [1, 0x85EB_CA6B_u32, 0xC2B2_AE35][i % 3].rotate_left(5 * (i / 3) as u32);
                hash ^ word.wrapping_mul(by)
            })
            .wrapping_mul(0x9E37_79B9);
        let mut at = (hash >> (32 - N.trailing_zeros())) as usize;
        loop {
            match self.table[at] {
                0 => {
                    if self.entries.len() == limit {
                        return None;
                    }
                    self.entries.push(entry);
                    self.table[at] = self.entries.len() as u16;
                    self.used.push(at as u16);
                    self.last = self.entries.len() - 1;
                    return Some(self.last);
                }
                i if self.entries[i as usize - 1] == entry => {
                    self.last = i as usize - 1;
                    return Some(self.last);
                }
                _ => at = (at + 1) & (N - 1),
            }
        }
    }
}

/// A mesh worker's buffers for `narrow`, kept between meshes.
struct Scratch {
    /// Tint with alpha, UV word, layer, and with sources the state and cell flags.
    materials: Palette<5, { 2 * MATERIALS }>,
    /// Grey levels and, with sources, the corners' alphas.
    grays: Palette<2, { 2 * GRAYS }>,
    /// Box materials, separate so they never displace a cube face's entries.
    boxes: Palette<4, { 2 * MATERIALS }>,
    /// A cube's material index over its grey index, a box index or `INDIRECT_PICK`.
    picks: Vec<u32>,
    /// The indirect quads' 24-byte records, in mesh order.
    wide: Vec<[u32; 6]>,
}

const INDIRECT_PICK: u32 = u32::MAX;
const BOX_PICK: u32 = 1 << 31;

thread_local! {
    static SCRATCH: RefCell<Scratch> = const {
        RefCell::new(Scratch {
            materials: Palette::new(),
            grays: Palette::new(),
            boxes: Palette::new(),
            picks: Vec::new(),
            wide: Vec::new(),
        })
    };
}

/// Whether a 24-byte record is a cube face a narrow one holds: without sources, one with
/// no alpha codes.
#[inline]
fn is_cube(w: &[u32; 6], sourced: bool) -> bool {
    w[5] & (FULL | RECT) == 0 && (sourced || w[3] >> 28 == 0 && w[4] >> 24 == 0)
}

/// A cube face record's four corner alphas in one word: corner 0's byte, then, from the
/// top, the other corners' codes where a record's words 3 and 4 have them.
#[inline]
fn alpha_word(w: &[u32; 6]) -> u32 {
    w[0] >> 24 | (w[3] & 0xF000_0000) | (w[4] & 0xFF00_0000) >> 4
}

/// Rewrites `layout`, the 24-byte compact layout of `quads` quads (`packed::layout`), as the
/// narrow one, in place. `sources`: each quad's, for the records to carry, or none. Leaves
/// `layout` and replies `false` where it cannot, or with no sources where it would be no
/// smaller: with them the wide form would need 8 bytes a slot beside it.
pub fn narrow(layout: &mut Vec<[u32; 6]>, quads: usize, sources: &[TerrainSource]) -> bool {
    if quads == 0 || layout.len() < quads || !(sources.is_empty() || sources.len() == quads) {
        return false;
    }
    SCRATCH.with_borrow_mut(|scratch| narrow_with(layout, quads, sources, scratch))
}

/// Four narrow records share two slots in the look buffer. One holds four 16-bit
/// distances, the other one entry of the palette of exact `QuadLook`s. Distances count
/// pairs of slots relative to the pair holding them, biased by 32768, so a page move or
/// the displacement grid's copy need no fixup. The range starts on an even slot. Where
/// the palette doesn't fit, leave the 24-byte layout and its one look per slot intact.
pub(crate) fn with_looks(
    layout: &mut Vec<[u32; 6]>,
    quads: usize,
    looks: &[QuadLook],
    out: &mut Vec<QuadLook>,
) -> bool {
    out.clear();
    if quads == 0 || quads > 2 * MAX_RECORD_SLOTS || quads > layout.len() || looks.len() != quads {
        return false;
    }
    SCRATCH.with_borrow_mut(|scratch| {
        // Reuse the two-word palette before `narrow_with` fills it with grey levels.
        let palette = &mut scratch.grays;
        palette.clear();
        let pairs = quads.div_ceil(4);
        out.resize(2 * pairs, QuadLook::default());
        for (q, look) in looks.iter().enumerate() {
            let Some(index) = palette.index(look.0, pairs) else {
                out.clear();
                return false;
            };
            let pair = q / 4;
            let distance = (32768 + index - pair) as u32;
            out[2 * pair].0[(q / 2) & 1] |= distance << (16 * (q & 1));
        }
        for (index, &entry) in palette.entries().iter().enumerate() {
            out[2 * index + 1] = QuadLook(entry);
        }
        if !narrow_with(layout, quads, &[], scratch) {
            out.clear();
            return false;
        }
        out.resize(layout.len(), QuadLook::default());
        true
    })
}

fn narrow_with(
    layout: &mut Vec<[u32; 6]>,
    quads: usize,
    sources: &[TerrainSource],
    scratch: &mut Scratch,
) -> bool {
    let Scratch {
        materials,
        grays,
        boxes,
        picks,
        wide: indirect,
    } = scratch;
    materials.clear();
    grays.clear();
    boxes.clear();
    picks.clear();
    indirect.clear();
    let sourced = !sources.is_empty();
    // A material's words in the palette, the indices of its records between them, and a
    // grey entry's words.
    let (stride, step, gray_words) = if sourced { (6, 2, 2) } else { (3, 1, 1) };
    for (i, w) in layout[..quads].iter().enumerate() {
        let source = sources.get(i).copied().unwrap_or_default();
        // A face's place stands for its source's cell. `layout` stays as it is until
        // nothing can reject it, so this only asks.
        let pick = if is_cube(w, sourced) && (!sourced || own_face(&mut { *w }, source.cell)) {
            // With sources the alpha is the grey entry's.
            let (tint, alpha) = if sourced {
                (w[0] & 0x00FF_FFFF, alpha_word(w))
            } else {
                (w[0], 0)
            };
            let entry = [tint, w[2], w[3] & 0xFFFF, source.state, source.cell >> 12];
            materials.index(entry, MATERIALS / step).and_then(|m| {
                let g = grays.index([w[1], alpha], GRAYS / gray_words)?;
                Some(((m * step) << 16 | (g * gray_words)) as u32)
            })
        } else if !sourced && w[5] & (FULL | BOX) == FULL | BOX {
            boxes
                .index([w[0], w[1], w[2], w[3] & 0xFFFF], MATERIALS)
                .map(|b| BOX_PICK | b as u32)
        } else {
            None
        };
        if pick.is_none() {
            indirect.push(*w);
        }
        picks.push(pick.unwrap_or(INDIRECT_PICK));
    }
    // Where the wide layout's vertices and box slots start, after its records' padding.
    let tail = quads.next_multiple_of(4).min(layout.len());
    let records = quads.div_ceil(2);
    let base = (records * 6 + stride * materials.entries.len())
        .div_ceil(6)
        .next_multiple_of(4);
    let box_base = (base + (gray_words * grays.entries.len()).div_ceil(6)).next_multiple_of(4);
    // A four-word material takes at most one of the six-word records it replaces.
    let wide = box_base + (4 * boxes.entries.len()).div_ceil(6);
    let moved = (wide + indirect.len()).next_multiple_of(4);
    let len = moved + (layout.len() - tail);
    if (!sourced && len >= layout.len()) || base / 4 >= DISTANCES {
        return false;
    }
    // A box here counts its 16-bit distance from the narrow record itself.
    if !boxes.entries.is_empty() && len > 1 << 16 {
        return false;
    }
    // Indirect records first, their distances counted from where they go.
    let quads_of = picks.iter().enumerate().filter(|p| *p.1 == INDIRECT_PICK);
    for (next, ((i, _), w)) in quads_of.zip(indirect.iter_mut()).enumerate() {
        if w[5] & FULL != 0 {
            // Its distance to its vertices or second slot.
            let boxed = w[5] & BOX != 0;
            let distance = if boxed { w[5] & 0xFFFF } else { w[0] };
            let to = moved + (i + distance as usize - tail) - (wide + next);
            if boxed {
                if to > 0xFFFF {
                    return false;
                }
                w[5] = w[5] & !0xFFFF | to as u32;
            } else {
                w[0] = to as u32;
            }
        }
    }
    // Only sources can make it longer: the vertices then move up, clear of all written below.
    let old = layout.len();
    if len > old {
        layout.resize(len, [0; 6]);
        layout.copy_within(tail..old, moved);
    }
    // Forwards: record `i` is written at or before where it was read.
    let words: &mut [u32] = bytemuck::cast_slice_mut(layout);
    let mut next = wide;
    for (i, &pick) in picks.iter().enumerate() {
        let slot = i / 2;
        let record = if pick == INDIRECT_PICK {
            next += 1;
            let source = sources.get(i).copied().unwrap_or_default();
            [
                (next - 1 - slot) as u32,
                source.state,
                source.cell | INDIRECT,
            ]
        } else if pick & BOX_PICK != 0 {
            let [w3, w4, w5] = [words[6 * i + 3], words[6 * i + 4], words[6 * i + 5]];
            let ends = moved + (i + (w5 & 0xFFFF) as usize - tail) - slot;
            let material = 3 * (box_base - slot) + 2 * (pick & !BOX_PICK) as usize;
            debug_assert!(material < 1 << 15);
            [
                w5 & !0xFFFF | ends as u32,
                w4,
                INDIRECT | (material as u32) << 16 | w3 >> 16,
            ]
        } else {
            let (m, g) = (pick >> 16, pick & 0xFFFF);
            if sourced {
                let w: &mut [u32; 6] = (&mut words[6 * i..6 * i + 6]).try_into().expect("6 words");
                own_face(w, sources[i].cell);
            }
            let [w3, w4, w5] = [words[6 * i + 3], words[6 * i + 4], words[6 * i + 5]];
            [
                (w3 >> 16 & 0xFFF) | (w4 & 0xFFF) << 12 | m << 24,
                (w4 >> 12 & 0xFFF) | (w5 & 0xFFF) << 12 | (g & 255) << 24,
                (w5 >> 12 & 0x3_FFFF) | (g >> 8) << 18 | (((base - (slot & !3)) / 4) as u32) << 21,
            ]
        };
        words[3 * i..3 * i + 3].copy_from_slice(&record);
    }
    // Everything written from here ends before `moved`, short of `tail`.
    words[3 * quads..6 * moved].fill(0);
    for (m, entry) in materials.entries.iter().enumerate() {
        let at = 6 * base - stride * (m + 1);
        if sourced {
            words[at..at + 3].copy_from_slice(&[entry[3], entry[4], 0]);
        }
        words[at + stride - 3..at + stride].copy_from_slice(&entry[..3]);
    }
    for (g, entry) in grays.entries.iter().enumerate() {
        let at = 6 * base + gray_words * g;
        words[at..at + gray_words].copy_from_slice(&entry[..gray_words]);
    }
    let box_words: &[u32] = bytemuck::cast_slice(&boxes.entries);
    words[6 * box_base..6 * box_base + box_words.len()].copy_from_slice(box_words);
    layout[wide..wide + indirect.len()].copy_from_slice(indirect);
    if len <= old {
        layout.copy_within(tail..old, moved);
        layout.truncate(len);
    }
    true
}

/// The 24-byte record of quad `q` of a narrow layout, and the slot its distances count from,
/// as terrain.wgsl's `narrow_record` reads them, or with `sourced` as the pack's decoder.
pub fn wide_record(layout: &[[u32; 6]], q: usize, sourced: bool) -> ([u32; 6], usize) {
    let words: &[u32] = bytemuck::cast_slice(layout);
    let [w0, w1, w2] = [words[3 * q], words[3 * q + 1], words[3 * q + 2]];
    let slot = q / 2;
    if w2 & INDIRECT != 0 {
        if w0 & FULL != 0 {
            let at = 6 * slot + 2 * (w2 >> 16 & 0x7FFF) as usize;
            let record = [
                words[at],
                words[at + 1],
                words[at + 2],
                words[at + 3] | w2 << 16,
                w1,
                w0,
            ];
            return (record, slot);
        }
        let at = slot + w0 as usize;
        return (layout[at], at);
    }
    let base = 6 * ((slot & !3) + 4 * (w2 >> 21 & 0x3FF) as usize);
    let material = base - 3 * ((w0 >> 24) as usize + 1);
    let gray = base + (w1 >> 24 | (w2 >> 18 & 7) << 8) as usize;
    let alpha = if sourced { words[gray + 1] } else { 0 };
    let record = [
        words[material] | alpha << 24,
        words[gray],
        words[material + 1],
        words[material + 2] | (w0 & 0xFFF) << 16 | (alpha & 0xF000_0000),
        (w0 >> 12 & 0xFFF) | (w1 & 0xFFF) << 12 | (alpha & 0x0FF0_0000) << 4,
        (w1 >> 12 & 0xFFF) | (w2 & 0x3_FFFF) << 12,
    ];
    (record, slot)
}

#[cfg(test)]
mod tests {
    use super::super::TerrainVertex;
    use super::super::packed::{box_vertex, layout, packed_vertex};
    use super::*;

    /// The top face of a block, lit and shaded unevenly.
    fn face(n: u32) -> [TerrainVertex; 4] {
        let at = [n % 16, n / 16 % 16, n / 256 % 16].map(|c| c as f32);
        let corner = |i: usize, dx: f32, dz: f32| {
            let g = 255 - 10 * ((n % 5) + i as u32);
            TerrainVertex {
                pos: [at[0] + dx, at[1] + 1.0, at[2] + dz],
                uv: [(dx as u16 * 32) << 10, (dz as u16 * 32) << 10],
                layer: (n % 7) as u16,
                light: ((n % 60) as u16) << 2 | (i as u16) << 10,
                color: g | g << 8 | g << 16 | 0xFF00_0000,
            }
        };
        [
            corner(0, 0.0, 0.0),
            corner(1, 0.0, 1.0),
            corner(2, 1.0, 1.0),
            corner(3, 1.0, 0.0),
        ]
    }

    #[test]
    fn too_many_distinct_looks_leave_the_compact_layout_intact() {
        let solid: Vec<_> = (0..64).flat_map(face).collect();
        let expected = layout(&solid, &[super::super::packed::WHITE; 64]);
        let looks: Vec<_> = (0..64).map(|q| QuadLook([0x05ff_ffff, q])).collect();
        let mut records = expected.clone();
        let mut encoded = vec![QuadLook::default(); 8];
        assert!(!with_looks(&mut records, 64, &looks, &mut encoded));
        assert!(encoded.is_empty());
        assert_eq!(records, expected);
    }

    #[test]
    fn narrow_layouts_give_back_every_vertex() {
        let mut solid: Vec<TerrainVertex> = (0..201).flat_map(face).collect();
        // A box quad off the block grid, and a quad no record holds.
        let mut boxed = face(3);
        boxed.iter_mut().for_each(|v| v.pos[0] += 0.01);
        let mut full = face(4);
        full[2].pos[1] += 0.3;
        full[2].pos[0] += 0.2;
        solid[4..8].copy_from_slice(&boxed);
        solid[400..404].copy_from_slice(&full);
        let quads = solid.len() / 4;
        let mut records = layout(&solid, &vec![super::super::packed::WHITE; quads]);
        let wide_len = records.len();
        assert!(narrow(&mut records, quads, &[]));
        assert!(records.len() < wide_len * 2 / 3, "{}", records.len());
        for (q, quad) in solid.as_chunks::<4>().0.iter().enumerate() {
            let (words, at) = wide_record(&records, q, false);
            for (corner, want) in quad.iter().enumerate() {
                let got = if words[5] & FULL == 0 {
                    packed_vertex(&words, corner)
                } else if words[5] & BOX != 0 {
                    box_vertex(&words, &records[at + (words[5] & 0xFFFF) as usize], corner)
                } else {
                    bytemuck::cast(records[at + words[0] as usize + corner])
                };
                assert_eq!(
                    bytemuck::bytes_of(&got),
                    bytemuck::bytes_of(want),
                    "quad {q} corner {corner}"
                );
            }
        }
    }

    #[test]
    fn boxes_shrink_without_losing_corner_shading_or_overflow_materials() {
        // Repeated box materials, then more distinct layers than the palette holds.
        let solid: Vec<_> = (0..812)
            .flat_map(|n| {
                let mut quad = face(n);
                for v in &mut quad {
                    v.pos[0] += 0.01;
                    if n >= 512 {
                        v.layer = 0x8000 | n as u16;
                        v.color = 0xFF48_AAC3;
                    }
                }
                quad
            })
            .collect();
        let quads = solid.len() / 4;
        let mut records = layout(&solid, &vec![super::super::packed::WHITE; quads]);
        let wide_len = records.len();
        assert!(narrow(&mut records, quads, &[]));
        assert!(records.len() < wide_len);
        for (q, quad) in solid.as_chunks::<4>().0.iter().enumerate() {
            let (words, at) = wide_record(&records, q, false);
            let ends = &records[at + (words[5] & 0xFFFF) as usize];
            for (corner, want) in quad.iter().enumerate() {
                let got = box_vertex(&words, ends, corner);
                assert_eq!(bytemuck::bytes_of(&got), bytemuck::bytes_of(want));
            }
        }
    }

    /// Quads no narrow record fits, with sources: faces whose source's cell is not their
    /// block, and a quad kept as vertices. The range grows by their records, what follows
    /// them moves up whole, and each record carries its quad's source.
    #[test]
    fn a_layout_longer_with_sources_moves_its_vertices_whole() {
        let mut solid: Vec<TerrainVertex> = (0..4).flat_map(face).collect();
        solid[14].pos[1] += 0.3;
        solid[14].pos[0] += 0.2;
        let sources: Vec<_> = (0..4)
            .map(|q| TerrainSource::new(70_000 + q, [q as i32, 5, 0], 3, true))
            .collect();
        let mut records = layout(&solid, &[super::super::packed::WHITE; 4]);
        let wide_len = records.len();
        assert!(narrow(&mut records, 4, &sources));
        assert!(records.len() > wide_len);
        let words: &[u32] = bytemuck::cast_slice(&records);
        for (q, quad) in solid.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(words[3 * q + 1], sources[q].state);
            assert_eq!(words[3 * q + 2], sources[q].cell | INDIRECT);
            let (record, at) = wide_record(&records, q, true);
            for (corner, want) in quad.iter().enumerate() {
                let got = if record[5] & FULL == 0 {
                    packed_vertex(&record, corner)
                } else {
                    bytemuck::cast(records[at + record[0] as usize + corner])
                };
                assert_eq!(bytemuck::bytes_of(&got), bytemuck::bytes_of(want));
            }
        }
    }
    /// With sources, a face on either side of its own block stays a 12-byte record, as does
    /// one whose corners have their own alpha (`separateAo`).
    #[test]
    fn faces_on_their_blocks_high_side_keep_narrow_records() {
        let mut solid: Vec<TerrainVertex> = (0..64).flat_map(face).collect();
        for (i, v) in solid.iter_mut().enumerate() {
            v.color = v.color & 0x00FF_FFFF | (51 * ((i as u32 / 4 + i as u32 % 4) % 5 + 1)) << 24;
        }
        let quads = solid.len() / 4;
        // `face(n)` is the top of the block at `n`'s place.
        let sources: Vec<_> = (0..quads as i32)
            .map(|n| TerrainSource::new(1, [n % 16, n / 16 % 16, 0], 0, false))
            .collect();
        let mut records = layout(&solid, &vec![super::super::packed::WHITE; quads]);
        assert!(narrow(&mut records, quads, &sources));
        for (q, quad) in solid.as_chunks::<4>().0.iter().enumerate() {
            let words: &[u32] = bytemuck::cast_slice(&records);
            assert_eq!(words[3 * q + 2] & INDIRECT, 0, "quad {q}");
            let (record, _) = wide_record(&records, q, true);
            assert_eq!(record[5] >> 12 & 0xFFF, sources[q].cell & 0xFFF);
            for (corner, want) in quad.iter().enumerate() {
                let got = packed_vertex(&record, corner);
                assert_eq!(bytemuck::bytes_of(&got), bytemuck::bytes_of(want));
            }
        }
    }
}
