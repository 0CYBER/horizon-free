use super::*;
use horizon_simd::{F32, Isa};

/// Density bulk combinators are L1/L2 streaming loops where the widest hardware ISA wins cleanly
/// without needing startup micro-calibration (while still honoring `HORIZON_SIMD`).
pub(super) fn density_bulk_isa() -> Isa {
    Isa::detect()
}

horizon_simd::kernel! {
    /// Vectorized `UnaryOp::apply_bulk` for pure-`f32` operations with finite constants.
    /// Matches `unary_apply!(op, v, true)` bit-for-bit across all ISAs (including `-0.0` & NaN).
    fn unary_bulk_simd<'a, S: Simd>(s: S, op: UnaryOp, buffer: &'a mut [f32]) {
        let n = S::F32_LANES;
        macro_rules! loop_unary {
            (|$v:ident| $body:expr) => {{
                let mut chunks = buffer.chunks_exact_mut(n);
                for chunk in &mut chunks {
                    let $v = F32::load(s, chunk);
                    ($body).store(chunk);
                }
                for value in chunks.into_remainder() {
                    *value = op.apply(*value, true);
                }
            }};
        }
        match op {
            UnaryOp::Abs => loop_unary!(|v| v.abs()),
            UnaryOp::Negate => loop_unary!(|v| -v),
            UnaryOp::Square => loop_unary!(|v| v * v),
            UnaryOp::Cube => loop_unary!(|v| (v * v) * v),
            UnaryOp::Reciprocal => {
                let one = F32::splat(s, 1.0);
                loop_unary!(|v| one / v);
            }
            UnaryOp::Sign => {
                let zero = F32::splat(s, 0.0);
                let one = F32::splat(s, 1.0);
                let neg_one = F32::splat(s, -1.0);
                loop_unary!(|v| v.gt(zero).select(one, v.lt(zero).select(neg_one, v)));
            }
            UnaryOp::Squeeze => {
                let neg_one = F32::splat(s, -1.0);
                let one = F32::splat(s, 1.0);
                let two = F32::splat(s, 2.0);
                let twenty_four = F32::splat(s, 24.0);
                let nan = F32::splat(s, f32::NAN);
                loop_unary!(|v| {
                    let hi = v.le(one).select(v, v.eq(v).select(one, nan));
                    let c = v.lt(neg_one).select(neg_one, hi);
                    c / two - ((c * c) * c) / twenty_four
                });
            }
            UnaryOp::LeakyRelu(factor) => {
                let zero = F32::splat(s, 0.0);
                let vf = F32::splat(s, factor);
                loop_unary!(|v| v.gt(zero).select(v, v * vf));
            }
            UnaryOp::Add(right) => {
                let vr = F32::splat(s, right);
                loop_unary!(|v| v + vr);
            }
            UnaryOp::SubtractFrom(left) => {
                let vl = F32::splat(s, left);
                loop_unary!(|v| vl - v);
            }
            UnaryOp::Multiply(right) => {
                let vr = F32::splat(s, right);
                loop_unary!(|v| v * vr);
            }
            UnaryOp::DivideInto(left) => {
                let vl = F32::splat(s, left);
                loop_unary!(|v| vl / v);
            }
            UnaryOp::Minimum(right) => {
                let vr = F32::splat(s, right);
                loop_unary!(|v| vr.lt(v).select(vr, v));
            }
            UnaryOp::Maximum(right) => {
                let vr = F32::splat(s, right);
                loop_unary!(|v| vr.gt(v).select(vr, v));
            }
            UnaryOp::ConstantRangeChoice {
                min_inclusive,
                max_exclusive,
                inside,
                outside,
            } => {
                let vmin = F32::splat(s, min_inclusive);
                let vmax = F32::splat(s, max_exclusive);
                let vin = F32::splat(s, inside);
                let vout = F32::splat(s, outside);
                loop_unary!(|v| (v.ge(vmin) & v.lt(vmax)).select(vin, vout));
            }
            UnaryOp::Clamp { min, max } => {
                let vmin = F32::splat(s, min);
                let vmax = F32::splat(s, max);
                let nan = F32::splat(s, f32::NAN);
                if max.to_bits() == (-0.0_f32).to_bits() {
                    loop_unary!(|v| {
                        let hi = v.lt(vmax).select(v, v.eq(v).select(vmax, nan));
                        v.lt(vmin).select(vmin, hi)
                    });
                } else {
                    loop_unary!(|v| {
                        let hi = v.le(vmax).select(v, v.eq(v).select(vmax, nan));
                        v.lt(vmin).select(vmin, hi)
                    });
                }
            }
            UnaryOp::Sqrt
            | UnaryOp::Log
            | UnaryOp::PowerBase(_)
            | UnaryOp::PowerExponent(_) => {
                for value in buffer {
                    *value = op.apply(*value, true);
                }
            }
        }
    }
}

horizon_simd::kernel! {
    /// Vectorized `BinaryOp::apply_bulk` matching exact IEEE-754 non-FMA and bulk min/max rules.
    fn binary_bulk_simd<'a, S: Simd>(
        s: S,
        op: BinaryOp,
        buffer: &'a mut [f32],
        right: &'a [f32],
    ) {
        let n = S::F32_LANES;
        let len = buffer.len().min(right.len());
        let buffer = &mut buffer[..len];
        let right = &right[..len];
        macro_rules! loop_binary {
            (|$l:ident, $r:ident| $body:expr, |$sl:ident, $sr:ident| $scalar:expr) => {{
                let mut l_chunks = buffer.chunks_exact_mut(n);
                let r_chunks = right.chunks_exact(n);
                for (lc, rc) in (&mut l_chunks).zip(r_chunks) {
                    let $l = F32::load(s, lc);
                    let $r = F32::load(s, rc);
                    ($body).store(lc);
                }
                for (left, &r) in l_chunks.into_remainder().iter_mut().zip(right.chunks_exact(n).remainder()) {
                    let $sl = *left;
                    let $sr = r;
                    *left = $scalar;
                }
            }};
        }
        match op {
            BinaryOp::Add => loop_binary!(|l, r| l + r, |l, r| l + r),
            BinaryOp::Subtract => loop_binary!(|l, r| l - r, |l, r| l - r),
            BinaryOp::Multiply => loop_binary!(|l, r| l * r, |l, r| l * r),
            BinaryOp::Divide => loop_binary!(|l, r| l / r, |l, r| l / r),
            BinaryOp::Minimum { .. } => {
                loop_binary!(|l, r| r.lt(l).select(r, l), |l, r| if r < l { r } else { l })
            }
            BinaryOp::Maximum { .. } => {
                loop_binary!(|l, r| r.gt(l).select(r, l), |l, r| if r > l { r } else { l })
            }
        }
    }
}

pub(super) fn java_power(base: f64, exponent: f64) -> f64 {
    // Native libm can propagate a signaling NaN base even for exponent zero;
    // Java returns one for every base in this case.
    if exponent == 0.0 {
        1.0
    } else if exponent.is_nan() || (base.abs() == 1.0 && exponent.is_infinite()) {
        f64::NAN
    } else {
        crate::jmath::pow(base, exponent)
    }
}

pub(super) fn java_min(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a == 0.0 && b == 0.0 {
        f32::from_bits(a.to_bits() | b.to_bits())
    } else if a <= b {
        a
    } else {
        b
    }
}
pub(super) fn java_max(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a == 0.0 && b == 0.0 {
        f32::from_bits(a.to_bits() & b.to_bits())
    } else if a >= b {
        a
    } else {
        b
    }
}
pub(crate) fn clamp(value: f32, min: f32, max: f32) -> f32 {
    java_min(java_max(value, min), max)
}

/// Selected compiled unary samplers, including constant-operand specializations.
/// Graph compilation is implemented separately.
#[derive(Clone, Copy, Debug)]
pub enum UnaryOp {
    Abs,
    Negate,
    Square,
    Cube,
    Sqrt,
    Log,
    PowerBase(f64),
    PowerExponent(f64),
    Reciprocal,
    Sign,
    Squeeze,
    LeakyRelu(f32),
    Add(f32),
    SubtractFrom(f32),
    Multiply(f32),
    DivideInto(f32),
    Minimum(f32),
    Maximum(f32),
    ConstantRangeChoice {
        min_inclusive: f32,
        max_exclusive: f32,
        inside: f32,
        outside: f32,
    },
    Clamp {
        min: f32,
        max: f32,
    },
}
// One expression definition for scalar dispatch and specialized bulk loops.
macro_rules! unary_apply {
    ($operation:expr, $value:expr, $bulk:expr) => {{
        let value = $value;
        let bulk = $bulk;
        match $operation {
            Self::Abs => value.abs(),
            Self::Negate => -value,
            Self::Square => value * value,
            Self::Cube => value * value * value,
            Self::Sqrt => (value as f64).sqrt() as f32,
            Self::Log => crate::jmath::log(value as f64) as f32,
            Self::PowerBase(base) => java_power(base, value as f64) as f32,
            Self::PowerExponent(exponent) => java_power(value as f64, exponent) as f32,
            Self::Reciprocal => 1.0 / value,
            Self::Sign => {
                if value == 0.0 || value.is_nan() {
                    value
                } else {
                    value.signum()
                }
            }
            Self::Squeeze => {
                let v = clamp(value, -1.0, 1.0);
                v / 2.0 - v * v * v / 24.0
            }
            Self::LeakyRelu(factor) => {
                if value > 0.0 {
                    value
                } else {
                    value * factor
                }
            }
            Self::Add(right) => value + right,
            Self::SubtractFrom(left) => left - value,
            Self::Multiply(right) => value * right,
            Self::DivideInto(left) => left / value,
            Self::Minimum(right) => {
                if bulk {
                    if right < value { right } else { value }
                } else {
                    java_min(value, right)
                }
            }
            Self::Maximum(right) => {
                if bulk {
                    if right > value { right } else { value }
                } else {
                    java_max(value, right)
                }
            }
            Self::Clamp { min, max } => clamp(value, min, max),
            Self::ConstantRangeChoice {
                min_inclusive,
                max_exclusive,
                inside,
                outside,
            } => {
                if value >= min_inclusive && value < max_exclusive {
                    inside
                } else {
                    outside
                }
            }
        }
    }};
}
impl UnaryOp {
    pub(super) fn apply(self, value: f32, bulk: bool) -> f32 {
        unary_apply!(self, value, bulk)
    }
    // Math.clamp validates bounds after the child writes its output.
    fn validate_bounds(self) -> Result<(), SampleError> {
        if let Self::Clamp { min, max } = self
            && (min.is_nan() || max.is_nan() || min.total_cmp(&max).is_gt())
        {
            return Err(SampleError::InvalidClampBounds);
        }
        Ok(())
    }

    /// Dispatch once per volume so each loop has one fixed arithmetic operation.
    /// Keep the scalar expression shared, including the bulk min/max behavior.
    fn apply_bulk(self, buffer: &mut [f32]) {
        // Specialization can reverse which NaN operand supplies the payload.
        // Retain the original dispatch for non-finite constant operands.
        let non_finite = match self {
            Self::PowerBase(value) | Self::PowerExponent(value) => !value.is_finite(),
            Self::LeakyRelu(value)
            | Self::Add(value)
            | Self::SubtractFrom(value)
            | Self::Multiply(value)
            | Self::DivideInto(value)
            | Self::Minimum(value)
            | Self::Maximum(value) => !value.is_finite(),
            Self::Clamp { min, max } => !min.is_finite() || !max.is_finite(),
            Self::ConstantRangeChoice {
                min_inclusive,
                max_exclusive,
                inside,
                outside,
            } => {
                !min_inclusive.is_finite()
                    || !max_exclusive.is_finite()
                    || !inside.is_finite()
                    || !outside.is_finite()
            }
            _ => false,
        };
        if non_finite {
            for value in buffer {
                *value = self.apply(*value, true);
            }
            return;
        }
        match self {
            Self::Sqrt | Self::Log | Self::PowerBase(_) | Self::PowerExponent(_) => {
                for value in buffer {
                    *value = self.apply(*value, true);
                }
            }
            _ if buffer.len() < 8 => {
                for value in buffer {
                    *value = self.apply(*value, true);
                }
            }
            _ => unary_bulk_simd(density_bulk_isa(), self, buffer),
        }
    }
}
#[derive(Clone, Debug)]
pub struct UnarySampler {
    pub input: Arc<dyn DensitySampler>,
    pub operation: UnaryOp,
}
impl DensitySampler for UnarySampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(SamplerShape::Unary {
            operation: self.operation,
            input: &self.input,
        })
    }
    fn slab_inputs<'a>(
        &'a self,
        _: &'a SamplerContext,
        _: [i32; 3],
    ) -> Option<Vec<&'a dyn DensitySampler>> {
        Some(vec![&*self.input])
    }
    fn cell_range(
        &self,
        context: &SamplerContext,
        cell: DensityVolume,
        memo: &mut CellRangeMemo,
    ) -> Option<Interval> {
        use UnaryOp::*;
        let a = self.input.cell_range_shared(context, cell, memo)?;
        let range = match self.operation {
            Abs => a.abs(),
            Square => a.square(),
            Clamp { min, max } if min.is_finite() && max.is_finite() => a.clamp(min, max).ok()?,
            ConstantRangeChoice {
                min_inclusive,
                max_exclusive,
                inside,
                outside,
            } if inside.is_finite() && outside.is_finite() => {
                if a.is_nai() {
                    Interval::NAI
                } else if a.min() >= min_inclusive && a.max() < max_exclusive {
                    Interval::exact(inside).ok()?
                } else if a.max() < min_inclusive || a.min() >= max_exclusive {
                    Interval::exact(outside).ok()?
                } else {
                    Interval::encapsulating_values(inside, outside)
                }
            }
            Squeeze | Negate | Cube | Add(_) | Multiply(_) | SubtractFrom(_) | Minimum(_)
            | Maximum(_) => {
                let lo = self.operation.apply(a.min(), true);
                let hi = self.operation.apply(a.max(), true);
                if !lo.is_finite() || !hi.is_finite() {
                    Interval::NAI
                } else {
                    Interval::encapsulating_values(lo, hi)
                }
            }
            _ => return None,
        };
        Some(range.widened())
    }

    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(vec![&self.input])
    }
    fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        (!matches!(self.operation, UnaryOp::Minimum(_) | UnaryOp::Maximum(_)))
            .then(|| vec![&self.input])
    }
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        let value = self.input.sample_value(context, position)?;
        self.operation.validate_bounds()?;
        Ok(self.operation.apply(value, false))
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        self.input.sample_volume(context, buffer, volume)?;
        self.operation.validate_bounds()?;
        self.operation.apply_bulk(buffer);
        Ok(())
    }
    fn sample_needed(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: &[u64],
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        self.input.sample_needed(context, buffer, volume, needed)?;
        self.operation.validate_bounds()?;
        self.operation.apply_bulk(buffer);
        Ok(())
    }
}

/// Range bounds are the values baked into vanilla's compiled min/max samplers.
/// Computing those bounds from a density graph is a separate compiler step.
#[derive(Clone, Copy, Debug)]
pub enum BinaryOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Minimum { right_min: f32 },
    Maximum { right_max: f32 },
}
impl BinaryOp {
    fn apply(self, left: f32, right: f32, bulk: bool) -> f32 {
        match self {
            Self::Add => left + right,
            Self::Subtract => left - right,
            Self::Multiply => left * right,
            Self::Divide => left / right,
            Self::Minimum { .. } => {
                if bulk {
                    if right < left { right } else { left }
                } else {
                    java_min(left, right)
                }
            }
            Self::Maximum { .. } => {
                if bulk {
                    if right > left { right } else { left }
                } else {
                    java_max(left, right)
                }
            }
        }
    }
    /// The unary operation with the same bulk result, bit for bit, for a constant right operand.
    /// None for the operations without one and for non-finite constants, whose NaN payload
    /// depends on the order of the operands.
    fn with_right(self, right: f32) -> Option<UnaryOp> {
        if !right.is_finite() {
            return None;
        }
        match self {
            Self::Add => Some(UnaryOp::Add(right)),
            Self::Multiply => Some(UnaryOp::Multiply(right)),
            Self::Minimum { .. } => Some(UnaryOp::Minimum(right)),
            Self::Maximum { .. } => Some(UnaryOp::Maximum(right)),
            Self::Subtract | Self::Divide => None,
        }
    }
    fn apply_bulk(self, buffer: &mut [f32], right: &[f32]) {
        if buffer.len().min(right.len()) < 8 {
            for (left, &r) in buffer.iter_mut().zip(right) {
                *left = self.apply(*left, r, true);
            }
            return;
        }
        binary_bulk_simd(density_bulk_isa(), self, buffer, right);
    }
}
#[derive(Clone, Debug)]
pub struct BinarySampler {
    pub left: Arc<dyn DensitySampler>,
    pub right: Arc<dyn DensitySampler>,
    pub operation: BinaryOp,
}
impl DensitySampler for BinarySampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(SamplerShape::Binary {
            operation: self.operation,
            left: &self.left,
            right: &self.right,
        })
    }
    fn slab_inputs<'a>(
        &'a self,
        _: &'a SamplerContext,
        _: [i32; 3],
    ) -> Option<Vec<&'a dyn DensitySampler>> {
        Some(vec![&*self.left, &*self.right])
    }
    fn cell_range(
        &self,
        context: &SamplerContext,
        cell: DensityVolume,
        memo: &mut CellRangeMemo,
    ) -> Option<Interval> {
        let a = self.left.cell_range_shared(context, cell, memo)?;
        let b = self.right.cell_range_shared(context, cell, memo)?;
        Some(
            match self.operation {
                BinaryOp::Add => a.add_range(b),
                BinaryOp::Subtract => a.subtract_range(b),
                BinaryOp::Multiply => a.multiply_range(b),
                BinaryOp::Minimum { .. } => a.minimum(b),
                BinaryOp::Maximum { .. } => a.maximum(b),
                BinaryOp::Divide => return None,
            }
            .widened(),
        )
    }

    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(vec![&self.left, &self.right])
    }
    fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        matches!(self.operation, BinaryOp::Add | BinaryOp::Subtract)
            .then(|| vec![&self.left, &self.right])
    }
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        let left = self.left.sample_value(context, position)?;
        match self.operation {
            BinaryOp::Multiply | BinaryOp::Divide if left == 0.0 => return Ok(0.0),
            BinaryOp::Minimum { right_min } if left <= right_min => return Ok(left),
            BinaryOp::Maximum { right_max } if left >= right_max => return Ok(left),
            _ => {}
        }
        Ok(self
            .operation
            .apply(left, self.right.sample_value(context, position)?, false))
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_exact_buffer(buffer, volume)?;
        // Vanilla reads a volume-sized temporary through every output index.
        // Restrict this API to the valid equal-size case before invoking children.
        self.left.sample_volume(context, buffer, volume)?;
        self.apply_right(context, buffer, volume, None)
    }
    fn sample_needed(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: &[u64],
    ) -> Result<(), SampleError> {
        check_exact_buffer(buffer, volume)?;
        self.left.sample_needed(context, buffer, volume, needed)?;
        self.apply_right(context, buffer, volume, Some(needed))
    }
}
impl BinarySampler {
    /// Combines the left operand's values in `buffer` with the right operand.
    fn apply_right(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: Option<&[u64]>,
    ) -> Result<(), SampleError> {
        let uniform = self.right.uniform_value(context, volume);
        if let Some(operation) = uniform.and_then(|right| self.operation.with_right(right)) {
            operation.apply_bulk(buffer);
            return Ok(());
        }
        context.with_buffer(volume.size(), |context, right| {
            sample_with(&*self.right, context, right, volume, needed)?;
            self.operation.apply_bulk(buffer, right);
            Ok(())
        })
    }
}

#[cfg(test)]
mod bulk_tests {
    use super::*;

    #[inline(never)]
    fn dispatched_reference(operation: UnaryOp, value: f32) -> f32 {
        operation.apply(value, true)
    }

    #[test]
    fn fixed_operation_loops_preserve_float_bits() {
        let mut operations = vec![
            UnaryOp::Abs,
            UnaryOp::Negate,
            UnaryOp::Square,
            UnaryOp::Cube,
            UnaryOp::Sqrt,
            UnaryOp::Log,
            UnaryOp::Reciprocal,
            UnaryOp::Sign,
            UnaryOp::Squeeze,
        ];
        for factor in [0.0, -0.0, 0.5, -1.0, f32::INFINITY, f32::NAN] {
            operations.extend([
                UnaryOp::LeakyRelu(factor),
                UnaryOp::Add(factor),
                UnaryOp::SubtractFrom(factor),
                UnaryOp::Multiply(factor),
                UnaryOp::DivideInto(factor),
                UnaryOp::Minimum(factor),
                UnaryOp::Maximum(factor),
                UnaryOp::Clamp {
                    min: -factor,
                    max: factor,
                },
                UnaryOp::ConstantRangeChoice {
                    min_inclusive: -factor,
                    max_exclusive: factor,
                    inside: -0.0,
                    outside: 17.0,
                },
            ]);
        }
        for exponent in [0.0, -0.0, 0.5, -1.0, 2.0, 3.0, f64::INFINITY, f64::NAN] {
            operations.extend([
                UnaryOp::PowerBase(exponent),
                UnaryOp::PowerExponent(exponent),
            ]);
        }
        let mut values: Vec<f32> = [
            0,
            0x8000_0000,
            1,
            0x8000_0001,
            0x007f_ffff,
            0x0080_0000,
            0x3f00_0000,
            0xbf00_0000,
            0x3f80_0000,
            0xbf80_0000,
            0x7f7f_ffff,
            0xff7f_ffff,
            0x7f80_0000,
            0xff80_0000,
            0x7fc0_0000,
            0x7fa0_0001,
            0xffc0_1234,
        ]
        .into_iter()
        .map(f32::from_bits)
        .collect();
        let mut bits = 0x484f_5249u32;
        for _ in 0..4096 {
            bits ^= bits << 13;
            bits ^= bits >> 17;
            bits ^= bits << 5;
            values.push(f32::from_bits(bits));
        }
        for operation in operations
            .into_iter()
            .filter(|operation| operation.validate_bounds().is_ok())
        {
            for length in [0, 1, 3, 16, 257, values.len()] {
                let mut actual = values[..length].to_vec();
                operation.apply_bulk(&mut actual);
                for (i, (&input, actual)) in values.iter().zip(actual).enumerate() {
                    let expected = dispatched_reference(operation, input);
                    assert_eq!(
                        actual.to_bits(),
                        expected.to_bits(),
                        "{operation:?}, index {i}, input {input:?}"
                    );
                }
            }
        }
    }

    #[inline(never)]
    fn dispatched_binary_reference(operation: BinaryOp, left: f32, right: f32) -> f32 {
        operation.apply(left, right, true)
    }

    #[test]
    fn fixed_binary_loops_preserve_float_bits() {
        let edges = [
            0,
            0x8000_0000,
            1,
            0x8000_0001,
            0x007f_ffff,
            0x0080_0000,
            0x3f80_0000,
            0xbf80_0000,
            0x7f7f_ffff,
            0xff7f_ffff,
            0x7f80_0000,
            0xff80_0000,
            0x7fc0_0000,
            0x7fa0_0001,
            0xffc0_1234,
        ];
        let mut left = Vec::new();
        let mut right = Vec::new();
        for a in edges {
            for b in edges {
                left.push(f32::from_bits(a));
                right.push(f32::from_bits(b));
            }
        }
        let mut bits = 0x484f_5249u32;
        for _ in 0..8192 {
            bits ^= bits << 13;
            bits ^= bits >> 17;
            bits ^= bits << 5;
            left.push(f32::from_bits(bits));
            bits ^= bits << 13;
            bits ^= bits >> 17;
            bits ^= bits << 5;
            right.push(f32::from_bits(bits));
        }
        for operation in [
            BinaryOp::Add,
            BinaryOp::Subtract,
            BinaryOp::Multiply,
            BinaryOp::Divide,
            BinaryOp::Minimum {
                right_min: f32::NEG_INFINITY,
            },
            BinaryOp::Maximum {
                right_max: f32::INFINITY,
            },
        ] {
            for length in [0, 1, 3, 16, 257, left.len()] {
                let mut actual = left[..length].to_vec();
                operation.apply_bulk(&mut actual, &right[..length]);
                for (i, actual) in actual.into_iter().enumerate() {
                    let expected = dispatched_binary_reference(operation, left[i], right[i]);
                    assert_eq!(
                        actual.to_bits(),
                        expected.to_bits(),
                        "{operation:?}, index {i}"
                    );
                }
            }
        }
    }

    #[test]
    fn unary_and_binary_simd_match_scalar_across_all_isas_and_edge_values() {
        let edges: [f32; 19] = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.5,
            -0.5,
            2.0,
            -2.0,
            f32::MIN_POSITIVE,
            -f32::MIN_POSITIVE,
            f32::from_bits(1),
            f32::from_bits(0x8000_0001),
            f32::MAX,
            f32::MIN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            -f32::NAN,
            f32::from_bits(0x7fe0_0001),
        ];
        let mut inputs = Vec::with_capacity(67);
        for i in 0..67 {
            inputs.push(edges[i % edges.len()]);
        }
        let ops = [
            UnaryOp::Abs,
            UnaryOp::Negate,
            UnaryOp::Square,
            UnaryOp::Cube,
            UnaryOp::Reciprocal,
            UnaryOp::Sign,
            UnaryOp::Squeeze,
            UnaryOp::LeakyRelu(0.25),
            UnaryOp::LeakyRelu(-0.0),
            UnaryOp::Add(0.5),
            UnaryOp::SubtractFrom(1.0),
            UnaryOp::Multiply(-2.0),
            UnaryOp::DivideInto(3.0),
            UnaryOp::Minimum(0.0),
            UnaryOp::Minimum(-0.0),
            UnaryOp::Maximum(0.0),
            UnaryOp::Maximum(-0.0),
            UnaryOp::Clamp {
                min: -1.0,
                max: 1.0,
            },
            UnaryOp::Clamp {
                min: -0.0,
                max: 0.0,
            },
            UnaryOp::Clamp {
                min: -1.0,
                max: -0.0,
            },
            UnaryOp::Clamp {
                min: 2.0,
                max: -2.0,
            },
            UnaryOp::ConstantRangeChoice {
                min_inclusive: -0.5,
                max_exclusive: 1.0,
                inside: 4.0,
                outside: -4.0,
            },
        ];
        // Invalid clamp bounds are an error before any bulk loop runs.
        for op in ops.into_iter().filter(|op| op.validate_bounds().is_ok()) {
            let expected: Vec<f32> = inputs.iter().map(|&v| op.apply(v, true)).collect();
            for isa in Isa::supported_list() {
                let mut got = inputs.clone();
                unary_bulk_simd(isa, op, &mut got);
                for (i, (&g, &e)) in got.iter().zip(&expected).enumerate() {
                    if e.is_nan() {
                        assert!(g.is_nan(), "{op:?} idx={i} isa={isa:?} expected NaN");
                        if matches!(op, UnaryOp::Clamp { .. } | UnaryOp::Squeeze) {
                            assert_eq!(
                                g.to_bits(),
                                e.to_bits(),
                                "{op:?} NaN bits idx={i} isa={isa:?}"
                            );
                        }
                    } else {
                        assert_eq!(g.to_bits(), e.to_bits(), "{op:?} idx={i} isa={isa:?}");
                    }
                }
            }
        }

        let right: Vec<f32> = (0..53).map(|i| edges[(i * 5 + 3) % edges.len()]).collect();
        for op in [
            BinaryOp::Add,
            BinaryOp::Subtract,
            BinaryOp::Multiply,
            BinaryOp::Divide,
            BinaryOp::Minimum {
                right_min: f32::NEG_INFINITY,
            },
            BinaryOp::Maximum {
                right_max: f32::INFINITY,
            },
        ] {
            let mut expected = inputs.clone();
            for (l, &r) in expected.iter_mut().zip(&right) {
                *l = op.apply(*l, r, true);
            }
            for isa in Isa::supported_list() {
                let mut got = inputs.clone();
                binary_bulk_simd(isa, op, &mut got, &right);
                for (i, (&g, &e)) in got.iter().zip(&expected).enumerate() {
                    if e.is_nan() {
                        assert!(g.is_nan(), "{op:?} idx={i} isa={isa:?} expected NaN");
                    } else {
                        assert_eq!(g.to_bits(), e.to_bits(), "{op:?} idx={i} isa={isa:?}");
                    }
                }
            }
        }
    }
}
