// Padded 20x20x20 section block/light buffer, block offset jitter, and reusable mesh scratch.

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
