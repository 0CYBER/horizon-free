use super::*;

/// Where a section sits in the region, and its chunk's `dynamic_light` answers.
#[derive(Clone, Copy)]
pub(super) struct At<'a> {
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) z: usize,
    /// The region's width.
    pub(super) w: usize,
    pub(super) dynamic: &'a FxHashMap<u32, u8>,
}
impl At<'_> {
    /// The region index of the section's row `row` (`ly << 4 | lz`), the
    /// start of a run of 16 cells along x.
    #[inline]
    pub(super) fn row(self, row: usize) -> usize {
        (self.y + (row >> 4)) * (self.w * self.w) + (self.z + (row & 15)) * self.w + self.x
    }
    /// What the section's cell `i` (`y << 8 | z << 4 | x`) of packed `info` emits: its state's
    /// light, or a `dynamic_light` state's stored answer (`Chunk::dynamic_emission`).
    #[inline]
    fn emission(self, info: u32, i: usize) -> u8 {
        let own = ((info >> 16) & 15) as u8;
        if info & DYNAMIC == 0 {
            return own;
        }
        let cell = ((self.y >> 4) as u32) << 12 | i as u32;
        self.dynamic.get(&cell).copied().unwrap_or(own)
    }
}

/// Whether the light source at cell `i` of a section (unpacked `info` of all its cells) cannot raise
/// any of its six neighbours, so the flood need not visit it: each one, by its own light alone,
/// already fails the flood's `level > cur + damp`, and the flood only ever raises `cur`. Face shapes
/// can only block more. Brighter light that reaches the source later queues it again at that level.
/// False on the section's faces, where a neighbour is outside `info`.
#[inline]
pub(super) fn is_buried_source(info: &[u32; 4096], i: usize, level: u8) -> bool {
    let inside = |v: usize| (1..15).contains(&v);
    if !(inside(i & 15) && inside((i >> 4) & 15) && inside(i >> 8)) {
        return false;
    }
    let holds = |q: usize| {
        let info = info[q];
        // What a `dynamic_light` neighbour emits is its chunk's to say: count on none.
        let own = if info & DYNAMIC == 0 {
            (info >> 16) & 15
        } else {
            0
        };
        own + (info & 15).max(1) >= u32::from(level)
    };
    // Up first: a lava pool's surface is open there.
    holds(i + 256)
        && holds(i - 256)
        && holds(i - 16)
        && holds(i + 16)
        && holds(i - 1)
        && holds(i + 1)
}

/// Copy one section's block states into the region's `states` as the packed
/// light info `light_chunk` floods over, write the light its cells emit to the
/// block nibble of `light`, seed `buckets` with those that can raise a
/// neighbour ([`is_buried_source`]), and return the section's
/// sky-scan flags (`SECTION_ALL_SKY_TRANSPARENT` / `SECTION_ANY_SHAPED`).
/// The values are mapped to that info in one pass over the section's packed
/// storage into `stage` (index order), then copied a row of 16 along x at a
/// time: the region's rows are wider, so the two cannot be one.
pub(super) fn states_of(
    section: &Section,
    tables: &LightTables,
    at: At,
    states: &mut [u16],
    light: &mut [u8],
    buckets: &mut [Vec<u32>; 14],
    scratch: &mut SectionScratch,
    isa: horizon_simd::Isa,
) -> u8 {
    if section.blocks.bits() == 0 {
        // A section of one state (the caller has skipped the air ones): a row
        // of the region is that state's info.
        let info = tables.info[section.blocks.get(0) as usize];
        let low16 = info as u16;
        let flags = if low16 == 0 {
            horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT
        } else if (low16 & 0xFFF0) != 0 {
            horizon_simd::light::SECTION_ANY_SHAPED
        } else {
            0
        };
        // Without `dynamic_light` every cell emits the state's own light, so
        // a row fills at once instead of asking per cell; a dynamic state's
        // cells can differ, so those still go through `at.emission`.
        let uniform_emission =
            (info > 0xFFFF && info & DYNAMIC == 0).then_some(((info >> 16) & 15) as u8);
        for ly in 0..16 {
            let mut p = at.row(ly << 4);
            let y = at.y + ly;
            for lz in 0..16 {
                let z = at.z + lz;
                states[p..p + 16].fill(low16);
                if let Some(em) = uniform_emission {
                    light[p..p + 16].fill(em);
                    if em > 1 {
                        // Cells inside the section have only equal sources around them, and
                        // raise none: a row away from its faces seeds just its two ends.
                        let inner = (1..15).contains(&ly) && (1..15).contains(&lz);
                        for x in (0..16).step_by(if inner { 15 } else { 1 }) {
                            buckets[(em - 2) as usize].push(pack_pos(at.x + x, y, z));
                        }
                    }
                } else if info > 0xFFFF {
                    for x in 0..16 {
                        let em = at.emission(info, ly << 8 | lz << 4 | x).min(15);
                        light[p + x] = em;
                        if em > 1 {
                            buckets[(em - 2) as usize].push(pack_pos(at.x + x, y, z));
                        }
                    }
                }
                p += at.w;
            }
        }
        return flags;
    }
    // The info of the ids the section stores: a list palette's ids are mapped
    // once, a global palette's are state ids, which `tables.info` holds. Only
    // a section whose palette emits light (an info's high bits, `dynamic_light`
    // states included) needs the emission of each cell; non-emitting list-palette
    // sections unpack directly into `u16` via `unpack_ids_mapped_u16`.
    let (emits, flags, list_palette) = match section.blocks.palette() {
        Some(list) => {
            // One pass over the palette fills the `u16` map (used by the common
            // non-emitting path), the emits flag, and the per-section sky-scan
            // flags (`all_sky_transparent` and `any_shaped`).
            scratch.info16.clear();
            scratch.info16.resize(list.len(), 0);
            let mut emits = false;
            let mut low16_or = 0u16;
            for (info16, &id) in scratch.info16.iter_mut().zip(list.iter()) {
                let cell_info = tables.info[id as usize];
                let low16 = cell_info as u16;
                *info16 = low16;
                emits |= cell_info > 0xFFFF;
                low16_or |= low16;
            }
            let flags = if low16_or == 0 {
                horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT
            } else if (low16_or & 0xFFF0) != 0 {
                horizon_simd::light::SECTION_ANY_SHAPED
            } else {
                0
            };
            (emits, flags, Some(list))
        }
        None => (true, horizon_simd::light::SECTION_ANY_SHAPED, None),
    };
    if emits {
        let info = match list_palette {
            Some(list) => {
                scratch.info.clear();
                scratch.info.resize(list.len(), 0);
                for (info32, &id) in scratch.info.iter_mut().zip(list.iter()) {
                    *info32 = tables.info[id as usize];
                }
                &scratch.info[..]
            }
            None => &tables.info[..],
        };
        section
            .blocks
            .unpack_ids_mapped_u32(&mut scratch.stage32[..], info);
        let any_emit = horizon_simd::light::scatter_narrow_section_u32_to_u16_with_isa(
            &scratch.stage32,
            states,
            horizon_simd::light::SectionOrigin {
                region_w: at.w,
                x_base: at.x,
                y_base: at.y,
                z_base: at.z,
            },
            &mut scratch.emit_masks,
            isa,
        );
        if any_emit {
            for (row_idx, &mask) in scratch.emit_masks.iter().enumerate() {
                let mut m = mask;
                if m == 0 {
                    continue;
                }
                let ly = row_idx >> 4;
                let lz = row_idx & 15;
                let p = at.row(row_idx);
                let y = at.y + ly;
                let z = at.z + lz;
                let base_i = row_idx << 4;
                while m != 0 {
                    let x = m.trailing_zeros() as usize;
                    let cell_info = scratch.stage32[base_i + x];
                    let em = at.emission(cell_info, base_i + x).min(15);
                    light[p + x] = em;
                    if em > 1 && !is_buried_source(&scratch.stage32, base_i + x, em) {
                        buckets[(em - 2) as usize].push(pack_pos(at.x + x, y, z));
                    }
                    m &= m - 1;
                }
            }
        }
        return flags;
    }
    if flags == horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT {
        // Every entry in this non-emitting palette has zero dampening and empty
        // occlusion faces (e.g. air + grass/flowers): skip unpacking completely.
        for ly in 0..16 {
            let mut p = at.row(ly << 4);
            for _ in 0..16 {
                states[p..p + 16].fill(0);
                p += at.w;
            }
        }
        return flags;
    }
    let stage16 = &mut bytemuck::cast_slice_mut::<u32, u16>(&mut scratch.stage32[..])[..4096];
    section
        .blocks
        .unpack_ids_mapped_u16(stage16, &scratch.info16);
    for ly in 0..16 {
        let mut p = at.row(ly << 4);
        let (rows, _) = stage16[(ly << 8)..(ly << 8) + 256].as_chunks::<16>();
        for row in rows {
            states[p..p + 16].copy_from_slice(row);
            p += at.w;
        }
    }
    flags
}

/// `region[dz][dx]` holds the chunks around the centre (index 1,1).
/// `sky` is false in dimensions without skylight (the Nether).
pub fn light_chunk(
    region: &[[Option<&Chunk>; 3]; 3],
    tables: &LightTables,
    sky_light: bool,
) -> Vec<Light> {
    with_scratch(|scratch| {
        light_chunk_with_scratch(
            region,
            tables,
            sky_light,
            scratch,
            horizon_simd::Isa::detect(),
        )
    })
}

pub(crate) fn light_chunk_with_scratch(
    region: &[[Option<&Chunk>; 3]; 3],
    tables: &LightTables,
    sky_light: bool,
    scratch: &mut LightScratch,
    isa: horizon_simd::Isa,
) -> Vec<Light> {
    let [lit] = light_chunks_with_scratch(region, tables, sky_light, scratch, isa);
    lit
}

/// The light of the `CHUNKS` inner chunks of `region`, row by row: all of its `N` by `N` but the
/// outermost ring. A larger square reads and floods the ground its chunks share once.
pub(crate) fn light_chunks_with_scratch<const N: usize, const CHUNKS: usize>(
    region: &[[Option<&Chunk>; N]; N],
    tables: &LightTables,
    sky_light: bool,
    scratch: &mut LightScratch,
    isa: horizon_simd::Isa,
) -> [Vec<Light>; CHUNKS] {
    const {
        // Positions are packed with six bits along x and z.
        assert!(N >= 3 && N * 16 <= 64 && (N - 2) * (N - 2) == CHUNKS);
    }
    let w = N * 16;
    let sections = region[1][1].expect("centre chunk").sections.len();
    // Highest occupied section per chunk bounds both block unpack and sky raycast.
    let mut chunk_top = [[0usize; N]; N];
    let mut top_section = 0;
    let mut all_present = true;
    for (dz, row) in region.iter().enumerate() {
        for (dx, chunk) in row.iter().enumerate() {
            let Some(chunk) = chunk else {
                all_present = false;
                continue;
            };
            let mut ct = 0;
            for (i, s) in chunk.sections.iter().enumerate().rev() {
                if !s.is_uniform(0) {
                    ct = i + 1;
                    break;
                }
            }
            chunk_top[dz][dx] = ct;
            top_section = top_section.max(ct);
        }
    }
    // One extra section above the highest occupied one: block light rises
    // up to 14 blocks into it (sky light there is always 15).
    let h = ((top_section + 1) * 16).min(sections * 16);
    let total = w * w * h;
    debug_assert!(h <= (1 << (DIR_SHIFT - Y_SHIFT)));

    // Heights vary by whole sections. Growing geometrically for one taller
    // neighbour can leave nearly twice the region in every pooled scratch.
    // `states_of` below writes every cell of the sections it visits, and the
    // ranges it skips (above a chunk's top section, a missing chunk's
    // columns, uniform-air sections) are cleared explicitly there, so the
    // pooled states are not cleared whole: growing only zeroes the new tail.
    if scratch.states.capacity() < total {
        scratch.states.reserve_exact(total - scratch.states.len());
    }
    scratch.states.resize(total, 0);
    scratch.light.clear();
    scratch.light.reserve_exact(total);
    scratch.light.resize(total, 0);
    scratch.section_flags.clear();
    scratch.section_flags.resize(
        N * N * top_section,
        horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT,
    );
    scratch.clear_queues();

    {
        let states = &mut scratch.states[..total];
        let light = &mut scratch.light[..total];
        let buckets = &mut scratch.buckets;
        let section_flags = &mut scratch.section_flags[..N * N * top_section];
        let section_scratch = &mut scratch.section;

        for (dz, row) in region.iter().enumerate() {
            let z_base = dz * 16;
            for (dx, chunk) in row.iter().enumerate() {
                let x_base = dx * 16;
                let chunk_idx = dz * N + dx;
                let ct = chunk_top[dz][dx];
                // Above this chunk's top section (every column of a missing
                // chunk, whose top is 0) nothing visits the cells, so they
                // are cleared here instead of in the pooled states above.
                for y in ct * 16..h {
                    let y_off = y * (w * w);
                    for lz in 0..16 {
                        let row_start = y_off + (z_base + lz) * w + x_base;
                        states[row_start..row_start + 16].fill(0);
                    }
                }
                let Some(chunk) = chunk else { continue };
                let chunk_flags =
                    &mut section_flags[chunk_idx * top_section..(chunk_idx + 1) * top_section];
                for (si, section) in chunk.sections.iter().enumerate().take(ct) {
                    let at = At {
                        x: x_base,
                        y: si * 16,
                        z: z_base,
                        w,
                        dynamic: &chunk.dynamic_emission,
                    };
                    if section.is_uniform(0) {
                        for ly in 0..16 {
                            let mut p = at.row(ly << 4);
                            for _ in 0..16 {
                                states[p..p + 16].fill(0);
                                p += w;
                            }
                        }
                        chunk_flags[si] = horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT;
                        continue;
                    }
                    let flags = states_of(
                        section,
                        tables,
                        at,
                        states,
                        light,
                        buckets,
                        section_scratch,
                        isa,
                    );
                    #[cfg(debug_assertions)]
                    {
                        let mut actual_or = 0u16;
                        for ly in 0..16 {
                            let mut p = at.row(ly << 4);
                            for _ in 0..16 {
                                for &s in &states[p..p + 16] {
                                    actual_or |= s;
                                }
                                p += w;
                            }
                        }
                        if (flags & horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT) != 0 {
                            debug_assert_eq!(actual_or, 0);
                        }
                        if (flags & horizon_simd::light::SECTION_ANY_SHAPED) == 0 {
                            debug_assert_eq!(actual_or & 0xFFF0, 0);
                        }
                    }
                    chunk_flags[si] = flags;
                }
            }
        }
    }

    // Columns of missing neighbour chunks neither hold nor pass light.
    scratch.away.resize(w * w, NO_COLUMN);
    for z in 0..w {
        for x in 0..w {
            scratch.away[z * w + x] = if region[z / 16][x / 16].is_some() {
                steps_to_inner(x, z, w)
            } else {
                NO_COLUMN
            };
        }
    }

    let states = &scratch.states[..total];
    let light = &mut scratch.light[..total];
    let buckets = &mut scratch.buckets;
    let away = &scratch.away[..w * w];
    let block_masks = &tables.block_masks;
    let types = tables.types;

    // 14-bucket descending BFS (levels 15 down to 2): every cell is expanded
    // at most once at its final light level, eliminating FIFO re-visits.
    // Specialized on `SHIFT` (`0` for block light while high nibble is zero,
    // `4` for sky light) so nibble shifts and masks are compile-time constants.
    // Light too weak to still reach the inner chunks (`steps_to_inner`) is not
    // followed, so cells of the outer chunks can end darker than they really are.
    #[inline]
    fn spread_pass<const SHIFT: u32, const N: usize>(
        light: &mut [u8],
        buckets: &mut [Vec<u32>; 14],
        states: &[u16],
        away: &[u8],
        block_masks: &[u8],
        types: usize,
        h: usize,
    ) {
        let w = N * 16;
        for b in (0..14).rev() {
            let level = (b + 2) as u8;
            let min_threshold = level - 1;
            let (lower, rest) = buckets.split_at_mut(b);
            for &entry in &rest[0] {
                let x = (entry & 63) as usize;
                let z = ((entry >> Z_SHIFT) & 63) as usize;
                let y = ((entry >> Y_SHIFT) & Y_MASK) as usize;
                let col = z * w + x;
                let own_away = away[col];
                if level <= own_away {
                    continue;
                }
                let p = y * (w * w) + col;
                if light[p] >> SHIFT != level {
                    continue;
                }
                let from = states[p];
                let from_row = (from >> 4) as usize * types;

                // Neighbours by linear offset; `away` only depends on the
                // column, and the axis bounds rule out wrapping. A neighbour
                // gets `min_threshold` at most, and a missing chunk's columns
                // are further away than any level. Each pushed
                // neighbour clears the reverse direction `d ^ 1` since `p`
                // already holds `level > new_level` and can never be raised.
                macro_rules! step_neighbour {
                    ($d:expr, $q:expr, $away:expr, $next_pos:expr) => {{
                        let next_away = $away;
                        let q = $q;
                        if min_threshold > next_away && light[q] >> SHIFT < min_threshold {
                            let cur = light[q] >> SHIFT;
                            let to = states[q];
                            let damp = (to & 0xF).max(1) as u8;
                            if level > cur + damp {
                                let new_level = level - damp;
                                if (from | to) < 16
                                    || block_masks[from_row + (to >> 4) as usize] & (1 << $d) == 0
                                {
                                    light[q] = if SHIFT == 0 {
                                        new_level
                                    } else {
                                        (light[q] & 0x0F) | (new_level << 4)
                                    };
                                    if new_level > next_away.max(1) {
                                        const NEXT_DIRS: u32 =
                                            (ALL_DIRS & !(1u32 << ($d ^ 1))) << DIR_SHIFT;
                                        lower[(new_level - 2) as usize].push(NEXT_DIRS | $next_pos);
                                    }
                                }
                            }
                        }
                    }};
                }
                if entry & DIR_DOWN_BIT != 0 && y > 0 {
                    step_neighbour!(0, p - w * w, own_away, (entry & POS_MASK) - Y_STEP);
                }
                if entry & DIR_UP_BIT != 0 && y + 1 < h {
                    step_neighbour!(1, p + w * w, own_away, (entry & POS_MASK) + Y_STEP);
                }
                if entry & DIR_NORTH_BIT != 0 && z > 0 {
                    step_neighbour!(2, p - w, away[col - w], (entry & POS_MASK) - Z_STEP);
                }
                if entry & DIR_SOUTH_BIT != 0 && z + 1 < w {
                    step_neighbour!(3, p + w, away[col + w], (entry & POS_MASK) + Z_STEP);
                }
                if entry & DIR_WEST_BIT != 0 && x > 0 {
                    step_neighbour!(4, p - 1, away[col - 1], (entry & POS_MASK) - X_STEP);
                }
                if entry & DIR_EAST_BIT != 0 && x + 1 < w {
                    step_neighbour!(5, p + 1, away[col + 1], (entry & POS_MASK) + X_STEP);
                }
            }
            rest[0].clear();
        }
    }

    // Flood block light while the high nibble is zero. Sky light then
    // reuses the same buckets and preserves the completed low nibble.
    if buckets.iter().any(|b| !b.is_empty()) {
        spread_pass::<0, N>(light, buckets, states, away, block_masks, types, h);
    }

    if sky_light && h > 0 {
        scratch.lowest.resize(w * w, 0);
        let lowest = &mut scratch.lowest[..w * w];
        let section_flags = &scratch.section_flags[..N * N * top_section];
        let down_bit = 1u8 << (Direction::Down as usize);
        let mut max_lowest = 0usize;
        let top_y = (top_section * 16).min(h - 1);
        if all_present {
            horizon_simd::light::or_byte_slice_with_isa(
                &mut light[top_y * (w * w)..h * (w * w)],
                0xF0,
                isa,
            );
        }
        for (dz, row) in region.iter().enumerate() {
            let z_base = dz * 16;
            for (dx, chunk) in row.iter().enumerate() {
                let x_base = dx * 16;
                if chunk.is_none() {
                    for lz in 0..16 {
                        let start = (z_base + lz) * w + x_base;
                        lowest[start..start + 16].fill(0);
                    }
                    continue;
                }
                let chunk_idx = dz * N + dx;
                // Above `chunk_top[c] * 16` every block in this chunk is uniform air
                // (`states == 0`), so sky passes unoccluded down to `start_y` (keeping the
                // boundary check against `start_y - 1` for upward-occluding top-of-section blocks).
                let start_y = (chunk_top[dz][dx] * 16).min(h - 1);
                let fill_end = if all_present { top_y } else { h };
                let origin = horizon_simd::light::ChunkOrigin {
                    region_w: w,
                    x_base,
                    z_base,
                };
                if start_y < fill_end {
                    horizon_simd::light::or_chunk_layers_16x16_with_isa(
                        light,
                        origin,
                        start_y..fill_end,
                        0xF0,
                        isa,
                    );
                }
                let chunk_flags =
                    &section_flags[chunk_idx * top_section..(chunk_idx + 1) * top_section];
                max_lowest = max_lowest.max(horizon_simd::light::scan_sky_chunk_16x16_with_isa(
                    states,
                    light,
                    lowest,
                    horizon_simd::light::SkyScanRegion {
                        origin,
                        start_y,
                        section_flags: chunk_flags,
                    },
                    horizon_simd::light::SkyTables {
                        block_masks,
                        types,
                        down_bit,
                    },
                    isa,
                ));
            }
        }

        if max_lowest > 0 {
            {
                let sky_top = &mut buckets[13];
                for z in 0..w {
                    for x in 0..w {
                        let col = z * w + x;
                        // Missing, or too far for full sky light to reach the centre.
                        if away[col] >= 15 {
                            continue;
                        }
                        let own = lowest[col] as usize;
                        // Missing chunks have `lowest == 0`, so absent neighbours never
                        // exceed `own` and need no `away` check here.
                        let low_w = if x > 0 { lowest[col - 1] as usize } else { 0 };
                        let low_e = if x + 1 < w {
                            lowest[col + 1] as usize
                        } else {
                            0
                        };
                        let low_n = if z > 0 { lowest[col - w] as usize } else { 0 };
                        let low_s = if z + 1 < w {
                            lowest[col + w] as usize
                        } else {
                            0
                        };
                        let deepest = own.max(low_w).max(low_e).max(low_n).max(low_s);
                        // Seed propagation from source cells that border darker cells,
                        // encoding only directions that can actually raise a neighbour:
                        // `Up` is already 15, `Down` only applies at `y == own > 0`
                        // when the block below accepts light, and horizontal directions
                        // only apply where `y < lowest[neigh]`.
                        if deepest > own {
                            let end = deepest.min(h);
                            let mut down_bit =
                                if own > 0 && (states[own * (w * w) + col - (w * w)] & 0xF) < 15 {
                                    DIR_DOWN_BIT
                                } else {
                                    0
                                };
                            let mut pos =
                                ((own as u32) << Y_SHIFT) | ((z as u32) << Z_SHIFT) | (x as u32);
                            for y in own..end {
                                let mut entry = pos | down_bit;
                                down_bit = 0;
                                if y < low_n {
                                    entry |= DIR_NORTH_BIT;
                                }
                                if y < low_s {
                                    entry |= DIR_SOUTH_BIT;
                                }
                                if y < low_w {
                                    entry |= DIR_WEST_BIT;
                                }
                                if y < low_e {
                                    entry |= DIR_EAST_BIT;
                                }
                                sky_top.push(entry);
                                pos += Y_STEP;
                            }
                        } else if own > 0 {
                            // Flat column: can only propagate straight down if the block below
                            // accepts light (dampening < 15 and unblocked downward face).
                            let p = own * (w * w) + col;
                            let below = states[p - (w * w)];
                            if (below & 0xF) < 15 {
                                let from = states[p];
                                if (from | below) < 16
                                    || !tables.packed_blocked(from, below, Direction::Down as usize)
                                {
                                    sky_top.push(pack_pos_dir(x, own, z, DIR_DOWN));
                                }
                            }
                        }
                    }
                }
            }
            if !buckets[13].is_empty() {
                spread_pass::<4, N>(light, buckets, states, away, block_masks, types, h);
            }
        }
    }

    let result = std::array::from_fn(|i| {
        let (dx, dz) = (i % (N - 2) + 1, i / (N - 2) + 1);
        pack_lighting(sections, h, light, sky_light, w, dz * 16 * w + dx * 16)
    });
    scratch.clear_queues();
    result
}

/// Extract just the light of the column whose lowest corner is at `corner` in a region `w` wide
/// (`sections` of it); never copy worker snapshot sections.
pub(super) fn pack_lighting(
    sections: usize,
    h: usize,
    light: &[u8],
    sky_light: bool,
    w: usize,
    corner: usize,
) -> Vec<Light> {
    let open = if sky_light { 0xF0 } else { 0x00 };
    let mut sky_rows = [0u64; 256];
    let mut block_rows = [0u64; 256];
    (0..sections)
        .map(|si| {
            let y0 = si * 16;
            if y0 >= h {
                return Light::Uniform(open);
            }
            let valid_y = (h - y0).min(16);
            let base = y0 * (w * w) + corner;
            let kind = horizon_simd::nibble::classify_and_pack_strided_section(
                light,
                base,
                w * w,
                w,
                valid_y,
                open,
                &mut sky_rows,
                &mut block_rows,
            );
            match (kind.sky_varies, kind.block_varies) {
                (false, false) => Light::Uniform(kind.first),
                (true, false) => Light::Sky(
                    crate::chunk::NibbleRows::from_rows(&sky_rows),
                    kind.first & 15,
                ),
                (false, true) => Light::Block(
                    crate::chunk::NibbleRows::from_rows(&block_rows),
                    kind.first >> 4,
                ),
                (true, true) => Light::Full(Box::new(crate::chunk::FullLight {
                    sky: crate::chunk::NibbleRows::from_rows(&sky_rows),
                    block: crate::chunk::NibbleRows::from_rows(&block_rows),
                })),
            }
        })
        .collect()
}

/// Move a worker's light into current sections, preserving later block/biome
/// edits and immutable snapshots retained by other workers.
pub fn apply_lighting(chunk: &mut Chunk, lights: Vec<Light>) {
    for (section, light) in chunk.sections.iter_mut().zip(lights) {
        // A shared section already lit so stays as it is.
        if let (Light::Uniform(a), Light::Uniform(b)) = (&section.light, &light)
            && a == b
        {
            continue;
        }
        Arc::make_mut(section).light = light;
    }
    crate::chunk::share_uniform(&mut chunk.sections);
}

/// `apply_lighting` for a chunk lit before: writes only the sections whose
/// light changed and adds the cells that changed to `changed`.
pub fn apply_relighting(chunk: &mut Chunk, lights: Vec<Light>, changed: &mut LightChanges) {
    changed.keyed(chunk.layout());
    for (sy, (section, light)) in chunk.sections.iter_mut().zip(lights).enumerate() {
        let old = &section.light;
        let classes = match (old, &light) {
            (Light::Uniform(a), Light::Uniform(b)) if a == b => continue,
            // (most sections of a chunk relit for a neighbour's edit keep their light: the forms are
            // canonical, so one comparison of the storage)
            _ if old.same_as(&light) => continue,
            _ => LightChanges::classes_differing(&old.to_array(), &light.to_array()),
        };
        if classes != 0 {
            changed.add((chunk.x, sy as i32, chunk.z), classes);
            Arc::make_mut(section).light = light;
        }
    }
}

/// `DataLayer.get`: the nibble at index `i` (`y << 8 | z << 4 | x`), low first.
#[inline]
pub(super) fn nibble(layer: &[u8], i: usize) -> u8 {
    (layer[i >> 1] >> ((i & 1) * 4)) & 15
}

/// Whether `Section::compact` would collapse non-minimal block or biome storage.
#[inline]
pub(super) fn section_needs_compact(section: &Section) -> bool {
    (section.blocks.bits() != 0 && section.blocks.uniform().is_some())
        || (section.biomes.bits() != 0 && section.biomes.uniform().is_some())
}
