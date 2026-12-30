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
mod tests;

#[cfg(test)]
mod cache_tests;
