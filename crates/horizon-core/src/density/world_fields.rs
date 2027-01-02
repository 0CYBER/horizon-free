use super::*;

/// Vanilla's three density fields, resolved at evaluation time rather than
/// during graph compilation. Their declared ranges do not inspect bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldField {
    BlendAlpha,
    BlendOffset,
    Beardifier,
}
impl WorldField {
    pub fn domain_axes(self) -> u8 {
        match self {
            Self::BlendAlpha | Self::BlendOffset => 5,
            Self::Beardifier => 7,
        }
    }
    pub fn range(self) -> Interval {
        match self {
            Self::BlendAlpha => Interval::new(0.0, 1.0).unwrap(),
            Self::BlendOffset | Self::Beardifier => Interval::INFINITE,
        }
    }
    pub(super) fn fallback(self) -> f32 {
        match self {
            Self::BlendAlpha => 1.0,
            Self::BlendOffset | Self::Beardifier => 0.0,
        }
    }
}

/// Old-world blending provider. The full vanilla Blender data model and
/// distance-weighting algorithm are a separate, still pending implementation.
pub trait DensityBlender: std::fmt::Debug + Send + Sync {
    fn is_empty(&self) -> bool;
    fn blend_density(&self, position: [i32; 3], input: f32) -> f32;
}

#[derive(Debug)]
pub struct EmptyBlender;
impl DensityBlender for EmptyBlender {
    fn is_empty(&self) -> bool {
        true
    }
    fn blend_density(&self, _: [i32; 3], input: f32) -> f32 {
        input
    }
}

/// Bindings can be assembled and shared between workers. Attaching new
/// bindings consumes the worker context and invalidates its cached densities.
#[derive(Clone, Debug, Default)]
pub struct WorldFields {
    samplers: [Option<Arc<dyn DensitySampler>>; 3],
    blender: Option<Arc<dyn DensityBlender>>,
}
impl WorldFields {
    pub fn with_field(mut self, field: WorldField, sampler: Arc<dyn DensitySampler>) -> Self {
        self.samplers[field as usize] = Some(sampler);
        self
    }
    pub fn with_blender(mut self, blender: Arc<dyn DensityBlender>) -> Self {
        self.blender = Some(blender);
        self
    }
}
impl SamplerContext {
    pub fn with_world_fields(mut self, fields: WorldFields) -> Self {
        self.clear_caches();
        self.fields = fields;
        self
    }
}

#[derive(Clone, Debug)]
pub struct ContextBoundSampler {
    field: WorldField,
    fallback: Arc<dyn DensitySampler>,
}
impl ContextBoundSampler {
    pub fn new(field: WorldField) -> Self {
        Self::with_fallback(field, Arc::new(ConstantSampler(field.fallback())))
    }
    /// The vanilla sampler also permits a fallback supplied by its caller.
    pub fn with_fallback(field: WorldField, fallback: Arc<dyn DensitySampler>) -> Self {
        Self { field, fallback }
    }
}
impl DensitySampler for ContextBoundSampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        // The shape names the field alone, so another fallback than its own, be it -0.0 for 0.0, has none.
        let own = self.field.fallback().to_bits();
        matches!(self.fallback.shape(), Some(SamplerShape::Constant(value)) if value.to_bits() == own)
            .then_some(SamplerShape::WorldField(self.field))
    }
    fn slab_inputs<'a>(
        &'a self,
        context: &'a SamplerContext,
        _: [i32; 3],
    ) -> Option<Vec<&'a dyn DensitySampler>> {
        let bound = context.fields.samplers[self.field as usize].as_ref();
        Some(vec![&**bound.unwrap_or(&self.fallback)])
    }
    fn sparse_batch_inputs<'a>(
        &'a self,
        context: &'a SamplerContext,
        single_y: bool,
    ) -> Option<(bool, Vec<&'a Arc<dyn DensitySampler>>)> {
        let resolved = context.fields.samplers[self.field as usize]
            .as_ref()
            .unwrap_or(&self.fallback);
        Some((single_y, vec![resolved]))
    }
    fn cell_range(
        &self,
        context: &SamplerContext,
        cell: DensityVolume,
        memo: &mut CellRangeMemo,
    ) -> Option<Interval> {
        context.fields.samplers[self.field as usize]
            .as_ref()
            .unwrap_or(&self.fallback)
            .cell_range_shared(context, cell, memo)
    }

    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        match &context.fields.samplers[self.field as usize] {
            // A bound sampler lives in the context the call borrows mutably.
            Some(bound) => bound.clone().sample_value(context, position),
            // Every worker shares the fallback: cloning it would pass its
            // reference count between cores on each sample.
            None => self.fallback.sample_value(context, position),
        }
    }
    fn uniform_value(&self, context: &SamplerContext, volume: DensityVolume) -> Option<f32> {
        context.fields.samplers[self.field as usize]
            .as_ref()
            .unwrap_or(&self.fallback)
            .uniform_value(context, volume)
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        match &context.fields.samplers[self.field as usize] {
            Some(bound) => bound.clone().sample_volume(context, buffer, volume),
            None => self.fallback.sample_volume(context, buffer, volume),
        }
    }
}

#[derive(Clone, Debug)]
pub struct BlendDensitySampler {
    pub input: Arc<dyn DensitySampler>,
}
impl DensitySampler for BlendDensitySampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(SamplerShape::BlendDensity(&self.input))
    }
    fn slab_inputs<'a>(
        &'a self,
        context: &'a SamplerContext,
        _: [i32; 3],
    ) -> Option<Vec<&'a dyn DensitySampler>> {
        let blender = context.fields.blender.as_ref();
        blender
            .is_none_or(|blender| blender.is_empty())
            .then(|| vec![&*self.input])
    }
    fn sparse_batch_inputs<'a>(
        &'a self,
        _context: &'a SamplerContext,
        single_y: bool,
    ) -> Option<(bool, Vec<&'a Arc<dyn DensitySampler>>)> {
        Some((single_y, vec![&self.input]))
    }
    fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(vec![&self.input])
    }
    fn cell_range(
        &self,
        context: &SamplerContext,
        cell: DensityVolume,
        memo: &mut CellRangeMemo,
    ) -> Option<Interval> {
        if context
            .fields
            .blender
            .as_ref()
            .is_some_and(|b| !b.is_empty())
        {
            return None;
        }
        self.input.cell_range_shared(context, cell, memo)
    }

    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        let input = self.input.sample_value(context, position)?;
        let Some(blender) = &context.fields.blender else {
            return Ok(input);
        };
        Ok(if blender.is_empty() {
            input
        } else {
            blender.blend_density(position, input)
        })
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        self.input.sample_volume(context, buffer, volume)?;
        let Some(blender) = &context.fields.blender else {
            return Ok(());
        };
        if blender.is_empty() {
            return Ok(());
        }
        visit(volume, |index, position| {
            buffer[index] = blender.blend_density(position, buffer[index]);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_with_another_fallback_has_no_shape() {
        let alpha = WorldField::BlendAlpha;
        let with =
            |value| ContextBoundSampler::with_fallback(alpha, Arc::new(ConstantSampler(value)));
        assert!(ContextBoundSampler::new(alpha).shape().is_some());
        assert!(with(1.0).shape().is_some());
        assert!(with(7.0).shape().is_none());
        let offset = |value| {
            ContextBoundSampler::with_fallback(
                WorldField::BlendOffset,
                Arc::new(ConstantSampler(value)),
            )
        };
        assert!(offset(0.0).shape().is_some());
        assert!(offset(-0.0).shape().is_none());
    }
}
