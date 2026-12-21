use super::*;
use std::collections::HashMap;

const INLINE_COORDINATES: usize = 8;
const LINEAR_SCAN_LIMIT: usize = 16;
const EMPTY_BUFFER: Option<Vec<f32>> = None;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplineError {
    EmptyPoints,
    NestingTooDeep,
    MissingCoordinate,
}
impl std::fmt::Display for SplineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::EmptyPoints => "a multipoint spline requires at least one point",
            Self::NestingTooDeep => "spline nesting exceeds 256 levels",
            Self::MissingCoordinate => "spline coordinate has no density sampler",
        })
    }
}
impl std::error::Error for SplineError {}

#[derive(Clone, Debug)]
pub struct SplinePoint<C = usize> {
    pub location: f32,
    pub value: CubicSpline<C>,
    pub derivative: f32,
}
#[derive(Clone, Debug)]
pub struct MultipointSpline<C = usize> {
    pub(super) coordinate: C,
    pub(super) points: Vec<SplinePoint<C>>,
    pub(super) depth: usize,
}
/// An immutable spline definition. Coordinate indices are resolved against a
/// sampler table at compilation. Point order is retained, including NaNs and
/// equal locations; codec ordering constraints belong to serialized definitions.
#[derive(Clone, Debug)]
pub enum CubicSpline<C = usize> {
    Constant(f32),
    Multipoint(Arc<MultipointSpline<C>>),
}
impl<C: Copy> CubicSpline<C> {
    pub fn multipoint(coordinate: C, points: Vec<SplinePoint<C>>) -> Result<Self, SplineError> {
        let depth = points
            .iter()
            .map(|p| match &p.value {
                Self::Constant(_) => 0,
                Self::Multipoint(node) => node.depth,
            })
            .max()
            .ok_or(SplineError::EmptyPoints)?
            + 1;
        if depth > 256 {
            return Err(SplineError::NestingTooDeep);
        }
        Ok(Self::Multipoint(Arc::new(MultipointSpline {
            coordinate,
            points,
            depth,
        })))
    }
    #[cfg(test)]
    fn sample(
        &self,
        coordinate: &mut impl FnMut(C) -> Result<f32, SampleError>,
    ) -> Result<f32, SampleError> {
        let node = match self {
            Self::Constant(value) => return Ok(*value),
            Self::Multipoint(node) => node,
        };
        let input = coordinate(node.coordinate)?;
        if input.is_nan() {
            return Ok(f32::NAN);
        }
        let len = node.points.len();
        let first = if input <= node.points[0].location {
            0
        } else if input >= node.points[len - 1].location {
            len
        } else if len == 1 {
            return Err(SampleError::InvalidSplineInterval);
        } else {
            (1..len - 1)
                .find(|&i| input < node.points[i].location)
                .unwrap_or(len - 1)
        };
        if first == 0 || first == node.points.len() {
            let endpoint = if first == 0 { 0 } else { first - 1 };
            let point = &node.points[endpoint];
            let value = point.value.sample(coordinate)?;
            return Ok(if point.derivative == 0.0 {
                value
            } else {
                value + point.derivative * (input - point.location)
            });
        }
        let left = &node.points[first - 1];
        let right = &node.points[first];
        let width = right.location - left.location;
        let alpha = (input - left.location) / width;
        let left_value = left.value.sample(coordinate)?;
        let right_value = right.value.sample(coordinate)?;
        let left_correction = left.derivative * width - (right_value - left_value);
        let right_correction = -right.derivative * width + (right_value - left_value);
        let linear = left_value + alpha * (right_value - left_value);
        let correction = left_correction + alpha * (right_correction - left_correction);
        Ok(linear + (alpha * (1.0 - alpha)) * correction)
    }
    /// Vanilla's conservative range analysis, with coordinate ranges supplied
    /// by the enclosing graph. Child ranges are evaluated in reference order.
    pub fn range(
        &self,
        coordinate: &mut impl FnMut(C) -> Interval,
    ) -> Result<Interval, IntervalError> {
        self.try_range(&mut |id| Ok(coordinate(id)))
    }
    /// Fallible coordinate range lookup, preserving early returns and error order.
    pub fn try_range<E: From<IntervalError>>(
        &self,
        coordinate: &mut impl FnMut(C) -> Result<Interval, E>,
    ) -> Result<Interval, E> {
        use super::arithmetic::{java_max, java_min};
        let node = match self {
            Self::Constant(value) => return Interval::exact(*value).map_err(E::from),
            Self::Multipoint(node) => node,
        };
        let input = coordinate(node.coordinate)?;
        if input.is_nai() {
            return Ok(input);
        }
        let mut minimum = f32::INFINITY;
        let mut maximum = f32::NEG_INFINITY;
        let first = &node.points[0];
        let last = node.points.last().unwrap();
        let extend = |point: &SplinePoint<C>, input: f32, value: f32| {
            if point.derivative == 0.0 {
                value
            } else {
                value + point.derivative * (input - point.location)
            }
        };
        if input.min() < first.location {
            let value = first.value.try_range(coordinate)?;
            let low = extend(first, input.min(), value.min());
            let high = extend(first, input.min(), value.max());
            minimum = java_min(minimum, java_min(low, high));
            maximum = java_max(maximum, java_max(low, high));
        }
        if input.max() > last.location {
            let value = last.value.try_range(coordinate)?;
            let low = extend(last, input.max(), value.min());
            let high = extend(last, input.max(), value.max());
            minimum = java_min(minimum, java_min(low, high));
            maximum = java_max(maximum, java_max(low, high));
        }
        let ranges = node
            .points
            .iter()
            .map(|point| point.value.try_range(coordinate))
            .collect::<Result<Vec<_>, _>>()?;
        for range in &ranges {
            minimum = java_min(minimum, range.min());
            maximum = java_max(maximum, range.max());
        }
        for (points, ranges) in node.points.windows(2).zip(ranges.windows(2)) {
            let width = points[1].location - points[0].location;
            let left = ranges[0];
            let right = ranges[1];
            let derivative_left = points[0].derivative;
            let derivative_right = points[1].derivative;
            if derivative_left == 0.0 && derivative_right == 0.0 {
                continue;
            }
            let tangent_left = derivative_left * width;
            let tangent_right = derivative_right * width;
            let value_min = java_min(left.min(), right.min());
            let value_max = java_max(left.max(), right.max());
            let low_left = tangent_left - right.max() + left.min();
            let high_left = tangent_left - right.min() + left.max();
            let low_right = -tangent_right + right.min() - left.max();
            let high_right = -tangent_right + right.max() - left.min();
            minimum = java_min(minimum, value_min + 0.25 * java_min(low_left, low_right));
            maximum = java_max(maximum, value_max + 0.25 * java_max(high_left, high_right));
        }
        Interval::new(minimum, maximum).map_err(E::from)
    }
    pub(super) fn coordinates_mut(&mut self) -> Vec<&mut C> {
        match self {
            Self::Constant(_) => Vec::new(),
            Self::Multipoint(node) => {
                let node = Arc::make_mut(node);
                let mut coordinates = vec![&mut node.coordinate];
                for point in &mut node.points {
                    coordinates.extend(point.value.coordinates_mut());
                }
                coordinates
            }
        }
    }
    pub(super) fn try_map_coordinates<D: Copy, E>(
        &self,
        map: &mut impl FnMut(C) -> Result<D, E>,
    ) -> Result<CubicSpline<D>, E> {
        Ok(match self {
            Self::Constant(value) => CubicSpline::Constant(*value),
            Self::Multipoint(node) => {
                let coordinate = map(node.coordinate)?;
                let points = node
                    .points
                    .iter()
                    .map(|point| {
                        Ok(SplinePoint {
                            location: point.location,
                            value: point.value.try_map_coordinates(map)?,
                            derivative: point.derivative,
                        })
                    })
                    .collect::<Result<Vec<_>, E>>()?;
                CubicSpline::Multipoint(Arc::new(MultipointSpline {
                    coordinate,
                    points,
                    depth: node.depth,
                }))
            }
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum CompiledChild {
    Constant(f32),
    Node(u32),
}

#[derive(Clone, Copy, Debug)]
struct CompiledNode {
    coordinate: u32,
    start: u32,
    len: u32,
    linear_scan: bool,
}

#[derive(Clone, Debug)]
struct CompiledSpline {
    root: CompiledChild,
    invalid_singleton: bool,
    nodes: Box<[CompiledNode]>,
    locations: Box<[f32]>,
    derivatives: Box<[f32]>,
    children: Box<[CompiledChild]>,
}

#[derive(Default)]
struct CompiledSplineBuilder {
    nodes: Vec<CompiledNode>,
    locations: Vec<f32>,
    derivatives: Vec<f32>,
    children: Vec<CompiledChild>,
    ids: HashMap<usize, usize>,
    seen_nodes: HashMap<usize, u32>,
    coordinates: Vec<Arc<dyn DensitySampler>>,
}

impl CompiledSplineBuilder {
    fn compile(
        &mut self,
        spline: &CubicSpline,
        inputs: &[Arc<dyn DensitySampler>],
        depth: usize,
    ) -> Result<CompiledChild, SplineError> {
        let node = match spline {
            CubicSpline::Constant(value) => return Ok(CompiledChild::Constant(*value)),
            CubicSpline::Multipoint(node) => node,
        };
        if node.points.is_empty() {
            return Err(SplineError::EmptyPoints);
        }
        if depth >= 256 || depth.saturating_add(node.depth) > 256 {
            return Err(SplineError::NestingTooDeep);
        }
        let key = Arc::as_ptr(node) as usize;
        if let Some(&existing) = self.seen_nodes.get(&key) {
            return Ok(CompiledChild::Node(existing));
        }
        let coordinate = if let Some(&index) = self.ids.get(&node.coordinate) {
            index
        } else {
            let input = inputs
                .get(node.coordinate)
                .ok_or(SplineError::MissingCoordinate)?;
            let index = self.coordinates.len();
            self.coordinates.push(Arc::clone(input));
            self.ids.insert(node.coordinate, index);
            index
        };
        let node_index =
            u32::try_from(self.nodes.len()).expect("compiled spline node count exceeds u32::MAX");
        let start_usize = self.locations.len();
        let start =
            u32::try_from(start_usize).expect("compiled spline point count exceeds u32::MAX");
        let len = u32::try_from(node.points.len())
            .expect("compiled spline node point count exceeds u32::MAX");
        let coord_u32 =
            u32::try_from(coordinate).expect("compiled spline coordinate count exceeds u32::MAX");

        let mut linear_scan = node.points.len() <= LINEAR_SCAN_LIMIT;
        let mut prev_loc = f32::NEG_INFINITY;
        self.locations.reserve(node.points.len());
        self.derivatives.reserve(node.points.len());
        self.children.reserve(node.points.len());
        for (i, point) in node.points.iter().enumerate() {
            let loc = point.location;
            if loc.is_nan() || (i > 0 && prev_loc > loc) {
                linear_scan = false;
            }
            prev_loc = loc;
            self.locations.push(loc);
            self.derivatives.push(point.derivative);
            self.children.push(CompiledChild::Constant(0.0));
        }
        self.nodes.push(CompiledNode {
            coordinate: coord_u32,
            start,
            len,
            linear_scan,
        });
        for (offset, point) in node.points.iter().enumerate() {
            let child = self.compile(&point.value, inputs, depth + 1)?;
            self.children[start_usize + offset] = child;
        }
        self.seen_nodes.insert(key, node_index);
        Ok(CompiledChild::Node(node_index))
    }

    fn finish(self, root: CompiledChild) -> (CompiledSpline, Box<[Arc<dyn DensitySampler>]>) {
        (
            CompiledSpline {
                root,
                invalid_singleton: self
                    .nodes
                    .iter()
                    .any(|n| n.len == 1 && self.locations[n.start as usize].is_nan()),
                nodes: self.nodes.into_boxed_slice(),
                locations: self.locations.into_boxed_slice(),
                derivatives: self.derivatives.into_boxed_slice(),
                children: self.children.into_boxed_slice(),
            },
            self.coordinates.into_boxed_slice(),
        )
    }
}

#[inline]
fn find_interval(locations: &[f32], input: f32, linear_scan: bool) -> usize {
    let last = locations.len() - 1;
    if input <= locations[0] {
        return 0;
    }
    if input >= locations[last] {
        return locations.len();
    }
    // Short ordered nodes can count comparisons. Unsorted locations
    // require vanilla's first match in encounter order.
    if linear_scan {
        return locations.len() - locations.iter().filter(|&&v| input < v).count();
    }
    (1..last).find(|&i| input < locations[i]).unwrap_or(last)
}

#[derive(Clone, Copy)]
struct NeededTail<'a> {
    mask: &'a [u64],
    size_y: usize,
    valid_y_mask: u64,
    start_col: usize,
    first_col_bits: u64,
}

#[inline]
fn eval_needed_cells(
    output: &mut [f32],
    tail: NeededTail<'_>,
    mut eval_at: impl FnMut(usize) -> f32,
) {
    let mut bits = tail.first_col_bits;
    let base = tail.start_col * tail.size_y;
    while bits != 0 {
        let y = bits.trailing_zeros() as usize;
        bits &= bits - 1;
        let index = base + y;
        output[index] = eval_at(index);
    }
    for (offset, &col_mask) in tail.mask[tail.start_col + 1..].iter().enumerate() {
        let mut bits = col_mask & tail.valid_y_mask;
        if bits == 0 {
            continue;
        }
        let base = (tail.start_col + 1 + offset) * tail.size_y;
        while bits != 0 {
            let y = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let index = base + y;
            output[index] = eval_at(index);
        }
    }
}

impl CompiledSpline {
    fn eval_node<F>(&self, mut node_index: u32, coordinate: &mut F) -> Result<f32, SampleError>
    where
        F: FnMut(usize) -> Result<f32, SampleError>,
    {
        loop {
            let node = self.nodes[node_index as usize];
            let input = coordinate(node.coordinate as usize)?;
            let start = node.start as usize;
            let len = node.len as usize;
            let locations = &self.locations[start..start + len];
            if input.is_nan() {
                return Ok(f32::NAN);
            }
            if len == 1 && locations[0].is_nan() {
                return Err(SampleError::InvalidSplineInterval);
            }
            let first = find_interval(locations, input, node.linear_scan);
            if first == 0 || first == len {
                let endpoint = if first == 0 { 0 } else { first - 1 };
                let idx = start + endpoint;
                let derivative = self.derivatives[idx];
                match self.children[idx] {
                    CompiledChild::Constant(value) => {
                        return Ok(if derivative == 0.0 {
                            value
                        } else {
                            value + derivative * (input - locations[endpoint])
                        });
                    }
                    CompiledChild::Node(child) if derivative == 0.0 => {
                        node_index = child;
                        continue;
                    }
                    CompiledChild::Node(child) => {
                        let value = self.eval_node(child, coordinate)?;
                        return Ok(value + derivative * (input - locations[endpoint]));
                    }
                }
            }
            let left_idx = start + first - 1;
            let right_idx = start + first;
            let left_loc = locations[first - 1];
            let right_loc = locations[first];
            let width = right_loc - left_loc;
            let alpha = (input - left_loc) / width;
            let left_value = match self.children[left_idx] {
                CompiledChild::Constant(value) => value,
                CompiledChild::Node(child) => self.eval_node(child, coordinate)?,
            };
            let right_value = match self.children[right_idx] {
                CompiledChild::Constant(value) => value,
                CompiledChild::Node(child) => self.eval_node(child, coordinate)?,
            };
            let delta = right_value - left_value;
            let left_correction = self.derivatives[left_idx] * width - delta;
            let right_correction = -self.derivatives[right_idx] * width + delta;
            let linear = left_value + alpha * delta;
            let correction = left_correction + alpha * (right_correction - left_correction);
            return Ok(linear + (alpha * (1.0 - alpha)) * correction);
        }
    }

    fn eval_node_infallible(&self, mut node_index: u32, coords: &[f32]) -> f32 {
        loop {
            let node = self.nodes[node_index as usize];
            let input = coords[node.coordinate as usize];
            let start = node.start as usize;
            let len = node.len as usize;
            let locations = &self.locations[start..start + len];
            if input.is_nan() {
                return f32::NAN;
            }
            let first = find_interval(locations, input, node.linear_scan);
            if first == 0 || first == len {
                let endpoint = if first == 0 { 0 } else { first - 1 };
                let idx = start + endpoint;
                let derivative = self.derivatives[idx];
                match self.children[idx] {
                    CompiledChild::Constant(value) => {
                        return if derivative == 0.0 {
                            value
                        } else {
                            value + derivative * (input - locations[endpoint])
                        };
                    }
                    CompiledChild::Node(child) if derivative == 0.0 => {
                        node_index = child;
                        continue;
                    }
                    CompiledChild::Node(child) => {
                        let value = self.eval_node_infallible(child, coords);
                        return value + derivative * (input - locations[endpoint]);
                    }
                }
            }
            let left_idx = start + first - 1;
            let right_idx = start + first;
            let left_loc = locations[first - 1];
            let right_loc = locations[first];
            let width = right_loc - left_loc;
            let alpha = (input - left_loc) / width;
            let left_value = match self.children[left_idx] {
                CompiledChild::Constant(value) => value,
                CompiledChild::Node(child) => self.eval_node_infallible(child, coords),
            };
            let right_value = match self.children[right_idx] {
                CompiledChild::Constant(value) => value,
                CompiledChild::Node(child) => self.eval_node_infallible(child, coords),
            };
            let delta = right_value - left_value;
            let left_correction = self.derivatives[left_idx] * width - delta;
            let right_correction = -self.derivatives[right_idx] * width + delta;
            let linear = left_value + alpha * delta;
            let correction = left_correction + alpha * (right_correction - left_correction);
            return linear + (alpha * (1.0 - alpha)) * correction;
        }
    }

    fn eval_volume_infallible(
        &self,
        root: u32,
        slices: &[&[f32]],
        output: &mut [f32],
        start_index: usize,
    ) {
        let end = start_index + output.len();
        match slices {
            [c0] => {
                for (dst, &v0) in output.iter_mut().zip(&c0[start_index..end]) {
                    *dst = self.eval_node_infallible(root, &[v0]);
                }
            }
            [c0, c1] => {
                for ((dst, &v0), &v1) in output
                    .iter_mut()
                    .zip(&c0[start_index..end])
                    .zip(&c1[start_index..end])
                {
                    *dst = self.eval_node_infallible(root, &[v0, v1]);
                }
            }
            [c0, c1, c2] => {
                for (((dst, &v0), &v1), &v2) in output
                    .iter_mut()
                    .zip(&c0[start_index..end])
                    .zip(&c1[start_index..end])
                    .zip(&c2[start_index..end])
                {
                    *dst = self.eval_node_infallible(root, &[v0, v1, v2]);
                }
            }
            [c0, c1, c2, c3] => {
                for ((((dst, &v0), &v1), &v2), &v3) in output
                    .iter_mut()
                    .zip(&c0[start_index..end])
                    .zip(&c1[start_index..end])
                    .zip(&c2[start_index..end])
                    .zip(&c3[start_index..end])
                {
                    *dst = self.eval_node_infallible(root, &[v0, v1, v2, v3]);
                }
            }
            _ => {
                let mut coords = [0.0_f32; INLINE_COORDINATES];
                let count = slices.len();
                for (offset, dst) in output.iter_mut().enumerate() {
                    let cell = start_index + offset;
                    for (slot, slice) in coords[..count].iter_mut().zip(slices) {
                        *slot = slice[cell];
                    }
                    *dst = self.eval_node_infallible(root, &coords[..count]);
                }
            }
        }
    }

    fn eval_needed_infallible(
        &self,
        root: u32,
        slices: &[&[f32]],
        output: &mut [f32],
        tail: NeededTail<'_>,
    ) {
        match slices {
            [c0] => eval_needed_cells(output, tail, |i| self.eval_node_infallible(root, &[c0[i]])),
            [c0, c1] => eval_needed_cells(output, tail, |i| {
                self.eval_node_infallible(root, &[c0[i], c1[i]])
            }),
            [c0, c1, c2] => eval_needed_cells(output, tail, |i| {
                self.eval_node_infallible(root, &[c0[i], c1[i], c2[i]])
            }),
            [c0, c1, c2, c3] => eval_needed_cells(output, tail, |i| {
                self.eval_node_infallible(root, &[c0[i], c1[i], c2[i], c3[i]])
            }),
            _ => {
                let mut coords = [0.0_f32; INLINE_COORDINATES];
                let count = slices.len();
                eval_needed_cells(output, tail, |i| {
                    for (slot, slice) in coords[..count].iter_mut().zip(slices) {
                        *slot = slice[i];
                    }
                    self.eval_node_infallible(root, &coords[..count])
                });
            }
        }
    }
}

enum BufferSlots {
    Inline([Option<Vec<f32>>; INLINE_COORDINATES]),
    Heap(Vec<Option<Vec<f32>>>),
}

impl BufferSlots {
    fn new(count: usize) -> Self {
        if count <= INLINE_COORDINATES {
            Self::Inline([EMPTY_BUFFER; INLINE_COORDINATES])
        } else {
            let mut slots = Vec::with_capacity(count);
            slots.resize_with(count, Option::default);
            Self::Heap(slots)
        }
    }

    fn as_mut_slice(&mut self) -> &mut [Option<Vec<f32>>] {
        match self {
            Self::Inline(slots) => slots,
            Self::Heap(slots) => slots,
        }
    }

    fn release(self, context: &mut SamplerContext) {
        match self {
            Self::Inline(slots) => context.scratch.extend(slots.into_iter().flatten()),
            Self::Heap(slots) => context.scratch.extend(slots.into_iter().flatten()),
        }
    }
}

#[cold]
#[inline(never)]
fn fill_coordinate(
    slot: &mut Option<Vec<f32>>,
    sampler: &dyn DensitySampler,
    context: &mut SamplerContext,
    volume: DensityVolume,
    needed: Option<&[u64]>,
    index: usize,
) -> Result<f32, SampleError> {
    let mut buffer = context.scratch.pop().unwrap_or_default();
    buffer.resize(volume.size(), 0.0);
    if let Err(error) = sample_with(sampler, context, &mut buffer, volume, needed) {
        context.scratch.push(buffer);
        return Err(error);
    }
    let value = buffer[index];
    *slot = Some(buffer);
    Ok(value)
}

#[derive(Clone, Debug)]
pub struct SplineSampler {
    compiled: CompiledSpline,
    coordinates: Box<[Arc<dyn DensitySampler>]>,
}
impl SplineSampler {
    /// Equal coordinate IDs share evaluation results. Structural function
    /// identity and deduplication are supplied by the density graph compiler.
    pub fn new(
        spline: &CubicSpline,
        inputs: &[Arc<dyn DensitySampler>],
    ) -> Result<Self, SplineError> {
        let mut builder = CompiledSplineBuilder::default();
        let root = builder.compile(spline, inputs, 0)?;
        let (compiled, coordinates) = builder.finish(root);
        Ok(Self {
            compiled,
            coordinates,
        })
    }
    pub fn coordinate_count(&self) -> usize {
        self.coordinates.len()
    }

    fn sample_spline_volume(
        &self,
        context: &mut SamplerContext,
        output: &mut [f32],
        volume: DensityVolume,
        needed: Option<&[u64]>,
    ) -> Result<(), SampleError> {
        check_buffer(output, volume)?;
        let root = match self.compiled.root {
            CompiledChild::Constant(value) => {
                output.fill(value);
                return Ok(());
            }
            CompiledChild::Node(root) => root,
        };
        check_exact_buffer(output, volume)?;
        let mut buffer_slots = BufferSlots::new(self.coordinates.len());
        let result = match needed {
            None => {
                self.sample_unmasked(root, context, output, volume, buffer_slots.as_mut_slice())
            }
            Some(mask) => self.sample_masked(
                root,
                context,
                output,
                volume,
                mask,
                buffer_slots.as_mut_slice(),
            ),
        };
        // Release in coordinate-ID order, also after a later lazy child fails.
        buffer_slots.release(context);
        result
    }

    fn sample_unmasked(
        &self,
        root: u32,
        context: &mut SamplerContext,
        output: &mut [f32],
        volume: DensityVolume,
        slots: &mut [Option<Vec<f32>>],
    ) -> Result<(), SampleError> {
        let coord_count = self.coordinates.len();
        let can_inline = coord_count <= INLINE_COORDINATES && !self.compiled.invalid_singleton;
        let mut loaded = 0_usize;
        // Vanilla's BufferSplineInput samples the first requested
        // coordinate into the output buffer itself and reads its values
        // back from there, so a failure mid-volume leaves the first
        // coordinate's values in the unwritten tail.
        let mut output_coord: Option<usize> = None;
        let mut index = 0_usize;
        while index < output.len() {
            let value = {
                let mut get_coord = |id: usize| -> Result<f32, SampleError> {
                    if Some(id) == output_coord {
                        return Ok(output[index]);
                    }
                    if let Some(buf) = slots[id].as_deref() {
                        return Ok(buf[index]);
                    }
                    if output_coord.is_none() {
                        sample_with(&*self.coordinates[id], context, output, volume, None)?;
                        output_coord = Some(id);
                        loaded += 1;
                        return Ok(output[index]);
                    }
                    let value = fill_coordinate(
                        &mut slots[id],
                        &*self.coordinates[id],
                        context,
                        volume,
                        None,
                        index,
                    )?;
                    loaded += 1;
                    Ok(value)
                };
                self.compiled.eval_node(root, &mut get_coord)?
            };
            output[index] = value;
            index += 1;
            if can_inline && loaded == coord_count {
                break;
            }
        }
        if index < output.len() {
            if let Some(id) = output_coord {
                // Move the aliased coordinate into a slot for the
                // infallible tail; only indices from `index` on are read.
                let mut buffer = context.scratch.pop().unwrap_or_default();
                buffer.resize(volume.size(), 0.0);
                buffer.copy_from_slice(&output[..volume.size()]);
                slots[id] = Some(buffer);
            }
            let mut slices: [&[f32]; INLINE_COORDINATES] = [&[]; INLINE_COORDINATES];
            for (dst, src) in slices[..coord_count].iter_mut().zip(&slots[..coord_count]) {
                *dst = src.as_deref().unwrap();
            }
            self.compiled.eval_volume_infallible(
                root,
                &slices[..coord_count],
                &mut output[index..],
                index,
            );
        }
        Ok(())
    }

    fn sample_masked(
        &self,
        root: u32,
        context: &mut SamplerContext,
        output: &mut [f32],
        volume: DensityVolume,
        mask: &[u64],
        slots: &mut [Option<Vec<f32>>],
    ) -> Result<(), SampleError> {
        let [size_x, size_y, size_z] = volume.sizes();
        let columns = size_x * size_z;
        let active_mask = &mask[..columns];
        let valid_y_mask = u64::MAX >> (64 - size_y);
        let coord_count = self.coordinates.len();
        let can_inline = coord_count <= INLINE_COORDINATES && !self.compiled.invalid_singleton;
        let mut loaded = 0_usize;
        let mut col = 0_usize;
        let mut pending_bits = 0_u64;
        'lazy: while col < columns {
            let mut bits = active_mask[col] & valid_y_mask;
            let base = col * size_y;
            while bits != 0 {
                let y = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let index = base + y;
                let value = self.compiled.eval_node(root, &mut |id| {
                    if let Some(buf) = slots[id].as_deref() {
                        return Ok(buf[index]);
                    }
                    let value = fill_coordinate(
                        &mut slots[id],
                        &*self.coordinates[id],
                        context,
                        volume,
                        Some(mask),
                        index,
                    )?;
                    loaded += 1;
                    Ok(value)
                })?;
                output[index] = value;
                if can_inline && loaded == coord_count {
                    pending_bits = bits;
                    break 'lazy;
                }
            }
            col += 1;
        }
        if col < columns {
            let mut slices: [&[f32]; INLINE_COORDINATES] = [&[]; INLINE_COORDINATES];
            for (dst, src) in slices[..coord_count].iter_mut().zip(&slots[..coord_count]) {
                *dst = src.as_deref().unwrap();
            }
            self.compiled.eval_needed_infallible(
                root,
                &slices[..coord_count],
                output,
                NeededTail {
                    mask: active_mask,
                    size_y,
                    valid_y_mask,
                    start_col: col,
                    first_col_bits: pending_bits,
                },
            );
        }
        Ok(())
    }
}
impl DensitySampler for SplineSampler {
    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(self.coordinates.iter().collect())
    }
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        let root = match self.compiled.root {
            CompiledChild::Constant(value) => return Ok(value),
            CompiledChild::Node(root) => root,
        };
        if self.coordinates.len() <= INLINE_COORDINATES {
            let mut values = [f32::NAN; INLINE_COORDINATES];
            return self.compiled.eval_node(root, &mut |id| {
                if values[id].is_nan() {
                    values[id] = self.coordinates[id].sample_value(context, position)?;
                }
                Ok(values[id])
            });
        }
        context.with_buffer(self.coordinates.len(), |context, values| {
            values.fill(f32::NAN);
            self.compiled.eval_node(root, &mut |id| {
                if values[id].is_nan() {
                    values[id] = self.coordinates[id].sample_value(context, position)?;
                }
                Ok(values[id])
            })
        })
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        output: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        self.sample_spline_volume(context, output, volume, None)
    }
    fn sample_needed(
        &self,
        context: &mut SamplerContext,
        output: &mut [f32],
        volume: DensityVolume,
        needed: &[u64],
    ) -> Result<(), SampleError> {
        self.sample_spline_volume(context, output, volume, usable_mask(needed, volume))
    }
}

#[cfg(test)]
mod tests;
