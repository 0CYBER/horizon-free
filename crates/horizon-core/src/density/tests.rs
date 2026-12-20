use super::*;
use crate::{noise::PerlinNoise, random::LegacyRandom};

#[test]
fn clamp_rejects_invalid_bounds_after_sampling_its_input() {
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([1; 3], [0; 3], [1; 3]).unwrap();
    for (min, max) in [(0.0, -0.0), (-1.0, f32::NEG_INFINITY), (f32::NAN, 1.0)] {
        let sampler = UnarySampler {
            input: Arc::new(ConstantSampler(2.0)),
            operation: UnaryOp::Clamp { min, max },
        };
        assert_eq!(
            sampler.sample_value(&mut context, [0; 3]),
            Err(SampleError::InvalidClampBounds)
        );
        let mut buffer = [0.0; 2];
        assert_eq!(
            sampler.sample_volume(&mut context, &mut buffer, volume),
            Err(SampleError::InvalidClampBounds)
        );
        assert_eq!(buffer, [2.0; 2]);
    }
}

#[test]
fn tail_writes_follow_the_selected_bulk_sampler() {
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([2, 3, 2], [-3, -4, -5], [1, 2, 1]).unwrap();
    let mut buffer = vec![17.0; volume.size() + 2];
    ConstantSampler(-0.0)
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    assert!(buffer.iter().all(|v| v.to_bits() == (-0.0_f32).to_bits()));
    GradientSampler::new(Axis::Y, TilingMode::ClampToEdge, -4, 0, -1.0, 1.0)
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    assert_eq!(&buffer[..3], &[-1.0, 0.0, 1.0]);
    assert_eq!(buffer[volume.size()].to_bits(), (-0.0_f32).to_bits());
    let noise = NoiseSampler {
        noise: Arc::new(PerlinNoise::new(&mut LegacyRandom::new(0))),
        xz_scale: 0.1,
        y_scale: 0.2,
    };
    noise
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    assert!(buffer[volume.size()..].iter().all(|v| v.to_bits() == 0));
}

#[test]
fn shifted_noise_bulk_keeps_x_major_coordinates_across_batches() {
    let volume = DensityVolume::new([4, 7, 3], [-17, -64, 32], [4, 1, 2]).unwrap();
    let mut context = SamplerContext::default();
    for shift_y in [
        None,
        Some(Arc::new(GradientSampler::new(
            Axis::Z,
            TilingMode::ClampToEdge,
            32,
            36,
            -0.25,
            0.25,
        )) as Arc<dyn DensitySampler>),
    ] {
        let sampler = ShiftedNoiseSampler {
            source: NoiseSampler {
                noise: Arc::new(PerlinNoise::new(&mut LegacyRandom::new(123))),
                xz_scale: 0.125,
                y_scale: 0.25,
            },
            shift_x: Arc::new(GradientSampler::new(
                Axis::Z,
                TilingMode::ClampToEdge,
                32,
                36,
                -0.5,
                0.5,
            )),
            shift_y,
            shift_z: Arc::new(GradientSampler::new(
                Axis::X,
                TilingMode::ClampToEdge,
                -17,
                -5,
                -0.75,
                0.75,
            )),
        };
        let mut bulk = vec![17.0; volume.size() + 1];
        sampler
            .sample_volume(&mut context, &mut bulk, volume)
            .unwrap();
        for x in 0..4 {
            for z in 0..3 {
                for y in 0..7 {
                    let index = volume.index([x, y, z]).unwrap();
                    let position = [
                        volume.coordinate(0, x),
                        volume.coordinate(1, y),
                        volume.coordinate(2, z),
                    ];
                    let expected = sampler.sample_value(&mut context, position).unwrap();
                    assert_eq!(
                        bulk[index].to_bits(),
                        expected.to_bits(),
                        "cell {position:?}"
                    );
                }
            }
        }
        assert_eq!(bulk[volume.size()], 17.0);
    }
}

#[test]
fn invalid_buffer_is_rejected_before_child_evaluation() {
    let volume = DensityVolume::new([1, 2, 1], [0; 3], [1; 3]).unwrap();
    let mut context = SamplerContext::default();
    let mut buffer = [19.0];
    let gradient = GradientSampler::new(Axis::X, TilingMode::Repeat, 0, 0, 1.0, 2.0);
    assert_eq!(
        gradient.sample_volume(&mut context, &mut buffer, volume),
        Err(SampleError::Volume(DensityError::BufferTooShort))
    );
    assert_eq!(buffer, [19.0]);
}

#[test]
fn scratch_returns_to_context_after_nested_sampling_errors() {
    let mut context = SamplerContext::default();
    let error = context.with_buffer(16, |context, _| {
        context.with_buffer(32, |_, _| Err::<(), _>(SampleError::ZeroGradientPeriod))
    });
    assert_eq!(error, Err(SampleError::ZeroGradientPeriod));
    assert_eq!(context.scratch.len(), 2);
    context
        .with_buffer(8, |context, outer| {
            outer.fill(17.0);
            context.with_buffer(8, |_, inner| {
                inner.fill(29.0);
                Ok(())
            })?;
            assert!(outer.iter().all(|v| *v == 17.0));
            Ok(())
        })
        .unwrap();
    assert_eq!(context.scratch.len(), 2);
    context.clear_scratch();
    assert!(context.scratch.is_empty());
}

#[test]
fn scalar_shortcuts_and_bulk_arithmetic_keep_distinct_results() {
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([1; 3], [0; 3], [1; 3]).unwrap();
    let multiply = BinarySampler {
        left: Arc::new(ConstantSampler(-0.0)),
        right: Arc::new(ConstantSampler(f32::NAN)),
        operation: BinaryOp::Multiply,
    };
    assert_eq!(
        multiply
            .sample_value(&mut context, [0; 3])
            .unwrap()
            .to_bits(),
        0
    );
    let mut buffer = [17.0];
    multiply
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    assert!(buffer[0].is_nan());
    let minimum = BinarySampler {
        left: Arc::new(ConstantSampler(0.0)),
        right: Arc::new(ConstantSampler(-0.0)),
        operation: BinaryOp::Minimum {
            right_min: f32::NEG_INFINITY,
        },
    };
    assert_eq!(
        minimum
            .sample_value(&mut context, [0; 3])
            .unwrap()
            .to_bits(),
        (-0.0_f32).to_bits()
    );
    minimum
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    assert_eq!(buffer[0].to_bits(), 0);
}

#[test]
fn bulk_choice_leaves_the_output_untouched_when_the_selector_fails() {
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([1; 3], [0; 3], [1; 3]).unwrap();
    let choice = RangeChoiceSampler {
        input: Arc::new(GradientSampler::new(
            Axis::X,
            TilingMode::Repeat,
            0,
            0,
            0.0,
            1.0,
        )),
        min_inclusive: 0.0,
        max_exclusive: 1.0,
        when_in_range: Arc::new(ConstantSampler(3.0)),
        when_out_of_range: Arc::new(ConstantSampler(7.0)),
    };
    let mut buffer = [19.0];
    assert_eq!(
        choice.sample_volume(&mut context, &mut buffer, volume),
        Err(SampleError::ZeroGradientPeriod)
    );
    assert_eq!(buffer, [19.0]);
    assert_eq!(context.scratch.len(), 1);
    let mut too_long = [19.0; 2];
    assert_eq!(
        choice.sample_volume(&mut context, &mut too_long, volume),
        Err(SampleError::ExactBufferSizeRequired)
    );
    assert_eq!(too_long, [19.0; 2]);
}

#[test]
fn bulk_choice_takes_each_value_from_its_branch_bit_for_bit() {
    /// One value per Y, whatever its bits.
    #[derive(Debug)]
    struct Column(Vec<f32>);
    impl DensitySampler for Column {
        fn sample_value(&self, _: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            Ok(self.0[p[1] as usize])
        }
    }
    // Zeros, the bounds below and their neighbours, infinities, quiet and signaling NaNs.
    let edges = [
        0,
        0x8000_0000,
        1,
        0xbf80_0000,
        0xbf80_0001,
        0xbf7f_ffff,
        0x3fc0_0000,
        0x3fbf_ffff,
        0x3fc0_0001,
        0x7f80_0000,
        0xff80_0000,
        0x7fc0_0000,
        0x7fa0_0001,
        0xffc0_1234,
    ]
    .map(f32::from_bits);
    // Long enough for a vectorized body and a tail; the three columns cycle at different
    // rates, so every selector meets every pair of branch values.
    let length = edges.len() * 15 * 13 + 3;
    let column = |step: usize| -> Vec<f32> { (0..length).map(|y| edges[y / step % 14]).collect() };
    let (selector, inside, outside) = (column(1), column(15), column(13));
    let volume = DensityVolume::new([1, length as i32, 1], [0; 3], [1; 3]).unwrap();
    let mut context = SamplerContext::default();
    for (min, max) in [
        (-1.0, 1.5),
        (-1000000.0, 1.5),
        (0.0, 0.0),
        (f32::NEG_INFINITY, f32::INFINITY),
        (f32::NAN, 1.5),
        (-1.0, f32::NAN),
    ] {
        let choice = RangeChoiceSampler {
            input: Arc::new(Column(selector.clone())),
            min_inclusive: min,
            max_exclusive: max,
            when_in_range: Arc::new(Column(inside.clone())),
            when_out_of_range: Arc::new(Column(outside.clone())),
        };
        let mut actual = vec![19.0; length];
        choice
            .sample_volume(&mut context, &mut actual, volume)
            .unwrap();
        for y in 0..length {
            let in_range = selector[y] >= min && selector[y] < max;
            let expected = if in_range { inside[y] } else { outside[y] };
            assert_eq!(
                actual[y].to_bits(),
                expected.to_bits(),
                "[{min}, {max}) at {y}: selector {:#x}",
                selector[y].to_bits()
            );
        }
    }
}

#[test]
fn interval_unselected_branch_is_never_sampled_in_bulk() {
    // Vanilla writes the first cell's branch straight into the output and
    // samples another branch only at a cell that selects it, so a failing
    // unselected branch cannot fail the volume.
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([2, 1, 1], [0; 3], [1; 3]).unwrap();
    let selector = IntervalSelectSampler::new(
        Arc::new(ConstantSampler(-3.0)),
        vec![0.0],
        vec![
            Arc::new(ConstantSampler(7.0)),
            Arc::new(GradientSampler::new(
                Axis::X,
                TilingMode::Repeat,
                0,
                0,
                0.0,
                1.0,
            )),
        ],
    )
    .unwrap();
    assert_eq!(selector.sample_value(&mut context, [0; 3]), Ok(7.0));
    let mut buffer = [19.0, 19.0];
    assert_eq!(
        selector.sample_volume(&mut context, &mut buffer, volume),
        Ok(())
    );
    assert_eq!(buffer, [7.0, 7.0]);
    assert!(IntervalSelectSampler::new(Arc::new(ConstantSampler(0.0)), vec![], vec![]).is_err());
}

#[test]
fn range_arithmetic_and_zero_equality_match_reference_special_cases() {
    let zero = Interval::exact(0.0).unwrap();
    assert_eq!(zero.multiply_range(Interval::INFINITE), zero);
    assert!(zero.reciprocal().is_nai());
    assert!(
        Interval::exact(f32::INFINITY)
            .unwrap()
            .add_range(Interval::exact(f32::NEG_INFINITY).unwrap())
            .is_nai()
    );
    let cached = Interval::new(-0.0, 1.0).unwrap();
    assert_eq!(cached.min().to_bits(), 0);
    let mixed_zero = Interval::new(-0.0, 0.0).unwrap();
    assert_eq!(mixed_zero, zero);
    assert_ne!(mixed_zero.java_hash_code(), zero.java_hash_code());
    assert_eq!(Interval::NAI, Interval::NAI);
    assert_eq!(
        Interval::encapsulating(&[Interval::NAI, cached]),
        Ok(cached)
    );
    assert_eq!(Interval::encapsulating(&[]), Err(IntervalError::EmptyInput));
}

#[test]
fn monotonic_mapping_skips_nai_and_rejects_nan_after_both_endpoints() {
    let mut calls = Vec::new();
    assert_eq!(
        Interval::NAI.map_monotonic(|v| {
            calls.push(v);
            v
        }),
        Ok(Interval::NAI)
    );
    assert!(calls.is_empty());
    assert_eq!(
        Interval::new(-1.0, 1.0).unwrap().map_monotonic(|v| {
            calls.push(v);
            v.sqrt()
        }),
        Err(IntervalError::NanMappedBound)
    );
    assert_eq!(calls, [-1.0, 1.0]);
    assert_eq!(
        Interval::exact(0.0)
            .unwrap()
            .lerp_values(f32::INFINITY, f32::NEG_INFINITY),
        Interval::exact(f32::INFINITY).unwrap()
    );
}

#[test]
fn shift_b_repeats_each_horizontal_sample_and_preserves_tail() {
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([2, 3, 4], [-17, -64, 32], [4, 8, 16]).unwrap();
    let source = Arc::new(PerlinNoise::new(&mut LegacyRandom::new(0)));
    let sampler = compile_shift_noise(source, ShiftNoiseKind::ShiftB);
    let mut buffer = vec![19.0; volume.size() + 2];
    sampler
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    for column in buffer[..volume.size()].as_chunks::<3>().0 {
        assert!(column.iter().all(|v| v.to_bits() == column[0].to_bits()));
    }
    assert_eq!(&buffer[volume.size()..], &[19.0, 19.0]);
    assert_eq!(context.scratch.len(), 1);
    assert_eq!(context.scratch[0].len(), 8);
    let mut short = [23.0; 2];
    assert_eq!(
        sampler.sample_volume(&mut context, &mut short, volume),
        Err(SampleError::Volume(DensityError::BufferTooShort))
    );
    assert_eq!(short, [23.0; 2]);
}

#[test]
fn blended_fbm_work_bound_rejects_before_random_draws() {
    let mut random = LegacyRandom::new(0);
    let mut expected = random.clone();
    assert!(matches!(
        create_blended_fbm(&mut random, i32::MIN, 1.0, 1.0),
        Err(crate::noise::NoiseBuildError::TooManyOctaves)
    ));
    assert!(matches!(
        create_blended_fbm(&mut random, 1, 1.0, 1.0),
        Err(crate::noise::NoiseBuildError::PositiveLegacyOctaves)
    ));
    use crate::random::RandomSource;
    assert_eq!(random.next_long(), expected.next_long());
}

#[test]
fn volume_lookup_requires_exact_lattice_and_preserves_java_overflow() {
    let volume = DensityVolume::new([2, 3, 2], [i32::MAX, -64, 32], [4, 1, 4]).unwrap();
    assert_eq!(volume.index_of_block([i32::MIN + 3, -63, 36]), Some(10));
    assert_eq!(volume.index_of_block([i32::MIN, -64, 32]), None);
    let overflow = DensityVolume::new([2, 1, 1], [0; 3], [i32::MAX, 1, 1]).unwrap();
    assert_eq!(overflow.index_of_block([0; 3]), None);
}

#[test]
fn cache_returns_filled_failure_buffer_on_the_next_volume_request() {
    let mut context = SamplerContext::cached();
    let volume = DensityVolume::new([1; 3], [0; 3], [1; 3]).unwrap();
    let input = BinarySampler {
        left: Arc::new(ConstantSampler(7.0)),
        right: Arc::new(GradientSampler::new(
            Axis::X,
            TilingMode::Repeat,
            0,
            0,
            0.0,
            1.0,
        )),
        operation: BinaryOp::Add,
    };
    let cached = CachingDensitySampler::new(0, Arc::new(input)).unwrap();
    let mut buffer = [19.0];
    assert_eq!(
        cached.sample_volume(&mut context, &mut buffer, volume),
        Err(SampleError::ZeroGradientPeriod)
    );
    assert_eq!(buffer, [19.0]);
    cached
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    assert_eq!(buffer, [7.0]);
    assert_eq!(cached.sample_value(&mut context, [0; 3]), Ok(7.0));
    context.clear_caches();
    assert_eq!(
        cached.sample_value(&mut context, [0; 3]),
        Err(SampleError::ZeroGradientPeriod)
    );
    assert!(matches!(
        CachingDensitySampler::new(65536, Arc::new(ConstantSampler(0.0))),
        Err(SampleError::CacheIdOutOfRange)
    ));
}

#[test]
fn slices_delegate_matching_volumes_and_isolate_reduced_child_failures() {
    let mut context = SamplerContext::default();
    let slice = SliceSampler {
        input: Arc::new(ConstantSampler(-0.0)),
        axes: SliceAxes::Xz { x: 7, z: 9 },
    };
    for (sizes, minimum, delegated) in [
        ([1, 2, 1], [7, -64, 9], true),
        ([1, 2, 1], [8, -64, 9], false),
        ([2, 2, 1], [7, -64, 9], false),
        ([1, 2, 2], [7, -64, 9], false),
    ] {
        let volume = DensityVolume::new(sizes, minimum, [4, 8, 16]).unwrap();
        let mut output = vec![19.0; volume.size() + 2];
        slice
            .sample_volume(&mut context, &mut output, volume)
            .unwrap();
        assert!(
            output[..volume.size()]
                .iter()
                .all(|v| v.to_bits() == (-0.0_f32).to_bits())
        );
        let expected_tail = if delegated { -0.0_f32 } else { 19.0 };
        assert!(
            output[volume.size()..]
                .iter()
                .all(|v| v.to_bits() == expected_tail.to_bits())
        );
    }
    let failing = SliceSampler {
        axes: SliceAxes::Y(3),
        input: Arc::new(BinarySampler {
            left: Arc::new(ConstantSampler(7.0)),
            right: Arc::new(GradientSampler::new(
                Axis::X,
                TilingMode::Repeat,
                0,
                0,
                0.0,
                1.0,
            )),
            operation: BinaryOp::Add,
        }),
    };
    for (y, expected) in [(2, 19.0), (3, 7.0)] {
        let volume = DensityVolume::new([1; 3], [0, y, 0], [4, 8, 16]).unwrap();
        let mut output = [19.0];
        assert_eq!(
            failing.sample_volume(&mut context, &mut output, volume),
            Err(SampleError::ZeroGradientPeriod)
        );
        assert_eq!(output, [expected]);
    }
    assert!(!context.scratch.is_empty());
}

#[test]
fn slices_preserve_reduced_volume_steps_in_cached_children() {
    let input = Arc::new(
        CachingDensitySampler::new(
            0,
            Arc::new(DistanceToPointSampler {
                point: [0; 3],
                metric: DistanceMetric::Manhattan,
            }),
        )
        .unwrap(),
    );
    let mut context = SamplerContext::cached();
    let slice = SliceSampler {
        input: input.clone(),
        axes: SliceAxes::X(7),
    };
    let volume = DensityVolume::new([3, 2, 2], [-17, -64, 32], [4, 8, 16]).unwrap();
    let mut output = vec![0.0; volume.size()];
    slice
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    for z in 0..2 {
        for x in 0..3 {
            assert_eq!(
                &output[(z + x * 2) * 2..(z + x * 2) * 2 + 2],
                &[103.0 + z as f32 * 16.0, 95.0 + z as f32 * 16.0]
            );
        }
    }
    // The following matching request must hit the cached reduced descriptor.
    // A short logical output is still rejected before touching that child.
    let reduced = DensityVolume::new([1, 2, 2], [7, -64, 32], [4, 8, 16]).unwrap();
    let mut reduced_output = [0.0; 4];
    input
        .sample_volume(&mut context, &mut reduced_output, reduced)
        .unwrap();
    assert_eq!(reduced_output, [103.0, 95.0, 119.0, 111.0]);
    let mut short = [19.0];
    assert_eq!(
        slice.sample_volume(&mut context, &mut short, volume),
        Err(SampleError::Volume(DensityError::BufferTooShort))
    );
    assert_eq!(short, [19.0]);
}

#[test]
fn grid_interpolation_keeps_per_y_bulk_rounding() {
    let input = Arc::new(GradientSampler::new(
        Axis::Y,
        TilingMode::ClampToEdge,
        0,
        10,
        0.0,
        1.0,
    ));
    let sampler = InterpolatedSampler::new(input, 4, 10).unwrap();
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([1, 10, 1], [0; 3], [1; 3]).unwrap();
    let mut output = [19.0; 11];
    sampler
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    assert_eq!(output[7].to_bits(), 0x3f333333);
    assert_eq!(
        sampler
            .sample_value(&mut context, [0, 7, 0])
            .unwrap()
            .to_bits(),
        0x3f333333
    );
    assert_eq!(output[10], 19.0);
    let strided = DensityVolume::new([1, 5, 1], [0; 3], [1, 2, 1]).unwrap();
    let mut selected = [0.0; 5];
    sampler
        .sample_volume(&mut context, &mut selected, strided)
        .unwrap();
    for (i, value) in selected.iter().enumerate() {
        assert_eq!(value.to_bits(), output[i * 2].to_bits());
    }
}

#[test]
fn grid_interpolation_uses_child_bulk_corners_and_preserves_aligned_delegation() {
    #[derive(Debug, Default)]
    struct Traced {
        volumes: std::sync::Mutex<Vec<DensityVolume>>,
        points: std::sync::Mutex<Vec<[i32; 3]>>,
    }
    impl DensitySampler for Traced {
        fn sample_value(
            &self,
            _: &mut SamplerContext,
            position: [i32; 3],
        ) -> Result<f32, SampleError> {
            self.points.lock().unwrap().push(position);
            Ok(-0.0)
        }
        fn sample_volume(
            &self,
            _: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.volumes.lock().unwrap().push(volume);
            buffer.fill(-0.0);
            Ok(())
        }
    }
    let traced = Arc::new(Traced::default());
    let sampler = InterpolatedSampler::new(traced.clone(), 4, 8).unwrap();
    let mut context = SamplerContext::default();
    assert_eq!(
        sampler
            .sample_value(&mut context, [-4, -8, 4])
            .unwrap()
            .to_bits(),
        (-0.0_f32).to_bits()
    );
    sampler.sample_value(&mut context, [-1, -1, -1]).unwrap();
    assert_eq!(*traced.points.lock().unwrap(), [[-4, -8, 4]]);
    assert_eq!(
        *traced.volumes.lock().unwrap(),
        [DensityVolume::new([2; 3], [-4, -8, -4], [4, 8, 4]).unwrap()]
    );
    let volume = DensityVolume::new([2, 1, 2], [-4, -8, 4], [4, 1, 4]).unwrap();
    let mut output = [19.0; 6];
    sampler
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    assert!(output.iter().all(|v| v.to_bits() == (-0.0_f32).to_bits()));
    assert_eq!(traced.volumes.lock().unwrap()[1], volume);
    let distant = DensityVolume::new([16, 49, 16], [-8192, -64, -8192], [1024, 8, 1024]).unwrap();
    let mut output = vec![19.; distant.size()];
    sampler
        .sample_volume(&mut SamplerContext::sparse(), &mut output, distant)
        .unwrap();
    assert_eq!(
        traced.volumes.lock().unwrap()[2],
        distant,
        "far samples must not expand to a block-resolution bounding box"
    );
    let unaligned = DensityVolume::new([2; 3], [-5, -9, -7], [1024, 8, 1024]).unwrap();
    let mut output = [19.; 8];
    sampler
        .sample_volume(&mut SamplerContext::sparse(), &mut output, unaligned)
        .unwrap();
    assert!(output.iter().all(|&v| v == 0.));
    assert!(
        traced.volumes.lock().unwrap()[3..]
            .iter()
            .all(|v| v.size() == 8),
        "unaligned far points use bounded corner queries"
    );
    assert!(InterpolatedSampler::new(traced.clone(), 0, 8).is_err());
    assert!(InterpolatedSampler::new(traced, 4, -1).is_err());
}

#[test]
fn surface_search_fixes_upper_bound_y_and_visits_descending_cell_boundaries() {
    #[derive(Debug, Default)]
    struct DensityTrace(std::sync::Mutex<Vec<[i32; 3]>>);
    impl DensitySampler for DensityTrace {
        fn sample_value(
            &self,
            _: &mut SamplerContext,
            position: [i32; 3],
        ) -> Result<f32, SampleError> {
            self.0.lock().unwrap().push(position);
            Ok(match position[1] {
                12 => f32::NAN,
                8 => -0.0,
                _ => 1.0,
            })
        }
    }
    let density = Arc::new(DensityTrace::default());
    let upper = Arc::new(GradientSampler::new(
        Axis::Y,
        TilingMode::ClampToEdge,
        0,
        10,
        14.0,
        54.0,
    ));
    let sampler = compile_surface_search(density.clone(), upper, -64, 4).unwrap();
    assert_eq!(
        sampler.sample_value(&mut SamplerContext::default(), [7, 1000, -9]),
        Ok(4.0)
    );
    assert_eq!(
        *density.0.lock().unwrap(),
        [[7, 12, -9], [7, 8, -9], [7, 4, -9]]
    );
    density.0.lock().unwrap().clear();
    let shortcut =
        FindTopSurfaceSampler::new(density.clone(), Arc::new(ConstantSampler(-63.0)), -64, 8)
            .unwrap();
    assert_eq!(
        shortcut.sample_value(&mut SamplerContext::default(), [0; 3]),
        Ok(-64.0)
    );
    assert!(density.0.lock().unwrap().is_empty());
    let negative_infinity = FindTopSurfaceSampler::new(
        density.clone(),
        Arc::new(ConstantSampler(f32::NEG_INFINITY)),
        -64,
        1,
    )
    .unwrap();
    assert_eq!(
        negative_infinity.sample_value(&mut SamplerContext::default(), [0; 3]),
        Ok(-64.0)
    );
    assert!(density.0.lock().unwrap().is_empty());
}

#[test]
fn surface_bulk_preserves_upper_bound_writes_and_sliced_error_isolation() {
    #[derive(Debug)]
    struct FailSecondColumn;
    impl DensitySampler for FailSecondColumn {
        fn sample_value(
            &self,
            _: &mut SamplerContext,
            position: [i32; 3],
        ) -> Result<f32, SampleError> {
            if position[0] == 1 {
                Err(SampleError::ZeroGradientPeriod)
            } else {
                Ok(if position[1] <= 4 { 1.0 } else { 0.0 })
            }
        }
    }
    let raw = Arc::new(
        FindTopSurfaceSampler::new(
            Arc::new(FailSecondColumn),
            Arc::new(ConstantSampler(14.0)),
            -64,
            4,
        )
        .unwrap(),
    );
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([2, 1, 1], [0; 3], [1; 3]).unwrap();
    let mut output = [19.0; 3];
    assert_eq!(
        raw.sample_volume(&mut context, &mut output, volume),
        Err(SampleError::ZeroGradientPeriod)
    );
    assert_eq!(output, [4.0, 14.0, 14.0]);
    let volume = DensityVolume::new([2, 2, 1], [0; 3], [1; 3]).unwrap();
    let mut output = [19.0; 5];
    assert_eq!(
        raw.sample_volume(&mut context, &mut output, volume),
        Err(SampleError::SurfaceRequiresSingleLayer)
    );
    assert_eq!(output, [19.0; 5]);
    let sliced = SliceSampler {
        input: raw,
        axes: SliceAxes::Y(0),
    };
    assert_eq!(
        sliced.sample_volume(&mut context, &mut output, volume),
        Err(SampleError::ZeroGradientPeriod)
    );
    assert_eq!(output, [19.0; 5]);
    assert!(!context.scratch.is_empty());
}

#[test]
fn spline_nan_coordinates_short_circuit_scalar_and_volume() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug)]
    struct Counted {
        value: f32,
        scalar: AtomicUsize,
        bulk: AtomicUsize,
    }
    impl DensitySampler for Counted {
        fn sample_value(&self, _: &mut SamplerContext, _: [i32; 3]) -> Result<f32, SampleError> {
            self.scalar.fetch_add(1, Ordering::Relaxed);
            Ok(self.value)
        }
        fn sample_volume(
            &self,
            _: &mut SamplerContext,
            output: &mut [f32],
            _: DensityVolume,
        ) -> Result<(), SampleError> {
            self.bulk.fetch_add(1, Ordering::Relaxed);
            output.fill(self.value);
            Ok(())
        }
    }
    let inner = CubicSpline::multipoint(
        1,
        vec![SplinePoint {
            location: 0.0,
            derivative: -0.0,
            value: CubicSpline::Constant(7.0),
        }],
    )
    .unwrap();
    let root = CubicSpline::multipoint(
        1,
        vec![
            SplinePoint {
                location: -1.0,
                derivative: 0.0,
                value: inner.clone(),
            },
            SplinePoint {
                location: 1.0,
                derivative: 0.0,
                value: inner,
            },
        ],
    )
    .unwrap();
    for value in [0.0_f32, f32::NAN] {
        let input = Arc::new(Counted {
            value,
            scalar: AtomicUsize::new(0),
            bulk: AtomicUsize::new(0),
        });
        let sampler =
            SplineSampler::new(&root, &[Arc::new(ConstantSampler(99.0)), input.clone()]).unwrap();
        assert_eq!(sampler.coordinate_count(), 1);
        let mut context = SamplerContext::default();
        let sample = sampler.sample_value(&mut context, [0; 3]).unwrap();
        assert!(if value.is_nan() {
            sample.is_nan()
        } else {
            sample == 7.0
        });
        assert_eq!(input.scalar.load(Ordering::Relaxed), 1);
        let volume = DensityVolume::new([2, 3, 2], [0; 3], [1; 3]).unwrap();
        let mut output = [19.0; 12];
        sampler
            .sample_volume(&mut context, &mut output, volume)
            .unwrap();
        assert!(if value.is_nan() {
            output.iter().all(|v| v.is_nan())
        } else {
            output == [7.0; 12]
        });
        assert_eq!(input.bulk.load(Ordering::Relaxed), 1);
        assert_eq!(input.scalar.load(Ordering::Relaxed), 1);
    }
    assert!(matches!(
        SplineSampler::new(&root, &[]),
        Err(SplineError::MissingCoordinate)
    ));
    assert!(matches!(
        CubicSpline::multipoint(0, vec![]),
        Err(SplineError::EmptyPoints)
    ));
}

#[test]
fn spline_lazy_branch_failure_preserves_completed_output_and_returns_scratch() {
    let fail = CubicSpline::multipoint(
        1,
        vec![SplinePoint {
            location: 0.0,
            derivative: 0.0,
            value: CubicSpline::Constant(11.0),
        }],
    )
    .unwrap();
    let root = CubicSpline::multipoint(
        0,
        vec![
            SplinePoint {
                location: -1.0,
                derivative: 0.0,
                value: CubicSpline::Constant(7.0),
            },
            SplinePoint {
                location: 1.0,
                derivative: 0.0,
                value: fail,
            },
        ],
    )
    .unwrap();
    let inputs: Vec<Arc<dyn DensitySampler>> = vec![
        Arc::new(GradientSampler::new(
            Axis::X,
            TilingMode::ClampToEdge,
            0,
            1,
            -2.0,
            0.0,
        )),
        Arc::new(GradientSampler::new(
            Axis::X,
            TilingMode::Repeat,
            0,
            0,
            0.0,
            1.0,
        )),
    ];
    let sampler = SplineSampler::new(&root, &inputs).unwrap();
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([2, 1, 1], [0; 3], [1; 3]).unwrap();
    let mut output = [19.0; 2];
    assert_eq!(
        sampler.sample_volume(&mut context, &mut output, volume),
        Err(SampleError::ZeroGradientPeriod)
    );
    // Vanilla samples the first coordinate into the output buffer, so the
    // unwritten cell retains that coordinate's value (0.0 at x=1), and only
    // the failed coordinate's buffer returns to scratch.
    assert_eq!(output, [7.0, 0.0]);
    assert_eq!(context.scratch.len(), 1);
    assert_eq!(sampler.sample_value(&mut context, [0; 3]), Ok(7.0));
}

#[test]
fn reset_retains_scratch_but_discards_graph_caches_and_world_bindings() {
    let binding = Arc::new(ConstantSampler(17.0));
    let lifetime = Arc::downgrade(&binding);
    let mut context = SamplerContext::cached()
        .with_world_fields(WorldFields::default().with_field(WorldField::Beardifier, binding));
    let cached = CachingDensitySampler::new(
        0,
        Arc::new(ContextBoundSampler::new(WorldField::Beardifier)),
    )
    .unwrap();
    let volume = DensityVolume::new([2; 3], [0; 3], [1; 3]).unwrap();
    let mut output = [0.0; 8];
    cached
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    assert_eq!(output, [17.0; 8]);
    assert_eq!(cached.sample_value(&mut context, [9; 3]), Ok(17.0));
    context
        .with_buffer(128, |_, buffer| {
            buffer.fill(99.0);
            Ok(())
        })
        .unwrap();
    let allocation = context.scratch[0].as_ptr();
    let capacity = context.scratch[0].capacity();
    context.reset();
    assert!(lifetime.upgrade().is_none());
    assert!(context.caches.as_ref().unwrap().is_empty());
    assert_eq!(context.scratch[0].as_ptr(), allocation);
    assert_eq!(context.scratch[0].capacity(), capacity);
    // Same coordinates and cache ID must resolve the new context's fallback.
    assert_eq!(cached.sample_value(&mut context, [9; 3]), Ok(0.0));
    cached
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    assert_eq!(output, [0.0; 8]);
    // A different graph may reuse IDs without inheriting scalar/volume results.
    context.reset();
    let replacement = CachingDensitySampler::new(0, Arc::new(ConstantSampler(3.0))).unwrap();
    assert_eq!(replacement.sample_value(&mut context, [9; 3]), Ok(3.0));
    replacement
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    assert_eq!(output, [3.0; 8]);
}

#[test]
fn reset_after_sampling_error_drops_blender_and_preserves_uncached_mode() {
    let blender = Arc::new(EmptyBlender);
    let lifetime = Arc::downgrade(&blender);
    let mut context =
        SamplerContext::default().with_world_fields(WorldFields::default().with_blender(blender));
    let result: Result<(), SampleError> = context.with_buffer(64, |_, buffer| {
        buffer.fill(42.0);
        Err(SampleError::RecursiveCache)
    });
    assert_eq!(result, Err(SampleError::RecursiveCache));
    let allocation = context.scratch[0].as_ptr();
    context.reset();
    assert!(lifetime.upgrade().is_none());
    assert!(context.caches.is_none());
    context
        .with_buffer(32, |_, buffer| {
            assert_eq!(buffer.as_ptr(), allocation);
            Ok(())
        })
        .unwrap();
}

#[test]
fn unary_bulk_keeps_child_failure_writes_and_full_buffer_tail() {
    #[derive(Debug)]
    struct PartialInput;
    impl DensitySampler for PartialInput {
        fn sample_value(&self, _: &mut SamplerContext, _: [i32; 3]) -> Result<f32, SampleError> {
            Err(SampleError::ZeroGradientPeriod)
        }
        fn sample_volume(
            &self,
            _: &mut SamplerContext,
            buffer: &mut [f32],
            _: DensityVolume,
        ) -> Result<(), SampleError> {
            buffer[0] = -3.0;
            Err(SampleError::ZeroGradientPeriod)
        }
    }
    let volume = DensityVolume::new([1; 3], [0; 3], [1; 3]).unwrap();
    let mut context = SamplerContext::default();
    let mut buffer = [17.0; 3];
    let sampler = UnarySampler {
        input: Arc::new(PartialInput),
        operation: UnaryOp::Square,
    };
    assert_eq!(
        sampler.sample_volume(&mut context, &mut buffer, volume),
        Err(SampleError::ZeroGradientPeriod)
    );
    assert_eq!(buffer, [-3.0, 17.0, 17.0]);
    let sampler = UnarySampler {
        input: Arc::new(ConstantSampler(-3.0)),
        operation: UnaryOp::Square,
    };
    sampler
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    assert_eq!(buffer, [9.0; 3]);
}

#[test]
fn binary_bulk_preserves_child_failure_order_and_output() {
    #[derive(Debug)]
    struct Input {
        name: &'static str,
        value: f32,
        fail: bool,
        calls: Arc<std::sync::Mutex<Vec<&'static str>>>,
    }
    impl DensitySampler for Input {
        fn sample_value(&self, _: &mut SamplerContext, _: [i32; 3]) -> Result<f32, SampleError> {
            unreachable!("bulk-only fixture")
        }
        fn sample_volume(
            &self,
            _: &mut SamplerContext,
            buffer: &mut [f32],
            _: DensityVolume,
        ) -> Result<(), SampleError> {
            self.calls.lock().unwrap().push(self.name);
            buffer.fill(self.value);
            if self.fail {
                Err(SampleError::ZeroGradientPeriod)
            } else {
                Ok(())
            }
        }
    }
    let volume = DensityVolume::new([1; 3], [0; 3], [1; 3]).unwrap();
    for left_fails in [true, false] {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sampler = BinarySampler {
            left: Arc::new(Input {
                name: "left",
                value: 3.0,
                fail: left_fails,
                calls: calls.clone(),
            }),
            right: Arc::new(Input {
                name: "right",
                value: 7.0,
                fail: true,
                calls: calls.clone(),
            }),
            operation: BinaryOp::Multiply,
        };
        let mut context = SamplerContext::default();
        let mut wrong_size = [17.0; 2];
        assert!(
            sampler
                .sample_volume(&mut context, &mut wrong_size, volume)
                .is_err()
        );
        assert_eq!(wrong_size, [17.0; 2]);
        assert!(calls.lock().unwrap().is_empty());
        let mut output = [17.0];
        assert_eq!(
            sampler.sample_volume(&mut context, &mut output, volume),
            Err(SampleError::ZeroGradientPeriod)
        );
        assert_eq!(output, [3.0]);
        assert_eq!(
            *calls.lock().unwrap(),
            if left_fails {
                vec!["left"]
            } else {
                vec!["left", "right"]
            }
        );
    }
}
/// A y-fixed slice's plane, kept by `SamplerContext::with_planes`, gives the
/// values fresh sampling gives at other heights and vertical steps, and is
/// sampled once for one x/z lattice.
#[test]
fn kept_planes_match_fresh_slices_across_vertical_lattices() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug)]
    struct Counted(NoiseSampler, AtomicUsize);
    impl DensitySampler for Counted {
        fn sample_value(&self, c: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            self.0.sample_value(c, p)
        }
        fn sample_volume(
            &self,
            c: &mut SamplerContext,
            out: &mut [f32],
            v: DensityVolume,
        ) -> Result<(), SampleError> {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.sample_volume(c, out, v)
        }
    }
    let input = Arc::new(Counted(
        NoiseSampler {
            noise: Arc::new(PerlinNoise::new(&mut LegacyRandom::new(5))),
            xz_scale: 0.3,
            y_scale: 0.7,
        },
        AtomicUsize::new(0),
    ));
    let slice = slice::SliceSampler {
        input: input.clone(),
        axes: slice::SliceAxes::Y(0),
    };
    let lattices = [
        DensityVolume::new([5, 9, 4], [-8, -64, 12], [4, 64, 4]).unwrap(),
        DensityVolume::new([5, 17, 4], [-8, 0, 12], [4, 8, 4]).unwrap(),
    ];
    let mut kept = SamplerContext::sparse().with_planes();
    for (i, volume) in lattices.into_iter().enumerate() {
        let mut fresh = vec![0.0; volume.size()];
        slice
            .sample_volume(&mut SamplerContext::sparse(), &mut fresh, volume)
            .unwrap();
        let mut reused = vec![1.0; volume.size()];
        slice.sample_volume(&mut kept, &mut reused, volume).unwrap();
        assert_eq!(fresh, reused, "lattice {i}");
    }
    // Two fresh evaluations and one kept plane.
    assert_eq!(input.1.load(Ordering::Relaxed), 3);
}

#[test]
fn lerp_samples_its_branches_only_where_alpha_reads_them() {
    // Hides `sample_needed`, so the branch is sampled everywhere.
    #[derive(Debug)]
    struct Everywhere(Arc<dyn DensitySampler>);
    impl DensitySampler for Everywhere {
        fn sample_value(&self, c: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            self.0.sample_value(c, p)
        }
        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.0.sample_volume(context, buffer, volume)
        }
    }
    // The overworld's terrain noise: its alpha is often exactly 0 or 1.
    let blended = BlendedNoise {
        xz_scale: 0.25,
        y_scale: 0.125,
        xz_factor: 80.0,
        y_factor: 160.0,
        smear_scale_multiplier: 8.0,
    };
    let lerp = blended.compile(&mut LegacyRandom::new(12345)).unwrap();
    let everywhere = |value: &DensityValue| match value {
        DensityValue::Sampler(sampler) => {
            DensityValue::Sampler(Arc::new(Everywhere(Arc::clone(sampler))))
        }
        DensityValue::Constant(value) => DensityValue::Constant(*value),
    };
    let reference = LerpSampler {
        alpha: Arc::clone(&lerp.alpha),
        first: everywhere(&lerp.first),
        second: everywhere(&lerp.second),
    };
    let mut context = SamplerContext::default();
    let (mut clamped, mut mixed) = (0, 0);
    for (sizes, minimum, steps) in [
        ([5, 49, 5], [0, -64, 0], [4, 8, 4]),
        ([5, 49, 5], [-2000, -64, 3000], [4, 8, 4]),
        ([3, 64, 2], [512, -64, -512], [4, 6, 4]),
        ([2, 65, 2], [96, -64, 96], [4, 6, 4]),
    ] {
        let volume = DensityVolume::new(sizes, minimum, steps).unwrap();
        let (mut actual, mut expected) = (vec![0.0; volume.size()], vec![0.0; volume.size()]);
        lerp.sample_volume(&mut context, &mut actual, volume)
            .unwrap();
        reference
            .sample_volume(&mut context, &mut expected, volume)
            .unwrap();
        assert_eq!(
            actual.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "{sizes:?} {minimum:?}"
        );
        lerp.alpha
            .sample_volume(&mut context, &mut actual, volume)
            .unwrap();
        clamped += actual.iter().filter(|&&a| a == 0.0 || a == 1.0).count();
        mixed += actual.iter().filter(|&&a| a != 0.0 && a != 1.0).count();
    }
    // Both kinds of alpha occur, so both branches are skipped somewhere and read somewhere.
    assert!(clamped > 0 && mixed > 0, "{clamped} {mixed}");
}

#[test]
fn choices_read_their_branches_only_where_they_ask_for_them() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    /// A noise that spoils every value `sample_needed` was not asked for, and counts them.
    #[derive(Debug)]
    struct Spoiled(NoiseSampler, AtomicUsize);
    impl DensitySampler for Spoiled {
        fn sample_value(&self, c: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            self.0.sample_value(c, p)
        }
        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.0.sample_volume(context, buffer, volume)
        }
        fn sample_needed(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
            needed: &[u64],
        ) -> Result<(), SampleError> {
            self.0.sample_volume(context, buffer, volume)?;
            let size_y = volume.sizes()[1];
            for (index, value) in buffer.iter_mut().enumerate() {
                if (needed[index / size_y] >> (index % size_y)) & 1 == 0 {
                    *value = f32::NAN;
                    self.1.fetch_add(1, Ordering::Relaxed);
                }
            }
            Ok(())
        }
    }
    let leaves: [Arc<Spoiled>; 9] = std::array::from_fn(|seed| {
        let noise = NoiseSampler {
            noise: Arc::new(PerlinNoise::new(&mut LegacyRandom::new(seed as i64))),
            xz_scale: 0.07,
            y_scale: 0.11,
        };
        Arc::new(Spoiled(noise, AtomicUsize::new(0)))
    });
    let leaf = |index: usize| -> Arc<dyn DensitySampler> { leaves[index].clone() };
    let unary = |input, operation| -> Arc<dyn DensitySampler> {
        Arc::new(UnarySampler { input, operation })
    };
    // range_choice(0, in: 1 * 2, out: interval_select(2, [3, min(4, 5), lerp(clamp(6 * 4), 7, 8)]))
    let (range, thresholds) = ([-0.2, 0.3], [-0.15, 0.15]);
    let clamp = UnaryOp::Clamp { min: 0.0, max: 1.0 };
    let lerp = LerpSampler {
        alpha: unary(unary(leaf(6), UnaryOp::Multiply(4.0)), clamp),
        first: DensityValue::Sampler(leaf(7)),
        second: DensityValue::Sampler(leaf(8)),
    };
    let minimum = BinarySampler {
        left: leaf(4),
        right: leaf(5),
        operation: BinaryOp::Minimum {
            right_min: f32::NEG_INFINITY,
        },
    };
    let select = IntervalSelectSampler::new(
        leaf(2),
        thresholds.to_vec(),
        vec![leaf(3), Arc::new(minimum), Arc::new(lerp)],
    )
    .unwrap();
    let choice = RangeChoiceSampler {
        input: leaf(0),
        min_inclusive: range[0],
        max_exclusive: range[1],
        when_in_range: unary(leaf(1), UnaryOp::Multiply(2.0)),
        when_out_of_range: Arc::new(select),
    };
    let mut context = SamplerContext::default();
    for (sizes, minimum, steps, masks) in [
        ([5, 49, 5], [0, -64, 0], [4, 8, 4], true),
        ([3, 64, 2], [512, -64, -512], [4, 6, 4], true),
        // Too tall for one bit per Y: everything is sampled.
        ([2, 65, 2], [96, -64, 96], [4, 6, 4], false),
    ] {
        let volume = DensityVolume::new(sizes, minimum, steps).unwrap();
        // Every noise over the whole volume, then the choices spelled out value by value.
        let all: Vec<Vec<f32>> = (leaves.iter())
            .map(|leaf| {
                let mut values = vec![0.0; volume.size()];
                leaf.0
                    .sample_volume(&mut context, &mut values, volume)
                    .unwrap();
                values
            })
            .collect();
        let expected: Vec<f32> = (0..volume.size())
            .map(|i| {
                let value = |leaf: usize| all[leaf][i];
                if value(0) >= range[0] && value(0) < range[1] {
                    value(1) * 2.0
                } else if value(2) < thresholds[0] {
                    value(3)
                } else if value(2) < thresholds[1] {
                    value(4).min(value(5))
                } else {
                    let alpha = (value(6) * 4.0).clamp(0.0, 1.0);
                    if alpha == 0.0 {
                        value(7)
                    } else if alpha == 1.0 {
                        value(8)
                    } else {
                        value(7) + alpha * (value(8) - value(7))
                    }
                }
            })
            .collect();
        leaves
            .iter()
            .for_each(|leaf| leaf.1.store(0, Ordering::Relaxed));
        let mut actual = vec![19.0; volume.size()];
        choice
            .sample_volume(&mut context, &mut actual, volume)
            .unwrap();
        assert_eq!(
            actual.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "{sizes:?} {minimum:?}"
        );
        // The first cell's branch is sampled first. Only the other branch can
        // skip the cells selected by the first one.
        let spoiled = leaves.each_ref().map(|leaf| leaf.1.load(Ordering::Relaxed));
        let inside = all[0][0] >= range[0] && all[0][0] < range[1];
        assert_eq!(spoiled[0], 0);
        assert_eq!(spoiled[1] > 0, masks && !inside);
        assert_eq!(spoiled[2] > 0, masks && inside);
        // Vanilla's interval bulk samples its first branch full-volume (no
        // needed mask, so no spoiling); only as the choice's other branch
        // does it receive the mask and spoil cells outside each branch.
        // Leaves 7 and 8 sit under the lerp, whose own endpoint masks spoil
        // independently of the path taken here.
        for (leaf, &count) in spoiled.iter().enumerate().skip(3).take(4) {
            assert_eq!(
                count > 0,
                masks && inside,
                "noise {leaf} of {sizes:?}: {count}"
            );
        }
    }
}

#[test]
fn interpolation_reuses_captured_lattice_samples_bit_for_bit() {
    let noise: Arc<dyn DensitySampler> = Arc::new(NoiseSampler {
        noise: Arc::new(PerlinNoise::new(&mut LegacyRandom::new(7))),
        xz_scale: 0.37,
        y_scale: 0.21,
    });
    let gradient: Arc<dyn DensitySampler> = Arc::new(GradientSampler::new(
        Axis::Y,
        TilingMode::ClampToEdge,
        -64,
        64,
        1.0,
        -1.0,
    ));
    let input: Arc<dyn DensitySampler> = Arc::new(BinarySampler {
        left: noise,
        right: gradient,
        operation: BinaryOp::Add,
    });
    assert!(is_pointwise(&input));
    let sampler = InterpolatedSampler::new(input, 4, 4)
        .unwrap()
        .with_identity(9, 1);
    let blocks = DensityVolume::new([16, 40, 16], [32, -20, -16], [1; 3]).unwrap();
    let mut expected = vec![0.0; blocks.size()];
    sampler
        .sample_volume(&mut SamplerContext::cached(), &mut expected, blocks)
        .unwrap();
    // Captures from aligned lattice volumes. Partial: the chunk, its +X
    // neighbour and a short +Z piece leave gaps per column. Complete but the
    // top layer: every column misses the same run.
    let partial: &[([i32; 3], [i32; 3])] = &[
        ([4, 10, 4], [32, -20, -16]),
        ([4, 10, 4], [48, -20, -16]),
        ([4, 3, 4], [32, -12, 0]),
    ];
    let top_missing: &[([i32; 3], [i32; 3])] = &[
        ([4, 10, 4], [32, -20, -16]),
        ([1, 10, 4], [48, -20, -16]),
        ([4, 10, 1], [32, -20, 0]),
        ([1, 10, 1], [48, -20, 0]),
    ];
    for pieces in [&partial[..0], &partial[..1], partial, top_missing] {
        let mut capture = SamplerContext::cached();
        capture.capture_lattice();
        for (sizes, minimum) in pieces {
            let volume = DensityVolume::new(*sizes, *minimum, [4; 3]).unwrap();
            let mut buffer = vec![0.0; volume.size()];
            sampler
                .sample_volume(&mut capture, &mut buffer, volume)
                .unwrap();
        }
        let lattice = capture.take_lattice_capture();
        assert_eq!(lattice.len(), pieces.len());
        let mut context = SamplerContext::cached();
        context.set_lattice(lattice);
        let mut output = vec![0.0; blocks.size()];
        sampler
            .sample_volume(&mut context, &mut output, blocks)
            .unwrap();
        assert_eq!(
            output.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "{pieces:?}"
        );
    }
    // Another function's samples are never used.
    let mut capture = SamplerContext::cached();
    capture.capture_lattice();
    let volume = DensityVolume::new([4, 10, 4], [32, -20, -16], [4; 3]).unwrap();
    let mut buffer = vec![0.0; volume.size()];
    sampler
        .sample_volume(&mut capture, &mut buffer, volume)
        .unwrap();
    let lattice = capture.take_lattice_capture();
    let mut context = SamplerContext::cached();
    context.set_lattice(lattice);
    let mut output = vec![0.0; blocks.size()];
    InterpolatedSampler::new(Arc::new(ConstantSampler(5.0)), 4, 4)
        .unwrap()
        .with_identity(9, 2)
        .sample_volume(&mut context, &mut output, blocks)
        .unwrap();
    assert!(output.iter().all(|v| *v == 5.0));
}

#[test]
fn reset_recycles_cache_and_plane_buffers_until_clear_scratch() {
    let mut context = SamplerContext::cached().with_planes();
    let cached = CachingDensitySampler::new(0, Arc::new(ConstantSampler(5.0))).unwrap();
    let volume = DensityVolume::new([5, 49, 5], [0, -64, 0], [4, 8, 4]).unwrap();
    let mut output = vec![0.0; volume.size()];
    cached
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    context.reset();
    assert!(context.caches.as_ref().unwrap().is_empty());
    assert_eq!(context.cache_buffers.len(), 1);
    let first_ptr = context.cache_buffers[0].as_ptr();
    cached
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    assert!(context.cache_buffers.is_empty());
    context.reset();
    assert_eq!(context.cache_buffers.len(), 1);
    assert_eq!(context.cache_buffers[0].as_ptr(), first_ptr);
    context.reset();
    context.clear_scratch();
    assert!(context.cache_buffers.is_empty());
}

/// `UpscaleFunction.Axis.planUpsample` keeps the last cell of a nearest-neighbour axis whose
/// volume ends on a cell vertex: every block takes the input at its cell's corner.
#[test]
fn nearest_neighbour_upscale_keeps_the_last_cell_of_an_aligned_volume() {
    let input = Arc::new(GradientSampler::new(
        Axis::X,
        TilingMode::ClampToEdge,
        0,
        16,
        0.0,
        16.0,
    ));
    let nearest = graph::UpscaleAxis {
        mode: graph::UpscaleMode::NearestNeighbor,
        cell_size: 4,
    };
    let sampler = UpscaleSampler::new(input.clone(), [nearest; 3]).unwrap();
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([9, 1, 1], [0; 3], [1; 3]).unwrap();
    let mut output = [f32::NAN; 9];
    sampler
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    for (x, value) in output.iter().enumerate() {
        let corner = x as i32 / 4 * 4;
        let expected = input.sample_value(&mut context, [corner, 0, 0]).unwrap();
        assert_eq!(value.to_bits(), expected.to_bits(), "block {x}");
    }
}
#[test]
fn terrain_signs_keep_pressure_samples_and_ambiguous_cells_exact() {
    // Two air runs separated by solid and mixed cells. The first air run
    // straddles the aquifer cutoff, where pressure still needs exact values.
    #[derive(Debug)]
    struct Corners;
    impl DensitySampler for Corners {
        fn sample_value(
            &self,
            _: &mut SamplerContext,
            [x, y, z]: [i32; 3],
        ) -> Result<f32, SampleError> {
            if [x, y, z] == [12, 32, 8] {
                return Ok(f32::NAN);
            }
            Ok(match y {
                -16 | -8 | 0 | 24 | 32 => -0.375,
                8 | 16 => 0.625,
                _ => 0.00001,
            })
        }
    }
    let sampler = UnarySampler {
        input: Arc::new(InterpolatedSampler::new(Arc::new(Corners), 4, 8).unwrap()),
        operation: UnaryOp::Squeeze,
    };
    let volume = DensityVolume::new([16, 64, 16], [0, -16, 0], [1; 3]).unwrap();
    let mut full = vec![0.0; volume.size()];
    sampler
        .sample_volume(&mut SamplerContext::default(), &mut full, volume)
        .unwrap();
    let mut terrain = vec![f32::NAN; volume.size()];
    SamplerContext::cached()
        .sample_terrain(&sampler, &mut terrain, volume, -12)
        .unwrap();
    for (i, (&exact, &actual)) in full.iter().zip(&terrain).enumerate() {
        let y = (i % 64) as i32 - 16;
        if exact.is_nan() {
            assert!(actual.is_nan());
        } else if y <= -12 || exact.abs() < 1e-4 || (0..8).contains(&y) || (16..24).contains(&y) {
            assert_eq!(actual.to_bits(), exact.to_bits());
        } else {
            // Sign only, but strictly: a never-written NaN (or a wrong zero)
            // must not pass for a negative reference.
            assert!(actual.is_finite());
            assert_eq!(actual < 0.0, exact < 0.0);
        }
    }
}

#[test]
fn cell_range_evaluates_a_shared_sampler_once_per_query() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug)]
    struct Counting {
        calls: Arc<AtomicUsize>,
    }
    impl DensitySampler for Counting {
        fn cell_range(
            &self,
            _: &SamplerContext,
            _: DensityVolume,
            _: &mut CellRangeMemo,
        ) -> Option<Interval> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Some(Interval::exact(1.0).ok()?.widened())
        }
        fn sample_value(&self, _: &mut SamplerContext, _: [i32; 3]) -> Result<f32, SampleError> {
            Ok(1.0)
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let mut sampler: Arc<dyn DensitySampler> = Arc::new(Counting {
        calls: calls.clone(),
    });
    // Doubling a shared child must not double the walk below it.
    for _ in 0..20 {
        sampler = Arc::new(BinarySampler {
            left: sampler.clone(),
            right: sampler,
            operation: BinaryOp::Add,
        });
    }
    let cell = DensityVolume::new([4, 8, 4], [0, 0, 0], [1, 1, 1]).unwrap();
    let context = SamplerContext::default();
    assert!(
        sampler
            .cell_range_shared(&context, cell, &mut CellRangeMemo::default())
            .is_some()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // A fresh memo is a fresh query: the leaf is evaluated again.
    assert!(
        sampler
            .cell_range_shared(&context, cell, &mut CellRangeMemo::default())
            .is_some()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn surface_batching_handles_volumes_slices_and_interpolated_bit_identically() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct GridCounter {
        samples: AtomicUsize,
        fills: AtomicUsize,
    }
    impl GridCounter {
        fn value([x, y, z]: [i32; 3]) -> f32 {
            // Mixes edge values at high layers with a clean surface crossing around y = 12..36.
            if y == 40 && x == 0 {
                return f32::NAN;
            }
            if y == 36 && z == 0 {
                return -0.0;
            }
            if y == 48 && x == 4 {
                return f32::NEG_INFINITY;
            }
            let target = 20.5 + (x as f32) * 1.25 - (z as f32) * 0.75;
            (target - y as f32) * 0.125
        }
    }
    impl DensitySampler for GridCounter {
        fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
            Some(Vec::new())
        }
        fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
            Some(Vec::new())
        }
        fn sample_value(
            &self,
            context: &mut SamplerContext,
            position: [i32; 3],
        ) -> Result<f32, SampleError> {
            if let Some(grid) = context.sample_grid()
                && let Some(slot) = grid.slot(position)
            {
                let key = std::ptr::from_ref(self) as *const () as usize;
                let (origin, step, count) = grid.fill();
                let values = context.cached_sample_grid(key, grid, || {
                    self.fills.fetch_add(1, Ordering::Relaxed);
                    let mut out = vec![0.0; grid.total()];
                    let mut idx = 0;
                    for iz in 0..count[2] as i32 {
                        for ix in 0..count[0] as i32 {
                            for iy in 0..count[1] as i32 {
                                out[idx] = Self::value([
                                    origin[0] + ix * step[0],
                                    origin[1] + iy * step[1],
                                    origin[2] + iz * step[2],
                                ]);
                                idx += 1;
                            }
                        }
                    }
                    out
                });
                return Ok(values[slot]);
            }
            self.samples.fetch_add(1, Ordering::Relaxed);
            Ok(Self::value(position))
        }
        fn sample_volume(
            &self,
            _: &mut SamplerContext,
            output: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.fills.fetch_add(1, Ordering::Relaxed);
            visit(volume, |index, pos| {
                output[index] = Self::value(pos);
                Ok(())
            })
        }
    }

    let leaf = Arc::new(GridCounter::default());
    let upper = Arc::new(UnarySampler {
        input: Arc::new(GradientSampler::new(
            Axis::X,
            TilingMode::ClampToEdge,
            -8,
            8,
            -80.0,
            64.0,
        )),
        operation: UnaryOp::Add(0.0),
    });

    // 1. Multi-column `sample_volume` over `FindTopSurfaceSampler`.
    let surface = FindTopSurfaceSampler::new(leaf.clone(), upper.clone(), -64, 8).unwrap();
    let volume = DensityVolume::new([4, 1, 4], [-8, 0, -4], [4, 1, 4]).unwrap();
    let mut expected = vec![0u32; volume.size()];
    visit(volume, |index, pos| {
        expected[index] = surface
            .sample_value(&mut SamplerContext::default(), pos)?
            .to_bits();
        Ok(())
    })
    .unwrap();
    let baseline = leaf.samples.swap(0, Ordering::Relaxed) + leaf.fills.swap(0, Ordering::Relaxed);

    let mut actual = vec![0.0; volume.size()];
    surface
        .sample_volume(&mut SamplerContext::default(), &mut actual, volume)
        .unwrap();
    assert_eq!(
        actual.into_iter().map(f32::to_bits).collect::<Vec<_>>(),
        expected
    );
    assert_eq!(leaf.samples.swap(0, Ordering::Relaxed), 0);
    assert_eq!(leaf.fills.swap(0, Ordering::Relaxed), 1);
    assert!(baseline > 1);

    // 2. `SliceSampler(Y(30))` (fixed Y outside probe heights, negative density) inside `FindTopSurfaceSampler`.
    let sliced = Arc::new(SliceSampler {
        input: leaf.clone(),
        axes: SliceAxes::Y(30),
    });
    let sliced_surface =
        FindTopSurfaceSampler::new(sliced, Arc::new(ConstantSampler(48.0)), -64, 8).unwrap();
    assert_eq!(
        sliced_surface
            .sample_value(&mut SamplerContext::default(), [1, 0, 2])
            .unwrap()
            .to_bits(),
        (-64.0_f32).to_bits()
    );
    assert_eq!(leaf.samples.swap(0, Ordering::Relaxed), 0);
    assert_eq!(leaf.fills.swap(0, Ordering::Relaxed), 1);

    // 3. `InterpolatedSampler` inside `FindTopSurfaceSampler` (both off-lattice and on-lattice).
    let interp = Arc::new(InterpolatedSampler::new(leaf.clone(), 4, 8).unwrap());
    let interp_surface =
        FindTopSurfaceSampler::new(interp, Arc::new(ConstantSampler(50.0)), -64, 4).unwrap();
    // Compare against unbatched evaluation of the exact same InterpolatedSampler without grid:
    let mut bare_ctx = SamplerContext::default();
    let mut y = 48;
    let mut bare_result = -64.0;
    while y >= -64 {
        let v = interp_surface_probe(&leaf, &mut bare_ctx, [1, y, 2]);
        if v > 0.0 {
            bare_result = y as f32;
            break;
        }
        y -= 4;
    }
    leaf.samples.store(0, Ordering::Relaxed);
    leaf.fills.store(0, Ordering::Relaxed);
    let got = interp_surface
        .sample_value(&mut SamplerContext::default(), [1, 0, 2])
        .unwrap();
    assert_eq!(got.to_bits(), bare_result.to_bits());
    assert_eq!(leaf.samples.load(Ordering::Relaxed), 0);
    assert_eq!(leaf.fills.load(Ordering::Relaxed), 1);

    // 4. `FindTopSurfaceSampler::sample_volume` over `InterpolatedSampler` with a cached
    // scalar-vs-bulk mismatch preserves exact scalar bits across columns.
    for (id, inner) in [
        (
            0,
            Arc::new(BinarySampler {
                left: Arc::new(ConstantSampler(-0.0)),
                right: Arc::new(ConstantSampler(1.0)),
                operation: BinaryOp::Multiply,
            }) as Arc<dyn DensitySampler>,
        ),
        (
            1,
            Arc::new(UnarySampler {
                input: Arc::new(ConstantSampler(1.0)),
                operation: UnaryOp::Minimum(f32::NAN),
            }) as Arc<dyn DensitySampler>,
        ),
    ] {
        // Wrap in `0.0` add vs direct so `+0.0` / `-0.0` / `NaN` differences would flip `> 0.0` if
        // sign-tested, or test via `UnaryOp::Sign` / direct comparison where `-0.0` vs `+0.0` is
        // observable (`1.0 / cached` gives `-inf` vs `+inf`!).
        let cached = Arc::new(CachingDensitySampler::new(id, inner).unwrap());
        let reciprocal = Arc::new(UnarySampler {
            input: cached,
            operation: UnaryOp::Reciprocal,
        });
        let interp_cached = Arc::new(InterpolatedSampler::new(reciprocal, 4, 8).unwrap());
        let cached_surface =
            FindTopSurfaceSampler::new(interp_cached, Arc::new(ConstantSampler(16.0)), -64, 8)
                .unwrap();
        let vol = DensityVolume::new([3, 1, 2], [0, 0, 0], [2, 1, 2]).unwrap();
        let mut expected_vol = vec![0u32; vol.size()];
        let mut scalar_ctx = SamplerContext::cached();
        visit(vol, |index, pos| {
            expected_vol[index] = cached_surface.sample_value(&mut scalar_ctx, pos)?.to_bits();
            Ok(())
        })
        .unwrap();
        let mut actual_vol = vec![0.0; vol.size()];
        cached_surface
            .sample_volume(&mut SamplerContext::cached(), &mut actual_vol, vol)
            .unwrap();
        assert_eq!(
            actual_vol.into_iter().map(f32::to_bits).collect::<Vec<_>>(),
            expected_vol,
            "cached surface mismatch id={id}"
        );
    }

    // 5. Outer `InterpolatedSampler` wrapping `SliceSampler(Y(0), FindTopSurfaceSampler { density: InterpolatedSampler(Reciprocal(CachingDensitySampler)), .. })`
    // detects the mismatched cache inside `FindTopSurfaceSampler::density` on both sparse volume
    // and `SampleGrid` paths.
    let cached_mul = Arc::new(
        CachingDensitySampler::new(
            0,
            Arc::new(BinarySampler {
                left: Arc::new(ConstantSampler(-0.0)),
                right: Arc::new(ConstantSampler(1.0)),
                operation: BinaryOp::Multiply,
            }),
        )
        .unwrap(),
    );
    let inner_interp = Arc::new(
        InterpolatedSampler::new(
            Arc::new(UnarySampler {
                input: cached_mul,
                operation: UnaryOp::Reciprocal,
            }),
            4,
            8,
        )
        .unwrap(),
    );
    let upper_grad = Arc::new(GradientSampler::new(
        Axis::X,
        TilingMode::ClampToEdge,
        0,
        4,
        20.0,
        16.0,
    ));
    let nested_surface = Arc::new(SliceSampler {
        input: Arc::new(FindTopSurfaceSampler::new(inner_interp, upper_grad, -64, 4).unwrap()),
        axes: SliceAxes::Y(0),
    });
    let outer_interp = Arc::new(InterpolatedSampler::new(nested_surface, 4, 8).unwrap());
    let sparse_vol = DensityVolume::new([2, 1, 1], [1, 0, 0], [3, 1, 1]).unwrap();
    let mut expected_sparse = vec![0u32; sparse_vol.size()];
    let mut scalar_ctx = SamplerContext::sparse();
    visit(sparse_vol, |index, pos| {
        expected_sparse[index] = outer_interp.sample_value(&mut scalar_ctx, pos)?.to_bits();
        Ok(())
    })
    .unwrap();
    let mut actual_sparse = vec![0.0; sparse_vol.size()];
    outer_interp
        .sample_volume(
            &mut SamplerContext::sparse(),
            &mut actual_sparse,
            sparse_vol,
        )
        .unwrap();
    assert_eq!(
        actual_sparse
            .into_iter()
            .map(f32::to_bits)
            .collect::<Vec<_>>(),
        expected_sparse,
        "outer interpolated over surface with nested cached mismatch"
    );

    let outer_surface =
        FindTopSurfaceSampler::new(outer_interp, Arc::new(ConstantSampler(16.0)), -64, 8).unwrap();
    let grid_vol = DensityVolume::new([2, 1, 1], [0, 0, 0], [1, 1, 1]).unwrap();
    let mut expected_grid = vec![0u32; grid_vol.size()];
    let mut grid_scalar_ctx = SamplerContext::sparse();
    visit(grid_vol, |index, pos| {
        expected_grid[index] = outer_surface
            .sample_value(&mut grid_scalar_ctx, pos)?
            .to_bits();
        Ok(())
    })
    .unwrap();
    let mut actual_grid = vec![0.0; grid_vol.size()];
    outer_surface
        .sample_volume(&mut SamplerContext::sparse(), &mut actual_grid, grid_vol)
        .unwrap();
    assert_eq!(
        actual_grid
            .into_iter()
            .map(f32::to_bits)
            .collect::<Vec<_>>(),
        expected_grid,
        "outer surface grid over interpolated surface with nested cached mismatch"
    );

    fn interp_surface_probe(
        leaf: &Arc<GridCounter>,
        ctx: &mut SamplerContext,
        pos: [i32; 3],
    ) -> f32 {
        InterpolatedSampler::new(leaf.clone(), 4, 8)
            .unwrap()
            .sample_value(ctx, pos)
            .unwrap()
    }
}
