//! Rung 1-2 density programs for the exact-or-off GPU tier, plus the
//! bit-exact gate that decides whether a GPU result may be used at all.
//!
//! This is the narrowed subset of the #19144 prototype that fits current
//! production semantics on `main`: `Constant`, `Clamp`, `Unary` and
//! `Binary` over one precomputed leaf input, with `Cache` unwrapped by the
//! exporter (rung 1). Evaluation mirrors the production scalar samplers in
//! `arithmetic.rs` (non-FMA; there is deliberately no `evaluate_fma` here).
//! `Sqrt`/`Log` stay off the tier: they are `f64` libm calls.
//!
//! No GPU dispatch exists yet. A candidate evaluator can only take over
//! when [`decide_tier`] returns [`TierDecision::Gpu`], which requires an
//! exporting program, an allowlisted adapter, and a 0-mismatch gate over
//! at least [`GATE_SAMPLES`] samples. Anything else falls back to the CPU
//! sampler, bit-identically.
//!
//! Known edge: `Minimum`/`Maximum` here use the generic `java_min` /
//! `java_max`, while a compiled `BinarySampler` can early-out on its baked
//! range bounds. The two differ only for NaN operands and signed zero on
//! that early-out path, so a gate that exercises those values fails closed
//! (CPU fallback) instead of accepting an approximate result.

use super::UnaryOp;
use super::arithmetic::{clamp, java_max, java_min};

/// Samples the exact tier must clear with zero bit mismatches before a GPU
/// candidate is trusted (the #19146 gate size).
pub const GATE_SAMPLES: usize = 60_000;

/// Unary kinds on the exact tier. `Sqrt` and `Log` are absent by design.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryKind {
    Abs,
    Negate,
    Square,
    Cube,
    HalfNegative,
    QuarterNegative,
    Reciprocal,
    Sign,
    Squeeze,
}

impl UnaryKind {
    fn operation(self) -> UnaryOp {
        match self {
            Self::Abs => UnaryOp::Abs,
            Self::Negate => UnaryOp::Negate,
            Self::Square => UnaryOp::Square,
            Self::Cube => UnaryOp::Cube,
            Self::HalfNegative => UnaryOp::LeakyRelu(0.5),
            Self::QuarterNegative => UnaryOp::LeakyRelu(0.25),
            Self::Reciprocal => UnaryOp::Reciprocal,
            Self::Sign => UnaryOp::Sign,
            Self::Squeeze => UnaryOp::Squeeze,
        }
    }
}

/// Binary kinds on the exact tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryKind {
    Add,
    Subtract,
    Multiply,
    Divide,
    Minimum,
    Maximum,
}

/// A pointwise rung 1-2 program. [`Self::Input`] is the one leaf value: a
/// precomputed sample supplied by the caller (for example a noise leaf
/// materialized by an earlier dispatch). The tier never evaluates noise,
/// context-bound or interpolated nodes itself.
#[derive(Clone, Debug, PartialEq)]
pub enum DensityProgram {
    Constant(f32),
    Input,
    Clamp {
        input: Box<Self>,
        min: f32,
        max: f32,
    },
    Unary {
        kind: UnaryKind,
        input: Box<Self>,
    },
    Binary {
        kind: BinaryKind,
        left: Box<Self>,
        right: Box<Self>,
    },
}

impl DensityProgram {
    /// Evaluate with production scalar semantics (`bulk = false`).
    pub fn evaluate(&self, leaf: f32) -> f32 {
        match self {
            Self::Constant(value) => *value,
            Self::Input => leaf,
            Self::Clamp { input, min, max } => clamp(input.evaluate(leaf), *min, *max),
            Self::Unary { kind, input } => kind.operation().apply(input.evaluate(leaf), false),
            Self::Binary { kind, left, right } => {
                binary_value(*kind, left.evaluate(leaf), right.evaluate(leaf))
            }
        }
    }
}

fn binary_value(kind: BinaryKind, left: f32, right: f32) -> f32 {
    match kind {
        // Mirrors `BinarySampler::sample_value`: a zero left operand yields
        // +0.0 without sampling the right side (vanilla-verified).
        BinaryKind::Multiply | BinaryKind::Divide if left == 0.0 => 0.0,
        BinaryKind::Add => left + right,
        BinaryKind::Subtract => left - right,
        BinaryKind::Multiply => left * right,
        BinaryKind::Divide => left / right,
        BinaryKind::Minimum => java_min(left, right),
        BinaryKind::Maximum => java_max(left, right),
    }
}

/// Bit-exact comparison outcome over one candidate run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GateReport {
    pub samples: usize,
    pub mismatches: usize,
    pub first_mismatch: Option<usize>,
}

impl GateReport {
    pub fn passed(&self) -> bool {
        self.samples >= GATE_SAMPLES && self.mismatches == 0
    }
}

/// Compare two sample buffers bit-for-bit (`f32::to_bits`, so `-0.0` != `0.0`
/// and NaN payloads count). `None` when the buffers differ in length: the
/// gate did not run over the same samples and cannot pass.
pub fn compare_bit_exact(expected: &[f32], actual: &[f32]) -> Option<GateReport> {
    if expected.len() != actual.len() {
        return None;
    }
    let mut mismatches = 0;
    let mut first_mismatch = None;
    for (index, (want, got)) in expected.iter().zip(actual).enumerate() {
        if want.to_bits() != got.to_bits() {
            mismatches += 1;
            if first_mismatch.is_none() {
                first_mismatch = Some(index);
            }
        }
    }
    Some(GateReport {
        samples: expected.len(),
        mismatches,
        first_mismatch,
    })
}

/// Why the exact tier stayed off and the CPU sampler must be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FallbackReason {
    UnsupportedProgram,
    AdapterNotAllowlisted,
    GateNotRun,
    InsufficientSamples { samples: usize },
    GateFailed { mismatches: usize },
}

/// Exact-or-off dispatch decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TierDecision {
    Gpu,
    Cpu(FallbackReason),
}

/// Decide the tier. GPU is allowed only when every precondition holds:
/// the program exports to rung 1-2, the adapter is on the caller's
/// per-(device, driver) allowlist, and the gate ran over at least
/// [`GATE_SAMPLES`] samples with zero bit mismatches.
pub fn decide_tier(
    supported: bool,
    adapter_allowlisted: bool,
    gate: Option<&GateReport>,
) -> TierDecision {
    if !supported {
        return TierDecision::Cpu(FallbackReason::UnsupportedProgram);
    }
    if !adapter_allowlisted {
        return TierDecision::Cpu(FallbackReason::AdapterNotAllowlisted);
    }
    let Some(gate) = gate else {
        return TierDecision::Cpu(FallbackReason::GateNotRun);
    };
    if gate.samples < GATE_SAMPLES {
        return TierDecision::Cpu(FallbackReason::InsufficientSamples {
            samples: gate.samples,
        });
    }
    if gate.mismatches != 0 {
        return TierDecision::Cpu(FallbackReason::GateFailed {
            mismatches: gate.mismatches,
        });
    }
    TierDecision::Gpu
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::density::{
        BinaryOp, BinarySampler, ConstantSampler, DensitySampler, SampleError, SamplerContext,
        UnarySampler,
    };
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn boxed(program: DensityProgram) -> Box<DensityProgram> {
        Box::new(program)
    }

    fn unary(kind: UnaryKind) -> DensityProgram {
        DensityProgram::Unary {
            kind,
            input: boxed(DensityProgram::Input),
        }
    }

    fn binary(kind: BinaryKind, left: f32, right: f32) -> DensityProgram {
        DensityProgram::Binary {
            kind,
            left: boxed(DensityProgram::Constant(left)),
            right: boxed(DensityProgram::Constant(right)),
        }
    }

    #[test]
    fn unary_kinds_match_independent_values() {
        assert_eq!(
            unary(UnaryKind::Abs).evaluate(-2.5).to_bits(),
            2.5f32.to_bits()
        );
        assert_eq!(
            unary(UnaryKind::Negate).evaluate(1.5).to_bits(),
            (-1.5f32).to_bits()
        );
        assert_eq!(
            unary(UnaryKind::Square).evaluate(-3.0).to_bits(),
            9.0f32.to_bits()
        );
        assert_eq!(
            unary(UnaryKind::Cube).evaluate(2.0).to_bits(),
            8.0f32.to_bits()
        );
        assert_eq!(
            unary(UnaryKind::HalfNegative).evaluate(-4.0).to_bits(),
            (-2.0f32).to_bits()
        );
        assert_eq!(
            unary(UnaryKind::HalfNegative).evaluate(4.0).to_bits(),
            4.0f32.to_bits()
        );
        assert_eq!(
            unary(UnaryKind::QuarterNegative).evaluate(-4.0).to_bits(),
            (-1.0f32).to_bits()
        );
        assert_eq!(
            unary(UnaryKind::Reciprocal).evaluate(4.0).to_bits(),
            0.25f32.to_bits()
        );
        assert_eq!(
            unary(UnaryKind::Sign).evaluate(-7.0).to_bits(),
            (-1.0f32).to_bits()
        );
        assert_eq!(
            unary(UnaryKind::Sign).evaluate(7.0).to_bits(),
            1.0f32.to_bits()
        );
        // Production `Sign` returns zero and NaN operands unchanged.
        assert_eq!(unary(UnaryKind::Sign).evaluate(-0.0).to_bits(), 0x8000_0000);
        assert_eq!(
            unary(UnaryKind::Sign)
                .evaluate(f32::from_bits(0x7fc0_0001))
                .to_bits(),
            0x7fc0_0001
        );
        // Squeeze clamps to [-1, 1] before the cubic, so 2.0 behaves as 1.0
        // (11/24) and 0.0 stays +0.0.
        assert_eq!(
            unary(UnaryKind::Squeeze).evaluate(0.0).to_bits(),
            0.0f32.to_bits()
        );
        let squeezed = unary(UnaryKind::Squeeze).evaluate(2.0);
        assert!((squeezed - 11.0 / 24.0).abs() < 1e-7, "{squeezed}");
        assert_eq!(
            squeezed.to_bits(),
            unary(UnaryKind::Squeeze).evaluate(1.0).to_bits()
        );
    }

    #[test]
    fn binary_kinds_match_independent_values_and_zero_early_out() {
        assert_eq!(
            binary(BinaryKind::Add, 1.5, 2.25).evaluate(0.0).to_bits(),
            3.75f32.to_bits()
        );
        assert_eq!(
            binary(BinaryKind::Subtract, 1.5, 2.25)
                .evaluate(0.0)
                .to_bits(),
            (-0.75f32).to_bits()
        );
        assert_eq!(
            binary(BinaryKind::Multiply, 2.0, 3.0)
                .evaluate(0.0)
                .to_bits(),
            6.0f32.to_bits()
        );
        assert_eq!(
            binary(BinaryKind::Divide, 1.0, 4.0).evaluate(0.0).to_bits(),
            0.25f32.to_bits()
        );
        // Vanilla scalar early-out: zero left operand gives +0.0 for both
        // signs of zero, for multiply and divide alike.
        assert_eq!(
            binary(BinaryKind::Multiply, -0.0, -3.0)
                .evaluate(0.0)
                .to_bits(),
            0.0f32.to_bits()
        );
        assert_eq!(
            binary(BinaryKind::Divide, -0.0, 3.0)
                .evaluate(0.0)
                .to_bits(),
            0.0f32.to_bits()
        );
        assert_eq!(
            binary(BinaryKind::Minimum, 2.0, 1.0)
                .evaluate(0.0)
                .to_bits(),
            1.0f32.to_bits()
        );
        assert_eq!(
            binary(BinaryKind::Maximum, 2.0, 1.0)
                .evaluate(0.0)
                .to_bits(),
            2.0f32.to_bits()
        );
        // `java_min`/`java_max` canonicalize any NaN operand to `f32::NAN`.
        let nan = f32::from_bits(0x7fc0_0001);
        assert_eq!(
            binary(BinaryKind::Minimum, nan, 1.0)
                .evaluate(0.0)
                .to_bits(),
            f32::NAN.to_bits()
        );
        assert_eq!(
            binary(BinaryKind::Maximum, 1.0, nan)
                .evaluate(0.0)
                .to_bits(),
            f32::NAN.to_bits()
        );
    }

    #[test]
    fn clamp_matches_production_helper_edges() {
        let clamp = DensityProgram::Clamp {
            input: boxed(DensityProgram::Input),
            min: -1.0,
            max: 1.0,
        };
        assert_eq!(clamp.evaluate(5.0).to_bits(), 1.0f32.to_bits());
        assert_eq!(clamp.evaluate(-5.0).to_bits(), (-1.0f32).to_bits());
        assert_eq!(clamp.evaluate(0.5).to_bits(), 0.5f32.to_bits());
        // Production: NaN is not < min, so it reaches `java_min(NaN, max)`.
        assert_eq!(
            clamp.evaluate(f32::from_bits(0x7fc0_0001)).to_bits(),
            f32::NAN.to_bits()
        );
    }

    #[test]
    fn gate_comparison_is_bit_exact_and_length_checked() {
        let report = compare_bit_exact(&[1.0, -0.0, 3.0], &[1.0, 0.0, 3.0]).unwrap();
        assert_eq!(report.samples, 3);
        assert_eq!(report.mismatches, 1);
        assert_eq!(report.first_mismatch, Some(1));
        assert!(!report.passed());
        assert!(compare_bit_exact(&[1.0], &[1.0, 2.0]).is_none());
        let clean = compare_bit_exact(&[1.0, 2.0], &[1.0, 2.0]).unwrap();
        assert_eq!(clean.mismatches, 0);
        assert_eq!(clean.first_mismatch, None);
    }

    #[test]
    fn tier_decision_fails_closed_on_every_missing_precondition() {
        let passing = GateReport {
            samples: GATE_SAMPLES,
            mismatches: 0,
            first_mismatch: None,
        };
        assert_eq!(decide_tier(true, true, Some(&passing)), TierDecision::Gpu);
        assert_eq!(
            decide_tier(false, true, Some(&passing)),
            TierDecision::Cpu(FallbackReason::UnsupportedProgram)
        );
        assert_eq!(
            decide_tier(true, false, Some(&passing)),
            TierDecision::Cpu(FallbackReason::AdapterNotAllowlisted)
        );
        assert_eq!(
            decide_tier(true, true, None),
            TierDecision::Cpu(FallbackReason::GateNotRun)
        );
        let short = GateReport {
            samples: GATE_SAMPLES - 1,
            mismatches: 0,
            first_mismatch: None,
        };
        assert_eq!(
            decide_tier(true, true, Some(&short)),
            TierDecision::Cpu(FallbackReason::InsufficientSamples {
                samples: GATE_SAMPLES - 1
            })
        );
        let dirty = GateReport {
            samples: GATE_SAMPLES,
            mismatches: 2,
            first_mismatch: Some(9),
        };
        assert_eq!(
            decide_tier(true, true, Some(&dirty)),
            TierDecision::Cpu(FallbackReason::GateFailed { mismatches: 2 })
        );
    }

    #[derive(Debug)]
    struct InputSampler(AtomicU32);

    impl DensitySampler for InputSampler {
        fn sample_value(
            &self,
            _context: &mut SamplerContext,
            _position: [i32; 3],
        ) -> Result<f32, SampleError> {
            Ok(f32::from_bits(self.0.load(Ordering::Relaxed)))
        }
    }

    fn gate_samples() -> Vec<f32> {
        let mut state = 0x1234_5678u32;
        let mut samples = Vec::with_capacity(GATE_SAMPLES);
        for _ in 0..GATE_SAMPLES {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            samples.push(((state >> 8) as f32 / (1u32 << 24) as f32) * 8.0 - 4.0);
        }
        samples[0] = 0.0;
        samples[1] = -0.0;
        samples[2] = 1.0;
        samples[3] = -1.0;
        samples[4] = 2.5;
        samples[5] = -2.5;
        samples
    }

    #[test]
    fn program_matches_production_samplers_over_the_full_gate() {
        let program = DensityProgram::Clamp {
            min: -2.0,
            max: 2.0,
            input: boxed(DensityProgram::Binary {
                kind: BinaryKind::Multiply,
                left: boxed(unary(UnaryKind::Squeeze)),
                right: boxed(DensityProgram::Binary {
                    kind: BinaryKind::Add,
                    left: boxed(DensityProgram::Constant(0.25)),
                    right: boxed(unary(UnaryKind::Negate)),
                }),
            }),
        };
        let input = Arc::new(InputSampler(AtomicU32::new(0)));
        let production: Arc<dyn DensitySampler> = Arc::new(UnarySampler {
            operation: UnaryOp::Clamp {
                min: -2.0,
                max: 2.0,
            },
            input: Arc::new(BinarySampler {
                operation: BinaryOp::Multiply,
                left: Arc::new(UnarySampler {
                    operation: UnaryOp::Squeeze,
                    input: input.clone(),
                }),
                right: Arc::new(BinarySampler {
                    operation: BinaryOp::Add,
                    left: Arc::new(ConstantSampler(0.25)),
                    right: Arc::new(UnarySampler {
                        operation: UnaryOp::Negate,
                        input: input.clone(),
                    }),
                }),
            }),
        });
        let samples = gate_samples();
        let mut expected = Vec::with_capacity(samples.len());
        let mut actual = Vec::with_capacity(samples.len());
        let mut context = SamplerContext::default();
        for &sample in &samples {
            input.0.store(sample.to_bits(), Ordering::Relaxed);
            expected.push(production.sample_value(&mut context, [0; 3]).unwrap());
            actual.push(program.evaluate(sample));
        }
        let report = compare_bit_exact(&expected, &actual).unwrap();
        assert_eq!(report.samples, GATE_SAMPLES);
        assert_eq!(
            report.mismatches, 0,
            "first mismatch at {:?}",
            report.first_mismatch
        );
        assert!(report.passed());
        assert_eq!(decide_tier(true, true, Some(&report)), TierDecision::Gpu);
    }
}
