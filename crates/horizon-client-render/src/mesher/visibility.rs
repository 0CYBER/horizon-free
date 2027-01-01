// Section visibility-graph flood fill and packed bitmask row helpers.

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
        // Only a component reaching the section boundary contributes face pairs.
        // Leave its interior cells available for the flood fill, but never seed
        // a component from an interior cell alone.
        let (y, z) = (start >> 4, start & 15);
        let face_cells = if y == 0 || y == 15 || z == 0 || z == 15 {
            u16::MAX
        } else {
            0x8001
        };
        while unvisited[start] & face_cells != 0 {
            let candidates = unvisited[start] & face_cells;
            let seed = candidates & candidates.wrapping_neg();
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
