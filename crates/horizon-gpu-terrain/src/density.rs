//! Density functions as shader code: a compiled sampler's graph is walked, and each node becomes the same
//! arithmetic in the body of one of the shaders' functions. The arithmetic itself is in `density.glsl`.
use crate::Error;
use horizon_core::{
    density::{
        BinaryOp, DensitySampler, DensityValue, DistanceMetric, SamplerShape, SplineChild,
        TilingMode, UnaryOp, WorldField,
    },
    geometry::Axis,
    noise::{GradientTable, Noise, NoiseLayer, NoiseStack, PerlinNoise, SmearedPerlinNoise},
};
use horizon_gpu_compute::spirv::{Body, Id};
use std::{
    any::Any,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
};

pub type Sampler = Arc<dyn DensitySampler>;
/// The blocks between two of the density's corners that the shaders can work with: the Overworld's and
/// the Nether's, and the End's.
const CELLS: [[i32; 3]; 2] = [[4, 8, 4], [8, 4, 8]];

/// How a function is sampled: that decides how the CPU rounds, and where a value comes from.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// Of X and Z alone, a column at a time.
    Columns,
    /// At the corners of the cells, with the noises' axes worked out before.
    Lattice,
    /// At every block of a cell, from its corners.
    Blocks,
    /// One value at a time.
    Point,
    /// One value at a time, what only depends on X and Z being there already.
    Step,
}
impl Kind {
    fn single(self) -> bool {
        matches!(self, Self::Point | Self::Step)
    }
}

/// One node of the graph.
#[derive(Clone, Copy)]
enum Node<'a> {
    Sampler(&'a Sampler),
    Constant(f32),
}
/// A node, and whether it is asked for at Y 0.
#[derive(Clone, Copy)]
pub struct Key<'a> {
    node: Node<'a>,
    flat: bool,
}
impl Key<'_> {
    fn id(&self) -> (usize, Option<u32>, bool) {
        match self.node {
            Node::Sampler(sampler) => (Arc::as_ptr(sampler).cast::<()>().addr(), None, self.flat),
            Node::Constant(value) => (0, Some(value.to_bits()), self.flat),
        }
    }
}
type KeyId = (usize, Option<u32>, bool);

/// One Perlin layer of one noise, as the shaders read it.
struct Row {
    scale: [f64; 2],
    fudge: f64,
    amplitude: f32,
    table: u32,
}
/// A layer that the blocks pass samples block by block: its row, and what X, Y and Z are scaled by.
#[derive(Clone, PartialEq)]
pub struct Near {
    noise: (usize, [u64; 2]),
    layer: u32,
    pub scale: [f64; 3],
}

/// The graph of one level, and what the shaders' functions read besides.
#[derive(Default)]
pub struct Graph<'a> {
    shapes: HashMap<usize, Rc<SamplerShape<'a>>>,
    /// Whether a sampler's value is the same at every height, by its address.
    level: HashMap<usize, bool>,
    /// Samplers and noises by what they compute: the level's parts are compiled apart, with copies of what
    /// they share.
    samplers: HashMap<String, &'a Sampler>,
    firsts: HashMap<usize, &'a Sampler>,
    stacks: HashMap<Vec<u8>, &'a Arc<dyn Noise>>,
    rows: Vec<Row>,
    row_ids: HashMap<(usize, [u64; 2], bool), [u32; 2]>,
    noises: HashMap<usize, &'a Arc<dyn Noise>>,
    pub tables: Vec<([f64; 3], [u8; 256])>,
    table_ids: HashMap<usize, u32>,
    spline_nodes: Vec<u32>,
    spline_points: Vec<u32>,
    spline_ids: HashMap<usize, u32>,
    /// What only depends on X and Z, by its place in `columns`.
    pub columns: Vec<Key<'a>>,
    /// What is interpolated, by its place in `lattice`.
    pub lattices: Vec<&'a Sampler>,
    pub near: Vec<Near>,
    /// The cells of the interpolations, which all have to be alike.
    pub cell: Option<[i32; 3]>,
}

fn address<T: ?Sized>(pointer: &Arc<T>) -> usize {
    Arc::as_ptr(pointer).cast::<()>().addr()
}
fn layers(noise: &Arc<dyn Noise>) -> Result<&[NoiseLayer], Error> {
    let any: &dyn Any = noise.as_ref();
    let stack = any.downcast_ref::<NoiseStack>();
    Ok(stack.ok_or("a noise that is not a stack")?.layers())
}
/// A layer's table, and how much of Y it smears.
pub(crate) fn perlin(noise: &dyn Noise) -> Result<(&GradientTable, f64), Error> {
    let any: &dyn Any = noise;
    if let Some(perlin) = any.downcast_ref::<PerlinNoise>() {
        Ok((perlin.table(), 0.0))
    } else if let Some(smeared) = any.downcast_ref::<SmearedPerlinNoise>() {
        Ok((smeared.table(), smeared.fudge_y_scale()))
    } else {
        Err("a noise that is not Perlin's".into())
    }
}
fn bytes(words: impl IntoIterator<Item = u32>) -> Vec<u8> {
    words.into_iter().flat_map(u32::to_le_bytes).collect()
}

impl<'a> Graph<'a> {
    /// What `sampler` computes.
    pub fn shape(&mut self, sampler: &'a Sampler) -> Result<Rc<SamplerShape<'a>>, Error> {
        let id = address(sampler);
        if let Some(shape) = self.shapes.get(&id) {
            return Ok(shape.clone());
        }
        let shape = Rc::new(sampler.shape().ok_or("a density function has no shader")?);
        self.shapes.insert(id, shape.clone());
        Ok(shape)
    }
    /// The sampler inside what only says when and at which height it is sampled.
    pub fn unwrapped(&mut self, sampler: &'a Sampler) -> Result<&'a Sampler, Error> {
        match *self.shape(sampler)? {
            SamplerShape::Slice {
                axes: [None, _, None],
                input,
            }
            | SamplerShape::Cache(input) => self.unwrapped(input),
            _ => self.first(sampler),
        }
    }
    /// The first sampler seen that computes the same as this one in the same way.
    fn first(&mut self, sampler: &'a Sampler) -> Result<&'a Sampler, Error> {
        if let Some(first) = self.firsts.get(&address(sampler)) {
            return Ok(first);
        }
        let shape = self.shape(sampler)?;
        let mut below: Vec<usize> = Vec::new();
        let mut inputs = |graph: &mut Self, inputs: &[&'a Sampler]| -> Result<(), Error> {
            for input in inputs {
                below.push(address(graph.first(input)?));
            }
            Ok(())
        };
        let own = match &*shape {
            SamplerShape::Constant(value) => format!("constant {value:?}"),
            SamplerShape::Gradient {
                axis,
                tiling,
                from,
                to,
                value,
                factor,
            } => format!("gradient {axis:?} {tiling:?} {from} {to} {value:?} {factor:?}"),
            SamplerShape::Noise {
                noise,
                xz_scale,
                y_scale,
            } => {
                let noise = address(self.first_noise(noise)?);
                format!("noise {noise} {xz_scale:?} {y_scale:?}")
            }
            SamplerShape::ShiftedNoise {
                noise,
                xz_scale,
                y_scale,
                shift_x,
                shift_y,
                shift_z,
            } => {
                inputs(self, &[shift_x, shift_z])?;
                if let Some(shift) = shift_y {
                    inputs(self, &[shift])?;
                }
                let noise = address(self.first_noise(noise)?);
                format!("shifted {noise} {xz_scale:?} {y_scale:?}")
            }
            SamplerShape::ShiftB { noise } => {
                format!("shift {}", address(self.first_noise(noise)?))
            }
            SamplerShape::Unary { operation, input } => {
                inputs(self, &[input])?;
                format!("unary {operation:?}")
            }
            SamplerShape::Binary {
                operation,
                left,
                right,
            } => {
                inputs(self, &[left, right])?;
                format!("binary {operation:?}")
            }
            SamplerShape::Choice {
                input,
                min,
                max,
                inside,
                outside,
            } => {
                inputs(self, &[input, inside, outside])?;
                format!("choice {min:?} {max:?}")
            }
            SamplerShape::IntervalSelect {
                input,
                thresholds,
                branches,
            } => {
                inputs(self, &[input])?;
                inputs(self, &branches.iter().collect::<Vec<_>>())?;
                format!("select {thresholds:?}")
            }
            SamplerShape::Lerp {
                alpha,
                first,
                second,
            } => {
                inputs(self, &[alpha])?;
                let mut end = |value: &'a DensityValue| -> Result<String, Error> {
                    Ok(match value {
                        DensityValue::Constant(value) => format!("{value:?}"),
                        DensityValue::Sampler(sampler) => {
                            inputs(self, &[sampler])?;
                            "sampled".into()
                        }
                    })
                };
                format!("lerp {} {}", end(first)?, end(second)?)
            }
            SamplerShape::Slice { axes, input } => {
                inputs(self, &[input])?;
                format!("slice {axes:?}")
            }
            SamplerShape::Cache(input) => {
                inputs(self, &[input])?;
                "cache".into()
            }
            SamplerShape::Interpolated { input, cell_size } => {
                inputs(self, &[input])?;
                format!("interpolated {cell_size:?}")
            }
            SamplerShape::Upscale { input, axes } => {
                inputs(self, &[input])?;
                format!("upscale {axes:?}")
            }
            SamplerShape::WorldField(field) => format!("field {field:?}"),
            SamplerShape::EndIslands(noise) => {
                format!("end islands {:p}", std::ptr::from_ref(*noise))
            }
            SamplerShape::DistanceToPoint { point, metric } => {
                format!("distance {point:?} {metric:?}")
            }
            SamplerShape::BlendDensity(input) => {
                inputs(self, &[input])?;
                "blend".into()
            }
            SamplerShape::Spline {
                root,
                nodes,
                coordinates,
            } => {
                inputs(self, &coordinates.iter().collect::<Vec<_>>())?;
                format!("spline {root:?} {nodes:?}")
            }
            SamplerShape::Surface {
                density,
                upper,
                lower,
                height,
            } => {
                inputs(self, &[density, upper])?;
                format!("surface {lower} {height}")
            }
        };
        let first = *(self.samplers.entry(format!("{own} {below:?}"))).or_insert(sampler);
        self.firsts.insert(address(sampler), first);
        Ok(first)
    }
    /// The first noise seen with the same layers.
    fn first_noise(&mut self, noise: &'a Arc<dyn Noise>) -> Result<&'a Arc<dyn Noise>, Error> {
        let mut key = Vec::new();
        for layer in layers(noise)? {
            let (table, fudge) = perlin(layer.noise.as_ref())?;
            for value in (table.offsets().iter()).chain([&fudge, &layer.frequency]) {
                key.extend(value.to_bits().to_le_bytes());
            }
            key.extend(layer.amplitude.to_bits().to_le_bytes());
            key.extend(table.permutations());
        }
        Ok(self.stacks.entry(key).or_insert(noise))
    }
    fn table(&mut self, id: usize, table: &GradientTable) -> u32 {
        *self.table_ids.entry(id).or_insert_with(|| {
            (self.tables).push((*table.offsets(), *table.permutations()));
            self.tables.len() as u32 - 1
        })
    }
    /// The rows of a noise sampled at `scale` (X and Z, Y) times the coordinate: the first and how many.
    /// `times_four` is what a shift noise does to its amplitudes.
    pub fn rows_of(
        &mut self,
        noise: &'a Arc<dyn Noise>,
        scale: [f64; 2],
        times_four: bool,
    ) -> Result<[u32; 2], Error> {
        let noise = self.first_noise(noise)?;
        let key = (address(noise), scale.map(f64::to_bits), times_four);
        if let Some(rows) = self.row_ids.get(&key) {
            return Ok(*rows);
        }
        let first = self.rows.len() as u32;
        for layer in layers(noise)? {
            let (table, fudge) = perlin(layer.noise.as_ref())?;
            let table = self.table(address(&layer.noise), table);
            self.rows.push(Row {
                scale: scale.map(|scale| scale * layer.frequency),
                fudge,
                amplitude: if times_four { 4.0 } else { 1.0 } * layer.amplitude,
                table,
            });
        }
        let rows = [first, self.rows.len() as u32 - first];
        self.row_ids.insert(key, rows);
        self.noises.insert(key.0, noise);
        Ok(rows)
    }
    pub fn row_count(&self) -> u32 {
        self.rows.len() as u32
    }
    /// The first of a noise's places in `near`, and how many it has.
    fn near(
        &mut self,
        noise: &'a Arc<dyn Noise>,
        scale: [f64; 2],
        at: [f64; 3],
    ) -> Result<[u32; 2], Error> {
        let noise = self.first_noise(noise)?;
        let count = layers(noise)?.len() as u32;
        let layer = |layer| Near {
            noise: (address(noise), scale.map(f64::to_bits)),
            layer,
            scale: at,
        };
        self.noises.insert(address(noise), noise);
        let first = self.near.iter().position(|n| *n == layer(0));
        let first = first.unwrap_or_else(|| {
            self.near.extend((0..count).map(layer));
            self.near.len() - count as usize
        });
        Ok([first as u32, count])
    }
    /// The rows of `near`. They come after the lattice's, which have to be the first.
    pub fn near_rows(&mut self) -> Result<Vec<u32>, Error> {
        (0..self.near.len())
            .map(|k| {
                let Near { noise, layer, .. } = self.near[k];
                let found = self.noises[&noise.0];
                Ok(self.rows_of(found, noise.1.map(f64::from_bits), false)?[0] + layer)
            })
            .collect()
    }
    /// A place of its own in `columns` for what `sampler` gives at Y 0, as the climate's have theirs.
    pub fn own_column(&mut self, sampler: &'a Sampler) -> Result<u32, Error> {
        let key = self.alias(Kind::Columns, sampler, true)?;
        self.columns.push(key);
        Ok(self.columns.len() as u32 - 1)
    }
    /// The place in `columns` of what `sampler` gives at Y 0.
    pub fn column(&mut self, sampler: &'a Sampler) -> Result<u32, Error> {
        let key = self.alias(Kind::Columns, sampler, true)?;
        let found = self.columns.iter().position(|k| k.id() == key.id());
        Ok(found.unwrap_or_else(|| {
            self.columns.push(key);
            self.columns.len() - 1
        }) as u32)
    }

    /// Whether `sampler` gives the same at every height, as the biomes' columns, asked at Y 0, need. A
    /// kind that isn't known to counts as changing with height.
    pub fn independent_of_y(&mut self, sampler: &'a Sampler) -> Result<bool, Error> {
        let id = address(sampler);
        if let Some(known) = self.level.get(&id) {
            return Ok(*known);
        }
        let shape = self.shape(sampler)?;
        let mut inputs: Vec<Node<'a>> = Vec::new();
        let sampled = |samplers: &[&'a Sampler]| -> Vec<Node<'a>> {
            samplers.iter().copied().map(Node::Sampler).collect()
        };
        let own = match &*shape {
            SamplerShape::Constant(_)
            | SamplerShape::EndIslands(_)
            | SamplerShape::ShiftB { .. }
            | SamplerShape::WorldField(WorldField::BlendAlpha | WorldField::BlendOffset) => true,
            SamplerShape::Gradient { axis, .. } => !matches!(axis, Axis::Y),
            SamplerShape::Noise { y_scale, .. } => *y_scale == 0.0,
            SamplerShape::ShiftedNoise {
                y_scale,
                shift_x,
                shift_y,
                shift_z,
                ..
            } => {
                inputs = sampled(&[shift_x, shift_z]);
                inputs.extend(shift_y.map(Node::Sampler));
                *y_scale == 0.0
            }
            SamplerShape::Slice { axes, .. } => axes[1].is_some(),
            SamplerShape::Cache(input)
            | SamplerShape::BlendDensity(input)
            | SamplerShape::Unary { input, .. } => {
                inputs = sampled(&[input]);
                true
            }
            SamplerShape::Binary { left, right, .. } => {
                inputs = sampled(&[left, right]);
                true
            }
            SamplerShape::Choice {
                input,
                inside,
                outside,
                ..
            } => {
                inputs = sampled(&[input, inside, outside]);
                true
            }
            SamplerShape::IntervalSelect {
                input, branches, ..
            } => {
                inputs = sampled(&[input]);
                inputs.extend(branches.iter().map(Node::Sampler));
                true
            }
            SamplerShape::Lerp {
                alpha,
                first,
                second,
            } => {
                inputs = vec![Node::Sampler(alpha), of(first), of(second)];
                true
            }
            SamplerShape::Spline { coordinates, .. } => {
                inputs = coordinates.iter().map(Node::Sampler).collect();
                true
            }
            _ => false,
        };
        let mut level = own;
        for input in inputs {
            if let Node::Sampler(input) = input {
                level = level && self.independent_of_y(input)?;
            }
        }
        self.level.insert(id, level);
        Ok(level)
    }

    fn only_y(&mut self, sampler: &'a Sampler) -> Result<bool, Error> {
        Ok(match *self.shape(sampler)? {
            SamplerShape::Constant(_) => true,
            SamplerShape::Gradient { axis, .. } => matches!(axis, Axis::Y),
            SamplerShape::Unary { input, .. } => self.only_y(input)?,
            SamplerShape::Binary { left, right, .. } => self.only_y(left)? && self.only_y(right)?,
            _ => false,
        })
    }
    /// The node that gives the value of `sampler`, past the wrappers that change nothing.
    fn alias(
        &mut self,
        kind: Kind,
        mut sampler: &'a Sampler,
        mut flat: bool,
    ) -> Result<Key<'a>, Error> {
        loop {
            let node = match &*self.shape(sampler)? {
                SamplerShape::Slice { axes, input } => {
                    if *axes == [Some(0), None, Some(0)] && self.only_y(input)? {
                        Node::Sampler(input)
                    } else if *axes != [None, Some(0), None] {
                        return Err("a slice that is not at Y 0".into());
                    } else if matches!(kind, Kind::Lattice | Kind::Step) && !flat {
                        break;
                    } else {
                        flat = true;
                        Node::Sampler(input)
                    }
                }
                SamplerShape::Cache(input) | SamplerShape::BlendDensity(input) => {
                    Node::Sampler(input)
                }
                // 1 without old chunks to blend with.
                SamplerShape::Lerp { alpha, second, .. }
                    if matches!(
                        *self.shape(alpha)?,
                        SamplerShape::WorldField(WorldField::BlendAlpha)
                    ) =>
                {
                    of(second)
                }
                _ => break,
            };
            match node {
                Node::Sampler(input) => sampler = input,
                Node::Constant(_) => return Ok(Key { node, flat }),
            }
        }
        let node = Node::Sampler(self.first(sampler)?);
        Ok(Key { node, flat })
    }
    fn alias_of(&mut self, kind: Kind, node: Node<'a>, flat: bool) -> Result<Key<'a>, Error> {
        match node {
            Node::Sampler(sampler) => self.alias(kind, sampler, flat),
            Node::Constant(_) => Ok(Key { node, flat }),
        }
    }
    /// What a node always needs, and what each of its branches does.
    fn edges(&mut self, kind: Kind, key: Key<'a>) -> Result<Edges<'a>, Error> {
        let Node::Sampler(sampler) = key.node else {
            return Ok(Edges::default());
        };
        let (mut always, mut branches): (Vec<Node<'a>>, Vec<Node<'a>>) = Default::default();
        let sampled = |samplers: &[&'a Sampler]| -> Vec<Node<'a>> {
            samplers.iter().copied().map(Node::Sampler).collect()
        };
        match &*self.shape(sampler)? {
            SamplerShape::ShiftedNoise {
                shift_x,
                shift_y,
                shift_z,
                ..
            } => {
                always = sampled(&[shift_x, shift_z]);
                always.extend(shift_y.map(Node::Sampler));
            }
            SamplerShape::Unary { input, .. } => always = sampled(&[input]),
            SamplerShape::Binary { left, right, .. } => always = sampled(&[left, right]),
            SamplerShape::Choice {
                input,
                inside,
                outside,
                ..
            } => {
                always = sampled(&[input]);
                branches = sampled(&[inside, outside]);
            }
            SamplerShape::Lerp {
                alpha,
                first,
                second,
            } => {
                always = sampled(&[alpha]);
                branches = vec![of(first), of(second)];
            }
            SamplerShape::IntervalSelect {
                input,
                branches: all,
                ..
            } => {
                always = sampled(&[input]);
                branches = all.iter().map(Node::Sampler).collect();
            }
            SamplerShape::Spline { coordinates, .. } => {
                always = coordinates.iter().map(Node::Sampler).collect();
            }
            _ => {}
        }
        let mut go = |nodes: Vec<Node<'a>>| {
            (nodes.into_iter())
                .map(|node| self.alias_of(kind, node, key.flat))
                .collect::<Result<Vec<_>, Error>>()
        };
        Ok(Edges {
            always: go(always)?,
            branches: go(branches)?,
        })
    }

    /// The place of a spline's tables, how deep its splines nest, or the constant it is.
    fn spline(&mut self, sampler: &'a Sampler) -> Result<Result<(u32, usize), f32>, Error> {
        let shape = self.shape(sampler)?;
        let SamplerShape::Spline {
            root,
            nodes,
            coordinates,
        } = &*shape
        else {
            return Err("not a spline".into());
        };
        let root = match *root {
            SplineChild::Constant(value) => return Ok(Err(value)),
            SplineChild::Node(root) => root,
        };
        fn deep(nodes: &[horizon_core::density::SplineNode], i: usize) -> usize {
            let below = nodes[i].points.iter().map(|(_, child, _)| match child {
                SplineChild::Node(node) => deep(nodes, *node),
                SplineChild::Constant(_) => 0,
            });
            1 + below.max().unwrap_or(0)
        }
        let depth = deep(nodes, root);
        if depth > 4 || coordinates.len() > 4 {
            return Err("a spline of more than four levels or coordinates".into());
        }
        let id = address(sampler);
        let base = match self.spline_ids.get(&id) {
            Some(base) => *base,
            None => {
                let base = self.spline_nodes.len() as u32 / 4;
                for node in nodes {
                    let first = self.spline_points.len() as u32 / 4;
                    let count = node.points.len() as u32;
                    (self.spline_nodes).extend([node.coordinate as u32, first, count, 0]);
                    for (at, child, slope) in &node.points {
                        let (value, child) = match child {
                            SplineChild::Constant(value) => (*value, 0),
                            SplineChild::Node(node) => (0.0, base + *node as u32 + 1),
                        };
                        let point = [at.to_bits(), value.to_bits(), slope.to_bits(), child];
                        self.spline_points.extend(point);
                    }
                }
                self.spline_ids.insert(id, base);
                base
            }
        };
        Ok(Ok((base + root as u32, depth)))
    }

    /// What `rows` has of the noises' settings, without the seed's offsets.
    pub fn settings(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for row in &self.rows {
            for value in row.scale.into_iter().chain([row.fudge]) {
                out.extend(value.to_le_bytes());
            }
            out.extend(row.amplitude.to_bits().to_le_bytes());
            out.extend(row.table.to_le_bytes());
        }
        out
    }
    /// The buffers `rows`, `permutations`, `spline_nodes` and `spline_points`.
    pub fn buffers(&self) -> [Vec<u8>; 4] {
        let mut rows = Vec::new();
        for row in &self.rows {
            let offsets = self.tables[row.table as usize].0;
            for value in (row.scale.into_iter().chain(offsets)).chain([row.fudge]) {
                rows.extend(value.to_le_bytes());
            }
            rows.extend(row.amplitude.to_bits().to_le_bytes());
            rows.extend(row.table.to_le_bytes());
        }
        let permutations = self.tables.iter().flat_map(|(_, table)| {
            (0..256).map(|i| u32::from(table[i]) | u32::from(table[(i + 1) % 256]) << 8)
        });
        [
            rows,
            bytes(permutations),
            bytes(self.spline_nodes.iter().copied()),
            bytes(self.spline_points.iter().copied()),
        ]
    }
}
fn of(value: &DensityValue) -> Node<'_> {
    match value {
        DensityValue::Constant(value) => Node::Constant(*value),
        DensityValue::Sampler(sampler) => Node::Sampler(sampler),
    }
}
#[derive(Default)]
struct Edges<'a> {
    always: Vec<Key<'a>>,
    branches: Vec<Key<'a>>,
}
type Branch = (KeyId, usize);

/// Writes values into one function. A choice, an interpolation and a selection only evaluate the branch
/// they take, but for what is needed elsewhere too.
pub struct Writer<'g, 'a> {
    graph: &'g mut Graph<'a>,
    kind: Kind,
    /// The position, and the same at Y 0.
    p: Id,
    floor: Id,
    /// The column in `columns`, where the function has it.
    column: Option<Id>,
    /// Whether the noises come from `near_axes`.
    near: bool,
    beard: bool,
    /// What only each branch needs.
    inside: HashMap<Branch, HashSet<KeyId>>,
    /// The values known in each open branch, outermost first.
    known: Vec<HashMap<KeyId, Id>>,
}
impl<'g, 'a> Writer<'g, 'a> {
    pub fn new(
        graph: &'g mut Graph<'a>,
        kind: Kind,
        body: &mut Body<'_>,
        p: Id,
        column: Option<Id>,
    ) -> Result<Self, Error> {
        Ok(Self {
            graph,
            kind,
            p,
            floor: body.call("on_the_floor", &[p])?,
            column,
            near: false,
            beard: false,
            inside: HashMap::new(),
            known: vec![HashMap::new()],
        })
    }
    /// For `blocks.comp`, whose noises have their axes worked out before.
    pub fn near(mut self) -> Self {
        self.near = true;
        self
    }
    /// With the structures' shapes.
    pub fn beard(mut self) -> Self {
        self.beard = true;
        self
    }
    pub fn value(&mut self, body: &mut Body<'_>, sampler: &'a Sampler) -> Result<Id, Error> {
        let key = (self.graph).alias(self.kind, sampler, self.kind == Kind::Columns)?;
        Ok(self.values(body, &[key])?[0])
    }
    /// One value for each of `samplers`.
    pub fn all(&mut self, body: &mut Body<'_>, samplers: &[&'a Sampler]) -> Result<Vec<Id>, Error> {
        let keys = (samplers.iter())
            .map(|sampler| self.graph.alias(self.kind, sampler, false))
            .collect::<Result<Vec<_>, Error>>()?;
        self.values(body, &keys)
    }
    /// One value for each of `roots`.
    pub fn values(&mut self, body: &mut Body<'_>, roots: &[Key<'a>]) -> Result<Vec<Id>, Error> {
        let everything = self.reachable(roots, None)?;
        let all: HashSet<KeyId> = everything.iter().map(Key::id).collect();
        for key in everything {
            for branch in 0..self.graph.edges(self.kind, key)?.branches.len() {
                let branch = (key.id(), branch);
                let others = self.reachable(roots, Some(branch))?;
                let others: HashSet<KeyId> = others.iter().map(Key::id).collect();
                (self.inside).insert(branch, all.difference(&others).copied().collect());
            }
        }
        roots.iter().map(|key| self.emit(body, *key)).collect()
    }
    fn reachable(
        &mut self,
        roots: &[Key<'a>],
        without: Option<Branch>,
    ) -> Result<Vec<Key<'a>>, Error> {
        let (mut seen, mut out, mut todo) = (HashSet::new(), Vec::new(), roots.to_vec());
        while let Some(key) = todo.pop() {
            if !seen.insert(key.id()) {
                continue;
            }
            out.push(key);
            let edges = self.graph.edges(self.kind, key)?;
            todo.extend(edges.always);
            for (i, branch) in edges.branches.into_iter().enumerate() {
                if without != Some((key.id(), i)) {
                    todo.push(branch);
                }
            }
        }
        Ok(out)
    }
    /// Evaluates, before a branch is opened, what it needs and others need too.
    fn share(&mut self, body: &mut Body<'_>, key: Key<'a>) -> Result<(), Error> {
        let branches = self.graph.edges(self.kind, key)?.branches;
        for (i, root) in branches.into_iter().enumerate() {
            let inside = self.inside[&(key.id(), i)].clone();
            let (mut seen, mut todo) = (HashSet::new(), vec![root]);
            while let Some(next) = todo.pop() {
                if !seen.insert(next.id()) {
                    continue;
                }
                if inside.contains(&next.id()) {
                    let edges = self.graph.edges(self.kind, next)?;
                    todo.extend(edges.always);
                    todo.extend(edges.branches);
                } else {
                    self.emit(body, next)?;
                }
            }
        }
        Ok(())
    }
    /// A branch's value, inside of it.
    fn branch(&mut self, body: &mut Body<'_>, node: Node<'a>, flat: bool) -> Result<Id, Error> {
        self.known.push(HashMap::new());
        let key = self.graph.alias_of(self.kind, node, flat)?;
        let value = self.emit(body, key);
        self.known.pop();
        value
    }
    fn emit(&mut self, body: &mut Body<'_>, key: Key<'a>) -> Result<Id, Error> {
        if let Some(value) = self.known.iter().find_map(|known| known.get(&key.id())) {
            return Ok(*value);
        }
        let value = match key.node {
            Node::Constant(value) => body.float(value),
            Node::Sampler(sampler) => self.write(body, key, sampler)?,
        };
        let known = self.known.last_mut().expect("the function's own");
        known.insert(key.id(), value);
        Ok(value)
    }
    fn write(
        &mut self,
        body: &mut Body<'_>,
        key: Key<'a>,
        sampler: &'a Sampler,
    ) -> Result<Id, Error> {
        let flat = key.flat;
        let shape = self.graph.shape(sampler)?;
        macro_rules! go {
            ($node:expr) => {{
                let key = self.graph.alias(self.kind, $node, flat)?;
                self.emit(body, key)?
            }};
        }
        // `surface.comp` gives a height alone: what differs along X and Z has to come from `columns`.
        let across = match &*shape {
            SamplerShape::Gradient { axis, .. } => !matches!(axis, Axis::Y),
            SamplerShape::Noise { xz_scale, .. } | SamplerShape::ShiftedNoise { xz_scale, .. } => {
                *xz_scale != 0.0
            }
            SamplerShape::ShiftB { .. } | SamplerShape::DistanceToPoint { .. } => true,
            _ => false,
        };
        if across && self.kind == Kind::Step {
            return Err("a surface search that reads X or Z".into());
        }
        let p = if flat { self.floor } else { self.p };
        Ok(match &*shape {
            SamplerShape::Constant(value) => body.float(*value),
            SamplerShape::WorldField(field) => match field {
                WorldField::BlendAlpha => body.float(1.0),
                WorldField::Beardifier if self.beard => body.call("beard", &[self.p])?,
                WorldField::BlendOffset | WorldField::Beardifier => body.float(0.0),
            },
            SamplerShape::Slice { input, .. } => {
                let column = self.column.ok_or("a column's value outside of a column")?;
                let k = body.uint(self.graph.column(input)?);
                body.call("column_value", &[column, k])?
            }
            SamplerShape::Interpolated { input, cell_size } => {
                let cell = *self.graph.cell.get_or_insert(*cell_size);
                if *cell_size != cell || !CELLS.contains(&cell) || self.kind != Kind::Blocks {
                    return Err("an interpolation that is not the density's".into());
                }
                let input = self.graph.first(input)?;
                let same = |l: &&Sampler| address(l) == address(input);
                let place = self.graph.lattices.iter().position(same);
                let place = place.unwrap_or_else(|| {
                    self.graph.lattices.push(input);
                    self.graph.lattices.len() - 1
                });
                let k = body.uint(place as u32);
                body.call("interpolate", &[k])?
            }
            SamplerShape::Gradient {
                axis,
                tiling,
                from,
                to,
                value,
                factor,
            } => {
                if !matches!(tiling, TilingMode::ClampToEdge) {
                    return Err("a gradient that repeats".into());
                }
                let axis = body.uint(match axis {
                    Axis::X => 0,
                    Axis::Y => 1,
                    Axis::Z => 2,
                });
                let at = body.call("axis_of", &[p, axis])?;
                let whole = [*from.min(to), *from.max(to), *from].map(|v| body.int(v));
                let [value, factor] = [*value, *factor].map(|v| body.float(v));
                let arguments = [at, whole[0], whole[1], whole[2], value, factor];
                body.call("gradient", &arguments)?
            }
            SamplerShape::Noise {
                noise,
                xz_scale,
                y_scale,
            } => {
                let scale = [*xz_scale, *y_scale];
                if self.near {
                    if flat {
                        return Err("a flat noise at every block".into());
                    }
                    // One value: the coordinate is scaled first, and then for each layer.
                    let [first, count] = if self.kind.single() {
                        (self.graph).near(noise, [1.0; 2], [scale[0], scale[1], scale[0]])?
                    } else {
                        self.graph.near(noise, scale, [1.0; 3])?
                    }
                    .map(|v| body.uint(v));
                    body.call("stack_near", &[first, count])?
                } else if self.kind.single() {
                    let rows = self.graph.rows_of(noise, [1.0; 2], false)?;
                    let [first, count] = rows.map(|v| body.uint(v));
                    let [xz, y] = scale.map(|v| body.double(v));
                    body.call("scaled_noise", &[first, count, p, xz, y])?
                } else {
                    let rows = self.graph.rows_of(noise, scale, false)?;
                    let [first, count] = rows.map(|v| body.uint(v));
                    if self.kind != Kind::Lattice {
                        body.call("noise", &[first, count, p])?
                    } else if flat {
                        return Err("a flat noise at the corners".into());
                    } else {
                        body.call("stack", &[first, count])?
                    }
                }
            }
            _ if self.near
                && matches!(
                    *shape,
                    SamplerShape::ShiftB { .. } | SamplerShape::ShiftedNoise { .. }
                ) =>
            {
                return Err("a shifted noise at every block".into());
            }
            SamplerShape::ShiftB { noise } => {
                let single = self.kind.single();
                let scale = if single { [1.0; 2] } else { [0.25; 2] };
                let rows = self.graph.rows_of(noise, scale, !single)?;
                let [first, count] = rows.map(|v| body.uint(v));
                let name = if single {
                    "scaled_turned_noise"
                } else {
                    "turned_noise"
                };
                body.call(name, &[first, count, p])?
            }
            SamplerShape::ShiftedNoise {
                noise,
                xz_scale,
                y_scale,
                shift_x,
                shift_y,
                shift_z,
            } => {
                let (x, z) = (go!(shift_x), go!(shift_z));
                let y = match shift_y {
                    Some(shift) => go!(shift),
                    None => body.float(0.0),
                };
                let rows = self.graph.rows_of(noise, [1.0; 2], false)?;
                let [first, count] = rows.map(|v| body.uint(v));
                let [xz, up] = [*xz_scale, *y_scale].map(|v| body.double(v));
                body.call("shifted_noise", &[first, count, p, xz, up, x, y, z])?
            }
            SamplerShape::Unary { operation, input } => {
                let v = go!(input);
                self.unary(body, *operation, v)?
            }
            SamplerShape::Binary {
                operation,
                left,
                right,
            } => {
                let (a, b) = (go!(left), go!(right));
                let [low, high] = self.bounds();
                match operation {
                    BinaryOp::Add => body.add(a, b),
                    BinaryOp::Subtract => body.subtract(a, b),
                    BinaryOp::Multiply => body.multiply(a, b),
                    BinaryOp::Divide => body.call("divide", &[a, b])?,
                    BinaryOp::Minimum { .. } => body.call(low, &[a, b])?,
                    BinaryOp::Maximum { .. } => body.call(high, &[a, b])?,
                }
            }
            SamplerShape::Spline { coordinates, .. } => match self.graph.spline(sampler)? {
                Err(constant) => body.float(constant),
                Ok((root, depth)) => {
                    let mut parts = [body.float(0.0); 4];
                    for (part, coordinate) in parts.iter_mut().zip(*coordinates) {
                        *part = go!(coordinate);
                    }
                    let name = ["spline0", "spline1", "spline2", "spline3"][depth - 1];
                    let (root, parts) = (body.uint(root), body.vec4(parts));
                    body.call(name, &[root, parts])?
                }
            },
            SamplerShape::Choice {
                input,
                min,
                max,
                inside,
                outside,
            } => {
                let v = go!(input);
                self.share(body, key)?;
                let [low, high] = [*min, *max].map(|v| body.float(v));
                let within = body.call("inside", &[v, low, high])?;
                let mut choice = body.choose(within);
                let yes = self.branch(body, Node::Sampler(inside), flat)?;
                body.otherwise(&mut choice, yes);
                let no = self.branch(body, Node::Sampler(outside), flat)?;
                body.end(choice, no)
            }
            SamplerShape::IntervalSelect {
                input,
                thresholds,
                branches,
            } => {
                let v = go!(input);
                self.share(body, key)?;
                let Some((last, others)) = branches.split_last() else {
                    return Err("a selection of nothing".into());
                };
                let mut open = Vec::new();
                for (threshold, branch) in thresholds.iter().zip(others) {
                    let threshold = body.float(*threshold);
                    let below = body.call("less", &[v, threshold])?;
                    let mut choice = body.choose(below);
                    let value = self.branch(body, Node::Sampler(branch), flat)?;
                    body.otherwise(&mut choice, value);
                    open.push(choice);
                }
                let last = self.branch(body, Node::Sampler(last), flat)?;
                open.into_iter()
                    .rev()
                    .fold(last, |value, choice| body.end(choice, value))
            }
            SamplerShape::Lerp {
                alpha,
                first,
                second,
            } => {
                let t = go!(alpha);
                self.share(body, key)?;
                let mut sides = [t; 2];
                for (side, (value, unneeded)) in
                    sides.iter_mut().zip([(*first, 1.0), (*second, 0.0)])
                {
                    let unneeded = body.float(unneeded);
                    let skipped = body.call("equal", &[t, unneeded])?;
                    let mut choice = body.choose(skipped);
                    let nothing = body.float(0.0);
                    body.otherwise(&mut choice, nothing);
                    let value = self.branch(body, of(value), flat)?;
                    *side = body.end(choice, value);
                }
                body.call("blend", &[t, sides[0], sides[1]])?
            }
            SamplerShape::EndIslands(noise) => {
                // Of X and Z alone, and costly: the cells' corners read it from their column's.
                if matches!(self.kind, Kind::Lattice | Kind::Step) {
                    let column = self.column.ok_or("a column's value outside of a column")?;
                    let k = body.uint(self.graph.column(sampler)?);
                    body.call("column_value", &[column, k])?
                } else if self.kind == Kind::Columns {
                    let id = std::ptr::from_ref(*noise).addr();
                    let table = self.graph.table(id, noise.table());
                    let table = body.uint(table);
                    body.call("end_islands", &[p, table])?
                } else {
                    return Err("the End's islands at every block".into());
                }
            }
            SamplerShape::DistanceToPoint { point, metric } => {
                if *metric != DistanceMetric::Euclidean {
                    return Err("a distance that is not Euclid's".into());
                }
                let [x, y, z] = point.map(|v| body.int(v));
                body.call("distance_to", &[p, x, y, z])?
            }
            SamplerShape::Cache(_)
            | SamplerShape::BlendDensity(_)
            | SamplerShape::Upscale { .. }
            | SamplerShape::Surface { .. } => {
                return Err("a density function has no shader here".into());
            }
        })
    }
    /// The smaller and the larger of two, as the CPU's loops and its single values have them.
    fn bounds(&self) -> [&'static str; 2] {
        if self.kind.single() {
            ["java_min", "java_max"]
        } else {
            ["bulk_min", "bulk_max"]
        }
    }
    fn unary(&mut self, body: &mut Body<'_>, operation: UnaryOp, v: Id) -> Result<Id, Error> {
        let [low, high] = self.bounds();
        let mut with = |name: &str, more: &[f32]| {
            let mut arguments = vec![v];
            arguments.extend(more.iter().map(|v| body.float(*v)));
            body.call(name, &arguments)
        };
        Ok(match operation {
            UnaryOp::Abs => with("absolute", &[])?,
            UnaryOp::Negate => with("negate", &[])?,
            UnaryOp::Squeeze => with("squeeze", &[])?,
            UnaryOp::Sqrt => with("root_of", &[])?,
            UnaryOp::LeakyRelu(below) => with("leaky", &[below])?,
            UnaryOp::Minimum(bound) => with(low, &[bound])?,
            UnaryOp::Maximum(bound) => with(high, &[bound])?,
            UnaryOp::Clamp { min, max } => with("java_clamp", &[min, max])?,
            UnaryOp::ConstantRangeChoice {
                min_inclusive,
                max_exclusive,
                inside,
                outside,
            } => with("choice", &[min_inclusive, max_exclusive, inside, outside])?,
            UnaryOp::Square => body.multiply(v, v),
            UnaryOp::Cube => {
                let square = body.multiply(v, v);
                body.multiply(square, v)
            }
            UnaryOp::Add(more) => {
                let more = body.float(more);
                body.add(v, more)
            }
            UnaryOp::SubtractFrom(whole) => {
                let whole = body.float(whole);
                body.subtract(whole, v)
            }
            UnaryOp::Multiply(factor) => {
                let factor = body.float(factor);
                body.multiply(v, factor)
            }
            UnaryOp::Reciprocal | UnaryOp::DivideInto(_) => {
                let whole = match operation {
                    UnaryOp::DivideInto(whole) => whole,
                    _ => 1.0,
                };
                let whole = body.float(whole);
                body.call("divide", &[whole, v])?
            }
            UnaryOp::Log | UnaryOp::PowerBase(_) | UnaryOp::PowerExponent(_) | UnaryOp::Sign => {
                return Err("a logarithm, power or sign".into());
            }
        })
    }
}
