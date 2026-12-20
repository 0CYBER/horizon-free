//! Load-side bench for `PalettedContainer::from_packed` (+ `unpack`): builds
//! saved-form palettes and packed indices for block and biome strategies
//! across palette sizes, then repeatedly loads them. The oracle is
//! independent of the container: expected cells are computed here directly
//! from the generated indices and palette, and every loaded container is
//! checked against them before timing. Prints one JSON line; `output_hash`
//! is an FNV digest of the actually unpacked values.
use horizon_core::paletted::{Kind, PaletteError, PalettedContainer, Strategy};
use std::hint::black_box;
use std::time::Instant;

const BASIS: u64 = 0xcbf2_9ce4_8422_2325;
fn fnv(h: u64, v: u64) -> u64 {
    let mut h = h;
    for b in v.to_le_bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
    }
    h
}
fn ceil_log2(n: usize) -> u8 {
    if n <= 1 {
        0
    } else {
        (usize::BITS - (n - 1).leading_zeros()) as u8
    }
}
/// Bits per index on disk for a palette of `len`, per strategy config.
fn disc_bits(strategy: Strategy, len: usize) -> u8 {
    if len == 1 {
        0
    } else {
        match strategy.kind {
            Kind::Blocks if len <= 16 => 4,
            _ => ceil_log2(len),
        }
    }
}
fn is_global(strategy: Strategy, len: usize) -> bool {
    match strategy.kind {
        Kind::Blocks | Kind::BlockBiomes => len > 256,
        Kind::Biomes => len > 8,
    }
}
struct Case {
    strategy: Strategy,
    palette: Vec<u32>,
    data: Option<Vec<u64>>,
    expected: Vec<u32>,
}
fn encode(bits: u8, entries: usize, idx: &[u32]) -> Vec<u64> {
    if bits == 0 {
        return Vec::new();
    }
    let per = 64 / usize::from(bits);
    let mut words = Vec::new();
    for chunk in idx.chunks(per) {
        let mut w = 0u64;
        for (k, &v) in chunk.iter().enumerate() {
            w |= u64::from(v) << (k * bits as usize);
        }
        words.push(w);
    }
    debug_assert_eq!(words.len(), entries.div_ceil(per));
    words
}
fn make_case(strategy: Strategy, len: usize, seed: &mut u64) -> Case {
    let entries = strategy.entries();
    let global = is_global(strategy, len);
    let mask_out: u32 = if global {
        (1u32 << strategy.global_bits) - 1
    } else {
        u32::MAX
    };
    let palette: Vec<u32> = (0..len)
        .map(|i| {
            let v = ((i as u64).wrapping_mul(0x9E37_79B1) >> 13) as u32;
            if global {
                v & mask_out
            } else {
                1000 + (v % 30000)
            }
        })
        .collect();
    let mut idx = Vec::with_capacity(entries);
    let mut expected = Vec::with_capacity(entries);
    for _ in 0..entries {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let v = ((*seed >> 33) as usize) % len;
        idx.push(v as u32);
        expected.push(palette[v]);
    }
    let bits = disc_bits(strategy, len);
    let data = if bits == 0 {
        None
    } else {
        Some(encode(bits, entries, &idx))
    };
    Case {
        strategy,
        palette,
        data,
        expected,
    }
}
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let small = args.iter().any(|a| a == "--small");
    let mut iterations: usize = if small { 30 } else { 3000 };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--iterations" {
            iterations = it.next().and_then(|v| v.parse().ok()).unwrap_or(iterations);
        }
    }
    let blocks = Strategy::blocks(15);
    let biomes = Strategy::biomes(7);
    let mut seed: u64 = 0x853c_49e6_748f_ea9b;
    let mut cases: Vec<Case> = Vec::new();
    for len in [
        1usize, 2, 3, 5, 16, 17, 33, 64, 65, 100, 129, 256, 257, 300, 512, 1024, 4096, 12000,
    ] {
        cases.push(make_case(blocks, len, &mut seed));
    }
    for len in [1usize, 2, 3, 4, 8, 9, 16, 32, 100] {
        cases.push(make_case(biomes, len, &mut seed));
    }

    // Oracle pass: independently computed expected cells vs actually loaded.
    let mut hash: u64 = BASIS;
    let mut scratches: Vec<Vec<u32>> = Vec::with_capacity(cases.len());
    for case in &cases {
        let c = PalettedContainer::from_packed(
            case.strategy,
            case.palette.clone(),
            case.data.as_deref(),
        )
        .expect("bench case must load");
        let mut out = vec![0u32; case.expected.len()];
        c.unpack(&mut out);
        assert_eq!(out, case.expected, "decoded cells differ from oracle");
        for &v in &out {
            hash = fnv(hash, u64::from(v));
        }
        for &v in &case.palette {
            hash = fnv(hash, u64::from(v));
        }
        scratches.push(out);
    }

    // Error oracle: first bad index in entry order, named exactly.
    {
        let strategy = blocks;
        let len = 300usize;
        let palette: Vec<u32> = (0..len).map(|i| i as u32 * 7 % 32768).collect();
        let mut idx = vec![3u32; strategy.entries()];
        idx[7] = 300;
        let data = encode(9, strategy.entries(), &idx);
        let err = PalettedContainer::from_packed(strategy, palette, Some(&data))
            .expect_err("index 300 of 300 must fail");
        assert_eq!(
            err,
            PaletteError::BadIndex {
                index: 300,
                palette: 300
            }
        );
        let short = PalettedContainer::from_packed(
            strategy,
            (0..300).collect(),
            Some(&data[..data.len() - 1]),
        )
        .expect_err("short data must fail");
        assert!(matches!(short, PaletteError::BadStorage { .. }));
    }

    // Timed load loop: palette vec is cloned per load (the owned input a
    // real load builds from NBT), the unpack scratch is reused.
    let start = Instant::now();
    let mut sink: u64 = 0;
    for _ in 0..iterations {
        for (case, scratch) in cases.iter().zip(scratches.iter_mut()) {
            let c = PalettedContainer::from_packed(
                case.strategy,
                case.palette.clone(),
                case.data.as_deref(),
            )
            .expect("bench case must load");
            c.unpack(scratch);
            sink ^= u64::from(scratch[0]) ^ u64::from(scratch[scratch.len() - 1]);
            black_box(&c);
        }
    }
    let elapsed = start.elapsed();
    let sections = (iterations * cases.len()) as u64;
    println!(
        "{{\"example\":\"paletted_load_bench\",\"total_ns\":{},\"ns_per_section\":{},\"iterations\":{},\"cases\":{},\"sections\":{},\"output_hash\":\"{:016x}\",\"mismatches\":0}}",
        elapsed.as_nanos(),
        elapsed.as_nanos() / u128::from(sections.max(1)),
        iterations,
        cases.len(),
        sections,
        hash,
    );
    black_box(sink);
}
