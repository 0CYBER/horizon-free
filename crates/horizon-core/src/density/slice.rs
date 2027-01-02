use super::*;

/// Coordinates fixed by the compiled single-axis or combined XZ slice node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliceAxes {
    X(i32),
    Y(i32),
    Z(i32),
    Xz { x: i32, z: i32 },
}
impl SliceAxes {
    pub(super) fn coordinates(self) -> [Option<i32>; 3] {
        match self {
            Self::X(x) => [Some(x), None, None],
            Self::Y(y) => [None, Some(y), None],
            Self::Z(z) => [None, None, Some(z)],
            Self::Xz { x, z } => [Some(x), None, Some(z)],
        }
    }
}

/// A y-fixed slice's plane: the slice node, the plane's corner (y fixed),
/// its x/z sizes and steps (`SamplerContext::with_planes`).
pub(super) type PlaneKey = (usize, [i32; 3], [usize; 2], [i32; 2]);

#[derive(Clone, Debug)]
pub struct SliceSampler {
    pub input: Arc<dyn DensitySampler>,
    pub axes: SliceAxes,
}
impl DensitySampler for SliceSampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(SamplerShape::Slice {
            axes: self.axes.coordinates(),
            input: &self.input,
        })
    }
    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(vec![&self.input])
    }
    fn sparse_batch_inputs<'a>(
        &'a self,
        _context: &'a SamplerContext,
        single_y: bool,
    ) -> Option<(bool, Vec<&'a Arc<dyn DensitySampler>>)> {
        let child_single_y = single_y || matches!(self.axes, SliceAxes::Y(_));
        Some((child_single_y, vec![&self.input]))
    }
    fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(vec![&self.input])
    }
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        mut position: [i32; 3],
    ) -> Result<f32, SampleError> {
        for (axis, fixed) in self.axes.coordinates().into_iter().enumerate() {
            if let Some(coordinate) = fixed {
                position[axis] = coordinate;
            }
        }
        if context.sample_grid().is_some() {
            context.with_sliced_grid(self.axes, |context| {
                self.input.sample_value(context, position)
            })
        } else {
            self.input.sample_value(context, position)
        }
    }

    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        let fixed = self.axes.coordinates();
        let mut sizes = volume.sizes().map(|size| size as i32);
        let mut minimum = volume.minimum();
        for (axis, coordinate) in fixed.into_iter().enumerate() {
            if let Some(coordinate) = coordinate {
                sizes[axis] = 1;
                minimum[axis] = coordinate;
            }
        }
        // Keep the original steps, even on fixed axes: cached children observe
        // the complete volume descriptor. An unchanged slice delegates directly
        // and therefore retains the child's tail and partial-write behavior.
        let reduced = DensityVolume::new(sizes, minimum, volume.steps())?;
        if reduced == volume {
            return self.input.sample_volume(context, buffer, volume);
        }
        // Vanilla's X and XZ slices sample the reduced volume into the first
        // cells of the output buffer itself, then copy that prefix along the
        // fixed axis; a failure midway therefore leaves the prefix writes in
        // place. In vanilla's X-major order the prefix is the volume's first
        // X slab, so sample into scratch pre-filled from that slab (cells the
        // input never writes keep the output's previous values) and scatter
        // it back on failure. Y and Z slices sample into scratch instead and
        // leave the output untouched on failure.
        if matches!(self.axes, SliceAxes::X(_) | SliceAxes::Xz { .. }) {
            let [_, sy, _] = volume.sizes();
            let [_, ry, rz] = reduced.sizes();
            return context.with_buffer(reduced.size(), |context, samples| {
                for z in 0..rz {
                    let source = z * sy;
                    let target = z * ry;
                    samples[target..target + ry].copy_from_slice(&buffer[source..source + sy]);
                }
                match self.input.sample_volume(context, samples, reduced) {
                    Ok(()) => {
                        spread(fixed, volume, reduced, samples, buffer);
                        Ok(())
                    }
                    Err(error) => {
                        for z in 0..rz {
                            let source = z * ry;
                            let target = z * sy;
                            buffer[target..target + sy]
                                .copy_from_slice(&samples[source..source + ry]);
                        }
                        Err(error)
                    }
                }
            });
        }
        let plane = (fixed[1].is_some() && context.planes.is_some()).then(|| {
            let [rx, _, rz] = reduced.sizes();
            let [step_x, _, step_z] = volume.steps();
            (
                self as *const Self as usize,
                reduced.minimum(),
                [rx, rz],
                [step_x, step_z],
            )
        });
        if let Some(key) = &plane
            && let Some(samples) = context.planes.as_ref().and_then(|p| p.get(key))
        {
            spread(fixed, volume, reduced, samples, buffer);
            return Ok(());
        }
        context.with_buffer(reduced.size(), |context, samples| {
            self.input.sample_volume(context, samples, reduced)?;
            spread(fixed, volume, reduced, samples, buffer);
            if let (Some(key), Some(planes)) = (plane, &mut context.planes) {
                let mut stored = super::take_fitting(&mut context.cache_buffers, reduced.size());
                stored.clear();
                stored.extend_from_slice(&samples[..reduced.size()]);
                planes.insert(key, stored);
            }
            Ok(())
        })
    }
}
/// Copies the `reduced` samples along the fixed axes of `volume`.
fn spread(
    fixed: [Option<i32>; 3],
    volume: DensityVolume,
    reduced: DensityVolume,
    samples: &[f32],
    buffer: &mut [f32],
) {
    let [sx, sy, sz] = volume.sizes();
    let [_, ry, rz] = reduced.sizes();
    for z in 0..sz {
        let source_z = if fixed[2].is_some() { 0 } else { z };
        for x in 0..sx {
            let source_x = if fixed[0].is_some() { 0 } else { x };
            let source = (source_z + source_x * rz) * ry;
            let target = (z + x * sz) * sy;
            let column = &mut buffer[target..target + sy];
            if fixed[1].is_some() {
                column.fill(samples[source]);
            } else {
                column.copy_from_slice(&samples[source..source + sy]);
            }
        }
    }
}
