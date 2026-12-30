use super::*;

/// A compiler and cache-ID namespace for one immutable set of density inputs.
/// Share resulting samplers across workers, with a separate SamplerContext per
/// worker. Context cache cells must not be reused across compiler namespaces.
#[derive(Debug)]
pub struct DensityCompiler {
    graph: DensityGraph,
    samplers: HashMap<FunctionId, Arc<dyn DensitySampler>>,
    prepared: HashMap<FunctionId, FunctionId>,
    external_inputs: bool,
    next_cache: usize,
    context: Option<seeded::SeededContext>,
    /// Where the level's X/Z noise leaves read (`coordinate_map`); `None` reads them in place.
    coordinate_map: Option<Arc<dyn CoordinateMap>>,
    /// Distinguishes this compiler's function ids from other compilers'.
    instance: u64,
}

/// Why a density definition cannot export to the rung 1-2 program tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramExportReason {
    NoiseKind,
    NeedsContext,
    UnsupportedOperation,
    BoundSampler,
    UnknownFunction,
    /// The export expanded past MAX_PROGRAM_NODES.
    ProgramTooLarge,
}

/// The first (or one collected) reason a definition stays off the tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgramExportError {
    pub node_kind: &'static str,
    pub reason: ProgramExportReason,
}

impl std::fmt::Display for ProgramExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} cannot export to the exact tier: {:?}",
            self.node_kind, self.reason
        )
    }
}

impl std::error::Error for ProgramExportError {}

/// The most program nodes one rung 1-2 export may produce. A shared subgraph
/// expands once per reference, so a small acyclic graph can describe an
/// exponentially large program; the budget bounds the allocation, not the graph.
pub const MAX_PROGRAM_NODES: usize = 1 << 16;

fn push_blocker(
    out: &mut Vec<ProgramExportError>,
    node_kind: &'static str,
    reason: ProgramExportReason,
) {
    let blocker = ProgramExportError { node_kind, reason };
    if !out.contains(&blocker) {
        out.push(blocker);
    }
}

fn graph_node_name(node: &GraphNode) -> &'static str {
    match node {
        GraphNode::Constant(_) => "Constant",
        GraphNode::Spline(_) => "Spline",
        GraphNode::Noise { .. } => "Noise",
        GraphNode::OffsetNoise { .. } => "OffsetNoise",
        GraphNode::BlendedNoise(_) => "BlendedNoise",
        GraphNode::EndIslands => "EndIslands",
        GraphNode::WorldField(_) => "WorldField",
        GraphNode::BlendDensity(_) => "BlendDensity",
        GraphNode::Reference { .. } => "Reference",
        GraphNode::Gradient { .. } => "Gradient",
        GraphNode::Unary { .. } => "Unary",
        GraphNode::Binary { .. } => "Binary",
        GraphNode::Round { .. } => "Round",
        GraphNode::Power { .. } => "Power",
        GraphNode::Clamp { .. } => "Clamp",
        GraphNode::Choice { .. } => "Choice",
        GraphNode::Lerp { .. } => "Lerp",
        GraphNode::Slice { .. } => "Slice",
        GraphNode::DomainWarp { .. } => "DomainWarp",
        GraphNode::Cache(_) => "Cache",
        GraphNode::Interpolated { .. } => "Interpolated",
        GraphNode::Upscale { .. } => "Upscale",
        GraphNode::Surface { .. } => "Surface",
        GraphNode::IntervalSelect { .. } => "IntervalSelect",
        GraphNode::DistanceToPoint { .. } => "DistanceToPoint",
    }
}

/// `None` for definitions the rung 1-2 tier represents: constants,
/// references and caches (both unwrapped), `Clamp`, every `Unary` except
/// the `f64` libm kinds, and every `Binary`.
fn rung2_blocker(node: &GraphNode) -> Option<ProgramExportError> {
    use ProgramExportReason::*;
    let reason = match node {
        GraphNode::Constant(_)
        | GraphNode::Reference { .. }
        | GraphNode::Cache(_)
        | GraphNode::Clamp { .. }
        | GraphNode::Binary { .. } => return None,
        GraphNode::Unary { kind, .. } => match kind {
            GraphUnary::Sqrt | GraphUnary::Log => UnsupportedOperation,
            _ => return None,
        },
        GraphNode::Noise { .. }
        | GraphNode::OffsetNoise { .. }
        | GraphNode::BlendedNoise(_)
        | GraphNode::EndIslands => NoiseKind,
        GraphNode::WorldField(_)
        | GraphNode::BlendDensity(_)
        | GraphNode::Slice { .. }
        | GraphNode::DomainWarp { .. }
        | GraphNode::Interpolated { .. }
        | GraphNode::Upscale { .. }
        | GraphNode::Surface { .. } => NeedsContext,
        GraphNode::Spline(_)
        | GraphNode::Gradient { .. }
        | GraphNode::Round { .. }
        | GraphNode::Power { .. }
        | GraphNode::Choice { .. }
        | GraphNode::Lerp { .. }
        | GraphNode::IntervalSelect { .. }
        | GraphNode::DistanceToPoint { .. } => UnsupportedOperation,
    };
    Some(ProgramExportError {
        node_kind: graph_node_name(node),
        reason,
    })
}

impl DensityCompiler {
    pub fn new(graph: DensityGraph) -> Self {
        static INSTANCES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self {
            instance: INSTANCES.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            graph,
            samplers: HashMap::new(),
            prepared: HashMap::new(),
            external_inputs: false,
            next_cache: 0,
            context: None,
            coordinate_map: None,
        }
    }
    /// Read every X/Z noise leaf this compiler compiles at `map`'s column (`coordinate_map`).
    /// Set it before the first sampler is compiled: samplers already compiled keep their reads.
    pub fn with_coordinate_map(mut self, map: Option<Arc<dyn CoordinateMap>>) -> Self {
        self.coordinate_map = map;
        self
    }
    pub fn new_seeded(graph: DensityGraph, seed: i64, use_legacy_random: bool) -> Self {
        let mut compiler = Self::new(graph);
        compiler.context = Some(seeded::SeededContext::new(seed, use_legacy_random));
        compiler
    }
    pub fn graph(&self) -> &DensityGraph {
        &self.graph
    }
    pub fn graph_mut(&mut self) -> &mut DensityGraph {
        &mut self.graph
    }
    /// Has preparing any requested root reached a bound or seeded input?
    /// A named function can be in the graph without ever being requested.
    pub fn has_external_inputs(&self) -> bool {
        self.external_inputs
    }
    pub fn cache_count(&self) -> usize {
        self.next_cache
    }
    /// Resolve a registered noise using this compiler's fixed world seed.
    /// Ordinary names reuse their sampler; Nether biome compatibility names
    /// create a fresh sampler from their dedicated legacy seed on each call.
    pub fn get_noise_sampler(&self, noise: NoiseId) -> Result<Arc<dyn Noise>, CompileError> {
        self.context
            .as_ref()
            .ok_or(CompileError::MissingSeededContext)?
            .noise(&self.graph, noise)
    }
    pub fn get_sampler(&mut self, id: FunctionId) -> Result<Arc<dyn DensitySampler>, CompileError> {
        if let Some(sampler) = self.samplers.get(&id) {
            return Ok(sampler.clone());
        }
        let optimized = self.optimize(id)?;
        let sampler = self.compile_raw(optimized)?;
        self.samplers.insert(id, sampler.clone());
        Ok(sampler)
    }
    fn rewrite_children(
        &mut self,
        id: FunctionId,
        mut rewrite: impl FnMut(&mut Self, FunctionId) -> Result<FunctionId, CompileError>,
    ) -> Result<FunctionId, CompileError> {
        let Definition::Node(mut node) = self.graph.entry(id)?.definition.clone() else {
            return Ok(id);
        };
        if let GraphNode::Reference { input, .. } = node {
            let rewritten = rewrite(self, input)?;
            return Ok(if rewritten == input { id } else { rewritten });
        }
        for child in node.children_mut() {
            *child = rewrite(self, *child)?;
        }
        self.graph.insert(node)
    }
    fn optimize(&mut self, id: FunctionId) -> Result<FunctionId, CompileError> {
        let prepared = self.prepare(id)?;
        self.slice_uniform_axes(prepared, 7)
    }
    fn prepare(&mut self, mut id: FunctionId) -> Result<FunctionId, CompileError> {
        // Vanilla INLINE_REFERENCE unwraps one holder before detecting caches.
        // Nested holders still follow their own rewriteChildren identity rule.
        if let Definition::Node(GraphNode::Reference { input, .. }) =
            self.graph.entry(id)?.definition
        {
            id = input;
        }
        // Check before replacing a cache with our own bound sampler. Its
        // first preparation visits the input, even if later roots reuse it.
        let Definition::Node(node) = &self.graph.entry(id)?.definition else {
            self.external_inputs = true;
            return Ok(id);
        };
        if let GraphNode::Cache(input) = *node {
            if let Some(prepared) = self.prepared.get(&input) {
                return Ok(*prepared);
            }
            let cache_id = self.next_cache;
            self.next_cache += 1;
            let optimized = self.optimize(input)?;
            let sampler = self.compile_raw(optimized)?;
            let sampler = Arc::new(CachingDensitySampler::new(cache_id, sampler)?);
            let range = self.graph.range(optimized)?;
            let axes = self.domain_axes(optimized)?;
            // A compiler-owned cache preserves its input's proof. Arbitrary
            // external bindings have no such guarantee.
            let proven = self.graph.can_skip_cache_fills();
            let prepared = self.graph.bind(sampler, range, axes)?;
            if proven {
                self.graph.skippable.push(self.graph.skippable[optimized.0]);
            }
            self.prepared.insert(input, prepared);
            return Ok(prepared);
        }
        self.rewrite_children(id, Self::prepare)
    }
    fn slice_uniform_axes(
        &mut self,
        id: FunctionId,
        parent_axes: u8,
    ) -> Result<FunctionId, CompileError> {
        if matches!(
            self.graph.entry(id)?.definition,
            Definition::Node(GraphNode::Constant(_) | GraphNode::Gradient { .. })
        ) {
            return Ok(id);
        }
        let axes = self.domain_axes(id)?;
        let mut result = self.rewrite_children(id, |compiler, child| {
            compiler.slice_uniform_axes(child, axes)
        })?;
        if axes == parent_axes {
            return Ok(result);
        }
        let mut existing = 0;
        let mut cursor = result;
        while let Definition::Node(GraphNode::Slice { axis, input, .. }) =
            self.graph.entry(cursor)?.definition
        {
            existing |= 1 << axis as u8;
            cursor = input;
        }
        let remove = parent_axes & !axes & !existing;
        // X then Z places these slices adjacent for the XZ sampler specialization.
        for axis in [Axis::X, Axis::Z, Axis::Y] {
            if remove & (1 << axis as u8) != 0 {
                result = self.graph.insert(GraphNode::Slice {
                    axis,
                    coordinate: 0,
                    input: result,
                })?;
            }
        }
        Ok(result)
    }
    /// The axes `id` varies along as this compiler samples it: with a coordinate map, what reads X
    /// or Z reads the mapped column, so slicing and caches keep both axes for it.
    fn domain_axes(&self, id: FunctionId) -> Result<u8, CompileError> {
        self.graph
            .domain_axes_mapped(id, self.coordinate_map.is_some())
    }
    fn constant(&self, id: FunctionId) -> Option<f32> {
        match self.graph.entries[id.0].definition {
            Definition::Node(GraphNode::Constant(value)) => Some(value),
            _ => None,
        }
    }
    /// Compile exactly the supplied definition, without rewriting. Cache nodes
    /// require get_sampler's preparation pass and are rejected here.
    pub fn compile_raw(&self, id: FunctionId) -> Result<Arc<dyn DensitySampler>, CompileError> {
        let node = match &self.graph.entry(id)?.definition {
            Definition::Bound { sampler, .. } => return Ok(sampler.clone()),
            Definition::Seeded { factory, .. } => {
                let seed = self
                    .context
                    .as_ref()
                    .ok_or(CompileError::MissingSeededContext)?
                    .seed();
                return Ok(factory.sampler(seed));
            }
            Definition::Node(node) => node,
        };
        // The leaves that read X or Z, which a coordinate map moves.
        let reads_xz = match node {
            GraphNode::Noise { .. }
            | GraphNode::OffsetNoise { .. }
            | GraphNode::BlendedNoise(_)
            | GraphNode::EndIslands
            | GraphNode::DistanceToPoint { .. } => true,
            GraphNode::Gradient { axis, .. } => !matches!(axis, crate::geometry::Axis::Y),
            _ => false,
        };
        let sampler: Arc<dyn DensitySampler> = match *node {
            GraphNode::Constant(value) => Arc::new(ConstantSampler(value)),
            GraphNode::Reference { input, .. } => self.compile_raw(input)?,
            GraphNode::WorldField(field) => Arc::new(ContextBoundSampler::new(field)),
            GraphNode::BlendDensity(input) => Arc::new(BlendDensitySampler {
                input: self.compile_raw(input)?,
            }),
            GraphNode::EndIslands => self
                .context
                .as_ref()
                .ok_or(CompileError::MissingSeededContext)?
                .end_islands(),
            GraphNode::Noise {
                noise,
                xz_scale,
                y_scale,
                shift_x,
                shift_y,
                shift_z,
            } => {
                let noise = self
                    .context
                    .as_ref()
                    .ok_or(CompileError::MissingSeededContext)?
                    .noise(&self.graph, noise)?;
                let zero = |id: FunctionId| matches!(self.graph.entries[id.0].definition, Definition::Node(GraphNode::Constant(value)) if value.to_bits() == 0);
                if zero(shift_x) && zero(shift_y) && zero(shift_z) {
                    Arc::new(NoiseSampler {
                        noise,
                        xz_scale,
                        y_scale,
                    })
                } else {
                    // Compilation order differs from the XYZ sampler's sampling
                    // order: vanilla compiles X, then Z, then optional Y.
                    let x = self.compile_raw(shift_x)?;
                    let z = self.compile_raw(shift_z)?;
                    let y = if zero(shift_y) {
                        None
                    } else {
                        Some(self.compile_raw(shift_y)?)
                    };
                    Arc::new(ShiftedNoiseSampler {
                        source: NoiseSampler {
                            noise,
                            xz_scale,
                            y_scale,
                        },
                        shift_x: x,
                        shift_y: y,
                        shift_z: z,
                    })
                }
            }
            GraphNode::OffsetNoise { noise, kind } => compile_shift_noise(
                self.context
                    .as_ref()
                    .ok_or(CompileError::MissingSeededContext)?
                    .noise(&self.graph, noise)?,
                kind,
            ),
            GraphNode::BlendedNoise(definition) => self
                .context
                .as_ref()
                .ok_or(CompileError::MissingSeededContext)?
                .blended(definition)?,
            GraphNode::Spline(ref spline) => {
                let mut ids = HashMap::new();
                let mut coordinates = Vec::new();
                let compiled = spline.try_map_coordinates(&mut |id| {
                    if let Some(index) = ids.get(&id) {
                        return Ok::<usize, CompileError>(*index);
                    }
                    let sampler = self.compile_raw(id)?;
                    // Vanilla validates each unique coordinate range immediately
                    // after compiling it, even if sampling never selects it.
                    self.graph.range(id)?;
                    let index = coordinates.len();
                    coordinates.push(sampler);
                    ids.insert(id, index);
                    Ok(index)
                })?;
                Arc::new(SplineSampler::new(&compiled, &coordinates)?)
            }
            GraphNode::DistanceToPoint { point, metric } => {
                Arc::new(DistanceToPointSampler { point, metric })
            }
            GraphNode::IntervalSelect {
                input,
                ref thresholds,
                ref branches,
            } => {
                let input = self.compile_raw(input)?;
                let branches = branches
                    .iter()
                    .map(|id| self.compile_raw(*id))
                    .collect::<Result<Vec<_>, _>>()?;
                Arc::new(if thresholds.len() == 1 && branches.len() == 2 {
                    let mut branches = branches.into_iter();
                    IntervalSelectSampler::new_single_threshold(
                        input,
                        thresholds[0],
                        branches.next().expect("two branches"),
                        branches.next().expect("two branches"),
                    )
                } else {
                    IntervalSelectSampler::new(input, thresholds.to_vec(), branches)
                        .map_err(|_| CompileError::InvalidIntervals)?
                })
            }
            GraphNode::Gradient {
                axis,
                tiling,
                from,
                to,
                low,
                high,
            } => Arc::new(GradientSampler::compile(axis, tiling, from, to, low, high)),
            GraphNode::Unary { kind, input } => Arc::new(UnarySampler {
                input: self.compile_raw(input)?,
                operation: kind.operation(),
            }),
            GraphNode::Round {
                mode,
                input,
                multiple,
            } => {
                let input = self.compile_raw(input)?;
                let multiple = if self.constant(multiple) == Some(1.0) {
                    None
                } else {
                    Some(self.compile_raw(multiple)?)
                };
                Arc::new(RoundSampler {
                    mode,
                    input,
                    multiple,
                })
            }
            GraphNode::Power { base, exponent } => {
                // Both children compile before literal selection, even when one
                // compiled child will be discarded by the specialization.
                let compiled_base = self.compile_raw(base)?;
                let compiled_exponent = self.compile_raw(exponent)?;
                if let Some(value) = self.constant(base) {
                    Arc::new(UnarySampler {
                        input: compiled_exponent,
                        operation: UnaryOp::PowerBase(value as f64),
                    })
                } else if let Some(value) = self.constant(exponent) {
                    compile_constant_exponent(compiled_base, value)
                } else {
                    Arc::new(PowerSampler {
                        base: compiled_base,
                        exponent: compiled_exponent,
                    })
                }
            }
            GraphNode::Binary { kind, left, right } => {
                return self.compile_binary(kind, left, right);
            }
            GraphNode::Clamp { input, min, max } => {
                let range = self.graph.range(input)?;
                let input = self.compile_raw(input)?;
                let operation = match (min <= range.min(), max >= range.max()) {
                    (true, true) => return Ok(input),
                    (false, true) => UnaryOp::Maximum(min),
                    (true, false) => UnaryOp::Minimum(max),
                    (false, false) => UnaryOp::Clamp { min, max },
                };
                Arc::new(UnarySampler { input, operation })
            }
            GraphNode::Choice {
                input,
                min,
                max,
                inside,
                outside,
            } => {
                let input = self.compile_raw(input)?;
                if let (Some(inside), Some(outside)) =
                    (self.constant(inside), self.constant(outside))
                {
                    Arc::new(UnarySampler {
                        input,
                        operation: UnaryOp::ConstantRangeChoice {
                            min_inclusive: min,
                            max_exclusive: max,
                            inside,
                            outside,
                        },
                    })
                } else {
                    let choice = RangeChoiceSampler {
                        input,
                        min_inclusive: min,
                        max_exclusive: max,
                        when_in_range: self.compile_raw(inside)?,
                        when_out_of_range: self.compile_raw(outside)?,
                    };
                    if !self.graph.can_skip_cache_fills() {
                        Arc::new(FullVolumeChoice(choice))
                    } else {
                        Arc::new(choice)
                    }
                }
            }
            GraphNode::Lerp {
                alpha,
                first,
                second,
            } => {
                let alpha = self.compile_raw(alpha)?;
                let first_sampler = self.compile_raw(first)?;
                let second_sampler = self.compile_raw(second)?;
                let (first, second) = if let Some(value) = self.constant(first) {
                    (
                        DensityValue::Constant(value),
                        DensityValue::Sampler(second_sampler),
                    )
                } else if let Some(value) = self.constant(second) {
                    (
                        DensityValue::Sampler(first_sampler),
                        DensityValue::Constant(value),
                    )
                } else {
                    (
                        DensityValue::Sampler(first_sampler),
                        DensityValue::Sampler(second_sampler),
                    )
                };
                Arc::new(LerpSampler {
                    alpha,
                    first,
                    second,
                })
            }
            GraphNode::Slice {
                axis,
                coordinate,
                input,
            } => {
                let mut axes = match axis {
                    Axis::X => SliceAxes::X(coordinate),
                    Axis::Y => SliceAxes::Y(coordinate),
                    Axis::Z => SliceAxes::Z(coordinate),
                };
                let mut child = input;
                if let Definition::Node(GraphNode::Slice {
                    axis: inner_axis,
                    coordinate: inner_coordinate,
                    input: inner,
                }) = self.graph.entry(input)?.definition
                {
                    if axis == Axis::X && inner_axis == Axis::Z {
                        axes = SliceAxes::Xz {
                            x: coordinate,
                            z: inner_coordinate,
                        };
                        child = inner;
                    } else if axis == Axis::Z && inner_axis == Axis::X {
                        axes = SliceAxes::Xz {
                            x: inner_coordinate,
                            z: coordinate,
                        };
                        child = inner;
                    }
                }
                Arc::new(SliceSampler {
                    axes,
                    input: self.compile_raw(child)?,
                })
            }
            GraphNode::DomainWarp { input, offsets } => {
                let sampler = self.compile_raw(input)?;
                if let [Some(x), Some(y), Some(z)] = offsets.map(|id| self.constant(id)) {
                    Arc::new(domain_warp::ConstantWarpSampler {
                        input: sampler,
                        offsets: [x as i32, y as i32, z as i32],
                    })
                } else {
                    let [x, y, z] = offsets;
                    let x = self.compile_raw(x)?;
                    let z = self.compile_raw(z)?;
                    let y = if self.domain_axes(input)? & 2 == 0 {
                        None
                    } else {
                        Some(self.compile_raw(y)?)
                    };
                    Arc::new(domain_warp::DomainWarpSampler {
                        input: sampler,
                        offsets: [Some(x), y, Some(z)],
                    })
                }
            }
            GraphNode::Cache(_) => return Err(CompileError::UnpreparedCache),
            GraphNode::Interpolated { input, xz, y } => Arc::new(
                InterpolatedSampler::new(self.compile_raw(input)?, xz, y)?
                    .with_identity(self.instance, id.0),
            ),
            GraphNode::Upscale { input, axes } => Arc::new(
                UpscaleSampler::new(self.compile_raw(input)?, axes)?
                    .with_identity(self.instance, id.0),
            ),
            GraphNode::Surface {
                density,
                upper,
                lower,
                height,
            } => Arc::new(compile_surface_search(
                self.compile_raw(density)?,
                self.compile_raw(upper)?,
                lower,
                height,
            )?),
        };
        Ok(match &self.coordinate_map {
            Some(map) if reads_xz => Arc::new(super::super::coordinate_map::MappedSampler {
                input: sampler,
                map: map.clone(),
            }),
            _ => sampler,
        })
    }
    /// Export the rung 1-2 pointwise subset of this definition: constants,
    /// unwrapped references and caches (rung 1), `Clamp`, `Unary` except
    /// `Sqrt`/`Log`, and every `Binary` (rung 2). Constant-right folds mirror
    /// `compile_binary` (`x - c` -> `x + -c`, `x / c` -> `x * (1.0 / c)`), so
    /// an exported program evaluates like the compiled sampler. CPU sampler
    /// compilation is independent and unchanged.
    pub fn try_export_rung2(&self, id: FunctionId) -> Result<DensityProgram, ProgramExportError> {
        let mut budget = MAX_PROGRAM_NODES;
        self.export_rung2(id, &mut budget)
    }

    fn export_rung2(
        &self,
        id: FunctionId,
        budget: &mut usize,
    ) -> Result<DensityProgram, ProgramExportError> {
        *budget = budget.checked_sub(1).ok_or(ProgramExportError {
            node_kind: "program",
            reason: ProgramExportReason::ProgramTooLarge,
        })?;
        let entry = self.graph.entry(id).map_err(|_| ProgramExportError {
            node_kind: "unknown function",
            reason: ProgramExportReason::UnknownFunction,
        })?;
        let Definition::Node(node) = &entry.definition else {
            return Err(ProgramExportError {
                node_kind: if matches!(entry.definition, Definition::Seeded { .. }) {
                    "seeded sampler"
                } else {
                    "bound sampler"
                },
                reason: ProgramExportReason::BoundSampler,
            });
        };
        match node {
            GraphNode::Constant(value) => Ok(DensityProgram::Constant(*value)),
            GraphNode::Reference { input, .. } | GraphNode::Cache(input) => {
                self.export_rung2(*input, budget)
            }
            GraphNode::Clamp { input, min, max } => Ok(DensityProgram::Clamp {
                input: Box::new(self.export_rung2(*input, budget)?),
                min: *min,
                max: *max,
            }),
            GraphNode::Unary { kind, input } => {
                let kind = match kind {
                    GraphUnary::Abs => UnaryKind::Abs,
                    GraphUnary::Negate => UnaryKind::Negate,
                    GraphUnary::Square => UnaryKind::Square,
                    GraphUnary::Cube => UnaryKind::Cube,
                    GraphUnary::HalfNegative => UnaryKind::HalfNegative,
                    GraphUnary::QuarterNegative => UnaryKind::QuarterNegative,
                    GraphUnary::Reciprocal => UnaryKind::Reciprocal,
                    GraphUnary::Sign => UnaryKind::Sign,
                    GraphUnary::Squeeze => UnaryKind::Squeeze,
                    // `f64` libm behind an `f32` result: not bit-reproducible
                    // off-CPU, so these stay off the exact tier.
                    GraphUnary::Sqrt | GraphUnary::Log => {
                        return Err(ProgramExportError {
                            node_kind: "Unary",
                            reason: ProgramExportReason::UnsupportedOperation,
                        });
                    }
                };
                Ok(DensityProgram::Unary {
                    kind,
                    input: Box::new(self.export_rung2(*input, budget)?),
                })
            }
            GraphNode::Binary { kind, left, right } => {
                let left_program = Box::new(self.export_rung2(*left, budget)?);
                let right_program = Box::new(self.export_rung2(*right, budget)?);
                let right_constant = self
                    .constant(*right)
                    .filter(|_| self.constant(*left).is_none());
                if let Some(value) = right_constant {
                    match kind {
                        GraphBinary::Subtract => {
                            return Ok(DensityProgram::Binary {
                                kind: BinaryKind::Add,
                                left: left_program,
                                right: Box::new(DensityProgram::Constant(-value)),
                            });
                        }
                        GraphBinary::Divide => {
                            return Ok(DensityProgram::Binary {
                                kind: BinaryKind::Multiply,
                                left: left_program,
                                right: Box::new(DensityProgram::Constant(1.0 / value)),
                            });
                        }
                        _ => {}
                    }
                }
                let kind = match kind {
                    GraphBinary::Add => BinaryKind::Add,
                    GraphBinary::Subtract => BinaryKind::Subtract,
                    GraphBinary::Multiply => BinaryKind::Multiply,
                    GraphBinary::Divide => BinaryKind::Divide,
                    GraphBinary::Minimum => BinaryKind::Minimum,
                    GraphBinary::Maximum => BinaryKind::Maximum,
                };
                Ok(DensityProgram::Binary {
                    kind,
                    left: left_program,
                    right: right_program,
                })
            }
            other => Err(rung2_blocker(other).expect("unblocked nodes handled above")),
        }
    }

    /// Every distinct blocker reachable from `id` under the rung 1-2 export
    /// rules, in first-reached order. Empty means the subtree exports.
    pub fn rung2_blockers(&self, id: FunctionId) -> Vec<ProgramExportError> {
        let mut visited = Vec::new();
        let mut blockers = Vec::new();
        self.collect_rung2_blockers(id, &mut visited, &mut blockers);
        blockers
    }

    fn collect_rung2_blockers(
        &self,
        id: FunctionId,
        visited: &mut Vec<FunctionId>,
        blockers: &mut Vec<ProgramExportError>,
    ) {
        if visited.contains(&id) {
            return;
        }
        visited.push(id);
        let entry = match self.graph.entry(id) {
            Ok(entry) => entry,
            Err(_) => {
                push_blocker(
                    blockers,
                    "unknown function",
                    ProgramExportReason::UnknownFunction,
                );
                return;
            }
        };
        match &entry.definition {
            Definition::Bound { .. } => {
                push_blocker(blockers, "bound sampler", ProgramExportReason::BoundSampler)
            }
            Definition::Seeded { .. } => push_blocker(
                blockers,
                "seeded sampler",
                ProgramExportReason::BoundSampler,
            ),
            Definition::Node(node) => {
                if let Some(blocker) = rung2_blocker(node) {
                    push_blocker(blockers, blocker.node_kind, blocker.reason);
                }
                let mut node = node.clone();
                let children: Vec<FunctionId> = node
                    .children_mut()
                    .into_iter()
                    .map(|child| *child)
                    .collect();
                for child in children {
                    self.collect_rung2_blockers(child, visited, blockers);
                }
            }
        }
    }
    fn compile_binary(
        &self,
        kind: GraphBinary,
        left_id: FunctionId,
        right_id: FunctionId,
    ) -> Result<Arc<dyn DensitySampler>, CompileError> {
        let left = self.compile_raw(left_id)?;
        let right = self.compile_raw(right_id)?;
        let unary = |input, operation| {
            Arc::new(UnarySampler { input, operation }) as Arc<dyn DensitySampler>
        };
        let bounds = if matches!(kind, GraphBinary::Minimum | GraphBinary::Maximum) {
            let a = self.graph.range(left_id)?;
            let b = self.graph.range(right_id)?;
            if (kind == GraphBinary::Minimum && a.max() < b.min())
                || (kind == GraphBinary::Maximum && a.min() > b.max())
            {
                return Ok(left);
            }
            if (kind == GraphBinary::Minimum && b.max() < a.min())
                || (kind == GraphBinary::Maximum && b.min() > a.max())
            {
                return Ok(right);
            }
            Some(b)
        } else {
            None
        };
        if let Some(value) = self.constant(left_id) {
            return Ok(unary(
                right,
                match kind {
                    GraphBinary::Add => UnaryOp::Add(value),
                    GraphBinary::Subtract => UnaryOp::SubtractFrom(value),
                    GraphBinary::Multiply => UnaryOp::Multiply(value),
                    GraphBinary::Divide => UnaryOp::DivideInto(value),
                    GraphBinary::Minimum => UnaryOp::Minimum(value),
                    GraphBinary::Maximum => UnaryOp::Maximum(value),
                },
            ));
        }
        if let Some(value) = self.constant(right_id) {
            return Ok(unary(
                left,
                match kind {
                    GraphBinary::Add => UnaryOp::Add(value),
                    GraphBinary::Subtract => UnaryOp::Add(-value),
                    GraphBinary::Multiply => UnaryOp::Multiply(value),
                    GraphBinary::Divide => UnaryOp::Multiply(1.0 / value),
                    GraphBinary::Minimum => UnaryOp::Minimum(value),
                    GraphBinary::Maximum => UnaryOp::Maximum(value),
                },
            ));
        }
        let operation = match kind {
            GraphBinary::Add => BinaryOp::Add,
            GraphBinary::Subtract => BinaryOp::Subtract,
            GraphBinary::Multiply => BinaryOp::Multiply,
            GraphBinary::Divide => BinaryOp::Divide,
            GraphBinary::Minimum => BinaryOp::Minimum {
                right_min: bounds.unwrap().min(),
            },
            GraphBinary::Maximum => BinaryOp::Maximum {
                right_max: bounds.unwrap().max(),
            },
        };
        Ok(Arc::new(BinarySampler {
            left,
            right,
            operation,
        }))
    }
}

/// A branch outside a parent's mask can still fill a cache used by another
/// root. Use the default full-volume `sample_needed` and disallow slab splits
/// when a scalar read could differ from the cached bulk value.
#[derive(Debug)]
struct FullVolumeChoice(RangeChoiceSampler);

impl DensitySampler for FullVolumeChoice {
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        self.0.sample_value(context, position)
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
