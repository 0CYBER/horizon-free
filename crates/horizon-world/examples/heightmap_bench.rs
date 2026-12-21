//! Per-ISA microbenchmark for bulk section-plane `Heightmap::prime` and SIMD density sign-run /
//! column-top scans.
//!
//! Run across individual ISAs:
//! ```sh
//! HORIZON_SIMD=scalar cargo run --locked --profile fast -p horizon-world --example heightmap_bench
//! HORIZON_SIMD=sse2   cargo run --locked --profile fast -p horizon-world --example heightmap_bench
//! HORIZON_SIMD=sse41  cargo run --locked --profile fast -p horizon-world --example heightmap_bench
//! HORIZON_SIMD=avx2   cargo run --locked --profile fast -p horizon-world --example heightmap_bench
//! HORIZON_SIMD=avx512 cargo run --locked --profile fast -p horizon-world --example heightmap_bench
//! ```

use std::{hint::black_box, time::Instant};

use horizon_core::storage::PackedStorage;
use horizon_simd::Isa;
use horizon_world::{
    heightmap::{Heightmap, HeightmapChunk, HeightmapState, HeightmapType, SectionIds},
    worldgen::density_scan::{
        classify_gt_and_le_zero_with_isa, count_backward_ones, count_trailing_gt_zero_scalar,
        count_trailing_le_zero_scalar, find_columns_last_gt_zero_with_isa,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cell {
    Air,
    CaveAir,
    Flower,
    Water,
    Leaves,
    Stone,
}

impl HeightmapState for Cell {
    #[inline]
    fn is_air(self) -> bool {
        matches!(self, Self::Air | Self::CaveAir)
    }
    #[inline]
    fn is_air_block(self) -> bool {
        matches!(self, Self::Air)
    }
    #[inline]
    fn has_fluid(self) -> bool {
        matches!(self, Self::Water)
    }
    #[inline]
    fn blocks_motion_in_heightmap(self) -> bool {
        matches!(self, Self::Leaves | Self::Stone)
    }
    #[inline]
    fn blocks_motion_in_heightmap_no_leaves(self) -> bool {
        matches!(self, Self::Stone)
    }
}

enum BenchSection {
    Uniform(Cell),
    Packed {
        palette: Vec<Cell>,
        storage: PackedStorage,
    },
}

struct BenchChunk {
    min_y: i32,
    sections: Vec<BenchSection>,
    enable_bulk: bool,
}

impl BenchChunk {
    fn packed(bits: u8, palette: Vec<Cell>, ids: &[u16; 4096]) -> BenchSection {
        let mut storage = PackedStorage::new(bits, 4096).unwrap();
        for (i, &id) in ids.iter().enumerate() {
            storage.write(i, u32::from(id));
        }
        BenchSection::Packed { palette, storage }
    }
}

impl HeightmapChunk for BenchChunk {
    type State = Cell;
    #[inline]
    fn min_y(&self) -> i32 {
        self.min_y
    }
    #[inline]
    fn height(&self) -> i32 {
        self.sections.len() as i32 * 16
    }
    #[inline]
    fn highest_section_y(&self) -> i32 {
        let top = self
            .sections
            .iter()
            .rposition(|s| !matches!(s, BenchSection::Uniform(Cell::Air)))
            .unwrap_or(0);
        self.min_y + top as i32 * 16
    }
    #[inline]
    fn block_state(&self, x: i32, y: i32, z: i32) -> Cell {
        let s = ((y - self.min_y) >> 4) as usize;
        let idx = (((y - self.min_y) & 15) as usize) << 8 | ((z as usize) << 4) | (x as usize);
        match &self.sections[s] {
            BenchSection::Uniform(c) => *c,
            BenchSection::Packed { palette, storage } => palette[storage.read(idx) as usize],
        }
    }
    #[inline]
    fn uniform_section(&self, section_y: i32) -> Option<Cell> {
        let s = ((section_y - self.min_y) >> 4) as usize;
        match &self.sections[s] {
            BenchSection::Uniform(c) => Some(*c),
            BenchSection::Packed { .. } => None,
        }
    }
    #[inline]
    fn section_palette_ids<'a>(
        &'a self,
        section_y: i32,
        palette_out: &mut Vec<Cell>,
    ) -> Option<SectionIds<'a>> {
        if !self.enable_bulk {
            return None;
        }
        let s = ((section_y - self.min_y) >> 4) as usize;
        match &self.sections[s] {
            BenchSection::Uniform(_) => None,
            BenchSection::Packed { palette, storage } => {
                palette_out.clear();
                palette_out.extend_from_slice(palette);
                Some(SectionIds::Packed {
                    bits: storage.bits(),
                    words: storage.words(),
                })
            }
        }
    }
}

fn base_palette() -> Vec<Cell> {
    vec![
        Cell::Air,
        Cell::CaveAir,
        Cell::Flower,
        Cell::Water,
        Cell::Leaves,
        Cell::Stone,
    ]
}

fn make_dense_terrain_chunk(enable_bulk: bool) -> BenchChunk {
    // 24 Overworld sections (-64..320): stone 0..8, 4-bit hilly surface at sections 8 & 9, air above.
    let mut sections = Vec::with_capacity(24);
    for _ in 0..8 {
        sections.push(BenchSection::Uniform(Cell::Stone));
    }
    let mut s8 = [0u16; 4096];
    let mut s9 = [0u16; 4096];
    for x in 0..16usize {
        for z in 0..16usize {
            let col = (z << 4) | x;
            let h = 10 + ((x * 3 + z * 5) & 15); // 10..25 across sections 8..9
            for y in 0..16usize {
                let idx = (y << 8) | col;
                if y < h.min(16) {
                    s8[idx] = 5; // Stone
                } else if y == h {
                    s8[idx] = 2; // Flower
                }
                if h >= 16 && y < (h - 16) {
                    s9[idx] = 5; // Stone
                } else if h >= 16 && y == (h - 16) {
                    s9[idx] = if (x + z) % 3 == 0 { 4 } else { 2 }; // Leaves or Flower
                }
            }
        }
    }
    sections.push(BenchChunk::packed(4, base_palette(), &s8));
    sections.push(BenchChunk::packed(4, base_palette(), &s9));
    for _ in 10..24 {
        sections.push(BenchSection::Uniform(Cell::Air));
    }
    BenchChunk {
        min_y: -64,
        sections,
        enable_bulk,
    }
}

fn make_sparse_canopy_chunk(enable_bulk: bool) -> BenchChunk {
    // Stone 0..6, Ocean Water 6, Air 7..12, Sparse Leaves+Flowers 4-bit section 13, Air 14..24.
    let mut sections = Vec::with_capacity(24);
    for _ in 0..6 {
        sections.push(BenchSection::Uniform(Cell::Stone));
    }
    sections.push(BenchSection::Uniform(Cell::Water));
    for _ in 7..13 {
        sections.push(BenchSection::Uniform(Cell::Air));
    }
    let mut canopy = [0u16; 4096];
    for x in (0..16).step_by(4) {
        for z in (0..16).step_by(4) {
            let col = (z << 4) | x;
            canopy[(6 << 8) | col] = 4; // Leaves
            canopy[(7 << 8) | col] = 2; // Flower
        }
    }
    sections.push(BenchChunk::packed(4, base_palette(), &canopy));
    for _ in 14..24 {
        sections.push(BenchSection::Uniform(Cell::Air));
    }
    BenchChunk {
        min_y: -64,
        sections,
        enable_bulk,
    }
}

fn make_mixed_4_8bit_chunk(enable_bulk: bool) -> BenchChunk {
    // Stone 0..6, 8-bit rich biome/structure section 6, 4-bit terrain section 7, Air 8..24.
    let mut sections = Vec::with_capacity(24);
    for _ in 0..6 {
        sections.push(BenchSection::Uniform(Cell::Stone));
    }
    let mut pal8 = base_palette();
    while pal8.len() < 160 {
        pal8.push(match pal8.len() % 6 {
            0 => Cell::Air,
            1 => Cell::CaveAir,
            2 => Cell::Flower,
            3 => Cell::Water,
            4 => Cell::Leaves,
            _ => Cell::Stone,
        });
    }
    let mut s6 = [0u16; 4096];
    for y in 0..16usize {
        for col in 0..256usize {
            s6[(y << 8) | col] = if y < 8 {
                5
            } else if y < 12 && col % 2 == 0 {
                ((col * 13 + y * 7) % 160) as u16
            } else {
                0
            };
        }
    }
    let mut s7 = [0u16; 4096];
    for y in 0..16usize {
        for col in 0..256usize {
            if y < 6 && col % 3 != 0 {
                s7[(y << 8) | col] = 3; // Water
            } else if y == 10 && col % 5 == 0 {
                s7[(y << 8) | col] = 4; // Leaves
            }
        }
    }
    sections.push(BenchChunk::packed(8, pal8, &s6));
    sections.push(BenchChunk::packed(4, base_palette(), &s7));
    for _ in 8..24 {
        sections.push(BenchSection::Uniform(Cell::Air));
    }
    BenchChunk {
        min_y: -64,
        sections,
        enable_bulk,
    }
}

fn make_density_volume(kind: &str) -> Vec<f32> {
    const SY: usize = 384;
    let mut density = vec![0.0f32; 256 * SY];
    for x in 0..16usize {
        for z in 0..16usize {
            let col_base = (z + x * 16) * SY;
            for y in 0..SY {
                density[col_base + y] = match kind {
                    "dense" => {
                        let surf = 190 + ((x * 5 + z * 7) & 31);
                        if y < surf { 1.0 } else { -1.0 }
                    }
                    "sparse" => {
                        let surf = 40 + ((x * 3 + z * 5) & 15);
                        if y < surf && !(12..24).contains(&y) {
                            0.5
                        } else {
                            -0.5
                        }
                    }
                    _ => {
                        let surf = 96 + ((x * 7 + z * 11) & 63);
                        let cave = (x + z) % 3 == 0 && (40..64).contains(&y);
                        if y < surf && !cave {
                            1.0
                        } else if y == surf && (x + z) % 17 == 0 {
                            0.0
                        } else {
                            -1.0
                        }
                    }
                };
            }
        }
    }
    density
}

fn median_us(samples: &mut [f64]) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn run_fill_noise_scans_scalar(density: &[f32], sy: usize, air_start: usize) -> usize {
    let mut total = 0usize;
    for x in 0..16usize {
        for z in 0..16usize {
            let col_base = (z + x * 16) * sy;
            let col_density = &density[col_base..col_base + sy];
            let mut y = sy;
            while y > 0 {
                y -= 1;
                let v = col_density[y];
                if v > 0.0 {
                    let run = count_trailing_gt_zero_scalar(col_density, y);
                    total += run;
                    y -= run - 1;
                } else if y >= air_start {
                    let cap = y - air_start + 1;
                    let run = 1 + count_trailing_le_zero_scalar(col_density, y, cap - 1);
                    total += run;
                    y -= run - 1;
                }
            }
        }
    }
    total
}

fn run_fill_noise_scans_simd(
    isa: Isa,
    density: &[f32],
    sy: usize,
    air_start: usize,
    gt_bits: &mut [u64],
    le_bits: &mut [u64],
) -> usize {
    if isa == Isa::Scalar {
        return run_fill_noise_scans_scalar(density, sy, air_start);
    }
    classify_gt_and_le_zero_with_isa(isa, density, gt_bits, le_bits);
    let mut total = 0usize;
    for x in 0..16usize {
        for z in 0..16usize {
            let col_base = (z + x * 16) * sy;
            let col_density = &density[col_base..col_base + sy];
            let mut y = sy;
            while y > 0 {
                y -= 1;
                let v = col_density[y];
                if v > 0.0 {
                    let run = count_backward_ones(gt_bits, col_base + y, y + 1);
                    total += run;
                    y -= run - 1;
                } else if y >= air_start {
                    let cap = y - air_start + 1;
                    let run = 1 + if y == 0 {
                        0
                    } else {
                        count_backward_ones(le_bits, col_base + y - 1, (cap - 1).min(y))
                    };
                    total += run;
                    y -= run - 1;
                }
            }
        }
    }
    total
}

fn run_column_top_origin_main(density: &[f32], sy: usize, air_start: usize, out: &mut [i32; 256]) {
    for z in 0..16usize {
        for x in 0..16usize {
            let col_base = (z + x * 16) * sy;
            let mut top = -1i32;
            for i in (air_start..sy).rev() {
                if density[col_base + i] > 0.0 {
                    top = i as i32;
                    break;
                }
            }
            out[x + z * 16] = top;
        }
    }
}

fn main() {
    const ROUNDS: usize = 21;
    let active_isa = Isa::detect();
    let isas = Isa::supported_list();
    let env_override = std::env::var(horizon_simd::SIMD_ENV_VAR).ok();
    println!(
        "=== heightmap_bench (active_isa={}, HORIZON_SIMD={:?}) ===",
        active_isa.as_str(),
        env_override
    );

    let kinds = [
        HeightmapType::WorldSurface,
        HeightmapType::OceanFloor,
        HeightmapType::MotionBlocking,
        HeightmapType::MotionBlockingNoLeaves,
    ];

    println!("\n--- 1. Heightmap::prime (4 maps, Overworld -64..320, median us/op) ---");
    let chunk_cases: Vec<(&str, BenchChunk, BenchChunk)> = vec![
        (
            "dense_4bit",
            make_dense_terrain_chunk(false),
            make_dense_terrain_chunk(true),
        ),
        (
            "sparse_4bit",
            make_sparse_canopy_chunk(false),
            make_sparse_canopy_chunk(true),
        ),
        (
            "mixed_4_8bit",
            make_mixed_4_8bit_chunk(false),
            make_mixed_4_8bit_chunk(true),
        ),
    ];

    for (label, old_chunk, new_chunk) in &chunk_cases {
        const ITERS: usize = 400;
        let mut maps: Vec<_> = kinds
            .iter()
            .map(|&k| Heightmap::new(k, -64, 384).unwrap())
            .collect();
        let mut refs: Vec<&mut Heightmap> = maps.iter_mut().collect();

        // Measure pre-PR `origin/main` column-loop (via `enable_bulk = false`, which invokes the
        // exact pre-PR `uniform_section`-only path inside `Heightmap::prime`).
        let mut orig_samples = Vec::with_capacity(ROUNDS);
        let mut active_samples = Vec::with_capacity(ROUNDS);
        for round in 0..=ROUNDS {
            let t0 = Instant::now();
            for _ in 0..ITERS {
                Heightmap::prime(black_box(old_chunk), &mut refs).unwrap();
                black_box(refs[0].raw_data()[0]);
            }
            let us_old = t0.elapsed().as_secs_f64() * 1e6 / ITERS as f64;

            let t1 = Instant::now();
            for _ in 0..ITERS {
                Heightmap::prime(black_box(new_chunk), &mut refs).unwrap();
                black_box(refs[0].raw_data()[0]);
            }
            let us_new = t1.elapsed().as_secs_f64() * 1e6 / ITERS as f64;
            if round > 0 {
                orig_samples.push(us_old);
                active_samples.push(us_new);
            }
        }
        let orig_med = median_us(&mut orig_samples);
        let active_med = median_us(&mut active_samples);
        print!(
            "  {label:<12}: origin/main={orig_med:6.2}us  active({})={active_med:6.2}us ({:5.2}x) |",
            active_isa.as_str(),
            orig_med / active_med
        );

        // Also benchmark every supported ISA explicitly for direct side-by-side table.
        for &isa in &isas {
            let mut isa_samples = Vec::with_capacity(ROUNDS);
            for round in 0..=ROUNDS {
                let t0 = Instant::now();
                for _ in 0..ITERS {
                    Heightmap::prime_with_isa(black_box(new_chunk), &mut refs, isa).unwrap();
                    black_box(refs[0].raw_data()[0]);
                }
                if round > 0 {
                    isa_samples.push(t0.elapsed().as_secs_f64() * 1e6 / ITERS as f64);
                }
            }
            let med = median_us(&mut isa_samples);
            print!("  {}={:5.2}us", isa.as_str(), med);
        }
        println!();
    }

    println!(
        "\n--- 2. fill_noise Density Sign-Run Scans (16x384x16 = 98,304 f32, median us/op) ---"
    );
    for label in ["dense", "sparse", "mixed"] {
        const SY: usize = 384;
        const AIR_START: usize = 128;
        const ITERS: usize = 200;
        let density = make_density_volume(label);
        let mut gt_bits = vec![0u64; density.len().div_ceil(64)];
        let mut le_bits = vec![0u64; density.len().div_ceil(64)];

        let mut base_samples = Vec::with_capacity(ROUNDS);
        for round in 0..=ROUNDS {
            let t0 = Instant::now();
            for _ in 0..ITERS {
                black_box(run_fill_noise_scans_scalar(
                    black_box(&density),
                    SY,
                    AIR_START,
                ));
            }
            if round > 0 {
                base_samples.push(t0.elapsed().as_secs_f64() * 1e6 / ITERS as f64);
            }
        }
        let base_med = median_us(&mut base_samples);
        print!("  {label:<12}: origin/main={base_med:6.2}us |");

        for &isa in &isas {
            let mut samples = Vec::with_capacity(ROUNDS);
            for round in 0..=ROUNDS {
                let t0 = Instant::now();
                for _ in 0..ITERS {
                    black_box(run_fill_noise_scans_simd(
                        isa,
                        black_box(&density),
                        SY,
                        AIR_START,
                        &mut gt_bits,
                        &mut le_bits,
                    ));
                }
                if round > 0 {
                    samples.push(t0.elapsed().as_secs_f64() * 1e6 / ITERS as f64);
                }
            }
            let med = median_us(&mut samples);
            print!("  {}={:5.2}us ({:4.2}x)", isa.as_str(), med, base_med / med);
        }
        println!();
    }

    println!(
        "\n--- 3. build_terrain_fused 256-Column Top Scan (16x384x16, air_start=128, median us/op) ---"
    );
    for label in ["dense", "sparse", "mixed"] {
        const SY: usize = 384;
        const AIR_START: usize = 128;
        const ITERS: usize = 400;
        let density = make_density_volume(label);
        let mut out = [-1i32; 256];

        let mut base_samples = Vec::with_capacity(ROUNDS);
        for round in 0..=ROUNDS {
            let t0 = Instant::now();
            for _ in 0..ITERS {
                run_column_top_origin_main(black_box(&density), SY, AIR_START, &mut out);
                black_box(out[0]);
            }
            if round > 0 {
                base_samples.push(t0.elapsed().as_secs_f64() * 1e6 / ITERS as f64);
            }
        }
        let base_med = median_us(&mut base_samples);
        print!("  {label:<12}: origin/main={base_med:6.2}us |");

        for &isa in &isas {
            let mut samples = Vec::with_capacity(ROUNDS);
            for round in 0..=ROUNDS {
                let t0 = Instant::now();
                for _ in 0..ITERS {
                    find_columns_last_gt_zero_with_isa(
                        isa,
                        black_box(&density),
                        SY,
                        AIR_START,
                        &mut out,
                    );
                    black_box(out[0]);
                }
                if round > 0 {
                    samples.push(t0.elapsed().as_secs_f64() * 1e6 / ITERS as f64);
                }
            }
            let med = median_us(&mut samples);
            print!("  {}={:5.2}us ({:4.2}x)", isa.as_str(), med, base_med / med);
        }
        println!();
    }
}
