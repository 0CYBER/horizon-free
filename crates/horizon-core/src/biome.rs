//! Block-to-quart biome lookup for Java Edition 26.4.
//! Selection is independent of the provider that stores or generates quart biomes.
mod seed_hash;
use crate::position::BlockPos;

/// The seed sent to clients: SHA-256 of the little-endian world seed, with the
/// first eight digest bytes interpreted as a little-endian signed long.
pub fn obfuscate_seed(world_seed: i64) -> i64 {
    seed_hash::hash(world_seed)
}

#[derive(Clone, Copy, Debug)]
pub struct BiomeZoom {
    seed: i64,
}
impl BiomeZoom {
    /// Accepts the obfuscated biome seed, not the original world seed.
    pub const fn new(obfuscated_seed: i64) -> Self {
        Self {
            seed: obfuscated_seed,
        }
    }
    /// Returns `true` iff every one of the eight Voronoi quart corners that
    /// [`Self::quart_at_block`] evaluates for `block` lies inside `block`'s
    /// own 16x16 chunk column `(x >> 4, z >> 4)`.
    ///
    /// `quart_at_block` tests `q0 = v.wrapping_sub(2) >> 2` and
    /// `q1 = q0.wrapping_add(1)` on each axis. Writing `v = 16*s + lv` with
    /// `lv = v & 15` in `0..16`, both `q0` and `q1` belong to section/column
    /// `s` (`q >> 2 == s`, i.e. `q` in `4*s..=4*s+3`) iff `lv` is in `2..=13`,
    /// equivalently `(v.wrapping_sub(2) & 15) <= 11`. Neither
    /// `i32::MIN..=i32::MIN+1` nor `i32::MAX-1..=i32::MAX` satisfies this, so
    /// no signed wrapping occurs whenever it returns `true`.
    #[inline]
    pub const fn stays_in_column(block: BlockPos) -> bool {
        (block.x.wrapping_sub(2) & 15) <= 11 && (block.z.wrapping_sub(2) & 15) <= 11
    }
    /// Returns `true` iff every one of the eight Voronoi quart corners that
    /// [`Self::quart_at_block`] evaluates for `block` lies inside `block`'s
    /// own 16x16x16 chunk section `(x >> 4, y >> 4, z >> 4)`.
    ///
    /// By the same per-axis bound as [`Self::stays_in_column`], this holds iff
    /// `(x & 15, y & 15, z & 15)` are all in `2..=13`.
    #[inline]
    pub const fn stays_in_section(block: BlockPos) -> bool {
        Self::stays_in_column(block) && (block.y.wrapping_sub(2) & 15) <= 11
    }
    /// Resolves the zoomed biome at `block`, bypassing all eight Voronoi LCG
    /// mixes when `block` is interior to its 16x16x16 section
    /// ([`Self::stays_in_section`]) and `uniform_section_biome` reports that
    /// the section stores a single uniform biome.
    ///
    /// Otherwise evaluates [`Self::quart_at_block`] and calls `quart_biome`
    /// with the winning quart coordinate.
    #[inline]
    pub fn biome_at_block<T>(
        self,
        block: BlockPos,
        uniform_section_biome: impl FnOnce() -> Option<T>,
        quart_biome: impl FnOnce([i32; 3]) -> T,
    ) -> T {
        if Self::stays_in_section(block)
            && let Some(biome) = uniform_section_biome()
        {
            return biome;
        }
        quart_biome(self.quart_at_block(block))
    }
    /// Choose the closest of eight jittered quart corners, preserving vanilla's
    /// corner order, strict tie comparison and signed coordinate wrapping.
    ///
    /// Each corner re-derives its distance from a fresh six-step mix driven by
    /// the quart coordinate. Shared X and XY prefixes are mixed once (`g0`, `g1`)
    /// instead of eight times, and the eight independent chains advance in-place
    /// in `m: [i64; 8]` to preserve 8-way ILP without keeping `m5`/`m6`/`m7`
    /// live simultaneously.
    ///
    /// Distances are compared as `i32` integers: with fraction code
    /// `c = (block - 2) & 3` and fiddle index `k = (mixed >> 24) & 1023`, an
    /// axis difference is `(2560*c - 10240*offset + 9*(k - 512)) / 10240`, so
    /// the squared numerators sum to the f64 distance times `10240^2` (at most
    /// `3 * 14848^2 = 661_389_312 < i32::MAX`). Unequal integer sums differ by
    /// at least `1/10240^2` in the distance, far above the f64 rounding error
    /// of a few ulps at these magnitudes, so their order is the f64 order;
    /// corners tied on the integer minimum (rare) fall back to the exact f64
    /// evaluation in [`Self::quart_at_block_f64`].
    pub fn quart_at_block(self, block: BlockPos) -> [i32; 3] {
        let shifted = [block.x, block.y, block.z].map(|v| v.wrapping_sub(2));
        let base = shifted.map(|v| v >> 2);
        let coordinate = base.map(i64::from);
        let seed = self.seed;
        const A: i64 = 6364136223846793005;
        const B: i64 = 1442695040888963407;
        let g = |m: i64| m.wrapping_mul(m.wrapping_mul(A).wrapping_add(B));
        let root = g(seed);
        let g0: [i64; 2] =
            std::array::from_fn(|x| g(root.wrapping_add(coordinate[0].wrapping_add(x as i64))));
        let g1: [[i64; 2]; 2] = std::array::from_fn(|x| {
            std::array::from_fn(|y| g(g0[x].wrapping_add(coordinate[1].wrapping_add(y as i64))))
        });
        let cx = (shifted[0] & 3) * 2560;
        let cy = (shifted[1] & 3) * 2560;
        let cz = (shifted[2] & 3) * 2560;

        let mut m: [i64; 8] = std::array::from_fn(|c| {
            let (x, y, z) = ((c >> 2) & 1, (c >> 1) & 1, c & 1);
            g1[x][y].wrapping_add(coordinate[2].wrapping_add(z as i64))
        });
        for c in 0..8 {
            m[c] = g(m[c]).wrapping_add(coordinate[0].wrapping_add(((c >> 2) & 1) as i64));
        }
        for c in 0..8 {
            m[c] = g(m[c]).wrapping_add(coordinate[1].wrapping_add(((c >> 1) & 1) as i64));
        }
        for c in 0..8 {
            m[c] = g(m[c]).wrapping_add(coordinate[2].wrapping_add((c & 1) as i64));
        }
        let mut dist: [i32; 8] = std::array::from_fn(|c| {
            let x = ((c >> 2) & 1) as i32;
            let nx = cx - x * 10240 + 9 * ((((m[c] >> 24) & 1023) as i32) - 512);
            nx * nx
        });
        for c in 0..8 {
            m[c] = g(m[c]).wrapping_add(seed);
            let y = ((c >> 1) & 1) as i32;
            let ny = cy - y * 10240 + 9 * ((((m[c] >> 24) & 1023) as i32) - 512);
            dist[c] += ny * ny;
        }
        let mut best_corner = 0usize;
        let mut best = i32::MAX;
        let mut tied = false;
        for c in 0..8 {
            m[c] = g(m[c]).wrapping_add(seed);
            let z = (c & 1) as i32;
            let nz = cz - z * 10240 + 9 * ((((m[c] >> 24) & 1023) as i32) - 512);
            let d = dist[c] + nz * nz;
            if d < best {
                best = d;
                tied = false;
                best_corner = c;
            } else if d == best {
                tied = true;
            }
        }
        if tied {
            return self.quart_at_block_f64(block);
        }
        [
            base[0].wrapping_add(((best_corner >> 2) & 1) as i32),
            base[1].wrapping_add(((best_corner >> 1) & 1) as i32),
            base[2].wrapping_add((best_corner & 1) as i32),
        ]
    }
    /// Exact vanilla f64 evaluation in corner order `0..8`, used only when two
    /// or more corners tie on the integer squared distance.
    #[cold]
    #[inline(never)]
    fn quart_at_block_f64(self, block: BlockPos) -> [i32; 3] {
        let shifted = [block.x, block.y, block.z].map(|v| v.wrapping_sub(2));
        let base = shifted.map(|v| v >> 2);
        let fractions = shifted.map(|v| f64::from(v & 3) / 4.);
        let mut selected = base;
        let mut best = f64::INFINITY;
        for corner in 0..8 {
            let offsets = [(corner >> 2) & 1, (corner >> 1) & 1, corner & 1];
            let quart: [i32; 3] = std::array::from_fn(|i| base[i].wrapping_add(offsets[i]));
            let delta: [f64; 3] = std::array::from_fn(|i| fractions[i] - f64::from(offsets[i]));
            let mut mixed = self.seed;
            for coordinate in quart.into_iter().cycle().take(6) {
                mixed = mixed
                    .wrapping_mul(
                        mixed
                            .wrapping_mul(6364136223846793005)
                            .wrapping_add(1442695040888963407),
                    )
                    .wrapping_add(i64::from(coordinate));
            }
            let x = delta[0] + fiddle(mixed);
            mixed = mixed
                .wrapping_mul(
                    mixed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407),
                )
                .wrapping_add(self.seed);
            let y = delta[1] + fiddle(mixed);
            mixed = mixed
                .wrapping_mul(
                    mixed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407),
                )
                .wrapping_add(self.seed);
            let z = delta[2] + fiddle(mixed);
            let distance = z * z + y * y + x * x;
            if best > distance {
                best = distance;
                selected = quart;
            }
        }
        selected
    }
    /// The jitter `quart_at_block` adds to each of the eight corners of the
    /// quart cell `base` (the block position minus 2, shifted right by 2), as
    /// `[x, y, z]` per corner in its corner order (x, then y, then z offset).
    /// With `select_corner` this gives `quart_at_block`'s choice for every
    /// block of the cell from one mix.
    pub fn corner_jitter(self, base: [i32; 3]) -> [[f64; 3]; 8] {
        let coordinate = base.map(i64::from);
        let seed = self.seed;
        const A: i64 = 6364136223846793005;
        const B: i64 = 1442695040888963407;
        let g = |m: i64| m.wrapping_mul(m.wrapping_mul(A).wrapping_add(B));
        let root = g(seed);
        let g0: [i64; 2] =
            std::array::from_fn(|x| g(root.wrapping_add(coordinate[0].wrapping_add(x as i64))));
        let g1: [[i64; 2]; 2] = std::array::from_fn(|x| {
            std::array::from_fn(|y| g(g0[x].wrapping_add(coordinate[1].wrapping_add(y as i64))))
        });
        std::array::from_fn(|corner| {
            let xi = (corner >> 2) & 1;
            let yi = (corner >> 1) & 1;
            let zi = corner & 1;
            let [x, y, z] = [xi as i64, yi as i64, zi as i64];
            let m2 = g1[xi][yi].wrapping_add(coordinate[2].wrapping_add(z));
            let m3 = g(m2).wrapping_add(coordinate[0].wrapping_add(x));
            let m4 = g(m3).wrapping_add(coordinate[1].wrapping_add(y));
            let m5 = g(m4).wrapping_add(coordinate[2].wrapping_add(z));
            let m6 = g(m5).wrapping_add(seed);
            let m7 = g(m6).wrapping_add(seed);
            [fiddle(m5), fiddle(m6), fiddle(m7)]
        })
    }
    /// The corner (index into `corner_jitter`) `quart_at_block` picks for
    /// `block` inside the cell whose jitter is `jitter`.
    #[inline]
    pub fn select_corner(block: BlockPos, jitter: &[[f64; 3]; 8]) -> usize {
        let fractions = [block.x, block.y, block.z].map(|v| f64::from(v.wrapping_sub(2) & 3) / 4.);
        let mut selected = 0;
        let mut best = f64::INFINITY;
        for (corner, jitter) in jitter.iter().enumerate() {
            let dx = fractions[0] - ((corner >> 2) & 1) as f64 + jitter[0];
            let dy = fractions[1] - ((corner >> 1) & 1) as f64 + jitter[1];
            let dz = fractions[2] - (corner & 1) as f64 + jitter[2];
            let distance = dz * dz + dy * dy + dx * dx;
            if best > distance {
                best = distance;
                selected = corner;
            }
        }
        selected
    }
}

/// Direct noise-biome lookup bypasses the eight-corner zoom.
pub fn noise_quart_at_block(block: BlockPos) -> [i32; 3] {
    [block.x, block.y, block.z].map(|v| v >> 2)
}
/// Java floors each double to a saturating int (NaN becomes zero) before shifting.
pub fn noise_quart_at_position(position: [f64; 3]) -> [i32; 3] {
    position.map(|v| (v.floor() as i32) >> 2)
}
fn fiddle(seed: i64) -> f64 {
    (((seed >> 24) & 1023) as f64 / 1024. - 0.5) * 0.9
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The straightforward per-corner formulation, kept as the parity oracle
    /// for the prefix-shared implementation.
    fn reference(seed: i64, block: BlockPos) -> [i32; 3] {
        let shifted = [block.x, block.y, block.z].map(|v| v.wrapping_sub(2));
        let base = shifted.map(|v| v >> 2);
        let fractions = shifted.map(|v| f64::from(v & 3) / 4.);
        let mut selected = base;
        let mut best = f64::INFINITY;
        for corner in 0..8 {
            let offsets = [(corner >> 2) & 1, (corner >> 1) & 1, corner & 1];
            let quart: [i32; 3] = std::array::from_fn(|i| base[i].wrapping_add(offsets[i]));
            let delta: [f64; 3] = std::array::from_fn(|i| fractions[i] - f64::from(offsets[i]));
            let mut mixed = seed;
            for coordinate in quart.into_iter().cycle().take(6) {
                mixed = mixed
                    .wrapping_mul(
                        mixed
                            .wrapping_mul(6364136223846793005)
                            .wrapping_add(1442695040888963407),
                    )
                    .wrapping_add(i64::from(coordinate));
            }
            let x = delta[0] + fiddle(mixed);
            mixed = mixed
                .wrapping_mul(
                    mixed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407),
                )
                .wrapping_add(seed);
            let y = delta[1] + fiddle(mixed);
            mixed = mixed
                .wrapping_mul(
                    mixed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407),
                )
                .wrapping_add(seed);
            let z = delta[2] + fiddle(mixed);
            let distance = z * z + y * y + x * x;
            if best > distance {
                best = distance;
                selected = quart;
            }
        }
        selected
    }

    #[test]
    #[ignore = "daily"]
    fn quart_at_block_matches_reference() {
        let seeds = [
            0i64,
            1,
            -1,
            i64::MIN,
            i64::MAX,
            0x0123_4567_89ab_cdef,
            -0x0123_4567_89ab_cdef,
        ];
        let extremes = [
            i32::MIN,
            i32::MIN + 1,
            -1,
            0,
            1,
            2,
            3,
            4,
            -2,
            i32::MAX - 1,
            i32::MAX,
        ];
        for &seed in &seeds {
            let zoom = BiomeZoom::new(seed);
            // This range still covers every `v & 3` pattern and the sign change at 0.
            for x in -9..9 {
                for y in -9..9 {
                    for z in -9..9 {
                        let block = BlockPos::new(x, y, z);
                        assert_eq!(
                            zoom.quart_at_block(block),
                            reference(seed, block),
                            "seed {seed} at {x} {y} {z}"
                        );
                    }
                }
            }
            for &x in &extremes {
                for &y in &extremes {
                    for &z in &extremes {
                        let block = BlockPos::new(x, y, z);
                        assert_eq!(
                            zoom.quart_at_block(block),
                            reference(seed, block),
                            "seed {seed} at {x} {y} {z}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn corner_jitter_matches_quart_at_block() {
        for seed in [0i64, -1, i64::MIN, 0x0123_4567_89ab_cdef] {
            let zoom = BiomeZoom::new(seed);
            let check = |block: BlockPos| {
                let base = [block.x, block.y, block.z].map(|v| v.wrapping_sub(2) >> 2);
                let corner = BiomeZoom::select_corner(block, &zoom.corner_jitter(base));
                let offsets = [(corner >> 2) & 1, (corner >> 1) & 1, corner & 1];
                let quart: [i32; 3] =
                    std::array::from_fn(|i| base[i].wrapping_add(offsets[i] as i32));
                assert_eq!(
                    quart,
                    zoom.quart_at_block(block),
                    "seed {seed} at {block:?}"
                );
            };
            for x in -20..20 {
                for y in -20..20 {
                    for z in -20..20 {
                        check(BlockPos::new(x, y, z));
                    }
                }
            }
            for v in [i32::MIN, i32::MIN + 1, -1, 0, i32::MAX - 1, i32::MAX] {
                check(BlockPos::new(v, v, v));
                check(BlockPos::new(v, v.wrapping_neg(), 3));
            }
        }
    }

    #[test]
    fn stays_in_section_and_column_are_exact_iff_bounds() {
        for &(sx, sy, sz) in &[(-3, -4, -1), (-1, -1, -1), (0, 0, 0), (2, 5, -7)] {
            let mut section_interior = 0usize;
            let mut column_interior = 0usize;
            for lx in 0..16 {
                for ly in 0..16 {
                    for lz in 0..16 {
                        let block = BlockPos::new(sx * 16 + lx, sy * 16 + ly, sz * 16 + lz);
                        let base = [block.x, block.y, block.z].map(|v| v.wrapping_sub(2) >> 2);
                        let mut all_in_section = true;
                        let mut all_in_column = true;
                        for ox in 0..2 {
                            for oy in 0..2 {
                                for oz in 0..2 {
                                    let qx = base[0].wrapping_add(ox);
                                    let qy = base[1].wrapping_add(oy);
                                    let qz = base[2].wrapping_add(oz);
                                    if (qx >> 2) != sx || (qz >> 2) != sz {
                                        all_in_column = false;
                                        all_in_section = false;
                                    } else if (qy >> 2) != sy {
                                        all_in_section = false;
                                    }
                                }
                            }
                        }
                        assert_eq!(
                            BiomeZoom::stays_in_section(block),
                            all_in_section,
                            "stays_in_section mismatch at {block:?} (local {lx},{ly},{lz})"
                        );
                        assert_eq!(
                            BiomeZoom::stays_in_column(block),
                            all_in_column,
                            "stays_in_column mismatch at {block:?} (local {lx},{ly},{lz})"
                        );
                        if all_in_section {
                            section_interior += 1;
                        }
                        if all_in_column {
                            column_interior += 1;
                        }
                    }
                }
            }
            assert_eq!(section_interior, 12 * 12 * 12);
            assert_eq!(column_interior, 12 * 12 * 16);
        }

        let extremes = [
            i32::MIN,
            i32::MIN + 1,
            i32::MIN + 2,
            i32::MAX - 2,
            i32::MAX - 1,
            i32::MAX,
        ];
        for &x in &extremes {
            for &y in &extremes {
                for &z in &extremes {
                    let block = BlockPos::new(x, y, z);
                    let base = [x, y, z].map(|v| v.wrapping_sub(2) >> 2);
                    let all_in_section = (0..8).all(|corner| {
                        let qx = base[0].wrapping_add((corner >> 2) & 1);
                        let qy = base[1].wrapping_add((corner >> 1) & 1);
                        let qz = base[2].wrapping_add(corner & 1);
                        (qx >> 2) == (x >> 4) && (qy >> 2) == (y >> 4) && (qz >> 2) == (z >> 4)
                    });
                    if BiomeZoom::stays_in_section(block) {
                        assert!(all_in_section, "false positive at extreme {block:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn uniform_section_bypass_matches_full_zoom_across_all_4096_positions() {
        use crate::paletted::{PalettedContainer, Strategy};

        let center_biome = 7u32;
        let uniform = PalettedContainer::new(Strategy::biomes(64), center_biome);
        assert_eq!(uniform.single_value(), Some(center_biome));

        for &seed in &[0i64, -1, 0x5eed_1234, i64::MIN, 0x0123_4567_89ab_cdef] {
            let zoom = BiomeZoom::new(seed);
            for &(sx, sy, sz) in &[(-3, -4, -1), (-1, -1, -1), (0, 0, 0), (5, 4, -2)] {
                let quart_biome = |[qx, qy, qz]: [i32; 3]| -> u32 {
                    let (nsx, nsy, nsz) = (qx >> 2, qy >> 2, qz >> 2);
                    if (nsx, nsy, nsz) == (sx, sy, sz) {
                        let idx = ((qy & 3) << 4 | (qz & 3) << 2 | (qx & 3)) as usize;
                        uniform.get(idx)
                    } else {
                        // Distinct biome per neighboring section so any leaked corner fails loudly.
                        let dx = (nsx - sx + 1) as u32;
                        let dy = (nsy - sy + 1) as u32;
                        let dz = (nsz - sz + 1) as u32;
                        100 + dx * 9 + dy * 3 + dz
                    }
                };
                let mut bypassed = 0usize;
                for lx in 0..16 {
                    for ly in 0..16 {
                        for lz in 0..16 {
                            let block = BlockPos::new(sx * 16 + lx, sy * 16 + ly, sz * 16 + lz);
                            let expected = quart_biome(reference(seed, block));
                            let mut fell_back = false;
                            let actual = zoom.biome_at_block(
                                block,
                                || uniform.single_value(),
                                |q| {
                                    fell_back = true;
                                    quart_biome(q)
                                },
                            );
                            assert_eq!(
                                actual, expected,
                                "seed {seed} section ({sx},{sy},{sz}) local ({lx},{ly},{lz})"
                            );
                            if !fell_back {
                                bypassed += 1;
                            }
                        }
                    }
                }
                assert_eq!(bypassed, 12 * 12 * 12);
            }
        }
    }

    #[test]
    fn quart_at_block_matches_reference_parity() {
        let seeds = [
            0i64,
            -1,
            0x5eed_1234,
            i64::MIN,
            i64::MAX,
            0x0123_4567_89ab_cdef,
        ];
        for &seed in &seeds {
            let zoom = BiomeZoom::new(seed);
            for x in -8..8 {
                for y in -8..8 {
                    for z in -8..8 {
                        let block = BlockPos::new(x, y, z);
                        assert_eq!(
                            zoom.quart_at_block(block),
                            reference(seed, block),
                            "seed {seed} at {block:?}"
                        );
                    }
                }
            }
            for &x in &[
                i32::MIN,
                i32::MIN + 1,
                -2,
                -1,
                0,
                1,
                2,
                i32::MAX - 1,
                i32::MAX,
            ] {
                for &y in &[i32::MIN, -1, 0, 2, i32::MAX] {
                    for &z in &[i32::MIN, -1, 0, 2, i32::MAX] {
                        let block = BlockPos::new(x, y, z);
                        assert_eq!(
                            zoom.quart_at_block(block),
                            reference(seed, block),
                            "seed {seed} at extreme {block:?}"
                        );
                    }
                }
            }
        }
    }
}
