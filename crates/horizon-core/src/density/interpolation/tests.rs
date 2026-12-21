use super::*;

#[test]
fn sparse_pointwise_interpolation_reuses_corners_without_changing_bits() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct CountingDensity(AtomicUsize);

    impl DensitySampler for CountingDensity {
        fn sample_value(
            &self,
            _: &mut SamplerContext,
            [x, y, z]: [i32; 3],
        ) -> Result<f32, SampleError> {
            Ok((x * x + y * y * 31 - z * x) as f32 / 7.0)
        }

        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            output: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            visit(volume, |index, pos| {
                output[index] = self.sample_value(context, pos)?;
                Ok(())
            })
        }

        fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
            Some(Vec::new())
        }
    }

    let child = Arc::new(CountingDensity::default());
    let sampler = InterpolatedSampler::new(child.clone(), 4, 8).unwrap();
    let mut context = SamplerContext::sparse();
    // Includes an aligned point, negative coordinates and a Y cell boundary.
    let volume = DensityVolume::new([2, 9, 1], [-4, -2, 0], [3, 1, 1]).unwrap();
    let mut expected = vec![0; volume.size()];
    visit(volume, |index, pos| {
        expected[index] = sampler.sample_value(&mut context, pos)?.to_bits();
        Ok(())
    })
    .unwrap();
    let scalar_fills = child.0.swap(0, Ordering::Relaxed);

    let mut actual = vec![0.0; volume.size()];
    sampler
        .sample_volume(&mut context, &mut actual, volume)
        .unwrap();
    assert_eq!(
        actual.into_iter().map(f32::to_bits).collect::<Vec<_>>(),
        expected
    );
    assert_eq!(scalar_fills, 17);
    assert_eq!(child.0.load(Ordering::Relaxed), 1);
}

/// An input with a different value at every block: ordinary values of very
/// different magnitudes, and now and then a NaN, an infinity, a signed zero or
/// a subnormal, so a changed operation or operand order would show.
#[derive(Debug)]
struct Lattice;
impl Lattice {
    fn value(position: [i32; 3]) -> f32 {
        let mut hash = (position[0] as u32).wrapping_mul(0x9E37_79B1)
            ^ (position[1] as u32).wrapping_mul(0x85EB_CA77)
            ^ (position[2] as u32).wrapping_mul(0xC2B2_AE3D);
        hash ^= hash >> 15;
        hash = hash.wrapping_mul(0x2C1B_3C6D);
        hash ^= hash >> 13;
        const SPECIAL: [f32; 8] = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.0,
            -0.0,
            1e-40,
            -3e38,
            3e38,
        ];
        const SCALE: [f32; 4] = [1.0, 1e-3, 1e30, 3e-39];
        if hash.is_multiple_of(23) {
            SPECIAL[(hash >> 5) as usize % 8]
        } else {
            ((hash >> 8) as f32 / (1 << 24) as f32 - 0.5) * SCALE[(hash >> 3) as usize % 4]
        }
    }
}
impl DensitySampler for Lattice {
    fn sample_value(&self, _: &mut SamplerContext, position: [i32; 3]) -> Result<f32, SampleError> {
        Ok(Self::value(position))
    }
}

/// Vanilla 26.4's `PolymorphicUpscaler.fillCell` for linear axes,
/// transcribed (it carries a cell's top corners over to the next cell up;
/// they are the same samples read again here).
fn vanilla(cell_xz: i32, cell_y: i32, volume: DensityVolume) -> Vec<f32> {
    let size = [cell_xz, cell_y, cell_xz];
    let y_inv = 1.0 / cell_y as f32;
    let (min, max) = (volume.minimum(), volume.maximum());
    let first: [i32; 3] = std::array::from_fn(|i| min[i].div_euclid(size[i]));
    let count: [i32; 3] = std::array::from_fn(|i| max[i].div_euclid(size[i]) - first[i] + 1);
    let cells: [i32; 3] =
        std::array::from_fn(|i| count[i] + i32::from(max[i].rem_euclid(size[i]) != 0));
    let corner = |x: i32, y: i32, z: i32| {
        Lattice::value([
            (first[0] + x) * size[0],
            (first[1] + y) * size[1],
            (first[2] + z) * size[2],
        ])
    };
    let lerp = |delta: f32, start: f32, end: f32| (1.0 - delta) * start + delta * end;
    let sizes = volume.sizes().map(|size| size as i32);
    let mut output = vec![f32::NAN; volume.size()];
    for cell_z in 0..count[2] {
        let next_z = (cell_z + 1).min(cells[2] - 1);
        for cell_x in 0..count[0] {
            let next_x = (cell_x + 1).min(cells[0] - 1);
            for cell_y in 0..count[1] {
                let next_y = (cell_y + 1).min(cells[1] - 1);
                let (v000, v100) = (
                    corner(cell_x, cell_y, cell_z),
                    corner(next_x, cell_y, cell_z),
                );
                let (v010, v110) = (
                    corner(cell_x, next_y, cell_z),
                    corner(next_x, next_y, cell_z),
                );
                let (v001, v101) = (
                    corner(cell_x, cell_y, next_z),
                    corner(next_x, cell_y, next_z),
                );
                let (v011, v111) = (
                    corner(cell_x, next_y, next_z),
                    corner(next_x, next_y, next_z),
                );
                let out: [i32; 3] = std::array::from_fn(|i| {
                    (first[i] + [cell_x, cell_y, cell_z][i]) * size[i] - min[i]
                });
                let lo = out.map(|out| 0.max(-out));
                let hi: [i32; 3] = std::array::from_fn(|i| size[i].min(sizes[i] - out[i]) - 1);
                for x in lo[0]..=hi[0] {
                    let alpha_x = x as f32 / cell_xz as f32;
                    let v0_ = lerp(alpha_x, v000, v100);
                    let v1_ = lerp(alpha_x, v010, v110);
                    let v2_ = lerp(alpha_x, v001, v101);
                    let v3_ = lerp(alpha_x, v011, v111);
                    for z in lo[2]..=hi[2] {
                        let alpha_z = z as f32 / cell_xz as f32;
                        let low = lerp(alpha_z, v0_, v2_);
                        let high = lerp(alpha_z, v1_, v3_);
                        let step = (high - low) * y_inv;
                        let at = [out[0] + x, out[1] + lo[1], out[2] + z].map(|v| v as usize);
                        let index = volume.index(at).unwrap();
                        let length = (hi[1] - lo[1] + 1) as usize;
                        for (offset, slot) in output[index..index + length].iter_mut().enumerate() {
                            *slot = low + step * (lo[1] + offset as i32) as f32;
                        }
                    }
                }
            }
        }
    }
    output
}

fn same(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()))
}

#[test]
fn whole_cell_volumes_match_vanilla_bit_for_bit() {
    // (minimum, sizes, whether the whole-cell path takes it with 4-wide cells,
    // and with 8-wide ones, if its minimum Y is on a cell boundary).
    let cases = [
        ([-16, -64, 32], [16, 384, 16], true, true),
        ([0, -64, 0], [16, 114, 16], true, true), // the top cell cut short
        ([0, -64, 0], [16, 113, 16], false, false), // the top cell has no corners above
        ([-8, 0, 8], [8, 8, 8], true, true),
        ([4, 0, 0], [12, 16, 4], true, false), // 8-wide cells do not divide it
        ([1, 0, 0], [16, 16, 16], false, false), // not aligned
        ([0, 4, 0], [16, 16, 16], true, true), // aligned in Y to 4-high cells only
    ];
    for (cell_xz, cell_y) in [(4, 8), (8, 4), (4, 4), (8, 8)] {
        let sampler = InterpolatedSampler::new(Arc::new(Lattice), cell_xz, cell_y).unwrap();
        for (minimum, sizes, takes_4, takes_8) in cases {
            let volume = DensityVolume::new(sizes, minimum, [1; 3]).unwrap();
            let expected = vanilla(cell_xz, cell_y, volume);
            let mut context = SamplerContext::default();
            let mut output = vec![1.5; volume.size()];
            sampler
                .sample_volume(&mut context, &mut output, volume)
                .unwrap();
            assert!(
                same(&output, &expected),
                "{cell_xz}x{cell_y} {minimum:?} {sizes:?}"
            );

            // The whole-cell path itself, with every position written.
            let first: [i32; 3] =
                std::array::from_fn(|i| minimum[i].div_euclid(sampler.cell_size[i]));
            let levels: [i32; 3] = std::array::from_fn(|i| {
                (volume.maximum()[i].div_euclid(sampler.cell_size[i]) - first[i] + 1)
                    + i32::from(volume.maximum()[i].rem_euclid(sampler.cell_size[i]) != 0)
            });
            let coarse = DensityVolume::new(
                levels,
                std::array::from_fn(|i| first[i] * sampler.cell_size[i]),
                sampler.cell_size,
            )
            .unwrap();
            let mut samples = vec![0.0; coarse.size()];
            Lattice
                .sample_volume(&mut context, &mut samples, coarse)
                .unwrap();
            let mut output = vec![2.5; volume.size()];
            let taken = sampler.fill_whole_cells(&mut output, volume, coarse, &samples);
            let expected_taken =
                if cell_xz == 4 { takes_4 } else { takes_8 } && minimum[1] % cell_y == 0;
            assert_eq!(
                taken, expected_taken,
                "{cell_xz}x{cell_y} {minimum:?} {sizes:?}"
            );
            if taken {
                assert!(
                    same(&output, &expected),
                    "{cell_xz}x{cell_y} {minimum:?} {sizes:?}"
                );
            }
        }
    }
}

#[test]
fn sparse_interpolation_batches_non_pointwise_graphs_bit_identically() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct CountingLattice {
        samples: AtomicUsize,
        fills: AtomicUsize,
    }
    impl DensitySampler for CountingLattice {
        fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
            Some(Vec::new())
        }
        fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
            Some(Vec::new())
        }
        fn sample_value(
            &self,
            _: &mut SamplerContext,
            position: [i32; 3],
        ) -> Result<f32, SampleError> {
            self.samples.fetch_add(1, Ordering::Relaxed);
            Ok(Lattice::value(position))
        }
        fn sample_volume(
            &self,
            _: &mut SamplerContext,
            output: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.fills.fetch_add(1, Ordering::Relaxed);
            visit(volume, |index, pos| {
                output[index] = Lattice::value(pos);
                Ok(())
            })
        }
    }

    let leaf = Arc::new(CountingLattice::default());
    // Exercise non-pointwise parents: BlendDensity, Lerp, RangeChoice, plus
    // BinaryOp::Multiply and UnaryOp::Minimum which differ between scalar and bulk
    // on -0.0 and NaN.
    let blended = Arc::new(BlendDensitySampler {
        input: Arc::new(LerpSampler {
            alpha: Arc::new(GradientSampler::new(
                Axis::Y,
                TilingMode::ClampToEdge,
                -16,
                32,
                0.0,
                1.0,
            )),
            first: DensityValue::Sampler(leaf.clone()),
            second: DensityValue::Sampler(Arc::new(RangeChoiceSampler {
                input: leaf.clone(),
                min_inclusive: -0.5,
                max_exclusive: 0.5,
                when_in_range: leaf.clone(),
                when_out_of_range: Arc::new(UnarySampler {
                    input: leaf.clone(),
                    operation: UnaryOp::Squeeze,
                }),
            })),
        }),
    });
    let min_nan = Arc::new(UnarySampler {
        input: leaf.clone(),
        operation: UnaryOp::Minimum(f32::NAN),
    });
    let multiplied = Arc::new(BinarySampler {
        left: Arc::new(ConstantSampler(-0.0)),
        right: leaf.clone(),
        operation: BinaryOp::Multiply,
    });
    let mixed = Arc::new(BinarySampler {
        left: blended.clone(),
        right: Arc::new(BinarySampler {
            left: min_nan,
            right: multiplied,
            operation: BinaryOp::Add,
        }),
        operation: BinaryOp::Add,
    });

    let volumes = [
        // `steep`-style single column off the XZ lattice.
        DensityVolume::new([1, 17, 1], [-3, -16, 5], [1, 8, 1]).unwrap(),
        // Sub-cell steps crossing negative coordinates, aligned & unaligned points.
        DensityVolume::new([4, 17, 4], [-4, -8, -4], [2, 3, 2]).unwrap(),
        // Large XZ gaps with adjacent Y layers.
        DensityVolume::new([2, 3, 2], [-5, -9, -7], [32, 8, 32]).unwrap(),
    ];

    for (label, input, fills_per_cluster, allow_scalar) in [
        (
            "blend_lerp_choice",
            blended as Arc<dyn DensitySampler>,
            4,
            false,
        ),
        (
            "with_mul_scalar_diff",
            mixed as Arc<dyn DensitySampler>,
            6,
            true,
        ),
    ] {
        let sampler = InterpolatedSampler::new(input, 4, 8).unwrap();
        for (volume, clusters) in [(volumes[0], 1), (volumes[1], 1), (volumes[2], 4)] {
            let mut scalar_ctx = SamplerContext::sparse();
            let mut expected = vec![0u32; volume.size()];
            visit(volume, |index, pos| {
                expected[index] = sampler.sample_value(&mut scalar_ctx, pos)?.to_bits();
                Ok(())
            })
            .unwrap();
            let baseline_calls =
                leaf.samples.swap(0, Ordering::Relaxed) + leaf.fills.swap(0, Ordering::Relaxed);

            let mut sparse_ctx = SamplerContext::sparse();
            let mut actual = vec![0.0; volume.size()];
            sampler
                .sample_volume(&mut sparse_ctx, &mut actual, volume)
                .unwrap();
            let fills = leaf.fills.swap(0, Ordering::Relaxed);
            let samples = leaf.samples.swap(0, Ordering::Relaxed);

            assert_eq!(
                actual.into_iter().map(f32::to_bits).collect::<Vec<_>>(),
                expected,
                "{label} {volume:?}"
            );
            let max_fills = fills_per_cluster * clusters;
            assert!(
                fills <= max_fills,
                "{label} {volume:?}: too many fills ({fills} > {max_fills}, baseline {baseline_calls})"
            );
            if !allow_scalar {
                assert_eq!(
                    samples, 0,
                    "{label} {volume:?}: unexpected scalar sample calls"
                );
            }
            assert!(
                fills + samples < baseline_calls,
                "{label} {volume:?}: expected call reduction ({fills}+{samples} vs {baseline_calls})"
            );
        }
    }
}

#[test]
fn sparse_interpolation_preserves_cached_scalar_bulk_mismatches_and_max_coords() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct CountingLeaf(AtomicUsize);
    impl DensitySampler for CountingLeaf {
        fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
            Some(Vec::new())
        }
        fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
            Some(Vec::new())
        }
        fn sample_value(&self, _: &mut SamplerContext, _: [i32; 3]) -> Result<f32, SampleError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(1.0)
        }
        fn sample_volume(
            &self,
            _: &mut SamplerContext,
            output: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            output[..volume.size()].fill(1.0);
            Ok(())
        }
    }

    let mul = Arc::new(BinarySampler {
        left: Arc::new(ConstantSampler(-0.0)),
        right: Arc::new(ConstantSampler(1.0)),
        operation: BinaryOp::Multiply,
    });
    let min_nan = Arc::new(UnarySampler {
        input: Arc::new(ConstantSampler(1.0)),
        operation: UnaryOp::Minimum(f32::NAN),
    });
    let counting_mul = Arc::new(CountingLeaf::default());
    let cached_counting = Arc::new(
        CachingDensitySampler::new(
            2,
            Arc::new(BinarySampler {
                left: Arc::new(ConstantSampler(-0.0)),
                right: counting_mul.clone(),
                operation: BinaryOp::Multiply,
            }),
        )
        .unwrap(),
    );

    for (id, inner) in [
        (0, mul.clone() as Arc<dyn DensitySampler>),
        (1, min_nan as Arc<dyn DensitySampler>),
        (3, cached_counting.clone() as Arc<dyn DensitySampler>),
    ] {
        let cached = Arc::new(CachingDensitySampler::new(id, inner).unwrap());
        let sampler = InterpolatedSampler::new(cached, 4, 8).unwrap();
        for volume in [
            DensityVolume::new([2, 2, 2], [0, 0, 0], [2, 2, 2]).unwrap(),
            DensityVolume::new([3, 2, 1], [0, 0, 0], [4, 2, 1]).unwrap(),
            DensityVolume::new([1, 17, 1], [-3, -16, 5], [1, 8, 1]).unwrap(),
        ] {
            let mut scalar_ctx = SamplerContext::sparse();
            let mut expected = vec![0u32; volume.size()];
            visit(volume, |index, pos| {
                expected[index] = sampler.sample_value(&mut scalar_ctx, pos)?.to_bits();
                Ok(())
            })
            .unwrap();

            let mut sparse_ctx = SamplerContext::sparse();
            let mut actual = vec![0.0; volume.size()];
            sampler
                .sample_volume(&mut sparse_ctx, &mut actual, volume)
                .unwrap();
            assert_eq!(
                actual.into_iter().map(f32::to_bits).collect::<Vec<_>>(),
                expected,
                "cache id={id} volume={volume:?}"
            );
        }
    }

    // Pure off-lattice volume still batches under a matching Cache into 1 call.
    let matching_counting = Arc::new(CountingLeaf::default());
    let cached_matching = Arc::new(
        CachingDensitySampler::new(
            4,
            Arc::new(BinarySampler {
                left: Arc::new(ConstantSampler(0.0)),
                right: matching_counting.clone(),
                operation: BinaryOp::Add,
            }),
        )
        .unwrap(),
    );
    let sampler = InterpolatedSampler::new(cached_matching, 4, 8).unwrap();
    let off_lattice = DensityVolume::new([1, 17, 1], [-3, -16, 5], [1, 8, 1]).unwrap();
    let mut out = vec![0.0; off_lattice.size()];
    sampler
        .sample_volume(&mut SamplerContext::sparse(), &mut out, off_lattice)
        .unwrap();
    assert_eq!(matching_counting.0.load(Ordering::Relaxed), 1);

    // Pure off-lattice volume over a mismatched Cache leaves exact scalar post-call cache
    // state for subsequent queries sharing the same SamplerContext.
    let mul_cache = Arc::new(CachingDensitySampler::new(0, mul).unwrap());
    let interp_mismatch = Arc::new(InterpolatedSampler::new(mul_cache.clone(), 4, 8).unwrap());
    let shared_surface = Arc::new(SliceSampler {
        input: Arc::new(
            FindTopSurfaceSampler::new(
                Arc::new(UnarySampler {
                    input: mul_cache,
                    operation: UnaryOp::Reciprocal,
                }),
                Arc::new(ConstantSampler(16.0)),
                -64,
                8,
            )
            .unwrap(),
        ),
        axes: SliceAxes::Y(0),
    });
    let combined = BinarySampler {
        left: interp_mismatch.clone(),
        right: shared_surface,
        operation: BinaryOp::Add,
    };
    let point = DensityVolume::new([1, 1, 1], [0, 17, 0], [1, 1, 1]).unwrap();
    let mut expected_combined = [0.0; 1];
    let mut scalar_ctx = SamplerContext::sparse();
    expected_combined[0] = combined.sample_value(&mut scalar_ctx, [0, 17, 0]).unwrap();
    let mut actual_combined = [0.0; 1];
    let mut sparse_ctx = SamplerContext::sparse();
    combined
        .sample_volume(&mut sparse_ctx, &mut actual_combined, point)
        .unwrap();
    assert_eq!(actual_combined[0].to_bits(), expected_combined[0].to_bits());
    // Also verify standalone subsequent `sample_value` at `[0, 16, 0]` on the same context.
    let mut seq_scalar = SamplerContext::sparse();
    let _ = interp_mismatch
        .sample_value(&mut seq_scalar, [0, 17, 0])
        .unwrap();
    let expected_after = interp_mismatch
        .sample_value(&mut seq_scalar, [0, 16, 0])
        .unwrap();
    let mut seq_sparse = SamplerContext::sparse();
    let mut dummy = [0.0; 1];
    interp_mismatch
        .sample_volume(&mut seq_sparse, &mut dummy, point)
        .unwrap();
    let actual_after = interp_mismatch
        .sample_value(&mut seq_sparse, [0, 16, 0])
        .unwrap();
    assert_eq!(actual_after.to_bits(), expected_after.to_bits());

    // `i32::MAX` with `cell_size = 1` does not overflow in debug arithmetic.
    let unit = InterpolatedSampler::new(Arc::new(ConstantSampler(2.5)), 1, 1).unwrap();
    let max_vol = DensityVolume::new([2, 1, 1], [i32::MAX - 1, 0, 0], [1, 1, 1]).unwrap();
    let mut max_out = vec![0.0; max_vol.size()];
    unit.sample_volume(&mut SamplerContext::sparse(), &mut max_out, max_vol)
        .unwrap();
    assert_eq!(max_out, [2.5, 2.5]);
}
