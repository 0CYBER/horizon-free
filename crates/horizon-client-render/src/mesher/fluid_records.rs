//! Translucent quads (water, stained glass, ice) as 8-byte records that the vertex shader
//! reads from the arena page (terrain.wgsl's `record_corner`), instead of four 24-byte
//! vertices. Used while the solid quads are narrow (`narrow`).
//!
//! A record is one `vec2` of the page, three to an arena slot, in mesh order, so the sorted
//! quad indices name it as they named its vertices. A quad gets one when its corners share
//! their colour, light and layer, as fluid faces do:
//!
//! - word 0: the block the quad starts in (x, y, z, 4 bits each), its light (sky and block
//!   light over 4, 6 bits each) and its material's index;
//! - word 1: its shape's index, the palettes' distance, and `INDIRECT`.
//!
//! An indirect record's word 0 is instead the slots from its own to the quad's four vertices.
//!
//! The palettes' base slot is the record's slot rounded down to 4, plus 4 times the distance.
//! Materials (colour, layer: one `vec2`) go down from it. Shapes go up from it: four
//! corners, each its position from the block and its UV (two `vec2`s), so that a surface of
//! still water has one shape.
//!
//! For a shader pack, the block is the quad's owning cell. Before the shapes, starting at
//! the palettes' base, one `vec2` per material holds the source state and the cell's flags,
//! then one per indirect record holds its whole source. An indirect record's word 1 gives
//! the distance in `vec2`s from the record to its source. Shape indices skip these entries
//! so terrain.wgsl can still draw the same page without reading sources.
use super::narrow::Palette;
use super::{TerrainSource, TerrainVertex};
use std::cell::RefCell;

/// Word 1's bit of a record that points at four vertices.
pub const INDIRECT: u32 = 1 << 31;
/// The draws' base vertex of a mesh's translucent records: `RECORD_BASE + 4 * r + corner` is
/// a corner of the quad whose record is the page's `r`th `vec2`.
pub const RECORD_BASE: u32 = 3 << 29;
const MATERIALS: usize = 1 << 8;
const SHAPES: usize = 1 << 12;
const DISTANCES: usize = 1 << 12;
/// Words of a shape: x, y, z and UV of each corner.
const SHAPE: usize = 16;

/// A mesh worker's buffers for `pack`, kept between meshes.
struct Scratch {
    materials: Palette<4, { 2 * MATERIALS }>,
    shapes: Palette<SHAPE, { 2 * SHAPES }>,
    /// Each quad's record words, its distance not yet known.
    records: Vec<[u32; 2]>,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = const {
        RefCell::new(Scratch {
            materials: Palette::new(),
            shapes: Palette::new(),
            records: Vec::new(),
        })
    };
}

/// Writes the records of `vertices`' quads into `out`, or nothing where that would be no
/// smaller than the vertices.
pub fn pack(vertices: &[TerrainVertex], out: &mut Vec<[u32; 6]>) {
    pack_sourced(vertices, &[], out);
}

/// As `pack`, with each quad's source where the mesher supplied them.
pub(crate) fn pack_sourced(
    vertices: &[TerrainVertex],
    sources: &[TerrainSource],
    out: &mut Vec<[u32; 6]>,
) {
    out.clear();
    if !vertices.is_empty() && (sources.is_empty() || sources.len() == vertices.len() / 4) {
        SCRATCH.with_borrow_mut(|scratch| pack_with(vertices, sources, out, scratch));
    }
}

/// A quad's block, light and shape, where one record holds it.
#[inline]
fn record(quad: &[TerrainVertex; 4], source: Option<TerrainSource>) -> Option<(u32, [u32; SHAPE])> {
    let [a, b, c, d] = quad;
    let same = |v: &TerrainVertex| v.color == a.color && v.light == a.light && v.layer == a.layer;
    let light = u32::from(a.light);
    if !(same(b) && same(c) && same(d)) || light & 0x0303 != 0 {
        return None;
    }
    // A face on a block boundary need not belong to its least corner's block.
    let block: [u32; 3] = match source {
        Some(source) => std::array::from_fn(|i| source.cell >> (4 * i) & 15),
        None => std::array::from_fn(|i| {
            (a.pos[i].min(b.pos[i]).min(c.pos[i]).min(d.pos[i]) as u32).min(15)
        }),
    };
    let mut shape = [0; SHAPE];
    for (to, v) in shape.as_chunks_mut::<4>().0.iter_mut().zip(quad) {
        for axis in 0..3 {
            let from = v.pos[axis] - block[axis] as f32;
            // The shader adds the block back: only where that is the position, bit for bit.
            if (block[axis] as f32 + from).to_bits() != v.pos[axis].to_bits() {
                return None;
            }
            to[axis] = from.to_bits();
        }
        to[3] = u32::from(v.uv[0]) | u32::from(v.uv[1]) << 16;
    }
    let light = ((light & 0xFF) >> 2) | ((light >> 10) << 6);
    Some((
        block[0] | block[1] << 4 | block[2] << 8 | light << 12,
        shape,
    ))
}

fn pack_with(
    vertices: &[TerrainVertex],
    sources: &[TerrainSource],
    out: &mut Vec<[u32; 6]>,
    scratch: &mut Scratch,
) {
    let Scratch {
        materials,
        shapes,
        records,
    } = scratch;
    materials.clear();
    shapes.clear();
    records.clear();
    let quads = vertices.as_chunks::<4>().0;
    let mut indirect = 0usize;
    for (i, quad) in quads.iter().enumerate() {
        let source = sources.get(i).copied();
        let held = record(quad, source).and_then(|(word, shape)| {
            let source = source.unwrap_or_default();
            let material = [
                quad[0].color,
                u32::from(quad[0].layer),
                source.state,
                source.cell & !0xFFF,
            ];
            let m = materials.index(material, MATERIALS)?;
            let s = shapes.index(shape, SHAPES)?;
            Some([word | (m as u32) << 24, s as u32])
        });
        indirect += usize::from(held.is_none());
        records.push(held.unwrap_or([0, INDIRECT]));
    }
    let base =
        (quads.len().div_ceil(3) + materials.entries().len().div_ceil(3)).next_multiple_of(4);
    let first_shape = if sources.is_empty() {
        0
    } else {
        (2 * (materials.entries().len() + indirect)).div_ceil(SHAPE)
    };
    let shape_count = first_shape + shapes.entries().len();
    let full = (base + (shape_count * SHAPE).div_ceil(6)).next_multiple_of(4);
    let len = full + 4 * indirect;
    if len >= vertices.len() || base / 4 >= DISTANCES || shape_count > SHAPES {
        return;
    }
    out.resize(len, [0; 6]);
    let words: &mut [u32] = bytemuck::cast_slice_mut(out);
    let mut next = full;
    let mut next_source = 3 * base + materials.entries().len();
    for (i, (record, quad)) in records.iter().zip(quads).enumerate() {
        let slot = i / 3;
        let record = if record[1] == INDIRECT {
            words[6 * next..6 * (next + 4)].copy_from_slice(bytemuck::cast_slice(quad));
            next += 4;
            let mut distance = 0;
            if let Some(source) = sources.get(i) {
                words[2 * next_source..2 * next_source + 2]
                    .copy_from_slice(&[source.state, source.cell]);
                distance = (next_source - i) as u32;
                next_source += 1;
            }
            [(next - 4 - slot) as u32, INDIRECT | distance]
        } else {
            [
                record[0],
                (record[1] + first_shape as u32) | (((base - (slot & !3)) / 4) as u32) << 12,
            ]
        };
        words[2 * i..2 * i + 2].copy_from_slice(&record);
    }
    for (m, entry) in materials.entries().iter().enumerate() {
        let at = 6 * base - 2 * (m + 1);
        words[at..at + 2].copy_from_slice(&entry[..2]);
        if !sources.is_empty() {
            let at = 6 * base + 2 * m;
            words[at..at + 2].copy_from_slice(&entry[2..]);
        }
    }
    for (s, entry) in shapes.entries().iter().enumerate() {
        let at = 6 * base + SHAPE * (first_shape + s);
        words[at..at + SHAPE].copy_from_slice(entry);
    }
}

/// Corner `corner` of the `r`th record of a range, as terrain.wgsl's `record_corner` reads it.
#[cfg(test)]
fn vertex(layout: &[[u32; 6]], r: usize, corner: usize) -> TerrainVertex {
    let words: &[u32] = bytemuck::cast_slice(layout);
    let [a, b] = [words[2 * r], words[2 * r + 1]];
    let slot = r / 3;
    if b & INDIRECT != 0 {
        return bytemuck::cast(layout[slot + a as usize + corner]);
    }
    let base = 6 * ((slot & !3) + 4 * (b >> 12 & 0xFFF) as usize);
    let material = base - 2 * ((a >> 24) as usize + 1);
    let at = base + SHAPE * (b & 0xFFF) as usize + 4 * corner;
    let light = a >> 12 & 0xFFF;
    TerrainVertex {
        pos: std::array::from_fn(|i| (a >> (4 * i) & 15) as f32 + f32::from_bits(words[at + i])),
        uv: [words[at + 3] as u16, (words[at + 3] >> 16) as u16],
        layer: words[material + 1] as u16,
        light: ((light & 63) << 2 | (light >> 6 & 63) << 10) as u16,
        color: words[material],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A still water surface's quad in block (`x`, `y`, `z`), its underside with `back`.
    fn surface([x, y, z]: [u32; 3], back: bool) -> [TerrainVertex; 4] {
        let corner = |dx: u16, dz: u16| TerrainVertex {
            pos: [
                x as f32 + f32::from(dx),
                y as f32 + 0.888_888_9 - 0.001,
                z as f32 + f32::from(dz),
            ],
            uv: [dx * 16384, dz * 16384],
            layer: 3,
            light: 0xF0 | 0x20 << 8,
            color: 0xB4E4_763F,
        };
        let [a, b, c, d] = [corner(0, 0), corner(0, 1), corner(1, 1), corner(1, 0)];
        if back { [a, d, c, b] } else { [a, b, c, d] }
    }

    #[test]
    fn records_give_back_every_vertex() {
        let mut vertices: Vec<TerrainVertex> = (0..100)
            .flat_map(|n| surface([n % 16, 14, n / 16], n % 3 == 0))
            .collect();
        // A face on the section's far side, and a quad with its own corner colours.
        vertices.extend(surface([16, 15, 16], false));
        let mut shaded = surface([1, 2, 3], false);
        shaded[2].color = 0xB410_2030;
        vertices[40..44].copy_from_slice(&shaded);
        // A pack can leave its meshes for the game's own terrain shader to draw.
        let sources: Vec<_> = (0..=100)
            .map(|n| TerrainSource::new(73, [n % 16, 14, n / 16], 0, true))
            .collect();
        let mut out = Vec::new();
        for sourced in [false, true] {
            if sourced {
                pack_sourced(&vertices, &sources, &mut out);
            } else {
                pack(&vertices, &mut out);
            }
            assert!(
                !out.is_empty() && out.len() < vertices.len() / 4,
                "{}",
                out.len()
            );
            for (q, quad) in vertices.as_chunks::<4>().0.iter().enumerate() {
                for (corner, want) in quad.iter().enumerate() {
                    assert_eq!(
                        bytemuck::bytes_of(&vertex(&out, q, corner)),
                        bytemuck::bytes_of(want),
                        "sourced={sourced} quad {q} corner {corner}"
                    );
                }
            }
        }
    }
}
