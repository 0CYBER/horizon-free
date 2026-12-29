//! Bounded decoding of density registries into the immutable core graph.
//! Named registry holders and raw numeric tokens preserve compilation behavior.
use super::anchor::{VerticalAnchor, WorldGenerationContext};
use super::mod_density_functions::{
    MAX_REASONABLE, ModDensity, ModDensityFunctionTypes, mod_density_function_types,
};
use super::*;
use horizon_core::{
    density::{
        BlendedNoise, CubicSpline, DistanceMetric, Interval, RoundMode, ShiftNoiseKind,
        SplinePoint, TilingMode, WorldField,
        graph::{
            DensityGraph, FunctionId, GraphBinary, GraphNode, GraphUnary, NoiseId, UpscaleAxis,
            UpscaleMode,
        },
    },
    geometry::Axis,
};
use std::{borrow::Cow, collections::BTreeSet, sync::Arc};

pub(super) fn identifier(name: &str) -> Result<String, DecodeError> {
    let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
    let namespace = if namespace.is_empty() {
        "minecraft"
    } else {
        namespace
    };
    let valid = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.-".contains(&c);
    if !namespace.bytes().all(valid)
        || !path.bytes().all(|c| valid(c) || c == b'/')
        || path.is_empty()
    {
        return Err(DecodeError::Registry(format!(
            "invalid registry identifier: {name}"
        )));
    }
    Ok(format!("{namespace}:{path}"))
}
fn string(raw: &RawValue) -> Result<String, DecodeError> {
    Ok(serde_json::from_str(raw.get())?)
}
/// One node's fields as borrowed slices of its JSON text, so decoding a node copies
/// nothing however large the subtree below it is. (The owned `Object` map copied every
/// descendant's text into a fresh `Box` at every level on the way down.)
type Fields<'a> = BTreeMap<Cow<'a, str>, &'a RawValue>;
fn opt<'a>(object: &Fields<'a>, name: &str) -> Option<&'a RawValue> {
    object.get(name).copied().filter(|raw| raw.get() != "null")
}
fn req<'a>(object: &Fields<'a>, name: &'static str) -> Result<&'a RawValue, DecodeError> {
    opt(object, name).ok_or(DecodeError::Field(name))
}
fn float(raw: &RawValue) -> Result<f32, DecodeError> {
    number_text(raw)?
        .parse()
        .map_err(|_| DecodeError::Field("float"))
}
fn noise_value(raw: &RawValue) -> Result<f32, DecodeError> {
    let value = float(raw)?;
    if (-MAX_REASONABLE..=MAX_REASONABLE).contains(&value) {
        Ok(value)
    } else {
        Err(DecodeError::Field("density value"))
    }
}
fn axis(raw: &RawValue) -> Result<Axis, DecodeError> {
    match string(raw)?.as_str() {
        "x" => Ok(Axis::X),
        "y" => Ok(Axis::Y),
        "z" => Ok(Axis::Z),
        _ => Err(DecodeError::Field("axis")),
    }
}

/// `GradientFunction.Coordinate`: a block coordinate, or on the Y axis a vertical anchor.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Coordinate {
    Absolute(i32),
    YAnchor(VerticalAnchor),
}
impl Coordinate {
    fn decode(raw: &RawValue) -> Result<Self, DecodeError> {
        if raw.get().starts_with('{') {
            return VerticalAnchor::from_json(raw.get()).map(Self::YAnchor);
        }
        integer(raw).map(Self::Absolute)
    }
    fn resolve(self, heights: WorldGenerationContext) -> i32 {
        match self {
            Self::Absolute(coordinate) => coordinate,
            Self::YAnchor(anchor) => anchor.resolve(heights),
        }
    }
}

/// Heights for a registry that is only checked or listed, never sampled: anchors resolve to some
/// coordinate, and which one changes neither what decodes nor the names.
const UNPLACED: WorldGenerationContext = WorldGenerationContext::new(-64, 384, 63);

/// The mod density function types a registry's JSON may name.
#[derive(Clone, Copy)]
struct ModTypes(&'static ModDensityFunctionTypes);
impl std::fmt::Debug for ModTypes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

/// All entries are loaded atomically. Named child references resolve through
/// distinct registry holders; returned entry values are their direct graphs.
#[derive(Debug)]
pub struct DensityRegistry {
    graph: DensityGraph,
    values: BTreeMap<String, FunctionId>,
    noises: BTreeMap<String, NoiseId>,
    types: ModTypes,
    heights: WorldGenerationContext,
}
impl DensityRegistry {
    /// Input keys are registry identifiers, and values contain original JSON.
    /// This API accepts acyclic registries, at most 256 nested graph levels and
    /// at most 256 interval branches. Inline noise holders are not yet supported.
    /// A `type` vanilla doesn't have is one of the installed mod density function types.
    pub fn from_json(
        noises: &BTreeMap<String, String>,
        densities: &BTreeMap<String, String>,
    ) -> Result<Self, DecodeError> {
        Self::from_json_in(noises, densities, UNPLACED)
    }
    /// [`Self::from_json`] for a level: the vertical anchors of its gradients resolve in `heights`
    /// (`DensityFunction.CompileContext.verticalAnchors`).
    pub fn from_json_in(
        noises: &BTreeMap<String, String>,
        densities: &BTreeMap<String, String>,
        heights: WorldGenerationContext,
    ) -> Result<Self, DecodeError> {
        Self::load(noises, densities, mod_density_function_types(), heights)
    }
    /// [`Self::from_json`] with `types` in place of the installed mod types.
    #[cfg(test)]
    pub(crate) fn from_json_with_types(
        noises: &BTreeMap<String, String>,
        densities: &BTreeMap<String, String>,
        types: &'static ModDensityFunctionTypes,
    ) -> Result<Self, DecodeError> {
        Self::load(noises, densities, types, UNPLACED)
    }
    fn load(
        noises: &BTreeMap<String, String>,
        densities: &BTreeMap<String, String>,
        types: &'static ModDensityFunctionTypes,
        heights: WorldGenerationContext,
    ) -> Result<Self, DecodeError> {
        let mut loader = Loader::new(noises, densities, types, heights)?;
        let names: Vec<_> = loader.definitions.keys().cloned().collect();
        for name in names {
            loader.resolve(&name, 0)?;
        }
        Ok(Self {
            graph: loader.graph,
            values: loader.values,
            noises: loader.noises,
            types: loader.types,
            heights: loader.heights,
        })
    }
    /// Which of the density functions `ids` can't be decoded, with why: a data pack's filter or file
    /// may have taken what they refer to. Empty when the registry can't be read at all.
    pub(crate) fn undecodable<'a>(
        noises: &BTreeMap<String, String>,
        densities: &BTreeMap<String, String>,
        ids: impl Iterator<Item = &'a str>,
    ) -> Vec<(String, DecodeError)> {
        let Ok(mut loader) = Loader::new(noises, densities, mod_density_function_types(), UNPLACED)
        else {
            return Vec::new();
        };
        ids.filter_map(|id| {
            loader.active.clear();
            let error = loader.resolve(id, 0).err()?;
            Some((id.to_owned(), error))
        })
        .collect()
    }
    pub fn graph(&self) -> &DensityGraph {
        &self.graph
    }
    pub fn into_graph(self) -> DensityGraph {
        self.graph
    }
    pub fn entries(&self) -> impl Iterator<Item = (&str, FunctionId)> {
        self.values.iter().map(|(name, id)| (name.as_str(), *id))
    }
    pub fn value(&self, name: &str) -> Option<FunctionId> {
        self.values.get(name).copied()
    }
    pub fn reference(&self, name: &str) -> Option<FunctionId> {
        self.graph.function(name)
    }
    /// Decode direct roots against this registry, retaining shared named holders.
    /// All roots are added atomically; a failure leaves existing IDs and graphs
    /// intact. Roots are not registered as additional named density entries.
    pub fn decode_functions(&mut self, json: &[&str]) -> Result<Vec<FunctionId>, DecodeError> {
        let mut loader = Loader {
            types: self.types,
            heights: self.heights,
            graph: self.graph.clone(),
            noises: self.noises.clone(),
            definitions: BTreeMap::new(),
            values: BTreeMap::new(),
            active: BTreeSet::new(),
        };
        let roots = json
            .iter()
            .map(|json| {
                let raw: &RawValue = serde_json::from_str(json)?;
                loader.decode(raw, 0)
            })
            .collect::<Result<_, _>>()?;
        self.graph = loader.graph;
        Ok(roots)
    }
}
struct Loader<'a> {
    types: ModTypes,
    heights: WorldGenerationContext,
    graph: DensityGraph,
    noises: BTreeMap<String, NoiseId>,
    definitions: BTreeMap<String, &'a RawValue>,
    values: BTreeMap<String, FunctionId>,
    active: BTreeSet<String>,
}
impl<'a> Loader<'a> {
    fn new(
        noises: &BTreeMap<String, String>,
        densities: &'a BTreeMap<String, String>,
        types: &'static ModDensityFunctionTypes,
        heights: WorldGenerationContext,
    ) -> Result<Self, DecodeError> {
        let mut loader = Self {
            types: ModTypes(types),
            heights,
            graph: DensityGraph::new(),
            noises: BTreeMap::new(),
            definitions: BTreeMap::new(),
            values: BTreeMap::new(),
            active: BTreeSet::new(),
        };
        for (name, json) in noises {
            let name = identifier(name)?;
            let noise = loader
                .graph
                .register_noise(name.clone(), decode_noise(json)?)?;
            loader.noises.insert(name, noise);
        }
        for (name, json) in densities {
            let name = identifier(name)?;
            let raw: &RawValue = serde_json::from_str(json)?;
            if loader.definitions.insert(name.clone(), raw).is_some() {
                return Err(DecodeError::Registry(format!(
                    "duplicate density identifier: {name}"
                )));
            }
        }
        Ok(loader)
    }
}
impl Loader<'_> {
    fn resolve(&mut self, name: &str, depth: usize) -> Result<FunctionId, DecodeError> {
        if let Some(id) = self.graph.function(name) {
            return Ok(id);
        }
        if depth > 256 {
            return Err(DecodeError::Field("density nesting"));
        }
        if !self.active.insert(name.to_owned()) {
            return Err(DecodeError::Registry(format!(
                "cyclic density reference: {name}"
            )));
        }
        let raw =
            self.definitions.get(name).copied().ok_or_else(|| {
                DecodeError::Registry(format!("unknown density reference: {name}"))
            })?;
        let value = self.decode(raw, depth + 1)?;
        let reference = self.graph.register_function(name.to_owned(), value)?;
        self.values.insert(name.to_owned(), value);
        self.active.remove(name);
        Ok(reference)
    }
    fn input(
        &mut self,
        object: &Fields<'_>,
        name: &'static str,
        depth: usize,
    ) -> Result<FunctionId, DecodeError> {
        self.decode(req(object, name)?, depth + 1)
    }
    fn optional_input(
        &mut self,
        object: &Fields<'_>,
        name: &'static str,
        fallback: f32,
        depth: usize,
    ) -> Result<FunctionId, DecodeError> {
        match opt(object, name) {
            Some(raw) => self.decode(raw, depth + 1),
            None => Ok(self.graph.insert(GraphNode::Constant(fallback))?),
        }
    }
    /// `DomainWarpFunction.validate` compares the definitions to literal +0.
    /// A named holder of zero and -0 are distinct.
    fn domain_warp(&mut self, object: &Fields<'_>, depth: usize) -> Result<GraphNode, DecodeError> {
        let input = self.input(object, "input", depth)?;
        let offsets = [
            self.optional_input(object, "offset_x", 0.0, depth)?,
            self.optional_input(object, "offset_y", 0.0, depth)?,
            self.optional_input(object, "offset_z", 0.0, depth)?,
        ];
        let zero = self.graph.insert(GraphNode::Constant(0.0))?;
        if offsets == [zero; 3] {
            return Err(DecodeError::Field("domain_warp offsets"));
        }
        Ok(GraphNode::DomainWarp { input, offsets })
    }
    fn noise(&self, object: &Fields<'_>) -> Result<NoiseId, DecodeError> {
        let raw = req(object, "noise")?;
        if !raw.get().starts_with('"') {
            return Err(DecodeError::Field("inline noise holder unsupported"));
        }
        let name = identifier(&string(raw)?)?;
        self.noises
            .get(&name)
            .copied()
            .ok_or_else(|| DecodeError::Registry(format!("unknown noise reference: {name}")))
    }
    fn decode(&mut self, raw: &RawValue, depth: usize) -> Result<FunctionId, DecodeError> {
        if depth > 256 {
            return Err(DecodeError::Field("density nesting"));
        }
        if raw.get().starts_with('"') {
            return self.resolve(&identifier(&string(raw)?)?, depth);
        }
        if !raw.get().starts_with('{') {
            return Ok(self.graph.insert(GraphNode::Constant(noise_value(raw)?))?);
        }
        let object: Fields<'_> = serde_json::from_str(raw.get())?;
        let kind = identifier(&string(req(&object, "type")?)?)?;
        let unary = match kind.as_str() {
            "minecraft:abs" => Some(GraphUnary::Abs),
            "minecraft:square" => Some(GraphUnary::Square),
            "minecraft:cube" => Some(GraphUnary::Cube),
            "minecraft:sqrt" => Some(GraphUnary::Sqrt),
            "minecraft:half_negative" => Some(GraphUnary::HalfNegative),
            "minecraft:quarter_negative" => Some(GraphUnary::QuarterNegative),
            "minecraft:reciprocal" => Some(GraphUnary::Reciprocal),
            "minecraft:negate" => Some(GraphUnary::Negate),
            "minecraft:squeeze" => Some(GraphUnary::Squeeze),
            "minecraft:log" => Some(GraphUnary::Log),
            "minecraft:sign" => Some(GraphUnary::Sign),
            _ => None,
        };
        let binary = match kind.as_str() {
            "minecraft:add" => Some(GraphBinary::Add),
            "minecraft:sub" => Some(GraphBinary::Subtract),
            "minecraft:mul" => Some(GraphBinary::Multiply),
            "minecraft:div" => Some(GraphBinary::Divide),
            "minecraft:min" => Some(GraphBinary::Minimum),
            "minecraft:max" => Some(GraphBinary::Maximum),
            _ => None,
        };
        let node = if let Some(kind) = unary {
            GraphNode::Unary {
                kind,
                input: self.input(&object, "input", depth)?,
            }
        } else if let Some(kind) = binary {
            GraphNode::Binary {
                kind,
                left: self.input(&object, "left", depth)?,
                right: self.input(&object, "right", depth)?,
            }
        } else {
            match kind.as_str() {
                "minecraft:constant" => GraphNode::Constant(noise_value(req(&object, "value")?)?),
                "minecraft:blend_alpha" => GraphNode::WorldField(WorldField::BlendAlpha),
                "minecraft:blend_offset" => GraphNode::WorldField(WorldField::BlendOffset),
                "minecraft:beardifier" => GraphNode::WorldField(WorldField::Beardifier),
                "minecraft:end_outer_islands" => GraphNode::EndIslands,
                "minecraft:cache" => GraphNode::Cache(self.input(&object, "input", depth)?),
                "minecraft:blend_density" => {
                    GraphNode::BlendDensity(self.input(&object, "input", depth)?)
                }
                "minecraft:pow" => GraphNode::Power {
                    base: self.input(&object, "base", depth)?,
                    exponent: self.input(&object, "exponent", depth)?,
                },
                "minecraft:floor" | "minecraft:round" | "minecraft:ceil" | "minecraft:truncate" => {
                    GraphNode::Round {
                        mode: match kind.as_str() {
                            "minecraft:floor" => RoundMode::Floor,
                            "minecraft:round" => RoundMode::Round,
                            "minecraft:ceil" => RoundMode::Ceil,
                            _ => RoundMode::Truncate,
                        },
                        input: self.input(&object, "input", depth)?,
                        multiple: self.optional_input(&object, "multiple", 1.0, depth)?,
                    }
                }
                "minecraft:gradient" => {
                    let axis = axis(req(&object, "axis")?)?;
                    let from = Coordinate::decode(req(&object, "from_coordinate")?)?;
                    let to = Coordinate::decode(req(&object, "to_coordinate")?)?;
                    // GradientFunction.validate compares the definitions, before they resolve:
                    // different ones that meet at one coordinate compile to a one-block span.
                    let anchored = [from, to]
                        .iter()
                        .any(|end| matches!(end, Coordinate::YAnchor(_)));
                    if from == to || (axis != Axis::Y && anchored) {
                        return Err(DecodeError::Field("gradient coordinates"));
                    }
                    GraphNode::Gradient {
                        axis,
                        tiling: match opt(&object, "tiling")
                            .map(string)
                            .transpose()?
                            .as_deref()
                            .unwrap_or("clamp_to_edge")
                        {
                            "clamp_to_edge" => TilingMode::ClampToEdge,
                            "repeat" => TilingMode::Repeat,
                            "mirrored_repeat" => TilingMode::MirroredRepeat,
                            _ => return Err(DecodeError::Field("tiling")),
                        },
                        from: from.resolve(self.heights),
                        to: to.resolve(self.heights),
                        low: noise_value(req(&object, "from_value")?)?,
                        high: noise_value(req(&object, "to_value")?)?,
                    }
                }
                "minecraft:noise" => GraphNode::Noise {
                    noise: self.noise(&object)?,
                    xz_scale: double(req(&object, "xz_scale")?)?,
                    y_scale: double(req(&object, "y_scale")?)?,
                    shift_x: self.optional_input(&object, "shift_x", 0.0, depth)?,
                    shift_y: self.optional_input(&object, "shift_y", 0.0, depth)?,
                    shift_z: self.optional_input(&object, "shift_z", 0.0, depth)?,
                },
                "minecraft:shift" | "minecraft:shift_a" | "minecraft:shift_b" => {
                    GraphNode::OffsetNoise {
                        noise: self.noise(&object)?,
                        kind: match kind.as_str() {
                            "minecraft:shift" => ShiftNoiseKind::Shift,
                            "minecraft:shift_a" => ShiftNoiseKind::ShiftA,
                            _ => ShiftNoiseKind::ShiftB,
                        },
                    }
                }
                "minecraft:old_blended_noise" => GraphNode::BlendedNoise(BlendedNoise {
                    xz_scale: double_range(req(&object, "xz_scale")?, "xz_scale", 0.001, 1000.0)?,
                    y_scale: double_range(req(&object, "y_scale")?, "y_scale", 0.001, 1000.0)?,
                    xz_factor: double_range(
                        req(&object, "xz_factor")?,
                        "xz_factor",
                        0.001,
                        1000.0,
                    )?,
                    y_factor: double_range(req(&object, "y_factor")?, "y_factor", 0.001, 1000.0)?,
                    smear_scale_multiplier: double_range(
                        req(&object, "smear_scale_multiplier")?,
                        "smear_scale_multiplier",
                        1.0,
                        8.0,
                    )?,
                }),
                "minecraft:slice" => GraphNode::Slice {
                    axis: axis(req(&object, "axis")?)?,
                    coordinate: integer(req(&object, "coordinate")?)?,
                    input: self.input(&object, "input", depth)?,
                },
                "minecraft:domain_warp" => self.domain_warp(&object, depth)?,
                "minecraft:interpolated" => GraphNode::Interpolated {
                    input: self.input(&object, "input", depth)?,
                    xz: int_range(req(&object, "cell_size_xz")?, "cell_size_xz", 1, i32::MAX)?,
                    y: int_range(req(&object, "cell_size_y")?, "cell_size_y", 1, i32::MAX)?,
                },
                "minecraft:upscale" => {
                    let axis = |name: &'static str| -> Result<UpscaleAxis, DecodeError> {
                        let raw = req(&object, name)?;
                        let axis: Fields<'_> = serde_json::from_str(raw.get())?;
                        let mode = match string(req(&axis, "mode")?)?.as_str() {
                            "nearest_neighbor" => UpscaleMode::NearestNeighbor,
                            "interpolate_linear" => UpscaleMode::InterpolateLinear,
                            "interpolate_cosine" => UpscaleMode::InterpolateCosine,
                            "interpolate_cubic" => UpscaleMode::InterpolateCubic,
                            "b_spline_cubic" => UpscaleMode::BSplineCubic,
                            _ => return Err(DecodeError::Field("upscale mode")),
                        };
                        Ok(UpscaleAxis {
                            mode,
                            cell_size: int_range(req(&axis, "cell_size")?, "cell_size", 1, 64)?,
                        })
                    };
                    GraphNode::Upscale {
                        input: self.input(&object, "input", depth)?,
                        axes: [axis("x")?, axis("y")?, axis("z")?],
                    }
                }
                "minecraft:find_top_surface" => GraphNode::Surface {
                    density: self.input(&object, "density", depth)?,
                    upper: self.input(&object, "upper_bound", depth)?,
                    lower: int_range(req(&object, "lower_bound")?, "lower_bound", -4064, 4062)?,
                    height: int_range(req(&object, "cell_height")?, "cell_height", 1, i32::MAX)?,
                },
                "minecraft:clamp" => {
                    let min = noise_value(req(&object, "min")?)?;
                    let max = noise_value(req(&object, "max")?)?;
                    if max < min {
                        return Err(DecodeError::Field("clamp bounds"));
                    }
                    GraphNode::Clamp {
                        input: self.input(&object, "input", depth)?,
                        min,
                        max,
                    }
                }
                "minecraft:range_choice" => GraphNode::Choice {
                    input: self.input(&object, "input", depth)?,
                    min: noise_value(req(&object, "min_inclusive")?)?,
                    max: noise_value(req(&object, "max_exclusive")?)?,
                    inside: self.input(&object, "when_in_range", depth)?,
                    outside: self.input(&object, "when_out_of_range", depth)?,
                },
                "minecraft:lerp" => GraphNode::Lerp {
                    alpha: self.input(&object, "alpha", depth)?,
                    first: self.input(&object, "first", depth)?,
                    second: self.input(&object, "second", depth)?,
                },
                "minecraft:interval_select" => {
                    let thresholds: Vec<&RawValue> =
                        serde_json::from_str(req(&object, "thresholds")?.get())?;
                    let thresholds: Vec<f32> = thresholds
                        .iter()
                        .map(|raw| noise_value(raw))
                        .collect::<Result<_, _>>()?;
                    let functions: Vec<&RawValue> =
                        serde_json::from_str(req(&object, "functions")?.get())?;
                    if functions.len() < 2
                        || functions.len() > 256
                        || functions.len() != thresholds.len() + 1
                        || thresholds
                            .windows(2)
                            .any(|pair| pair[0].total_cmp(&pair[1]).is_gt())
                    {
                        return Err(DecodeError::Field("interval selection"));
                    }
                    let input = self.input(&object, "input", depth)?;
                    let branches = functions
                        .iter()
                        .map(|raw| self.decode(raw, depth + 1))
                        .collect::<Result<_, _>>()?;
                    GraphNode::IntervalSelect {
                        input,
                        thresholds: Arc::from(thresholds),
                        branches,
                    }
                }
                "minecraft:distance_to_point" => {
                    let raw: Vec<&RawValue> = serde_json::from_str(req(&object, "point")?.get())?;
                    if raw.len() != 3 {
                        return Err(DecodeError::Field("point"));
                    }
                    let point = [integer(raw[0])?, integer(raw[1])?, integer(raw[2])?];
                    let metric = match string(req(&object, "metric")?)?.as_str() {
                        "euclidean" => DistanceMetric::Euclidean,
                        "euclidean_squared" => DistanceMetric::EuclideanSquared,
                        "manhattan" => DistanceMetric::Manhattan,
                        "chebyshev" => DistanceMetric::Chebyshev,
                        _ => return Err(DecodeError::Field("metric")),
                    };
                    GraphNode::DistanceToPoint { point, metric }
                }
                "minecraft:spline" => {
                    GraphNode::Spline(self.spline(req(&object, "spline")?, depth + 1)?)
                }
                _ => return self.mod_density(&kind, raw),
            }
        };
        Ok(self.graph.insert(node)?)
    }
    /// A node of the mod density function type `kind`: the whole object goes to its decoder, and
    /// the function it gives is bound to the world seed when the graph compiles.
    fn mod_density(&mut self, kind: &str, raw: &RawValue) -> Result<FunctionId, DecodeError> {
        let refused = |why: String| DecodeError::Registry(format!("density type {kind}: {why}"));
        let Some(density_type) = self.types.0.get(kind) else {
            return Err(DecodeError::Registry(format!(
                "unknown density type: {kind}"
            )));
        };
        let function = density_type.decode(raw.get()).map_err(refused)?;
        let [min, max] = function.range();
        let range = Interval::new(min, max)
            .ok()
            .filter(|_| min.is_finite() && max.is_finite())
            .ok_or_else(|| {
                refused(format!(
                    "range [{min}, {max}] is not two finite values, the least first"
                ))
            })?;
        if min < -MAX_REASONABLE || max > MAX_REASONABLE {
            return Err(refused(format!(
                "range [{min}, {max}] goes beyond ±{MAX_REASONABLE}, the most a density value may be"
            )));
        }
        // The axis mask the compiler slices on: X=1, Y=2, Z=4.
        let axes = if function.varies_with_y() { 7 } else { 5 };
        let node = ModDensity {
            id: kind.to_owned(),
            owner: density_type.owner().to_owned(),
            range: [min, max],
            function,
        };
        Ok(self.graph.bind_seeded(Arc::new(node), range, axes)?)
    }
    fn spline(
        &mut self,
        raw: &RawValue,
        depth: usize,
    ) -> Result<CubicSpline<FunctionId>, DecodeError> {
        if depth > 256 {
            return Err(DecodeError::Field("spline nesting"));
        }
        if !raw.get().starts_with('{') {
            return Ok(CubicSpline::Constant(float(raw)?));
        }
        let object: Fields<'_> = serde_json::from_str(raw.get())?;
        let coordinate = self.input(&object, "coordinate", depth)?;
        let points: Vec<&RawValue> = serde_json::from_str(req(&object, "points")?.get())?;
        let points = points
            .iter()
            .map(|raw| {
                let point: Fields<'_> = serde_json::from_str(raw.get())?;
                Ok(SplinePoint {
                    location: float(req(&point, "location")?)?,
                    derivative: float(req(&point, "derivative")?)?,
                    value: self.spline(req(&point, "value")?, depth + 1)?,
                })
            })
            .collect::<Result<_, DecodeError>>()?;
        CubicSpline::multipoint(coordinate, points)
            .map_err(|error| DecodeError::Graph(error.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::density::{SamplerContext, graph::DensityCompiler};
    #[test]
    fn masked_choice_preserves_the_cached_zero_and_nan() {
        use horizon_core::noise::DensityVolume;
        // Bulk arithmetic produces -0 or NaN at Y=0. Scalar multiplication or division
        // short-circuits the zero left operand and returns +0 in both cases.
        for (op, right, reader, negative_infinity) in [
            (
                "mul",
                r#"{"type":"gradient","axis":"y","from_coordinate":0,"to_coordinate":1,"from_value":-1,"to_value":-2}"#,
                r#"{"type":"reciprocal","input":"test:zero"}"#,
                true,
            ),
            (
                "mul",
                r#"{"type":"log","input":"test:y"}"#,
                r#"{"type":"sub","left":"test:zero","right":1}"#,
                false,
            ),
            (
                "div",
                // At Y=0 the interpolated endpoint rounds to zero: 1 + (1e-9 - 1).
                r#"{"type":"gradient","axis":"y","from_coordinate":-1,"to_coordinate":0,"from_value":1,"to_value":1e-9}"#,
                r#"{"type":"sub","left":"test:zero","right":1}"#,
                false,
            ),
            (
                "div",
                // The min hides the large endpoint from a range-only check.
                r#"{"type":"min","left":{"type":"gradient","axis":"y","from_coordinate":-1,"to_coordinate":0,"from_value":1e6,"to_value":0.001},"right":1}"#,
                r#"{"type":"sub","left":"test:zero","right":1}"#,
                false,
            ),
        ] {
            let definitions = BTreeMap::from([
                ("test:y".into(), r#"{"type":"gradient","axis":"y","from_coordinate":0,"to_coordinate":1,"from_value":0,"to_value":1}"#.into()),
                ("test:zero".into(), format!(r#"{{"type":"cache","input":{{"type":"{op}","left":"test:y","right":{right}}}}}"#)),
                ("test:reader".into(), reader.into()),
            ]);
            let mut registry = DensityRegistry::from_json(&BTreeMap::new(), &definitions).unwrap();
            // Only Y=1 needs the inner choice, but its Y=0 branch populates a shared cache.
            let roots = registry.decode_functions(&[
                r#"{"type":"range_choice","input":"test:y","min_inclusive":0,"max_exclusive":1,
                    "when_in_range":2,"when_out_of_range":{"type":"range_choice","input":"test:y",
                    "min_inclusive":0,"max_exclusive":1,"when_in_range":"test:zero","when_out_of_range":3}}"#,
                r#""test:reader""#,
            ]).unwrap();
            let mut compiler = DensityCompiler::new(registry.into_graph());
            let mut context = SamplerContext::cached();
            let volume = DensityVolume::new([1, 2, 1], [0; 3], [1; 3]).unwrap();
            let mut values = [0.0; 2];
            compiler
                .get_sampler(roots[0])
                .unwrap()
                .sample_volume(&mut context, &mut values, volume)
                .unwrap();
            assert_eq!(values, [2.0, 3.0]);
            let gap = compiler
                .get_sampler(roots[1])
                .unwrap()
                .sample_value(&mut context, [0; 3])
                .unwrap();
            if negative_infinity {
                assert_eq!(gap.to_bits(), f32::NEG_INFINITY.to_bits());
            } else {
                assert!(gap.is_nan(), "{gap}");
            }
        }
    }

    #[test]
    fn numeric_tokens_keep_negative_zero_and_avoid_double_rounding() {
        let densities = BTreeMap::from([
            ("minecraft:negative_zero".into(), "-0".into()),
            (
                "minecraft:rounded".into(),
                "1.0000000596046447753906250000000001".into(),
            ),
        ]);
        let registry = DensityRegistry::from_json(&BTreeMap::new(), &densities).unwrap();
        let zero = registry.value("minecraft:negative_zero").unwrap();
        let rounded = registry.value("minecraft:rounded").unwrap();
        let compiler = DensityCompiler::new(registry.into_graph());
        let mut context = SamplerContext::default();
        assert_eq!(
            compiler
                .compile_raw(zero)
                .unwrap()
                .sample_value(&mut context, [0; 3])
                .unwrap()
                .to_bits(),
            0x8000_0000
        );
        assert_eq!(
            compiler
                .compile_raw(rounded)
                .unwrap()
                .sample_value(&mut context, [0; 3])
                .unwrap()
                .to_bits(),
            0x3f80_0001
        );
    }
    #[test]
    fn forward_references_share_named_holders_and_reject_cycles_or_missing_values() {
        let mut densities = BTreeMap::from([
            (
                "minecraft:a".into(),
                r#"{"type":"add","left":"z","right":"minecraft:z"}"#.into(),
            ),
            ("minecraft:z".into(), "0.5".into()),
        ]);
        let registry = DensityRegistry::from_json(&BTreeMap::new(), &densities).unwrap();
        let root = registry.value("minecraft:a").unwrap();
        let compiler = DensityCompiler::new(registry.into_graph());
        assert_eq!(
            compiler
                .compile_raw(root)
                .unwrap()
                .sample_value(&mut SamplerContext::default(), [0; 3])
                .unwrap(),
            1.0
        );
        densities.insert("minecraft:z".into(), r#""a""#.into());
        assert!(DensityRegistry::from_json(&BTreeMap::new(), &densities).is_err());
        densities.remove("minecraft:z");
        assert!(DensityRegistry::from_json(&BTreeMap::new(), &densities).is_err());
    }
    #[test]
    fn upscale_codec_accepts_all_modes_and_independent_axes() {
        let axis = |mode: &str, cell_size: u32| {
            serde_json::json!({"mode": mode, "cell_size": cell_size}).to_string()
        };
        for (x, y, z) in [
            (
                "nearest_neighbor",
                "interpolate_linear",
                "interpolate_cosine",
            ),
            ("interpolate_cubic", "b_spline_cubic", "nearest_neighbor"),
            ("interpolate_linear", "interpolate_cubic", "b_spline_cubic"),
        ] {
            let json = format!(
                r#"{{"type":"upscale","input":0,"x":{},"y":{},"z":{}}}"#,
                axis(x, 1),
                axis(y, 2),
                axis(z, 3)
            );
            let registry = DensityRegistry::from_json(
                &BTreeMap::new(),
                &BTreeMap::from([("minecraft:a".into(), json)]),
            )
            .unwrap();
            let root = registry.value("minecraft:a").unwrap();
            let compiler = DensityCompiler::new(registry.into_graph());
            assert!(compiler.compile_raw(root).is_ok());
        }
        for invalid in [
            r#"{"type":"upscale","input":0,"x":{"mode":"missing","cell_size":1},"y":{"mode":"interpolate_linear","cell_size":1},"z":{"mode":"interpolate_linear","cell_size":1}}"#,
            r#"{"type":"upscale","input":0,"x":{"mode":"interpolate_linear","cell_size":0},"y":{"mode":"interpolate_linear","cell_size":1},"z":{"mode":"interpolate_linear","cell_size":1}}"#,
            r#"{"type":"upscale","input":0,"x":{"mode":"interpolate_linear","cell_size":65},"y":{"mode":"interpolate_linear","cell_size":1},"z":{"mode":"interpolate_linear","cell_size":1}}"#,
        ] {
            assert!(
                DensityRegistry::from_json(
                    &BTreeMap::new(),
                    &BTreeMap::from([("minecraft:a".into(), invalid.into())])
                )
                .is_err()
            );
        }
    }

    #[test]
    fn domain_warp_gathers_at_the_dense_limit_then_samples_points() {
        use horizon_core::noise::DensityVolume;

        // The shifted pair spans 32 or 33 blocks. At x=0 a bulk multiply
        // writes -0, while scalar multiplication short-circuits to +0.
        for (shift, zero) in [(30, -0.0_f32), (31, 0.0)] {
            let root = serde_json::json!({
                "type": "minecraft:domain_warp",
                "input": {
                    "type": "mul",
                    "left": {"type":"gradient", "axis":"x", "from_coordinate":0,
                             "to_coordinate":1, "from_value":0, "to_value":1},
                    "right": {"type":"gradient", "axis":"y", "from_coordinate":0,
                              "to_coordinate":1, "from_value":-1, "to_value":-2}
                },
                "offset_x": {"type":"gradient", "axis":"x", "from_coordinate":0,
                             "to_coordinate":1, "from_value":0, "to_value":shift}
            });
            let mut registry =
                DensityRegistry::from_json(&BTreeMap::new(), &BTreeMap::new()).unwrap();
            let id = registry.decode_functions(&[&root.to_string()]).unwrap()[0];
            let mut compiler = DensityCompiler::new(registry.into_graph());
            let sampler = compiler.get_sampler(id).unwrap();
            let mut values = [1.0; 2];
            let volume = DensityVolume::new([2, 1, 1], [0; 3], [1; 3]).unwrap();
            sampler
                .sample_volume(&mut SamplerContext::cached(), &mut values, volume)
                .unwrap();
            assert_eq!(
                values.map(f32::to_bits),
                [zero.to_bits(), (-1.0_f32).to_bits()]
            );
        }
    }

    #[test]
    fn gradient_anchors_resolve_in_the_levels_heights() {
        // The gradient's value at `y` in a level of these heights.
        let sample = |heights, from: &str, to: &str, y: i32| {
            let mut registry =
                DensityRegistry::from_json_in(&BTreeMap::new(), &BTreeMap::new(), heights).unwrap();
            let json = format!(
                r#"{{"type":"gradient","axis":"y","from_coordinate":{from},"to_coordinate":{to},"from_value":0,"to_value":1}}"#
            );
            let root = registry.decode_functions(&[&json]).unwrap()[0];
            let sampler = DensityCompiler::new(registry.into_graph())
                .get_sampler(root)
                .unwrap();
            sampler
                .sample_value(&mut SamplerContext::cached(), [0, y, 0])
                .unwrap()
        };
        let overworld = WorldGenerationContext::new(-64, 384, 63);
        let nether = WorldGenerationContext::new(0, 128, 32);
        let (bottom, top, sea) = (
            r#"{"above_bottom":0}"#,
            r#"{"below_top":0}"#,
            r#"{"relative_to_sea_level":-2}"#,
        );
        // What 26.4.1's own GradientFunction samples at these heights. 0 and the Nether's bottom
        // are different definitions of one coordinate.
        let ys = [-64, 0, 1, 32, 126, 127, 318, 319];
        for (heights, from, to, expected) in [
            (
                overworld,
                bottom,
                top,
                [
                    0.0, 0.16710183, 0.1697128, 0.25065273, 0.49608356, 0.49869454, 0.9973891, 1.0,
                ],
            ),
            (
                overworld,
                sea,
                "34",
                [1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0],
            ),
            (
                overworld,
                "0",
                bottom,
                [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ),
            (
                nether,
                bottom,
                top,
                [0.0, 0.0, 0.007874016, 0.2519685, 0.992126, 1.0, 1.0, 1.0],
            ),
            (nether, sea, "34", [0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0]),
            (
                nether,
                "0",
                bottom,
                [0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0],
            ),
        ] {
            assert_eq!(
                ys.map(|y| sample(heights, from, to, y)),
                expected,
                "{heights:?} {from}..{to}"
            );
        }
        // An integer and an absolute anchor differ as definitions, so vanilla accepts the pair.
        assert_eq!(sample(overworld, r#"{"absolute":4}"#, "4", 5), 1.0);
    }

    #[test]
    fn codec_validation_rejects_invalid_gradients_intervals_and_splines() {
        for json in [
            r#"{"type":"domain_warp","offset_x":1}"#,
            r#"{"type":"domain_warp","input":1}"#,
            r#"{"type":"domain_warp","input":1,"offset_y":0,"offset_z":{"type":"constant","value":0}}"#,
            r#"{"type":"domain_warp","input":1,"offset_x":1,"offset_y":[]}"#,
            r#"{"type":"gradient","axis":"y","from_coordinate":0,"to_coordinate":0,"from_value":0,"to_value":1}"#,
            r#"{"type":"gradient","axis":"y","from_coordinate":{"below_top":0},"to_coordinate":{"below_top":0},"from_value":0,"to_value":1}"#,
            r#"{"type":"gradient","axis":"x","from_coordinate":{"above_bottom":0},"to_coordinate":16,"from_value":0,"to_value":1}"#,
            r#"{"type":"gradient","axis":"z","from_coordinate":0,"to_coordinate":{"absolute":16},"from_value":0,"to_value":1}"#,
            r#"{"type":"interval_select","input":0,"thresholds":[0,-0],"functions":[0,1,2]}"#,
            r#"{"type":"interpolated","input":0,"cell_size_xz":0,"cell_size_y":8}"#,
            r#"{"type":"spline","spline":{"coordinate":0,"points":[]}}"#,
            r#"{"type":"clamp","input":0,"min":1,"max":-1}"#,
        ] {
            assert!(
                DensityRegistry::from_json(
                    &BTreeMap::new(),
                    &BTreeMap::from([("minecraft:a".into(), json.into())])
                )
                .is_err(),
                "{json}"
            );
        }
    }

    mod mod_types {
        use super::super::super::mod_density_functions::{
            ModDensityFunction, ModDensityFunctionType, ModDensityFunctionTypes,
        };
        use super::*;
        use std::sync::atomic::{AtomicUsize, Ordering};

        /// `{"type": "test:ramp", "per_y": k}`: k times y plus the seed, in [-1000, 1000].
        struct Ramp;
        struct Ramped(f32);
        impl ModDensityFunctionType for Ramp {
            fn owner(&self) -> &str {
                "test"
            }
            fn decode(&self, json: &str) -> Result<Arc<dyn ModDensityFunction>, String> {
                let value: serde_json::Value =
                    serde_json::from_str(json).map_err(|e| e.to_string())?;
                let per_y = value["per_y"].as_f64().ok_or("needs per_y")?;
                Ok(Arc::new(Ramped(per_y as f32)))
            }
        }
        impl ModDensityFunction for Ramped {
            fn range(&self) -> [f32; 2] {
                [-1000.0, 1000.0]
            }
            fn varies_with_y(&self) -> bool {
                true
            }
            fn sample(&self, [_, y, _]: [i32; 3], seed: i64) -> f32 {
                self.0 * y as f32 + seed as f32
            }
            fn fill(&self, _: [i32; 3], _: [i32; 3], _: [usize; 3], _: i64, _: &mut [f32]) {
                unreachable!("these tests sample points")
            }
        }
        /// A type whose functions declare `range`.
        struct Ranged([f32; 2]);
        impl ModDensityFunctionType for Ranged {
            fn owner(&self) -> &str {
                "test"
            }
            fn decode(&self, _: &str) -> Result<Arc<dyn ModDensityFunction>, String> {
                Ok(Arc::new(Ranged(self.0)))
            }
        }
        impl ModDensityFunction for Ranged {
            fn range(&self) -> [f32; 2] {
                self.0
            }
            fn varies_with_y(&self) -> bool {
                false
            }
            fn sample(&self, _: [i32; 3], _: i64) -> f32 {
                self.0[0]
            }
            fn fill(&self, _: [i32; 3], _: [i32; 3], _: [usize; 3], _: i64, _: &mut [f32]) {}
        }

        /// In [-10, 10], 1 everywhere, except where x > 0: there `fill` leaves slot 0 alone
        /// (`None`) or writes the value into it, and `sample` returns that value (NaN for `None`).
        struct Misbehaves(Option<f32>);
        impl ModDensityFunctionType for Misbehaves {
            fn owner(&self) -> &str {
                "test"
            }
            fn decode(&self, _: &str) -> Result<Arc<dyn ModDensityFunction>, String> {
                Ok(Arc::new(Misbehaves(self.0)))
            }
        }
        impl ModDensityFunction for Misbehaves {
            fn range(&self) -> [f32; 2] {
                [-10.0, 10.0]
            }
            fn varies_with_y(&self) -> bool {
                true
            }
            fn sample(&self, [x, _, _]: [i32; 3], _: i64) -> f32 {
                if x > 0 {
                    self.0.unwrap_or(f32::NAN)
                } else {
                    1.0
                }
            }
            fn fill(&self, origin: [i32; 3], _: [i32; 3], _: [usize; 3], _: i64, out: &mut [f32]) {
                for (slot, value) in out.iter_mut().enumerate() {
                    match (slot, origin[0] > 0, self.0) {
                        (0, true, None) => {}
                        (0, true, Some(bad)) => *value = bad,
                        _ => *value = 1.0,
                    }
                }
            }
        }

        static CROSS_SAMPLES: AtomicUsize = AtomicUsize::new(0);
        static CROSS_FILLS: AtomicUsize = AtomicUsize::new(0);
        static BATCH_CROSS_SAMPLES: AtomicUsize = AtomicUsize::new(0);
        static BATCH_CROSS_FILLS: AtomicUsize = AtomicUsize::new(0);
        static BATCH_2D_SAMPLES: AtomicUsize = AtomicUsize::new(0);
        static BATCH_2D_FILLS: AtomicUsize = AtomicUsize::new(0);
        /// `70.5 - y`, crossing zero at y = 70.5, counting how it is asked.
        struct Crossing {
            samples: &'static AtomicUsize,
            fills: &'static AtomicUsize,
        }
        impl ModDensityFunctionType for Crossing {
            fn owner(&self) -> &str {
                "test"
            }
            fn decode(&self, _: &str) -> Result<Arc<dyn ModDensityFunction>, String> {
                Ok(Arc::new(Crossing {
                    samples: self.samples,
                    fills: self.fills,
                }))
            }
        }
        impl ModDensityFunction for Crossing {
            fn range(&self) -> [f32; 2] {
                [-1000.0, 1000.0]
            }
            fn varies_with_y(&self) -> bool {
                true
            }
            fn sample(&self, [_, y, _]: [i32; 3], _: i64) -> f32 {
                self.samples.fetch_add(1, Ordering::Relaxed);
                70.5 - y as f32
            }
            fn fill(
                &self,
                origin: [i32; 3],
                step: [i32; 3],
                count: [usize; 3],
                _: i64,
                out: &mut [f32],
            ) {
                self.fills.fetch_add(1, Ordering::Relaxed);
                assert_eq!(out.len(), count.iter().product::<usize>());
                let mut index = 0;
                for z in 0..count[2] as i32 {
                    for x in 0..count[0] as i32 {
                        for y in 0..count[1] as i32 {
                            let at = [x, y, z];
                            let position: [i32; 3] =
                                std::array::from_fn(|a| origin[a] + at[a] * step[a]);
                            out[index] = 70.5 - position[1] as f32;
                            index += 1;
                        }
                    }
                }
            }
        }

        struct Crossing2d;
        impl ModDensityFunctionType for Crossing2d {
            fn owner(&self) -> &str {
                "test"
            }
            fn decode(&self, _: &str) -> Result<Arc<dyn ModDensityFunction>, String> {
                Ok(Arc::new(Crossing2d))
            }
        }
        impl ModDensityFunction for Crossing2d {
            fn range(&self) -> [f32; 2] {
                [-1000.0, 1000.0]
            }
            fn varies_with_y(&self) -> bool {
                false
            }
            fn sample(&self, [x, _, _]: [i32; 3], _: i64) -> f32 {
                BATCH_2D_SAMPLES.fetch_add(1, Ordering::Relaxed);
                x as f32 - 10.0
            }
            fn fill(
                &self,
                origin: [i32; 3],
                step: [i32; 3],
                count: [usize; 3],
                _: i64,
                out: &mut [f32],
            ) {
                BATCH_2D_FILLS.fetch_add(1, Ordering::Relaxed);
                assert_eq!(out.len(), count.iter().product::<usize>());
                let mut index = 0;
                for _z in 0..count[2] as i32 {
                    for x in 0..count[0] as i32 {
                        let px = origin[0] + x * step[0];
                        for _y in 0..count[1] as i32 {
                            out[index] = px as f32 - 10.0;
                            index += 1;
                        }
                    }
                }
            }
        }

        fn types() -> &'static ModDensityFunctionTypes {
            Box::leak(Box::new(ModDensityFunctionTypes::from([
                (
                    "test:crossing".to_owned(),
                    Arc::new(Crossing {
                        samples: &CROSS_SAMPLES,
                        fills: &CROSS_FILLS,
                    }) as _,
                ),
                (
                    "test:batch_crossing".to_owned(),
                    Arc::new(Crossing {
                        samples: &BATCH_CROSS_SAMPLES,
                        fills: &BATCH_CROSS_FILLS,
                    }) as _,
                ),
                ("test:crossing_2d".to_owned(), Arc::new(Crossing2d) as _),
                ("test:skips".to_owned(), Arc::new(Misbehaves(None)) as _),
                (
                    "test:steady".to_owned(),
                    Arc::new(Misbehaves(Some(1.0))) as _,
                ),
                (
                    "test:wild".to_owned(),
                    Arc::new(Misbehaves(Some(20.0))) as _,
                ),
                (
                    "test:huge".to_owned(),
                    Arc::new(Ranged([0.0, 4_294_967_296.0])) as _,
                ),
                ("test:ramp".to_owned(), Arc::new(Ramp) as _),
                (
                    "test:inverted".to_owned(),
                    Arc::new(Ranged([1.0, -1.0])) as _,
                ),
                (
                    "test:endless".to_owned(),
                    Arc::new(Ranged([0.0, f32::INFINITY])) as _,
                ),
            ])))
        }
        fn decode(json: &str) -> Result<DensityRegistry, DecodeError> {
            DensityRegistry::from_json_with_types(
                &BTreeMap::new(),
                &BTreeMap::from([("minecraft:a".into(), json.into())]),
                types(),
            )
        }

        /// A registered type decodes with its own JSON fields, composes with vanilla nodes and
        /// takes the world seed when a seeded compiler compiles it; its range feeds the graph's.
        #[test]
        fn a_registered_type_decodes_its_fields_and_takes_the_compilers_seed() {
            let registry =
                decode(r#"{"type":"add","left":{"type":"test:ramp","per_y":0.5},"right":2}"#)
                    .unwrap();
            let root = registry.value("minecraft:a").unwrap();
            assert_eq!(
                registry.graph().range(root).unwrap(),
                Interval::new(-998.0, 1002.0).unwrap()
            );
            assert_eq!(registry.graph().domain_axes(root).unwrap(), 7);
            let graph = registry.into_graph();
            let seeded = DensityCompiler::new_seeded(graph.clone(), 100, false);
            let sampler = seeded.compile_raw(root).unwrap();
            let value = sampler.sample_value(&mut SamplerContext::default(), [7, 10, -3]);
            assert_eq!(value.unwrap(), 0.5 * 10.0 + 100.0 + 2.0);
            // Without a seed there is nothing to bind it to.
            assert!(DensityCompiler::new(graph).compile_raw(root).is_err());
        }

        /// `find_top_surface` batches a mod density into one `fill` per probed column, whether
        /// the mod type is the search's density or is nested under a vanilla node; the first
        /// probed height whose value is positive is still the one `70.5 - y` crosses at.
        #[test]
        fn find_top_surface_fills_a_mod_density_once_per_probed_column() {
            let densities = BTreeMap::from([
                (
                    "minecraft:direct".into(),
                    r#"{"type":"minecraft:find_top_surface","density":{"type":"test:crossing"},"upper_bound":100,"lower_bound":-64,"cell_height":8}"#.into(),
                ),
                (
                    "minecraft:nested".into(),
                    r#"{"type":"minecraft:find_top_surface","density":{"type":"minecraft:add","left":{"type":"test:crossing"},"right":0},"upper_bound":100,"lower_bound":-64,"cell_height":8}"#.into(),
                ),
                ("minecraft:point".into(), r#"{"type":"test:crossing"}"#.into()),
            ]);
            let registry =
                DensityRegistry::from_json_with_types(&BTreeMap::new(), &densities, types())
                    .unwrap();
            let roots = [
                registry.value("minecraft:direct").unwrap(),
                registry.value("minecraft:nested").unwrap(),
            ];
            let point = registry.value("minecraft:point").unwrap();
            let mut compiler = DensityCompiler::new_seeded(registry.into_graph(), 0, false);
            for root in roots {
                CROSS_SAMPLES.store(0, Ordering::Relaxed);
                CROSS_FILLS.store(0, Ordering::Relaxed);
                let sampler = compiler.get_sampler(root).unwrap();
                let mut context = SamplerContext::default();
                // Probes descend 96, 88, 80, 72, 64: the values are -25.5, -17.5, -9.5, -1.5, 6.5.
                assert_eq!(sampler.sample_value(&mut context, [3, 12, -5]), Ok(64.0));
                assert_eq!(CROSS_SAMPLES.load(Ordering::Relaxed), 0);
                assert_eq!(CROSS_FILLS.load(Ordering::Relaxed), 1);
                // Another column fills once more instead of reusing the previous column.
                assert_eq!(sampler.sample_value(&mut context, [4, 12, -5]), Ok(64.0));
                assert_eq!(CROSS_SAMPLES.load(Ordering::Relaxed), 0);
                assert_eq!(CROSS_FILLS.load(Ordering::Relaxed), 2);
                // Once the search returns, the probe column is no longer active.
                assert!(context.probe_column().is_none());
            }
            CROSS_SAMPLES.store(0, Ordering::Relaxed);
            CROSS_FILLS.store(0, Ordering::Relaxed);
            let point = compiler.get_sampler(point).unwrap();
            assert_eq!(
                point.sample_value(&mut SamplerContext::default(), [3, 64, -5]),
                Ok(6.5)
            );
            assert_eq!(CROSS_SAMPLES.load(Ordering::Relaxed), 1);
            assert_eq!(CROSS_FILLS.load(Ordering::Relaxed), 0);
        }

        #[test]
        fn mod_density_batches_through_sparse_interpolated_and_find_top_surface() {
            let densities = BTreeMap::from([
                (
                    "minecraft:leaf".into(),
                    r#"{"type":"minecraft:cache","input":{"type":"test:batch_crossing"}}"#.into(),
                ),
                (
                    "minecraft:interp_lerp".into(),
                    r#"{
                        "type": "minecraft:interpolated",
                        "cell_size_xz": 4,
                        "cell_size_y": 8,
                        "input": {
                            "type": "minecraft:blend_density",
                            "input": {
                                "type": "minecraft:lerp",
                                "alpha": {"type": "minecraft:gradient", "axis": "y", "from_coordinate": -16, "to_coordinate": 48, "from_value": 0, "to_value": 1},
                                "first": "minecraft:leaf",
                                "second": {"type": "minecraft:add", "left": "minecraft:leaf", "right": 1.5}
                            }
                        }
                    }"#.into(),
                ),
                (
                    "minecraft:interp_mul".into(),
                    r#"{
                        "type": "minecraft:interpolated",
                        "cell_size_xz": 4,
                        "cell_size_y": 8,
                        "input": {
                            "type": "minecraft:mul",
                            "left": {"type": "test:batch_crossing"},
                            "right": {"type": "minecraft:add", "left": {"type": "test:batch_crossing"}, "right": -0.5}
                        }
                    }"#.into(),
                ),
                (
                    "minecraft:surface_2d".into(),
                    r#"{"type":"minecraft:find_top_surface","density":{"type":"test:crossing_2d"},"upper_bound":100,"lower_bound":-64,"cell_height":8}"#.into(),
                ),
                (
                    "minecraft:surface_interp".into(),
                    r#"{"type":"minecraft:find_top_surface","density":{"type":"minecraft:interpolated","cell_size_xz":4,"cell_size_y":8,"input":{"type":"test:batch_crossing"}},"upper_bound":100,"lower_bound":-64,"cell_height":4}"#.into(),
                ),
                (
                    "minecraft:chunk_surface".into(),
                    r#"{"type":"minecraft:interpolated","cell_size_xz":16,"cell_size_y":1,"input":{"type":"minecraft:find_top_surface","density":{"type":"test:batch_crossing"},"upper_bound":100,"lower_bound":-64,"cell_height":8}}"#.into(),
                ),
            ]);
            let registry =
                DensityRegistry::from_json_with_types(&BTreeMap::new(), &densities, types())
                    .unwrap();
            let interp_lerp = registry.value("minecraft:interp_lerp").unwrap();
            let interp_mul = registry.value("minecraft:interp_mul").unwrap();
            let surface_2d = registry.value("minecraft:surface_2d").unwrap();
            let surface_interp = registry.value("minecraft:surface_interp").unwrap();
            let chunk_surface = registry.value("minecraft:chunk_surface").unwrap();
            let mut compiler = DensityCompiler::new_seeded(registry.into_graph(), 0, false);

            // 1. Sparse `interpolated` wrapping non-pointwise `blend_density(lerp(...))` and `mul(...)`:
            for (root, max_fills) in [(interp_lerp, 1), (interp_mul, 4)] {
                let sampler = compiler.get_sampler(root).unwrap();
                for volume in [
                    horizon_core::noise::DensityVolume::new([1, 17, 1], [-3, -16, 5], [1, 8, 1])
                        .unwrap(),
                    horizon_core::noise::DensityVolume::new([4, 17, 4], [-4, -8, -4], [2, 3, 2])
                        .unwrap(),
                ] {
                    let mut expected = vec![0u32; volume.size()];
                    let mut scalar_ctx = SamplerContext::sparse();
                    let [sx, sy, sz] = volume.sizes();
                    let mut idx = 0;
                    for z in 0..sz {
                        let bz = volume.minimum()[2] + z as i32 * volume.steps()[2];
                        for x in 0..sx {
                            let bx = volume.minimum()[0] + x as i32 * volume.steps()[0];
                            for y in 0..sy {
                                let by = volume.minimum()[1] + y as i32 * volume.steps()[1];
                                expected[idx] = sampler
                                    .sample_value(&mut scalar_ctx, [bx, by, bz])
                                    .unwrap()
                                    .to_bits();
                                idx += 1;
                            }
                        }
                    }
                    BATCH_CROSS_SAMPLES.store(0, Ordering::Relaxed);
                    BATCH_CROSS_FILLS.store(0, Ordering::Relaxed);
                    let mut actual = vec![0.0; volume.size()];
                    sampler
                        .sample_volume(&mut SamplerContext::sparse(), &mut actual, volume)
                        .unwrap();
                    assert_eq!(
                        actual.into_iter().map(f32::to_bits).collect::<Vec<_>>(),
                        expected
                    );
                    assert_eq!(BATCH_CROSS_SAMPLES.load(Ordering::Relaxed), 0);
                    assert!(
                        BATCH_CROSS_FILLS.load(Ordering::Relaxed) <= max_fills,
                        "fills={}",
                        BATCH_CROSS_FILLS.load(Ordering::Relaxed)
                    );
                }
            }

            // 2. `find_top_surface` over `interpolated(mod)` fills once per probed column.
            let surf_interp = compiler.get_sampler(surface_interp).unwrap();
            BATCH_CROSS_SAMPLES.store(0, Ordering::Relaxed);
            BATCH_CROSS_FILLS.store(0, Ordering::Relaxed);
            assert_eq!(
                surf_interp.sample_value(&mut SamplerContext::default(), [3, 0, -5]),
                Ok(68.0)
            );
            assert_eq!(BATCH_CROSS_SAMPLES.load(Ordering::Relaxed), 0);
            assert_eq!(BATCH_CROSS_FILLS.load(Ordering::Relaxed), 1);

            // 3. `find_top_surface` volume (`chunk_surface_level` pattern) batches across columns.
            let chunk_surf = compiler.get_sampler(chunk_surface).unwrap();
            for (min_xz, expected_fills) in [(1, 1), (0, 2)] {
                let vol = horizon_core::noise::DensityVolume::new(
                    [4, 1, 4],
                    [min_xz, 0, min_xz],
                    [4, 1, 4],
                )
                .unwrap();
                BATCH_CROSS_SAMPLES.store(0, Ordering::Relaxed);
                BATCH_CROSS_FILLS.store(0, Ordering::Relaxed);
                let mut out = vec![0.0; vol.size()];
                chunk_surf
                    .sample_volume(&mut SamplerContext::sparse(), &mut out, vol)
                    .unwrap();
                assert!(out.iter().all(|&v| v == 64.0), "{out:?}");
                assert_eq!(BATCH_CROSS_SAMPLES.load(Ordering::Relaxed), 0);
                assert_eq!(BATCH_CROSS_FILLS.load(Ordering::Relaxed), expected_fills);
            }

            // 4. `find_top_surface` over a `varies_with_y == false` (`SliceSampler(Y(0))`) mod node
            // never calls `sample` per height (uses `SampleGrid`).
            let surf_2d = compiler.get_sampler(surface_2d).unwrap();
            BATCH_2D_SAMPLES.store(0, Ordering::Relaxed);
            BATCH_2D_FILLS.store(0, Ordering::Relaxed);
            assert_eq!(
                surf_2d.sample_value(&mut SamplerContext::default(), [3, 0, -5]),
                Ok(-64.0)
            );
            assert_eq!(BATCH_2D_SAMPLES.load(Ordering::Relaxed), 0);
            assert_eq!(BATCH_2D_FILLS.load(Ordering::Relaxed), 1);
        }

        /// The message of the panic `f` raises.
        fn panic_message(f: impl FnOnce()) -> String {
            let payload =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).expect_err("panics");
            payload
                .downcast_ref::<String>()
                .cloned()
                .unwrap_or_default()
        }

        /// A slot `fill` leaves unwritten panics, naming the mod, the type and the slot, though
        /// the same scratch held the first volume's values under `add`; so does a NaN or
        /// out-of-range value from `fill` or `sample`. None is used, cached or turned into an
        /// error.
        #[test]
        fn unwritten_nan_and_out_of_range_values_panic_naming_the_mod_and_type() {
            let densities = BTreeMap::from([
                (
                    "minecraft:skips".into(),
                    r#"{"type":"add","left":{"type":"test:skips"},"right":{"type":"test:steady"}}"#
                        .into(),
                ),
                ("minecraft:wild".into(), r#"{"type":"test:wild"}"#.into()),
            ]);
            let registry =
                DensityRegistry::from_json_with_types(&BTreeMap::new(), &densities, types())
                    .unwrap();
            let skips = registry.value("minecraft:skips").unwrap();
            let wild = registry.value("minecraft:wild").unwrap();
            let mut compiler = DensityCompiler::new_seeded(registry.into_graph(), 4, false);
            let sampler = compiler.get_sampler(skips).unwrap();
            let mut context = SamplerContext::default();
            let mut values = vec![0.0; 12];
            let volume = |x| {
                horizon_core::noise::DensityVolume::new([2, 3, 2], [x, 0, 0], [4, 16, 4]).unwrap()
            };
            sampler
                .sample_volume(&mut context, &mut values, volume(-8))
                .unwrap();
            assert!(values.iter().all(|&value| value == 2.0), "{values:?}");
            let message = panic_message(|| {
                let _ = sampler.sample_volume(&mut context, &mut values, volume(8));
            });
            assert_eq!(
                message,
                "native mod test density type test:skips left slot 0 unwritten or wrote NaN"
            );
            let message = panic_message(|| {
                let _ = sampler.sample_value(&mut SamplerContext::default(), [5, 0, 0]);
            });
            assert_eq!(
                message,
                "native mod test density type test:skips returned NaN at [5, 0, 0]"
            );
            let wild = compiler.get_sampler(wild).unwrap();
            let message = panic_message(|| {
                let _ = wild.sample_volume(&mut SamplerContext::default(), &mut values, volume(8));
            });
            assert_eq!(
                message,
                "native mod test density type test:wild wrote 20 at slot 0, outside its declared range [-10, 10]"
            );
            let message = panic_message(|| {
                let _ = wild.sample_value(&mut SamplerContext::default(), [5, 0, 0]);
            });
            assert_eq!(
                message,
                "native mod test density type test:wild returned 20 at [5, 0, 0], outside its declared range [-10, 10]"
            );
        }

        /// A type nobody registered is still refused by name, a mod decoder's refusal names the
        /// type and its message, and a range that isn't two finite ordered values is refused.
        #[test]
        fn unknown_types_decoder_refusals_and_bad_ranges_are_errors_naming_the_type() {
            let error = |json: &str| decode(json).unwrap_err().to_string();
            assert!(
                error(r#"{"type":"test:gone"}"#).contains("unknown density type: test:gone"),
                "{}",
                error(r#"{"type":"test:gone"}"#)
            );
            assert!(
                error(r#"{"type":"test:ramp"}"#).contains("density type test:ramp: needs per_y")
            );
            assert!(
                error(r#"{"type":"test:inverted"}"#).contains("density type test:inverted: range")
            );
            assert!(
                error(r#"{"type":"test:endless"}"#).contains("density type test:endless: range")
            );
            // Beyond vanilla's reasonable bound, `find_top_surface`'s cell steps would overflow.
            assert!(
                error(r#"{"type":"test:huge"}"#).contains("goes beyond ±1000000"),
                "{}",
                error(r#"{"type":"test:huge"}"#)
            );
            // The installed table never holds this module's types.
            let densities = BTreeMap::from([(
                "minecraft:a".into(),
                r#"{"type":"test:ramp","per_y":1}"#.into(),
            )]);
            assert!(DensityRegistry::from_json(&BTreeMap::new(), &densities).is_err());
        }

        static POINTS: AtomicUsize = AtomicUsize::new(0);
        static VOLUMES: AtomicUsize = AtomicUsize::new(0);
        /// `x + 10 z + seed`, plus `100 y` when it varies with y, counting how it is asked.
        struct Counted {
            varies: bool,
        }
        impl Counted {
            fn value(&self, [x, y, z]: [i32; 3], seed: i64) -> f32 {
                let y = if self.varies { 100 * y } else { 0 };
                (x + 10 * z + y) as f32 + seed as f32
            }
        }
        impl ModDensityFunctionType for Counted {
            fn owner(&self) -> &str {
                "test"
            }
            fn decode(&self, _: &str) -> Result<Arc<dyn ModDensityFunction>, String> {
                Ok(Arc::new(Counted {
                    varies: self.varies,
                }))
            }
        }
        impl ModDensityFunction for Counted {
            fn range(&self) -> [f32; 2] {
                [-1e6, 1e6]
            }
            fn varies_with_y(&self) -> bool {
                self.varies
            }
            fn sample(&self, position: [i32; 3], seed: i64) -> f32 {
                POINTS.fetch_add(1, Ordering::Relaxed);
                self.value(position, seed)
            }
            fn fill(
                &self,
                origin: [i32; 3],
                step: [i32; 3],
                count: [usize; 3],
                seed: i64,
                out: &mut [f32],
            ) {
                VOLUMES.fetch_add(1, Ordering::Relaxed);
                assert_eq!(out.len(), count.iter().product::<usize>());
                let mut index = 0;
                for z in 0..count[2] as i32 {
                    for x in 0..count[0] as i32 {
                        for y in 0..count[1] as i32 {
                            let at = [x, y, z];
                            let position = std::array::from_fn(|a| origin[a] + at[a] * step[a]);
                            out[index] = self.value(position, seed);
                            index += 1;
                        }
                    }
                }
            }
        }

        /// Nested under vanilla nodes and through the compiler's own passes (a y-free node is
        /// sliced at y = 0), a mod node is asked for whole volumes, never point by point, and
        /// gives the values its `sample` would.
        #[test]
        fn a_nested_mod_node_is_filled_by_volume_with_and_without_y() {
            let types: &'static ModDensityFunctionTypes =
                Box::leak(Box::new(ModDensityFunctionTypes::from([
                    (
                        "test:with_y".to_owned(),
                        Arc::new(Counted { varies: true }) as _,
                    ),
                    (
                        "test:without_y".to_owned(),
                        Arc::new(Counted { varies: false }) as _,
                    ),
                ])));
            let densities = BTreeMap::from([
                (
                    "minecraft:with_y".into(),
                    r#"{"type":"add","left":{"type":"test:with_y"},"right":2}"#.into(),
                ),
                (
                    "minecraft:without_y".into(),
                    r#"{"type":"clamp","input":{"type":"test:without_y"},"min":-1e6,"max":1e6}"#
                        .into(),
                ),
            ]);
            let registry =
                DensityRegistry::from_json_with_types(&BTreeMap::new(), &densities, types).unwrap();
            let roots = [
                (registry.value("minecraft:with_y").unwrap(), true, 2.0),
                (registry.value("minecraft:without_y").unwrap(), false, 0.0),
            ];
            let seed = 9;
            let mut compiler = DensityCompiler::new_seeded(registry.into_graph(), seed, false);
            let volume =
                horizon_core::noise::DensityVolume::new([3, 5, 2], [-7, 16, 4], [4, 8, 4]).unwrap();
            for (root, varies, offset) in roots {
                let sampler = compiler.get_sampler(root).unwrap();
                let mut values = vec![0.0; volume.size()];
                sampler
                    .sample_volume(&mut SamplerContext::default(), &mut values, volume)
                    .unwrap();
                let function = Counted { varies };
                for z in 0..2 {
                    for x in 0..3 {
                        for y in 0..5 {
                            let position = [-7 + 4 * x, 16 + 8 * y, 4 + 4 * z];
                            let expected = function.value(position, seed) + offset;
                            let index = volume.index_of_block(position).unwrap();
                            assert_eq!(values[index], expected, "{position:?} with y: {varies}");
                        }
                    }
                }
            }
            assert_eq!(POINTS.load(Ordering::Relaxed), 0);
            assert!(VOLUMES.load(Ordering::Relaxed) >= 2);
        }

        /// The vanilla registry (the prepared one where it is present, a small one of vanilla
        /// node types otherwise) decodes and samples bit for bit the same with mod types
        /// installed as without.
        #[test]
        fn vanilla_densities_are_unchanged_by_installed_mod_types() {
            let root = std::env::var_os("HORIZON_TEST_RESOURCES")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| {
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../.local/horizon-client/26.4.1")
                });
            let read = |name: &str| -> Option<BTreeMap<String, String>> {
                let text = std::fs::read_to_string(root.join("worldgen").join(name)).ok()?;
                serde_json::from_str(&text).ok()
            };
            let (noises, densities) = match (read("noises.json"), read("densities.json")) {
                (Some(noises), Some(densities)) => (noises, densities),
                _ => (
                    BTreeMap::new(),
                    BTreeMap::from([
                        (
                            "minecraft:ramp".into(),
                            r#"{"type":"gradient","axis":"y","from_coordinate":-64,"to_coordinate":320,"from_value":1.5,"to_value":-1.5}"#.into(),
                        ),
                        (
                            "minecraft:shaped".into(),
                            r#"{"type":"clamp","input":{"type":"mul","left":"minecraft:ramp","right":{"type":"distance_to_point","point":[3,0,-5],"metric":"manhattan"}},"min":-64,"max":64}"#.into(),
                        ),
                    ]),
                ),
            };
            let empty: &'static ModDensityFunctionTypes =
                Box::leak(Box::new(ModDensityFunctionTypes::new()));
            let samples = |types| {
                let registry =
                    DensityRegistry::from_json_with_types(&noises, &densities, types).unwrap();
                let names: Vec<(String, FunctionId)> = registry
                    .entries()
                    .map(|(name, id)| (name.to_owned(), id))
                    .collect();
                let mut compiler = DensityCompiler::new_seeded(registry.into_graph(), 12345, false);
                let volume = horizon_core::noise::DensityVolume::new(
                    [2, 6, 2],
                    [-21, -40, 37],
                    [16, 24, 16],
                )
                .unwrap();
                names
                    .into_iter()
                    .map(|(name, id)| {
                        let mut values = vec![0.0f32; volume.size()];
                        // Some entries sample only inside a chunk's context: compare their errors.
                        let sampled = compiler
                            .get_sampler(id)
                            .map_err(|e| e.to_string())
                            .and_then(|sampler| {
                                sampler
                                    .sample_volume(
                                        &mut SamplerContext::cached(),
                                        &mut values,
                                        volume,
                                    )
                                    .map_err(|e| e.to_string())
                            });
                        let bits: Vec<u32> = values.iter().map(|v| v.to_bits()).collect();
                        (name, sampled, bits)
                    })
                    .collect::<Vec<_>>()
            };
            let without = samples(empty);
            assert!(!without.is_empty());
            assert_eq!(without, samples(types()));
        }
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    #[test]
    fn classify_vanilla_density_types_for_cache_fills() {
        // The density parity harness checks these names against both vanilla registries.
        let cases: BTreeMap<String, (String, serde_json::Value)> =
            serde_json::from_str(include_str!("density_cache_cases.json")).unwrap();
        let noises = BTreeMap::from([("test:n".to_owned(), r#"{"base_octave":-1}"#.to_owned())]);
        for (name, (expected, mut node)) in cases {
            node["type"] = name.clone().into();
            let mut registry = DensityRegistry::from_json(&noises, &BTreeMap::new()).unwrap();
            let result = registry.decode_functions(&[&node.to_string()]);
            if expected == "unsupported" {
                assert!(
                    matches!(result, Err(DecodeError::Registry(ref msg)) if msg.contains("unknown density type")),
                    "{name}: {result:?}"
                );
            } else {
                result.unwrap();
                let policy = if registry.graph().can_skip_cache_fills() {
                    "skip"
                } else {
                    "full"
                };
                assert_eq!(policy, expected, "{name}");
            }
        }
    }

    #[test]
    fn unsafe_intermediates_disable_skipping_even_under_a_clamp() {
        for input in [
            r#"{"type":"div","left":1,"right":-0.0}"#,
            r#"{"type":"cube","input":{"type":"cube","input":{"type":"cube","input":100}}}"#,
        ] {
            let mut registry =
                DensityRegistry::from_json(&BTreeMap::new(), &BTreeMap::new()).unwrap();
            registry
                .decode_functions(&[&format!(
                    r#"{{"type":"clamp","input":{input},"min":0,"max":1}}"#
                )])
                .unwrap();
            assert!(!registry.graph().can_skip_cache_fills(), "{input}");
        }
    }
}
