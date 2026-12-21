use super::*;
use crate::random::LegacyRandom;

/// The batched and unbatched volume loops, with and without a mask of needed Ys,
/// compared bit-for-bit against `main`'s verbatim reference implementation.
#[test]
fn batched_volume_is_bit_identical() {
    let scales = [
        0.0,
        -0.0,
        0.001,
        -0.001,
        0.125,
        -0.5,
        1.0,
        4.0,
        1e100,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ];
    let amplitudes = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
        f32::from_bits(1),
    ];
    for seed in [0, -1, 1234, i64::MIN] {
        let noise = PerlinNoise::new(&mut LegacyRandom::new(seed));
        let mut random = LegacyRandom::new(seed);
        for (width, height) in [1, 2, 3, 4, 5, 7, 8, 9, 31, 64, 65, 97]
            .into_iter()
            .map(|h| (2, h))
            .chain([(16, 1)])
        {
            for (case, &scale) in scales.iter().enumerate() {
                let minimum = [
                    [-17, -64, 49],
                    [i32::MAX, i32::MIN, -16777216],
                    [16777216, 33554431, -33554432],
                ][case % 3];
                let volume = DensityVolume::new(
                    [width, height, 2],
                    minimum,
                    [4, if case.is_multiple_of(3) { i32::MAX } else { 1 }, 16],
                )
                .unwrap();
                for fudge in [None, Some(0.125), Some(-0.25), Some(0.0), Some(f64::NAN)] {
                    let initial = [0.0, -0.0, 1.5, f32::from_bits(1)];
                    let mut expected: Vec<_> =
                        (0..volume.size() + 3).map(|i| initial[i % 4]).collect();
                    let (mut a, mut b, mut c) =
                        (expected.clone(), expected.clone(), expected.clone());
                    let amplitude = amplitudes[case % amplitudes.len()];
                    // No Y, every Y, and two random sets.
                    let needed = [
                        0,
                        u64::MAX,
                        random.next_long() as u64,
                        random.next_long() as u64,
                    ]
                    .repeat((width / 2) as usize);
                    let (s, f) = (scale, fudge);
                    crate::noise::reference::ref_add_to_volume(
                        noise.table(),
                        &mut expected,
                        volume,
                        s,
                        s,
                        amplitude,
                        f,
                    )
                    .unwrap();
                    noise
                        .add_volume::<false>(&mut a, volume, s, s, amplitude, f, None)
                        .unwrap();
                    noise
                        .add_volume::<true>(&mut b, volume, s, s, amplitude, f, None)
                        .unwrap();
                    noise
                        .add_volume::<true>(&mut c, volume, s, s, amplitude, f, Some(&needed))
                        .unwrap();
                    for (i, (((exp, a), b), c)) in
                        expected.iter().zip(&a).zip(&b).zip(&c).enumerate()
                    {
                        let case = (seed, height, scale, fudge, i);
                        assert_eq!(exp.to_bits(), a.to_bits(), "unbatched {case:?}");
                        assert_eq!(exp.to_bits(), b.to_bits(), "batched {case:?}");
                        // Unneeded Ys (and the tail) hold either the sample or the initial value.
                        let (column, y) = (i / height as usize, i % height as usize);
                        let read =
                            i < volume.size() && (height > 64 || (needed[column] >> y) & 1 == 1);
                        if read || c.to_bits() != initial[i % 4].to_bits() {
                            assert_eq!(exp.to_bits(), c.to_bits(), "needed {case:?}");
                        }
                    }
                }
            }
        }
    }
}

/// Volumes wider than `STACK_X` exercise both heap paths (`x_heap` and
/// `all_same_y`'s `xy_heap`) with non-zero `needed` masks, compared bit-for-bit
/// against `main`'s verbatim reference implementation.
#[test]
fn wide_volume_heap_path_with_nonzero_mask_matches_reference() {
    for seed in [0_i64, -1, 1234, i64::MIN] {
        let perlin = PerlinNoise::new(&mut LegacyRandom::new(seed));
        let smeared_scale = 0.125_f64;
        let smeared = SmearedPerlinNoise::new(&mut LegacyRandom::new(seed), smeared_scale);
        let mut rng = LegacyRandom::new(seed ^ 0x243f_6a88_85a3_08d3_i64);

        for size_x in [STACK_X as i32 + 1, 40, 64] {
            for (height, xz_scale, y_scale) in [
                (1_i32, 0.25_f64, 0.25_f64),
                (5, 0.25, 0.0),
                (17, 0.125, 0.5),
                (64, 0.25, 0.125),
                (65, 0.25, 0.25),
            ] {
                let volume =
                    DensityVolume::new([size_x, height, 2], [-19, -32, 41], [3, 1, 5]).unwrap();
                let [sx, sy, sz] = volume.sizes();
                let columns = sx * sz;
                let mut needed = vec![0_u64; columns];
                for col in 0..columns {
                    needed[col] = match col % 5 {
                        0 => 0,
                        1 => u64::MAX,
                        2 => 1_u64 << (col % sy.min(64)),
                        3 if sy < 64 => 1_u64 << sy,
                        _ => (rng.next_long() as u64) | 1,
                    };
                }
                let initial: Vec<f32> = (0..volume.size() + 5)
                    .map(|i| [0.0, -0.0, 1.25, f32::from_bits(1)][i % 4])
                    .collect();
                let amp = -0.75_f32;

                // PerlinNoise
                let mut exp_p = initial.clone();
                crate::noise::reference::ref_add_to_volume(
                    perlin.table(),
                    &mut exp_p,
                    volume,
                    xz_scale,
                    y_scale,
                    amp,
                    None,
                )
                .unwrap();
                let mut got_p_full = initial.clone();
                let mut got_p_masked = initial.clone();
                perlin
                    .add_to_volume(&mut got_p_full, volume, xz_scale, y_scale, amp)
                    .unwrap();
                perlin
                    .add_to_needed(&mut got_p_masked, volume, xz_scale, y_scale, amp, &needed)
                    .unwrap();
                for (i, ((&exp, &full), &masked)) in
                    exp_p.iter().zip(&got_p_full).zip(&got_p_masked).enumerate()
                {
                    assert_eq!(
                        exp.to_bits(),
                        full.to_bits(),
                        "wide perlin full seed={seed} sx={size_x} sy={height} i={i}"
                    );
                    let read =
                        i < volume.size() && (sy > 64 || (needed[i / sy] >> (i % sy)) & 1 == 1);
                    if read || masked.to_bits() != initial[i].to_bits() {
                        assert_eq!(
                            exp.to_bits(),
                            masked.to_bits(),
                            "wide perlin masked seed={seed} sx={size_x} sy={height} i={i}"
                        );
                    }
                }

                // SmearedPerlinNoise
                let mut exp_s = initial.clone();
                crate::noise::reference::ref_add_to_volume(
                    smeared.table(),
                    &mut exp_s,
                    volume,
                    xz_scale,
                    y_scale,
                    amp,
                    Some(smeared_scale),
                )
                .unwrap();
                let mut got_s_full = initial.clone();
                let mut got_s_masked = initial.clone();
                smeared
                    .add_to_volume(&mut got_s_full, volume, xz_scale, y_scale, amp)
                    .unwrap();
                smeared
                    .add_to_needed(&mut got_s_masked, volume, xz_scale, y_scale, amp, &needed)
                    .unwrap();
                for (i, ((&exp, &full), &masked)) in
                    exp_s.iter().zip(&got_s_full).zip(&got_s_masked).enumerate()
                {
                    assert_eq!(
                        exp.to_bits(),
                        full.to_bits(),
                        "wide smeared full seed={seed} sx={size_x} sy={height} i={i}"
                    );
                    let read =
                        i < volume.size() && (sy > 64 || (needed[i / sy] >> (i % sy)) & 1 == 1);
                    if read || masked.to_bits() != initial[i].to_bits() {
                        assert_eq!(
                            exp.to_bits(),
                            masked.to_bits(),
                            "wide smeared masked seed={seed} sx={size_x} sy={height} i={i}"
                        );
                    }
                }
            }
        }
    }
}

struct NegZeroOffsetRandom {
    step: usize,
    swaps: [i32; 256],
}

impl NegZeroOffsetRandom {
    fn new(swaps: [i32; 256]) -> Self {
        Self { step: 0, swaps }
    }
}

struct NegZeroPositional;

impl crate::random::PositionalRandom for NegZeroPositional {
    type Source = NegZeroOffsetRandom;
    fn at(&self, _position: crate::position::BlockPos) -> Self::Source {
        unreachable!()
    }
    fn from_seed(&self, _seed: i64) -> Self::Source {
        unreachable!()
    }
    fn from_hash_of(&self, _name: &str) -> Self::Source {
        unreachable!()
    }
    fn from_hash_of_utf16(&self, _name: &[u16]) -> Self::Source {
        unreachable!()
    }
}

impl RandomSource for NegZeroOffsetRandom {
    type Positional = NegZeroPositional;
    fn set_seed(&mut self, _seed: i64) {}
    fn next_int(&mut self) -> i32 {
        0
    }
    fn next_int_bound(&mut self, bound: i32) -> Result<i32, crate::random::InvalidBound> {
        if bound <= 0 {
            return Err(crate::random::InvalidBound);
        }
        let draw = self.swaps[self.step];
        self.step += 1;
        Ok(draw)
    }
    fn next_long(&mut self) -> i64 {
        0
    }
    fn next_boolean(&mut self) -> bool {
        false
    }
    fn next_float(&mut self) -> f32 {
        0.0
    }
    fn next_double(&mut self) -> f64 {
        -0.0
    }
    fn next_gaussian(&mut self) -> f64 {
        0.0
    }
    fn fork_positional(&mut self) -> Self::Positional {
        NegZeroPositional
    }
    fn fork(&mut self) -> Self {
        Self::new(self.swaps)
    }
}

/// A custom `RandomSource` returning `-0.0` offsets must preserve the sign
/// of zero across `get3`, `get2`, and `NoiseStack::get3`.
#[test]
fn neg_zero_offset_preserves_zero_sign() {
    // Produces P(1)=6, P(6)=2, P(2)=5, P(5)=1 with all other entries fixed.
    let mut swaps = [0_i32; 256];
    swaps[1] = 5;
    swaps[2] = 3;
    swaps[5] = 1;
    let noise = PerlinNoise::new(&mut NegZeroOffsetRandom::new(swaps));
    assert_eq!(
        noise.table().offsets().map(f64::to_bits),
        [(-0.0_f64).to_bits(); 3]
    );
    assert_eq!(noise.table().permutations()[1], 6);
    assert_eq!(noise.table().permutations()[6], 2);
    assert_eq!(noise.table().permutations()[2], 5);
    assert_eq!(noise.table().permutations()[5], 1);

    // Uses `main`'s verbatim pre-PR `coordinates` + `gradients` + `corner_values` + `lerp3`
    // scalar reference in `noise::reference`, independent of `sample` / `sample_fast`.
    let reference_get3 =
        |x: f64, y: f64, z: f64| crate::noise::reference::ref_perlin_get3(noise.table(), x, y, z);

    assert_eq!(noise.get3(-0.0, 0.0, -0.0).to_bits(), 0.0_f32.to_bits());
    assert_eq!(noise.get2(-0.0, -0.0).to_bits(), 0.0_f32.to_bits());
    assert_eq!(noise.get3(-0.0, -0.0, -0.0).to_bits(), (-0.0_f32).to_bits());

    let zeros = [0.0_f64, -0.0_f64];
    for x in zeros {
        for z in zeros {
            assert_eq!(
                noise.get2(x, z).to_bits(),
                reference_get3(wrap(x), 0.0, wrap(z)).to_bits(),
                "get2({x:?}, {z:?})"
            );
            assert_eq!(
                noise.get3_y0(x, z).to_bits(),
                reference_get3(x, 0.0, z).to_bits(),
                "get3_y0({x:?}, {z:?})"
            );
            for y in zeros {
                assert_eq!(
                    noise.get3(x, y, z).to_bits(),
                    reference_get3(x, y, z).to_bits(),
                    "get3({x:?}, {y:?}, {z:?})"
                );
            }
        }
    }

    let sampler: std::sync::Arc<dyn crate::noise::Noise> = std::sync::Arc::new(noise.clone());
    for freq in [1.0_f64, -1.0_f64] {
        let mut builder = crate::noise::NoiseStack::builder();
        builder.add(std::sync::Arc::clone(&sampler), freq, 1.0);
        let stack = builder.build().unwrap();
        for x in zeros {
            for z in zeros {
                assert_eq!(
                    crate::noise::Noise::get2(&stack, x, z).to_bits(),
                    (0.0_f32 + 1.0_f32 * reference_get3(wrap(x * freq), 0.0, wrap(z * freq)))
                        .to_bits(),
                    "stack get2({x:?}, {z:?}) freq={freq}"
                );
                for y in zeros {
                    assert_eq!(
                        crate::noise::Noise::get3(&stack, x, y, z).to_bits(),
                        (0.0_f32 + 1.0_f32 * reference_get3(x * freq, y * freq, z * freq))
                            .to_bits(),
                        "stack get3({x:?}, {y:?}, {z:?}) freq={freq}"
                    );
                }
            }
        }
    }

    // Batch `sample_points` on raw `PerlinNoise` must preserve `-0.0` across all ISAs
    // (both 1-point scalar fallback and multi-point SIMD lanes) and leave unpaired
    // output slots untouched.
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    let mut zs = Vec::new();
    for _ in 0..2 {
        for x in zeros {
            for y in zeros {
                for z in zeros {
                    xs.push(x);
                    ys.push(y);
                    zs.push(z);
                }
            }
        }
    }
    let expected_raw: Vec<u32> = xs
        .iter()
        .zip(&ys)
        .zip(&zs)
        .map(|((&x, &y), &z)| reference_get3(x, y, z).to_bits())
        .collect();
    for isa in Isa::supported_list() {
        // 1-point batch: (-0.0, -0.0, -0.0) -> -0.0.
        let mut single = [7.0_f32, 9.0_f32];
        noise.sample_points_with_isa(&[-0.0], &[-0.0], &[-0.0], &mut single, isa);
        assert_eq!(single[0].to_bits(), (-0.0_f32).to_bits(), "{isa:?} 1pt");
        assert_eq!(single[1].to_bits(), 9.0_f32.to_bits(), "{isa:?} unpaired");

        // Empty coordinate slice leaves output untouched.
        let mut untouched = [7.0_f32];
        noise.sample_points_with_isa(&[], &[0.0], &[0.0], &mut untouched, isa);
        assert_eq!(untouched[0].to_bits(), 7.0_f32.to_bits(), "{isa:?} empty");

        // Multi-point batch exercises SIMD lanes (16 points) plus unpaired trailing sentinel.
        let mut got = vec![42.0_f32; xs.len() + 1];
        noise.sample_points_with_isa(&xs, &ys, &zs, &mut got, isa);
        for (i, &exp) in expected_raw.iter().enumerate() {
            assert_eq!(
                got[i].to_bits(),
                exp,
                "{isa:?} batch[{i}] ({:?}, {:?}, {:?})",
                xs[i],
                ys[i],
                zs[i]
            );
        }
        assert_eq!(got[xs.len()].to_bits(), 42.0_f32.to_bits(), "{isa:?} tail");
    }

    // Also check through the `Noise::sample_points` trait method directly.
    let mut trait_out = [7.0_f32; 2];
    crate::noise::Noise::sample_points(&noise, &[-0.0], &[-0.0], &[-0.0], &mut trait_out);
    assert_eq!(trait_out[0].to_bits(), (-0.0_f32).to_bits());
    assert_eq!(trait_out[1].to_bits(), 7.0_f32.to_bits());
    let mut trait_empty = [7.0_f32];
    crate::noise::Noise::sample_points(&noise, &[], &[0.0], &[0.0], &mut trait_empty);
    assert_eq!(trait_empty[0].to_bits(), 7.0_f32.to_bits());
}

/// An accepted all-zero needed mask returns immediately without touching the
/// buffer, while still validating buffer length and preserving fallbacks for
/// short masks or tall volumes (> 64 Ys).
#[test]
fn all_zero_needed_mask_skips_wide_volume_and_preserves_fallbacks() {
    let noise = PerlinNoise::new(&mut LegacyRandom::new(0));
    let smeared = SmearedPerlinNoise::new(&mut LegacyRandom::new(0), 0.125);

    let wide_x = 1_048_576_i32;
    let wide = DensityVolume::new([wide_x, 1, 1], [0; 3], [1; 3]).unwrap();
    let mut needed = vec![0_u64; wide_x as usize + 1];
    // Trailing entry outside the used column range must be ignored.
    needed[wide_x as usize] = u64::MAX;

    // Buffer validation must still reject short buffers before early return.
    let mut short_buf = vec![1.25_f32; 4];
    assert_eq!(
        noise.add_to_needed(&mut short_buf, wide, 0.25, 0.25, 1.0, &needed),
        Err(DensityError::BufferTooShort)
    );
    assert_eq!(
        smeared.add_to_needed(&mut short_buf, wide, 0.25, 0.25, 1.0, &needed),
        Err(DensityError::BufferTooShort)
    );

    let mut wide_buf = vec![1.25_f32; wide.size()];
    noise
        .add_to_needed(&mut wide_buf, wide, 0.25, 0.25, 1.0, &needed)
        .unwrap();
    smeared
        .add_to_needed(&mut wide_buf, wide, 0.25, 0.25, 1.0, &needed)
        .unwrap();
    assert!(wide_buf.iter().all(|v| v.to_bits() == 1.25_f32.to_bits()));

    // High bits above `size_y` select no in-range Y samples.
    let small = DensityVolume::new([2, 3, 2], [-3, 5, 7], [2, 1, 3]).unwrap();
    let high_only = [1_u64 << 3; 4];
    let mut high_buf = vec![2.5_f32; small.size()];
    noise
        .add_to_needed(&mut high_buf, small, 0.25, 0.25, 1.0, &high_only)
        .unwrap();
    assert!(high_buf.iter().all(|v| v.to_bits() == 2.5_f32.to_bits()));

    // A mask shorter than `size_x * size_z` falls back to adding every sample.
    let short_mask = [0_u64; 3];
    let mut expected = vec![0.5_f32; small.size()];
    let mut actual = expected.clone();
    noise
        .add_to_volume(&mut expected, small, 0.25, 0.25, 1.0)
        .unwrap();
    noise
        .add_to_needed(&mut actual, small, 0.25, 0.25, 1.0, &short_mask)
        .unwrap();
    assert_eq!(
        actual.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
    );

    // Volumes taller than 64 Ys ignore the mask and add every sample.
    let tall = DensityVolume::new([2, 65, 2], [0; 3], [1; 3]).unwrap();
    let zero_mask = [0_u64; 4];
    let mut tall_expected = vec![0.5_f32; tall.size()];
    let mut tall_actual = tall_expected.clone();
    noise
        .add_to_volume(&mut tall_expected, tall, 0.25, 0.25, 1.0)
        .unwrap();
    noise
        .add_to_needed(&mut tall_actual, tall, 0.25, 0.25, 1.0, &zero_mask)
        .unwrap();
    assert_eq!(
        tall_actual.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        tall_expected
            .iter()
            .map(|v| v.to_bits())
            .collect::<Vec<_>>()
    );
}

/// Directly compares `get2`, `get3`, `get3_y0`, and `NoiseStack` against
/// `main`'s verbatim scalar reference across seeds, explicitly hitting
/// `cell_x = 255` (the `perm[256]` mirror), negative cells, and `|x|` near `2^24`.
#[test]
fn scalar_fast_paths_match_reference_at_wrap_and_negative_cells() {
    use crate::noise::{Noise, NoiseStack};
    use std::sync::Arc;

    let half = f64::from_bits(16_777_216.0_f64.to_bits() - 1);
    let target_cells = [-257_i32, -256, -255, -2, -1, 0, 254, 255, 256];

    for seed in [0_i64, -1, 1234, i64::MIN] {
        let noise = PerlinNoise::new(&mut LegacyRandom::new(seed));
        let second = PerlinNoise::new(&mut LegacyRandom::new(seed.wrapping_add(17)));
        let [ox, oy, oz] = *noise.table().offsets();

        let mut builder = NoiseStack::builder();
        builder
            .add(Arc::new(noise.clone()), 1.0, 0.5)
            .add(Arc::new(second.clone()), -1.0, -0.25);
        let stack = builder.build().unwrap();

        let coord = |target: i32, offset: f64| f64::from(target) + 0.375 - offset;

        let mut xs = Vec::with_capacity(target_cells.len() + 10);
        for cx in target_cells {
            let x = coord(cx, ox);
            assert_eq!(floor_i32(wrap(x) + ox), cx);
            xs.push(x);
        }
        let x_near_pos_255 = 16_776_960.0 + (255.375 - ox);
        let x_near_neg_255 = -16_777_216.0 + (255.375 - ox);
        assert_eq!(floor_i32(wrap(x_near_pos_255) + ox) & 255, 255);
        assert_eq!(floor_i32(wrap(x_near_neg_255) + ox) & 255, 255);
        xs.extend_from_slice(&[
            -16_777_217.25,
            -16_777_216.0,
            -half,
            -(16_777_216.0 - 0.375),
            x_near_neg_255,
            x_near_pos_255,
            16_777_216.0 - 0.375,
            half,
            16_777_216.0,
            16_777_217.25,
        ]);

        let mut zs = Vec::with_capacity(7);
        for cz in [-256_i32, -1, 0, 255, 256] {
            let z = coord(cz, oz);
            assert_eq!(floor_i32(wrap(z) + oz), cz);
            zs.push(z);
        }
        zs.extend_from_slice(&[-half, 16_777_216.0]);

        let ys = [
            0.0_f64,
            -0.0,
            coord(-1, oy),
            coord(0, oy),
            coord(255, oy),
            16_777_216.0,
        ];
        assert_eq!(floor_i32(wrap(ys[2]) + oy), -1);
        assert_eq!(floor_i32(wrap(ys[4]) + oy), 255);

        for &x in &xs {
            for &z in &zs {
                assert_eq!(
                    noise.get2(x, z).to_bits(),
                    crate::noise::reference::ref_perlin_get2(noise.table(), x, z).to_bits(),
                    "get2 seed={seed} ({x:?}, {z:?})"
                );
                assert_eq!(
                    noise.get3_y0(x, z).to_bits(),
                    crate::noise::reference::ref_perlin_get3(noise.table(), x, 0.0, z).to_bits(),
                    "get3_y0 seed={seed} ({x:?}, {z:?})"
                );
                let expected_stack_get2 = (0.0_f32
                    + 0.5_f32
                        * crate::noise::reference::ref_perlin_get2(
                            noise.table(),
                            x * 1.0,
                            z * 1.0,
                        ))
                    + (-0.25_f32)
                        * crate::noise::reference::ref_perlin_get2(second.table(), -x, -z);
                assert_eq!(
                    stack.get2(x, z).to_bits(),
                    expected_stack_get2.to_bits(),
                    "stack.get2 seed={seed} ({x:?}, {z:?})"
                );
                for &y in &ys {
                    assert_eq!(
                        noise.get3(x, y, z).to_bits(),
                        crate::noise::reference::ref_perlin_get3(noise.table(), x, y, z).to_bits(),
                        "get3 seed={seed} ({x:?}, {y:?}, {z:?})"
                    );
                    let expected_stack_get3 = (0.0_f32
                        + 0.5_f32
                            * crate::noise::reference::ref_perlin_get3(
                                noise.table(),
                                x * 1.0,
                                y * 1.0,
                                z * 1.0,
                            ))
                        + (-0.25_f32)
                            * crate::noise::reference::ref_perlin_get3(second.table(), -x, -y, -z);
                    assert_eq!(
                        stack.get3(x, y, z).to_bits(),
                        expected_stack_get3.to_bits(),
                        "stack.get3 seed={seed} ({x:?}, {y:?}, {z:?})"
                    );
                }
            }
        }
    }
}

fn assert_masked_matches(
    label: &str,
    height: usize,
    needed: &[u64],
    initial: &[f32],
    expected: &[f32],
    got: &[f32],
) {
    for (i, (e, g)) in expected.iter().zip(got).enumerate() {
        let (col, y) = (i / height, i % height);
        let read = height > 64 || ((needed[col] >> y) & 1 == 1);
        if read || g.to_bits() != initial[i].to_bits() {
            assert_eq!(e.to_bits(), g.to_bits(), "{label} idx={i}");
        }
    }
}

/// Verifies that every runtime-supported ISA (`Scalar`, `Sse2`, `Sse41`, `Avx2`, `Avx512F`,
/// `Neon`, `Wasm128`) produces bit-for-bit identical output to `ref_add_to_volume` across
/// heights, edge scales, `NaN`/`-0.0`/`±∞`, `fudge`, and `needed` masks.
#[test]
fn all_supported_isas_match_reference_bit_for_bit() {
    let isas = Isa::supported_list();
    assert!(!isas.is_empty());
    let scales = [
        0.0,
        -0.0,
        0.015_625,
        0.125,
        0.25,
        1.0,
        -0.75,
        f64::NAN,
        f64::INFINITY,
    ];
    for seed in [0_i64, -1, 1234] {
        let mut rng = LegacyRandom::new(seed);
        let noise = PerlinNoise::new(&mut rng);
        for height in [1, 3, 4, 7, 8, 9, 16, 17, 49, 64, 65] {
            let vol = DensityVolume::new([3, height, 3], [-16, -64, 32], [4, 8, 4]).unwrap();
            let needed: Vec<u64> = (0..9).map(|_| rng.next_long() as u64).collect();
            for &scale in &scales {
                for fudge in [None, Some(0.125)] {
                    let initial: Vec<f32> = (0..vol.size())
                        .map(|i| [0.0, -0.0, 1.25, f32::from_bits(1)][i % 4])
                        .collect();
                    let mut expected = initial.clone();
                    crate::noise::reference::ref_add_to_volume(
                        noise.table(),
                        &mut expected,
                        vol,
                        scale,
                        scale,
                        0.5,
                        fudge,
                    )
                    .unwrap();
                    horizon_simd::testing::assert_all_isas_bit_exact(
                        &format!("full seed={seed} h={height} scale={scale:?} fudge={fudge:?}"),
                        Some(&expected),
                        |isa| {
                            let mut full = initial.clone();
                            noise
                                .add_volume_with_isa::<true>(
                                    &mut full, vol, scale, scale, 0.5, fudge, None, isa,
                                )
                                .unwrap();
                            full
                        },
                    );
                    for &isa in &isas {
                        let mut masked = initial.clone();
                        noise
                            .add_volume_with_isa::<true>(
                                &mut masked,
                                vol,
                                scale,
                                scale,
                                0.5,
                                fudge,
                                Some(&needed),
                                isa,
                            )
                            .unwrap();
                        assert_masked_matches(
                            &format!(
                                "masked isa={isa:?} seed={seed} h={height} scale={scale:?} fudge={fudge:?}"
                            ),
                            height as usize,
                            &needed,
                            &initial,
                            &expected,
                            &masked,
                        );
                    }
                }
            }
        }
    }
}

/// Exercises heap/large-volume paths (`size_x > STACK_X`, `size_z > STACK_X`,
/// `size_y > STACK_Y`, and `same_run` `u16` saturation at `height > 65_535`) plus poisoned
/// partial `xy_perm` multi-X masked columns across every supported ISA.
#[test]
fn all_supported_isas_handle_wide_tall_and_sparse_edge_cases() {
    let noise = PerlinNoise::new(&mut LegacyRandom::new(0x1357_2468));

    // 1. Wide X (> STACK_X), wide Z (> STACK_X), tall Y (> STACK_Y), and u16 `same_run` saturation.
    for (label, dims, min, step, xz_scale, y_scale) in [
        (
            "wide_x",
            [36, 17, 3],
            [-13, -64, 29],
            [3, 2, 5],
            0.25_f64,
            0.25_f64,
        ),
        ("wide_z", [3, 17, 36], [-13, -64, 29], [3, 2, 5], 0.25, 0.25),
        (
            "tall_y",
            [2, 400, 2],
            [-13, -64, 29],
            [3, 2, 5],
            0.125,
            0.125,
        ),
        ("sat_u16", [1, 65_600, 1], [3, 0, -5], [1, 1, 1], 0.25, 1e-6),
    ] {
        let vol = DensityVolume::new(dims, min, step).unwrap();
        let initial = vec![0.25_f32; vol.size()];
        let mut expected = initial.clone();
        crate::noise::reference::ref_add_to_volume(
            noise.table(),
            &mut expected,
            vol,
            xz_scale,
            y_scale,
            0.5,
            None,
        )
        .unwrap();
        horizon_simd::testing::assert_all_isas_bit_exact(label, Some(&expected), |isa| {
            let mut got = initial.clone();
            noise
                .add_volume_with_isa::<true>(&mut got, vol, xz_scale, y_scale, 0.5, None, None, isa)
                .unwrap();
            got
        });
    }

    // 2. Multi-X sparse masks alternating disjoint bit positions between adjacent X columns
    //    so any stale `xy_perm` row left over from `x - 1` would corrupt lanes.
    let sparse_vol = DensityVolume::new([6, 49, 5], [-16, -64, 32], [4, 8, 4]).unwrap();
    let [sx, sy, sz] = sparse_vol.sizes();
    let mut needed = vec![0_u64; sx * sz];
    for z in 0..sz {
        for x in 0..sx {
            needed[z + x * sz] = match x % 3 {
                0 => 0x0000_0000_0000_0055,
                1 => 0x0001_5500_0000_0000,
                _ => 0x0000_00AA_AA00_0000,
            };
        }
    }
    let initial: Vec<f32> = (0..sparse_vol.size())
        .map(|i| [0.0, -0.0, 1.5, -2.25][i % 4])
        .collect();
    let mut expected = initial.clone();
    crate::noise::reference::ref_add_to_volume(
        noise.table(),
        &mut expected,
        sparse_vol,
        0.25,
        0.25,
        0.5,
        None,
    )
    .unwrap();
    for isa in Isa::supported_list() {
        let mut got = initial.clone();
        noise
            .add_volume_with_isa::<true>(
                &mut got,
                sparse_vol,
                0.25,
                0.25,
                0.5,
                None,
                Some(&needed),
                isa,
            )
            .unwrap();
        assert_masked_matches(
            &format!("sparse stale xy isa={isa:?}"),
            sy,
            &needed,
            &initial,
            &expected,
            &got,
        );
    }
}

#[test]
fn surface_2d_matches_reference_across_all_isas_widths_and_frequencies() {
    let noise = PerlinNoise::new(&mut LegacyRandom::new(0x5eed_cafe));
    for size_x in [1_i32, 3, 4, 5, 8, 15, 16, 17, 33] {
        for xz_scale in [0.015_625_f64, 0.25, 0.75] {
            let volume = DensityVolume::new([size_x, 1, 5], [-17, 64, 31], [1, 1, 1]).unwrap();
            let initial: Vec<f32> = (0..volume.size())
                .map(|i| (i as f32 - 11.0) * 0.125)
                .collect();
            let mut expected = initial.clone();
            crate::noise::reference::ref_add_to_volume(
                noise.table(),
                &mut expected,
                volume,
                xz_scale,
                0.0,
                0.75,
                None,
            )
            .unwrap();
            horizon_simd::testing::assert_all_isas_bit_exact(
                &format!("surface_2d size_x={size_x} xz_scale={xz_scale}"),
                Some(&expected),
                |isa| {
                    let mut got = initial.clone();
                    noise
                        .add_volume_with_isa::<true>(
                            &mut got, volume, xz_scale, 0.0, 0.75, None, None, isa,
                        )
                        .unwrap();
                    got
                },
            );
        }
    }
}

#[test]
fn batched_points_and_y0_match_scalar_get3_across_all_isas() {
    let noise = PerlinNoise::new(&mut LegacyRandom::new(0x1234_5678));
    let len = 137;
    let mut xs: Vec<f64> = (0..len)
        .map(|i| (i as f64 - 68.5) * 1.375 + ((i % 7) as f64) * 13.25)
        .collect();
    let mut ys: Vec<f64> = (0..len)
        .map(|i| match i % 9 {
            0 => 0.0,
            1 => -0.0,
            _ => (i as f64 - 40.0) * 0.625,
        })
        .collect();
    let mut zs: Vec<f64> = (0..len)
        .map(|i| (95.0 - i as f64) * 2.125 - ((i % 5) as f64) * 7.5)
        .collect();
    // Exercise huge wrap coordinates and NaN shifts.
    xs[3] = 4.0e7;
    zs[3] = -5.5e7;
    xs[11] = f64::NAN;
    ys[19] = f64::NAN;
    zs[27] = -0.0;

    for freq in [1.0 / 64.0, 0.25] {
        let initial: Vec<f32> = (0..len).map(|i| (i as f32) * 0.03125 - 1.0).collect();
        let mut expected_3d = initial.clone();
        let mut expected_y0 = initial.clone();
        for i in 0..len {
            expected_3d[i] += 0.5 * noise.get3(xs[i] * freq, ys[i] * freq, zs[i] * freq);
            expected_y0[i] += 0.5 * noise.get3_y0(xs[i] * freq, zs[i] * freq);
        }
        for isa in Isa::supported_list() {
            let mut got_3d = initial.clone();
            noise.add_points_with_isa(&xs, &ys, &zs, freq, 0.5, &mut got_3d, isa);
            let mut got_y0 = initial.clone();
            noise.add_points_y0_with_isa(&xs, &zs, freq, 0.5, &mut got_y0, isa);
            for i in 0..len {
                if expected_3d[i].is_nan() {
                    assert!(got_3d[i].is_nan(), "3d NaN mismatch idx={i} isa={isa:?}");
                } else {
                    assert_eq!(
                        got_3d[i].to_bits(),
                        expected_3d[i].to_bits(),
                        "3d bit mismatch freq={freq} idx={i} isa={isa:?}"
                    );
                }
                if expected_y0[i].is_nan() {
                    assert!(got_y0[i].is_nan(), "y0 NaN mismatch idx={i} isa={isa:?}");
                } else {
                    assert_eq!(
                        got_y0[i].to_bits(),
                        expected_y0[i].to_bits(),
                        "y0 bit mismatch freq={freq} idx={i} isa={isa:?}"
                    );
                }
            }
        }
    }
}
