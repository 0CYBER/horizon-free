use super::*;
use horizon_simd::F32;

horizon_simd::kernel! {
    /// Vectorized `RangeChoiceSampler::choose`: keeps `in_range[i]` where `min <= input[i] < max`
    /// and selects `outside[i]` otherwise, bit-exact with scalar IEEE-754 comparisons.
    fn range_choice_simd<'a, S: Simd>(
        s: S,
        min: f32,
        max: f32,
        in_range: &'a mut [f32],
        input: &'a [f32],
        outside: &'a [f32],
    ) {
        let n = S::F32_LANES;
        let len = in_range.len().min(input.len()).min(outside.len());
        let in_range = &mut in_range[..len];
        let input = &input[..len];
        let outside = &outside[..len];
        let vmin = F32::splat(s, min);
        let vmax = F32::splat(s, max);
        let mut ir_chunks = in_range.chunks_exact_mut(n);
        let inp_chunks = input.chunks_exact(n);
        let out_chunks = outside.chunks_exact(n);
        for ((irc, inpc), outc) in (&mut ir_chunks).zip(inp_chunks).zip(out_chunks) {
            let inp = F32::load(s, inpc);
            let keep = inp.ge(vmin) & inp.lt(vmax);
            let inside = F32::load(s, irc);
            let out = F32::load(s, outc);
            keep.select(inside, out).store(irc);
        }
        for ((value, &inp), &out) in ir_chunks
            .into_remainder()
            .iter_mut()
            .zip(input.chunks_exact(n).remainder())
            .zip(outside.chunks_exact(n).remainder())
        {
            if !(inp >= min && inp < max) {
                *value = out;
            }
        }
    }
}

horizon_simd::kernel! {
    /// [`range_choice_simd`] with one constant branch: `value` replaces `buffer[i]` where
    /// `min <= input[i] < max` equals `when_in_range`.
    fn range_choice_constant_simd<'a, S: Simd>(
        s: S,
        min: f32,
        max: f32,
        value: f32,
        when_in_range: bool,
        buffer: &'a mut [f32],
        input: &'a [f32],
    ) {
        let n = S::F32_LANES;
        let len = buffer.len().min(input.len());
        let buffer = &mut buffer[..len];
        let input = &input[..len];
        let vmin = F32::splat(s, min);
        let vmax = F32::splat(s, max);
        let constant = F32::splat(s, value);
        let mut buf_chunks = buffer.chunks_exact_mut(n);
        for (bufc, inpc) in (&mut buf_chunks).zip(input.chunks_exact(n)) {
            let inp = F32::load(s, inpc);
            let in_range = inp.ge(vmin) & inp.lt(vmax);
            let kept = F32::load(s, bufc);
            if when_in_range {
                in_range.select(constant, kept).store(bufc);
            } else {
                in_range.select(kept, constant).store(bufc);
            }
        }
        for (slot, &inp) in buf_chunks
            .into_remainder()
            .iter_mut()
            .zip(input.chunks_exact(n).remainder())
        {
            if (inp >= min && inp < max) == when_in_range {
                *slot = value;
            }
        }
    }
}

horizon_simd::kernel! {
    /// Whether `min <= value < max` equals `in_range` for any of `values`.
    fn any_choice_simd<'a, S: Simd>(
        s: S,
        min: f32,
        max: f32,
        in_range: bool,
        values: &'a [f32],
    ) -> bool {
        let vmin = F32::splat(s, min);
        let vmax = F32::splat(s, max);
        let chunks = values.chunks_exact(S::F32_LANES);
        let tail = chunks.remainder();
        for chunk in chunks {
            let value = F32::load(s, chunk);
            let inside = value.ge(vmin) & value.lt(vmax);
            let found = if in_range { inside } else { !inside };
            if found.any() {
                return true;
            }
        }
        tail.iter()
            .any(|&value| (value >= min && value < max) == in_range)
    }
}

horizon_simd::kernel! {
    /// Sets bit `y` of `columns[i]` where `min <= value < max` for value `y` of the `i`th run of
    /// `size_y` (1 to 64) `values`, and clears the others.
    fn in_range_columns_simd<'a, S: Simd>(
        s: S,
        min: f32,
        max: f32,
        values: &'a [f32],
        size_y: usize,
        columns: &'a mut [u64],
    ) {
        let n = S::F32_LANES;
        let vmin = F32::splat(s, min);
        let vmax = F32::splat(s, max);
        for (column, values) in columns.iter_mut().zip(values.chunks_exact(size_y)) {
            let chunks = values.chunks_exact(n);
            let tail = chunks.remainder();
            let mut bits = 0_u64;
            for (index, chunk) in chunks.enumerate() {
                let value = F32::load(s, chunk);
                let inside = value.ge(vmin) & value.lt(vmax);
                bits |= u64::from(inside.bitmask()) << (index * n);
            }
            for (index, &value) in tail.iter().enumerate() {
                let inside = value >= min && value < max;
                bits |= u64::from(inside) << (size_y - tail.len() + index);
            }
            *column = bits;
        }
    }
}

horizon_simd::kernel! {
    /// Vectorized `LerpSampler` bulk blend preserving exact `alpha == 0.0 -> first` and
    /// `alpha == 1.0 -> second` short-circuits and strict non-FMA `a + alpha * (b - a)`.
    fn lerp_const_const_simd<'a, S: Simd>(s: S, buffer: &'a mut [f32], a: f32, b: f32) {
        let n = S::F32_LANES;
        let zero = F32::splat(s, 0.0);
        let one = F32::splat(s, 1.0);
        let va = F32::splat(s, a);
        let vb = F32::splat(s, b);
        let vdelta = vb - va;
        let mut chunks = buffer.chunks_exact_mut(n);
        for chunk in &mut chunks {
            let alpha = F32::load(s, chunk);
            let raw = va + alpha * vdelta;
            alpha
                .eq(zero)
                .select(va, alpha.eq(one).select(vb, raw))
                .store(chunk);
        }
        for alpha in chunks.into_remainder() {
            *alpha = interpolate(*alpha, a, b);
        }
    }
}

horizon_simd::kernel! {
    fn lerp_const_buf_simd<'a, S: Simd>(s: S, buffer: &'a mut [f32], a: f32, bs: &'a [f32]) {
        let n = S::F32_LANES;
        let len = buffer.len().min(bs.len());
        let buffer = &mut buffer[..len];
        let bs = &bs[..len];
        let zero = F32::splat(s, 0.0);
        let one = F32::splat(s, 1.0);
        let va = F32::splat(s, a);
        let mut buf_chunks = buffer.chunks_exact_mut(n);
        let b_chunks = bs.chunks_exact(n);
        for (bc, rc) in (&mut buf_chunks).zip(b_chunks) {
            let alpha = F32::load(s, bc);
            let vb = F32::load(s, rc);
            let raw = va + alpha * (vb - va);
            alpha
                .eq(zero)
                .select(va, alpha.eq(one).select(vb, raw))
                .store(bc);
        }
        for (alpha, &b) in buf_chunks
            .into_remainder()
            .iter_mut()
            .zip(bs.chunks_exact(n).remainder())
        {
            *alpha = interpolate(*alpha, a, b);
        }
    }
}

horizon_simd::kernel! {
    fn lerp_buf_const_simd<'a, S: Simd>(s: S, buffer: &'a mut [f32], as_: &'a [f32], b: f32) {
        let n = S::F32_LANES;
        let len = buffer.len().min(as_.len());
        let buffer = &mut buffer[..len];
        let as_ = &as_[..len];
        let zero = F32::splat(s, 0.0);
        let one = F32::splat(s, 1.0);
        let vb = F32::splat(s, b);
        let mut buf_chunks = buffer.chunks_exact_mut(n);
        let a_chunks = as_.chunks_exact(n);
        for (bc, ac) in (&mut buf_chunks).zip(a_chunks) {
            let alpha = F32::load(s, bc);
            let va = F32::load(s, ac);
            let raw = va + alpha * (vb - va);
            alpha
                .eq(zero)
                .select(va, alpha.eq(one).select(vb, raw))
                .store(bc);
        }
        for (alpha, &a) in buf_chunks
            .into_remainder()
            .iter_mut()
            .zip(as_.chunks_exact(n).remainder())
        {
            *alpha = interpolate(*alpha, a, b);
        }
    }
}

horizon_simd::kernel! {
    fn lerp_buf_buf_simd<'a, S: Simd>(
        s: S,
        buffer: &'a mut [f32],
        as_: &'a [f32],
        bs: &'a [f32],
    ) {
        let n = S::F32_LANES;
        let len = buffer.len().min(as_.len()).min(bs.len());
        let buffer = &mut buffer[..len];
        let as_ = &as_[..len];
        let bs = &bs[..len];
        let zero = F32::splat(s, 0.0);
        let one = F32::splat(s, 1.0);
        let mut buf_chunks = buffer.chunks_exact_mut(n);
        let a_chunks = as_.chunks_exact(n);
        let b_chunks = bs.chunks_exact(n);
        for ((bc, ac), rc) in (&mut buf_chunks).zip(a_chunks).zip(b_chunks) {
            let alpha = F32::load(s, bc);
            let va = F32::load(s, ac);
            let vb = F32::load(s, rc);
            let raw = va + alpha * (vb - va);
            alpha
                .eq(zero)
                .select(va, alpha.eq(one).select(vb, raw))
                .store(bc);
        }
        for ((alpha, &a), &b) in buf_chunks
            .into_remainder()
            .iter_mut()
            .zip(as_.chunks_exact(n).remainder())
            .zip(bs.chunks_exact(n).remainder())
        {
            *alpha = interpolate(*alpha, a, b);
        }
    }
}

#[derive(Clone, Debug)]
pub struct RangeChoiceSampler {
    pub input: Arc<dyn DensitySampler>,
    pub min_inclusive: f32,
    pub max_exclusive: f32,
    pub when_in_range: Arc<dyn DensitySampler>,
    pub when_out_of_range: Arc<dyn DensitySampler>,
}
impl RangeChoiceSampler {
    fn contains(&self, value: f32) -> bool {
        value >= self.min_inclusive && value < self.max_exclusive
    }

    /// Keeps `in_range`'s value where `input` is in range and takes `outside`'s elsewhere:
    /// vanilla's conditional store, as a branchless SIMD select.
    ///
    /// Its own function over three plain slices on purpose. Written inside `sample_volume` as
    /// `if self.contains(input) { *value } else { outside }`, the loop compiles to one branch
    /// per value, mispredicted wherever the choice changes; this form runs branchlessly across
    /// AVX-512F / AVX2 / NEON / SSE / Scalar via `horizon-simd`.
    #[inline(never)]
    fn choose(&self, in_range: &mut [f32], input: &[f32], outside: &[f32]) {
        let (min, max) = (self.min_inclusive, self.max_exclusive);
        if in_range.len().min(input.len()).min(outside.len()) < 8 {
            for ((value, &input), &outside) in in_range.iter_mut().zip(input).zip(outside) {
                let keep = u32::from(input >= min && input < max).wrapping_neg();
                *value = f32::from_bits((value.to_bits() & keep) | (outside.to_bits() & !keep));
            }
            return;
        }
        range_choice_simd(
            super::arithmetic::density_bulk_isa(),
            min,
            max,
            in_range,
            input,
            outside,
        );
    }

    /// Whether any of `input` selects the in-range branch, or the other one.
    fn any_selects(&self, input: &[f32], in_range: bool) -> bool {
        any_choice_simd(
            super::arithmetic::density_bulk_isa(),
            self.min_inclusive,
            self.max_exclusive,
            in_range,
            input,
        )
    }

    /// [`needed_where`] for the in-range branch, or the other one.
    fn needed_by(
        &self,
        input: &[f32],
        volume: DensityVolume,
        needed: Option<&[u64]>,
        in_range: bool,
    ) -> Option<Vec<u64>> {
        let [size_x, size_y, size_z] = volume.sizes();
        if size_y > 64 {
            return None;
        }
        let mut columns = vec![0; size_x * size_z];
        in_range_columns_simd(
            super::arithmetic::density_bulk_isa(),
            self.min_inclusive,
            self.max_exclusive,
            input,
            size_y,
            &mut columns,
        );
        let every_y = u64::MAX >> (64 - size_y);
        for (index, column) in columns.iter_mut().enumerate() {
            let selected = if in_range {
                *column
            } else {
                !*column & every_y
            };
            *column = selected & needed.map_or(u64::MAX, |needed| needed[index]);
        }
        Some(columns)
    }

    /// [`Self::choose`] for a constant branch: writes `value` over `buffer` where `input`
    /// selects that branch.
    fn choose_constant(&self, buffer: &mut [f32], input: &[f32], value: f32, when_in_range: bool) {
        range_choice_constant_simd(
            super::arithmetic::density_bulk_isa(),
            self.min_inclusive,
            self.max_exclusive,
            value,
            when_in_range,
            buffer,
            input,
        );
    }
}
impl DensitySampler for RangeChoiceSampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(SamplerShape::Choice {
            input: &self.input,
            min: self.min_inclusive,
            max: self.max_exclusive,
            inside: &self.when_in_range,
            outside: &self.when_out_of_range,
        })
    }
    fn slab_inputs<'a>(
        &'a self,
        _: &'a SamplerContext,
        _: [i32; 3],
    ) -> Option<Vec<&'a dyn DensitySampler>> {
        Some(vec![
            &*self.input,
            &*self.when_in_range,
            &*self.when_out_of_range,
        ])
    }
    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(vec![
            &self.input,
            &self.when_in_range,
            &self.when_out_of_range,
        ])
    }
    fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(vec![
            &self.input,
            &self.when_in_range,
            &self.when_out_of_range,
        ])
    }
    fn cell_range(
        &self,
        context: &SamplerContext,
        cell: DensityVolume,
        memo: &mut CellRangeMemo,
    ) -> Option<Interval> {
        let a = self.input.cell_range_shared(context, cell, memo)?;
        if context.tiles.is_some() && a.min() >= self.min_inclusive && a.max() < self.max_exclusive
        {
            return self.when_in_range.cell_range_shared(context, cell, memo);
        }
        if context.tiles.is_some()
            && (a.max() < self.min_inclusive || a.min() >= self.max_exclusive)
        {
            return self
                .when_out_of_range
                .cell_range_shared(context, cell, memo);
        }
        let inside = self.when_in_range.cell_range_shared(context, cell, memo)?;
        let outside = self
            .when_out_of_range
            .cell_range_shared(context, cell, memo)?;
        if a.is_nai() || inside.is_nai() || outside.is_nai() {
            return Some(Interval::NAI);
        }
        Some(Interval::encapsulating(&[inside, outside]).ok()?.widened())
    }

    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        if self.contains(self.input.sample_value(context, position)?) {
            self.when_in_range.sample_value(context, position)
        } else {
            self.when_out_of_range.sample_value(context, position)
        }
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        self.sample_choice(context, buffer, volume, None)
    }
    fn sample_needed(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: &[u64],
    ) -> Result<(), SampleError> {
        self.sample_choice(context, buffer, volume, usable_mask(needed, volume))
    }
}
impl RangeChoiceSampler {
    /// The volume, or with `needed` only the Ys it sets.
    fn sample_choice(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: Option<&[u64]>,
    ) -> Result<(), SampleError> {
        check_exact_buffer(buffer, volume)?;
        let first_index = if let Some(mask) = needed {
            let height = volume.sizes()[1];
            let valid = u64::MAX >> (64 - height);
            let Some(index) = mask
                .iter()
                .take(volume.size() / height)
                .enumerate()
                .find_map(|(column, bits)| {
                    let bits = bits & valid;
                    (bits != 0).then(|| column * height + bits.trailing_zeros() as usize)
                })
            else {
                return Ok(());
            };
            index
        } else {
            0
        };
        context.with_buffer(volume.size(), |context, input| {
            sample_with(&*self.input, context, input, volume, needed)?;
            // A masked selector may leave every other cell untouched.
            // Only requested cells can decide which branches run.
            // A uniform selector never evaluates the other branch. A caller that reads the whole
            // volume gets the first branch over the whole volume, like vanilla; one that asks
            // for some Ys gets each branch only where it is chosen.
            let inside = self.contains(input[first_index]);
            let (first, other) = if inside {
                (&self.when_in_range, &self.when_out_of_range)
            } else {
                (&self.when_out_of_range, &self.when_in_range)
            };
            let other_value = other.uniform_value(context, volume);
            if let (Some(value), None) = (other_value, needed) {
                sample_with(&**first, context, buffer, volume, None)?;
                self.choose_constant(buffer, input, value, !inside);
                return Ok(());
            }
            let mixed = needed.is_some() || self.any_selects(input, !inside);
            let mask = if mixed {
                self.needed_by(input, volume, needed, !inside)
            } else {
                None
            };
            let mixed = mixed
                && mask
                    .as_ref()
                    .is_none_or(|m| m.iter().any(|&bits| bits != 0));
            if let Some(value) = first.uniform_value(context, volume) {
                if !mixed {
                    buffer.fill(value);
                    return Ok(());
                }
                let sampled = sample_with(&**other, context, buffer, volume, mask.as_deref());
                if sampled.is_err() {
                    // The first branch is the output's content when the other one fails.
                    buffer.fill(value);
                    return sampled;
                }
                self.choose_constant(buffer, input, value, inside);
                return Ok(());
            }
            let first_mask = match (needed, &mask) {
                (Some(needed), Some(_)) => self.needed_by(input, volume, Some(needed), inside),
                _ => None,
            };
            let first_needed = first_mask.as_deref().or(needed);
            sample_with(&**first, context, buffer, volume, first_needed)?;
            if !mixed {
                return Ok(());
            }
            if let Some(value) = other_value {
                self.choose_constant(buffer, input, value, !inside);
                return Ok(());
            }
            context.with_buffer(volume.size(), |context, scratch| {
                sample_with(&**other, context, scratch, volume, mask.as_deref())?;
                // Keep the first branch where the selector agrees with the first cell and
                // take the other's elsewhere, as a branchless select.
                if inside {
                    self.choose(buffer, input, scratch);
                } else {
                    self.choose(scratch, input, buffer);
                    buffer.copy_from_slice(scratch);
                }
                Ok(())
            })
        })
    }
}

/// An explicitly compiled value. Distinguishing literal constants here avoids
/// scratch allocation in the constant-endpoint interpolation specializations.
#[derive(Clone, Debug)]
pub enum DensityValue {
    Constant(f32),
    Sampler(Arc<dyn DensitySampler>),
}
impl DensityValue {
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        match self {
            Self::Constant(value) => Ok(*value),
            Self::Sampler(sampler) => sampler.sample_value(context, position),
        }
    }
    /// Samples the volume, or with `needed` only the Ys it sets ([`DensitySampler::sample_needed`]).
    fn with_volume<T>(
        &self,
        context: &mut SamplerContext,
        volume: DensityVolume,
        needed: Option<&[u64]>,
        use_values: impl FnOnce(&mut SamplerContext, Values<'_>) -> Result<T, SampleError>,
    ) -> Result<T, SampleError> {
        match self {
            Self::Constant(value) => use_values(context, Values::Constant(*value)),
            Self::Sampler(sampler) => context.with_buffer(volume.size(), |context, buffer| {
                match needed {
                    Some(needed) => sampler.sample_needed(context, buffer, volume, needed)?,
                    None => sampler.sample_volume(context, buffer, volume)?,
                }
                use_values(context, Values::Buffer(buffer))
            }),
        }
    }
    /// For a sampled value, the Ys of each column (one bit per Y, if at most 64) that a caller
    /// needing `needed` reads through an `alpha` that `reads` it.
    fn needed(
        &self,
        alpha: &[f32],
        volume: DensityVolume,
        needed: Option<&[u64]>,
        reads: fn(f32) -> bool,
    ) -> Option<Vec<u64>> {
        if matches!(self, Self::Constant(_)) {
            return None;
        }
        // Vanilla evaluates both sampled endpoints even for a uniform alpha.
        // An empty hint would suppress observable child queries entirely.
        needed_where(alpha, volume, needed, reads)
            .filter(|mask| mask.iter().any(|&column| column != 0))
    }
}
#[derive(Clone, Copy)]
enum Values<'a> {
    Constant(f32),
    Buffer(&'a [f32]),
}

#[derive(Clone, Debug)]
pub struct LerpSampler {
    pub alpha: Arc<dyn DensitySampler>,
    pub first: DensityValue,
    pub second: DensityValue,
}
fn interpolate(alpha: f32, first: f32, second: f32) -> f32 {
    if alpha == 0.0 {
        first
    } else if alpha == 1.0 {
        second
    } else {
        first + alpha * (second - first)
    }
}
impl DensitySampler for LerpSampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(SamplerShape::Lerp {
            alpha: &self.alpha,
            first: &self.first,
            second: &self.second,
        })
    }
    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        let mut inputs = vec![&self.alpha];
        if let DensityValue::Sampler(first) = &self.first {
            inputs.push(first);
        }
        if let DensityValue::Sampler(second) = &self.second {
            inputs.push(second);
        }
        Some(inputs)
    }
    fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        self.pointwise_inputs()
    }
    fn cell_range(
        &self,
        context: &SamplerContext,
        cell: DensityVolume,
        memo: &mut CellRangeMemo,
    ) -> Option<Interval> {
        let bound = |v: &DensityValue, memo: &mut CellRangeMemo| match v {
            DensityValue::Constant(c) => Some(Interval::exact(*c).ok()?.widened()),
            DensityValue::Sampler(s) => s.cell_range_shared(context, cell, memo),
        };
        let alpha = self.alpha.cell_range_shared(context, cell, memo)?;
        let first = bound(&self.first, memo)?;
        let second = bound(&self.second, memo)?;
        // Follow the bulk expression, including its intermediate rounding.
        let delta = second.subtract_range(first).widened();
        let product = alpha.multiply_range(delta).widened();
        Some(first.add_range(product).widened())
    }

    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        let alpha = self.alpha.sample_value(context, position)?;
        if alpha == 0.0 {
            return self.first.sample_value(context, position);
        }
        if alpha == 1.0 {
            return self.second.sample_value(context, position);
        }
        let first = self.first.sample_value(context, position)?;
        let second = self.second.sample_value(context, position)?;
        Ok(interpolate(alpha, first, second))
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        self.sample_lerp(context, buffer, volume, None)
    }
    fn sample_needed(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: &[u64],
    ) -> Result<(), SampleError> {
        self.sample_lerp(context, buffer, volume, usable_mask(needed, volume))
    }
}
impl LerpSampler {
    /// The volume, or with `needed` only the Ys it sets.
    fn sample_lerp(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: Option<&[u64]>,
    ) -> Result<(), SampleError> {
        check_exact_buffer(buffer, volume)?;
        sample_with(&*self.alpha, context, buffer, volume, needed)?;
        // `interpolate` reads `first` only where alpha is not 1 and `second` only where it is
        // not 0, so they need not be sampled elsewhere.
        let first_needed = (self.first).needed(buffer, volume, needed, |alpha| alpha != 1.0);
        let second_needed = (self.second).needed(buffer, volume, needed, |alpha| alpha != 0.0);
        let (first_needed, second_needed) = (first_needed.as_deref(), second_needed.as_deref());
        self.first
            .with_volume(context, volume, first_needed, |context, first| {
                self.second
                    .with_volume(context, volume, second_needed, |_, second| {
                        let isa = super::arithmetic::density_bulk_isa();
                        match (first, second) {
                            (Values::Constant(a), Values::Constant(b)) => {
                                lerp_const_const_simd(isa, buffer, a, b);
                            }
                            (Values::Constant(a), Values::Buffer(bs)) => {
                                lerp_const_buf_simd(isa, buffer, a, bs);
                            }
                            (Values::Buffer(as_), Values::Constant(b)) => {
                                lerp_buf_const_simd(isa, buffer, as_, b);
                            }
                            (Values::Buffer(as_), Values::Buffer(bs)) => {
                                lerp_buf_buf_simd(isa, buffer, as_, bs);
                            }
                        }
                        Ok(())
                    })
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidIntervals;
impl std::fmt::Display for InvalidIntervals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("compiled interval selection requires one more branch than thresholds, at most 256 branches")
    }
}
impl std::error::Error for InvalidIntervals {}

/// Compiled interval selection. Threshold order is preserved, including NaNs
/// and equal thresholds; sorting and codec validation belong to the compiler.
/// `single_threshold` selects vanilla's one-threshold sampler, whose bulk
/// path samples the other branch into one scratch buffer before copying any
/// differing cells; the multi-threshold sampler instead samples each other
/// branch lazily at its first differing cell and copies as it goes.
#[derive(Clone, Debug)]
pub struct IntervalSelectSampler {
    input: Arc<dyn DensitySampler>,
    thresholds: Vec<f32>,
    branches: Vec<Arc<dyn DensitySampler>>,
    single_threshold: bool,
}
impl IntervalSelectSampler {
    pub fn new(
        input: Arc<dyn DensitySampler>,
        thresholds: Vec<f32>,
        branches: Vec<Arc<dyn DensitySampler>>,
    ) -> Result<Self, InvalidIntervals> {
        if branches.len() > 256 || thresholds.len().checked_add(1) != Some(branches.len()) {
            return Err(InvalidIntervals);
        }
        Ok(Self {
            input,
            thresholds,
            branches,
            single_threshold: false,
        })
    }
    /// Vanilla's `SingleThresholdSampler`: one threshold, an if-below branch
    /// (index 0) and an if-above branch (index 1).
    pub fn new_single_threshold(
        input: Arc<dyn DensitySampler>,
        threshold: f32,
        if_below: Arc<dyn DensitySampler>,
        if_above: Arc<dyn DensitySampler>,
    ) -> Self {
        Self {
            input,
            thresholds: vec![threshold],
            branches: vec![if_below, if_above],
            single_threshold: true,
        }
    }
    fn select(&self, value: f32) -> usize {
        self.thresholds
            .iter()
            .position(|threshold| value < *threshold)
            .unwrap_or(self.branches.len() - 1)
    }
}
impl DensitySampler for IntervalSelectSampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(SamplerShape::IntervalSelect {
            input: &self.input,
            thresholds: &self.thresholds,
            branches: &self.branches,
        })
    }
    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(
            std::iter::once(&self.input)
                .chain(self.branches.iter())
                .collect(),
        )
    }
    fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        self.pointwise_inputs()
    }
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        let value = self.input.sample_value(context, position)?;
        self.branches[self.select(value)].sample_value(context, position)
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        self.sample_select_vanilla(context, buffer, volume)
    }
    fn sample_needed(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: &[u64],
    ) -> Result<(), SampleError> {
        match usable_mask(needed, volume) {
            Some(needed) => self.sample_select(context, buffer, volume, Some(needed)),
            None => self.sample_select_vanilla(context, buffer, volume),
        }
    }
}
impl IntervalSelectSampler {
    /// Vanilla's bulk path: sample the input into scratch, write the first
    /// cell's branch straight into the output, then handle the rest starting
    /// at the first cell selecting a different branch. A branch that another
    /// cell selects is sampled only when that cell is reached; a failure
    /// leaves the cells written so far in the output. The single-threshold
    /// sampler instead completes the other branch into scratch before
    /// copying any differing cell.
    fn sample_select_vanilla(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_exact_buffer(buffer, volume)?;
        let volume_size = volume.size();
        context.with_buffer(volume_size, |context, input| {
            sample_with(&*self.input, context, input, volume, None)?;
            let first = self.select(input[0]);
            sample_with(&*self.branches[first], context, buffer, volume, None)?;
            let first_diff = (1..volume_size)
                .find(|&index| self.select(input[index]) != first)
                .unwrap_or(volume_size);
            if first_diff == volume_size {
                return Ok(());
            }
            if self.single_threshold {
                let other = 1 - first;
                return context.with_buffer(volume_size, |context, scratch| {
                    sample_with(&*self.branches[other], context, scratch, volume, None)?;
                    for index in first_diff..volume_size {
                        if self.select(input[index]) != first {
                            buffer[index] = scratch[index];
                        }
                    }
                    Ok(())
                });
            }
            let others = self.branches.len() - 1;
            let total = volume_size
                .checked_mul(others)
                .filter(|count| *count <= isize::MAX as usize / size_of::<f32>())
                .ok_or(DensityError::VolumeTooLarge)?;
            context.with_buffer(total, |context, values| {
                let mut sampled = vec![false; self.branches.len()];
                for index in first_diff..volume_size {
                    let selected = self.select(input[index]);
                    if selected == first {
                        continue;
                    }
                    let slot = if selected < first {
                        selected
                    } else {
                        selected - 1
                    };
                    if !sampled[selected] {
                        sampled[selected] = true;
                        let chunk = &mut values[slot * volume_size..(slot + 1) * volume_size];
                        sample_with(&*self.branches[selected], context, chunk, volume, None)?;
                    }
                    buffer[index] = values[slot * volume_size + index];
                }
                Ok(())
            })
        })
    }
    /// The volume, or with `needed` only the Ys it sets.
    fn sample_select(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: Option<&[u64]>,
    ) -> Result<(), SampleError> {
        check_exact_buffer(buffer, volume)?;
        let total = volume
            .size()
            .checked_mul(self.branches.len())
            .filter(|count| *count <= isize::MAX as usize / size_of::<f32>())
            .ok_or(DensityError::VolumeTooLarge)?;
        sample_with(&*self.input, context, buffer, volume, needed)?;
        let volume_size = volume.size();
        // Select each cell's branch once (at most 256 branches) and build the per-branch
        // needed masks in the same pass, avoiding a second threshold scan during gather.
        let mut selected_stack = [0u8; 4096];
        let mut selected_heap = Vec::new();
        let selected: &mut [u8] = if volume_size <= selected_stack.len() {
            &mut selected_stack[..volume_size]
        } else {
            selected_heap.resize(volume_size, 0);
            &mut selected_heap
        };
        let branch_needed = self.classify(buffer, volume, needed, selected);
        let columns = volume_size / volume.sizes()[1];
        // Contiguous retained storage replaces a separate allocation per branch.
        // Each child still receives a slice with exactly the logical volume size.
        context.with_buffer(total, |context, values| {
            for (index, (branch, output)) in self
                .branches
                .iter()
                .zip(values.chunks_exact_mut(volume_size))
                .enumerate()
            {
                let needed = branch_needed
                    .as_ref()
                    .map(|masks| &masks[index * columns..(index + 1) * columns]);
                sample_with(&**branch, context, output, volume, needed)?;
            }
            // Delay every output selection until all child volumes have returned.
            for (index, (slot, &branch)) in buffer.iter_mut().zip(selected.iter()).enumerate() {
                *slot = values[usize::from(branch) * volume_size + index];
            }
            Ok(())
        })
    }

    /// Classifies every cell into its selected branch index (`0..branches.len()`) and,
    /// when `size_y <= 64`, builds the per-branch needed bitmasks in the same pass.
    fn classify(
        &self,
        input: &[f32],
        volume: DensityVolume,
        needed: Option<&[u64]>,
        selected: &mut [u8],
    ) -> Option<Vec<u64>> {
        let volume_size = volume.size();
        let size_y = volume.sizes()[1];
        if size_y > 64 {
            for (slot, &value) in selected.iter_mut().zip(&input[..volume_size]) {
                *slot = self.select(value) as u8;
            }
            return None;
        }
        let columns = volume_size / size_y;
        let mut masks = vec![0_u64; self.branches.len() * columns];
        for (column, (values, out_sel)) in input[..volume_size]
            .chunks_exact(size_y)
            .zip(selected.chunks_exact_mut(size_y))
            .enumerate()
        {
            let wanted = needed.map_or(u64::MAX, |needed| needed[column]);
            for (y, (&value, slot)) in values.iter().zip(out_sel.iter_mut()).enumerate() {
                let branch = self.select(value);
                *slot = branch as u8;
                if (wanted >> y) & 1 == 1 {
                    masks[branch * columns + column] |= 1 << y;
                }
            }
        }
        Some(masks)
    }
}

#[cfg(test)]
mod simd_tests {
    use super::*;
    use horizon_simd::Isa;

    #[test]
    fn range_choice_and_lerp_match_scalar_across_all_isas_and_edge_values() {
        let len = 37;
        let alphas: Vec<f32> = (0..len)
            .map(|i| match i % 9 {
                0 => 0.0,
                1 => -0.0,
                2 => 1.0,
                3 => f32::NAN,
                4 => -1.0,
                5 => 2.0,
                6 => f32::INFINITY,
                7 => 0.25,
                _ => 0.75,
            })
            .collect();
        let firsts: Vec<f32> = (0..len)
            .map(|i| match i % 7 {
                0 => f32::NAN,
                1 => f32::INFINITY,
                2 => -0.0,
                _ => (i as f32 - 15.0) * 0.5,
            })
            .collect();
        let seconds: Vec<f32> = (0..len)
            .map(|i| match i % 8 {
                0 => f32::NEG_INFINITY,
                1 => f32::NAN,
                2 => 0.0,
                _ => (20.0 - i as f32) * 0.375,
            })
            .collect();

        // RangeChoiceSampler::choose across all ISAs (including unequal slice lengths).
        let mut expected_rc = firsts.clone();
        for ((v, &inp), &out) in expected_rc.iter_mut().zip(&alphas).zip(&seconds[..31]) {
            if !(0.0..1.0).contains(&inp) {
                *v = out;
            }
        }
        for isa in Isa::supported_list() {
            let mut got = firsts.clone();
            range_choice_simd(isa, 0.0, 1.0, &mut got, &alphas, &seconds[..31]);
            for (i, (&g, &e)) in got.iter().zip(&expected_rc).enumerate() {
                if e.is_nan() {
                    assert!(g.is_nan(), "range_choice idx={i} isa={isa:?}");
                } else {
                    assert_eq!(g.to_bits(), e.to_bits(), "range_choice idx={i} isa={isa:?}");
                }
            }
        }

        // Which branches a selector asks for, with the one odd value anywhere or nowhere.
        let inside = [0.0, -0.0, 0.5, 1.0_f32.next_down()];
        let outside = [
            1.0,
            -f32::MIN_POSITIVE,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ];
        for isa in Isa::supported_list() {
            for (common, odd, in_range) in [
                (&inside[..], &outside[..], false),
                (&outside[..], &inside[..], true),
            ] {
                for len in 0..=len {
                    let mut selector: Vec<f32> =
                        (0..len).map(|i| common[i % common.len()]).collect();
                    let any =
                        |values: &[f32], in_range| any_choice_simd(isa, 0.0, 1.0, in_range, values);
                    assert!(!any(&selector, in_range), "{len} {in_range} isa={isa:?}");
                    assert_eq!(
                        any(&selector, !in_range),
                        len > 0,
                        "{len} {in_range} isa={isa:?}"
                    );
                    for at in 0..len {
                        let kept = std::mem::replace(&mut selector[at], odd[at % odd.len()]);
                        assert!(
                            any(&selector, in_range),
                            "{at} of {len} {in_range} isa={isa:?}"
                        );
                        selector[at] = kept;
                    }
                }
            }
        }

        // The same question per column, one bit per Y.
        for size_y in [1, 7, 8, 9, 31, 49, 63, 64] {
            let selector: Vec<f32> = (0..size_y * 6)
                .map(|i| {
                    if i * i % 7 < 3 {
                        inside[i % 4]
                    } else {
                        outside[i % 5]
                    }
                })
                .collect();
            let expected: Vec<u64> = (selector.chunks_exact(size_y))
                .map(|column| {
                    (column.iter().enumerate())
                        .filter(|(_, value)| (0.0..1.0).contains(*value))
                        .fold(0, |bits, (y, _)| bits | (1 << y))
                })
                .collect();
            for isa in Isa::supported_list() {
                let mut columns = vec![u64::MAX; 6];
                in_range_columns_simd(isa, 0.0, 1.0, &selector, size_y, &mut columns);
                assert_eq!(columns, expected, "{size_y} isa={isa:?}");
            }
        }

        // The same choice with a constant for either branch, down to the NaN payload.
        for constant in [-0.0, 7.5, f32::INFINITY, f32::from_bits(0xffc0_1234)] {
            for when_in_range in [false, true] {
                let expected: Vec<u32> = (firsts.iter().zip(&alphas))
                    .map(|(&kept, &inp)| {
                        let in_range = (0.0..1.0).contains(&inp);
                        let chosen = if in_range == when_in_range {
                            constant
                        } else {
                            kept
                        };
                        chosen.to_bits()
                    })
                    .collect();
                for isa in Isa::supported_list() {
                    let mut got = firsts.clone();
                    range_choice_constant_simd(
                        isa,
                        0.0,
                        1.0,
                        constant,
                        when_in_range,
                        &mut got,
                        &alphas,
                    );
                    let got: Vec<u32> = got.iter().map(|value| value.to_bits()).collect();
                    assert_eq!(got, expected, "{constant} {when_in_range} isa={isa:?}");
                }
            }
        }

        // All 4 LerpSampler variants across all ISAs.
        let expected_cc: Vec<f32> = alphas.iter().map(|&t| interpolate(t, -1.5, 2.25)).collect();
        let expected_cb: Vec<f32> = alphas
            .iter()
            .zip(&seconds)
            .map(|(&t, &b)| interpolate(t, -1.5, b))
            .collect();
        let expected_bc: Vec<f32> = alphas
            .iter()
            .zip(&firsts)
            .map(|(&t, &a)| interpolate(t, a, 2.25))
            .collect();
        let expected_bb: Vec<f32> = alphas
            .iter()
            .zip(&firsts)
            .zip(&seconds)
            .map(|((&t, &a), &b)| interpolate(t, a, b))
            .collect();
        for isa in Isa::supported_list() {
            let mut cc = alphas.clone();
            lerp_const_const_simd(isa, &mut cc, -1.5, 2.25);
            let mut cb = alphas.clone();
            lerp_const_buf_simd(isa, &mut cb, -1.5, &seconds);
            let mut bc = alphas.clone();
            lerp_buf_const_simd(isa, &mut bc, &firsts, 2.25);
            let mut bb = alphas.clone();
            lerp_buf_buf_simd(isa, &mut bb, &firsts, &seconds);
            for (label, got, exp) in [
                ("cc", &cc, &expected_cc),
                ("cb", &cb, &expected_cb),
                ("bc", &bc, &expected_bc),
                ("bb", &bb, &expected_bb),
            ] {
                for (i, (&g, &e)) in got.iter().zip(exp).enumerate() {
                    if e.is_nan() {
                        assert!(g.is_nan(), "lerp_{label} idx={i} isa={isa:?}");
                    } else {
                        assert_eq!(g.to_bits(), e.to_bits(), "lerp_{label} idx={i} isa={isa:?}");
                    }
                }
            }
        }
    }
}
