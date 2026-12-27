//! Vanilla 26.3 `minecraft:tree` and `minecraft:fallen_tree` features: trunk,
//! foliage and root placers, decorators, minimum-size clipping and the native
//! leaf-distance pass. Native HashSet iteration order is reproduced wherever it
//! feeds random draws. Neighbor shape updates at the tree's outer faces are
//! delegated to `PlacementContext::update_shape_at_face`.
mod decorator;
mod fallen;
mod foliage;
mod trunk;
use super::{
    DecodeError, Object,
    block_feature::FeatureBlockBindings,
    density::identifier,
    feature::{FeatureError, FeatureWorld},
    feature_graph::{FeatureDefinition, FeatureExecutionError},
    int_range, number_text, optional,
    placement::PlacementContext,
    required,
    state_provider::BlockStateProvider,
    tree_blocks::{self as tb, PosSet, TreeBlocks},
    value_provider::IntProvider,
};
use crate::registry::{BlockStateId, StateSet};
use decorator::TreeDecorator;
pub(crate) use decorator::{GROUND_FEATURE_KEY, beehive_occupants};
pub use fallen::FallenTreeFeature;
use foliage::{FoliageAttachment, FoliagePlacer};
use horizon_core::{geometry::Direction, random::RandomSource};
use serde_json::value::RawValue;
use std::sync::Arc;
use trunk::TrunkPlacer;

pub(crate) type TreeResult<T, E> = Result<T, FeatureExecutionError<E>>;
/// Places a nested configured feature (the pale-moss ground patch).
pub(crate) type NestedPlacer<'a, W, R> = dyn FnMut(
        &FeatureDefinition,
        &mut W,
        &mut R,
        [i32; 3],
    ) -> TreeResult<bool, <W as FeatureWorld>::Error>
    + 'a;

pub(crate) fn world_error<E>(error: E) -> FeatureExecutionError<E> {
    FeatureExecutionError::Basic(FeatureError::World(error))
}
pub(crate) fn read<W: FeatureWorld>(
    world: &mut W,
    position: [i32; 3],
) -> TreeResult<BlockStateId, W::Error> {
    world.block(position).map_err(world_error)
}
pub(crate) fn write<W: FeatureWorld>(
    world: &mut W,
    position: [i32; 3],
    state: BlockStateId,
    flags: i32,
) -> TreeResult<bool, W::Error> {
    world.set_block(position, state, flags).map_err(world_error)
}
pub(crate) fn sample_state<W: FeatureWorld + PlacementContext>(
    provider: &BlockStateProvider,
    world: &mut W,
    random: &mut impl RandomSource,
    position: [i32; 3],
) -> TreeResult<BlockStateId, W::Error> {
    provider
        .get_state(world, random, position)
        .map_err(FeatureExecutionError::Provider)
}
pub(crate) fn sample_optional<W: FeatureWorld + PlacementContext>(
    provider: &BlockStateProvider,
    world: &mut W,
    random: &mut impl RandomSource,
    position: [i32; 3],
) -> TreeResult<Option<BlockStateId>, W::Error> {
    provider
        .get_optional_state(world, random, position)
        .map_err(FeatureExecutionError::Provider)
}

/// Decoding context shared by every tree component.
pub(crate) struct TreeDecoder<'a, 'r> {
    pub bindings: &'a FeatureBlockBindings<'r>,
    pub depth: usize,
    pub remaining: &'a mut usize,
}
impl TreeDecoder<'_, '_> {
    pub fn provider(&mut self, raw: &RawValue) -> Result<BlockStateProvider, DecodeError> {
        let (providers, catalog, _) = self
            .bindings
            .simple_blocks
            .as_ref()
            .ok_or(DecodeError::Field("tree provider bindings"))?;
        catalog.provider_with_budget(raw.get(), providers, self.depth + 1, self.remaining)
    }
    pub fn int_provider(
        &mut self,
        raw: &RawValue,
        low: i32,
        high: i32,
    ) -> Result<IntProvider, DecodeError> {
        let value = IntProvider::decode(raw, self.depth + 1, self.remaining)?;
        let [min, max] = value.bounds();
        if min < low || max > high {
            return Err(DecodeError::Field("tree integer provider bounds"));
        }
        Ok(value)
    }
    pub fn block_set(&self, raw: &RawValue) -> Result<Arc<StateSet>, DecodeError> {
        super::block_predicate::PredicateBlockResolver::predicate_block_set(
            self.bindings,
            raw.get(),
        )
    }
}
pub(crate) fn unit_float(raw: &RawValue, name: &'static str) -> Result<f32, DecodeError> {
    let value: f32 = number_text(raw)?
        .parse()
        .map_err(|_| DecodeError::Field(name))?;
    if !(0.0..=1.0).contains(&value) {
        return Err(DecodeError::Field(name));
    }
    Ok(value)
}
pub(crate) fn kind(object: &Object) -> Result<String, DecodeError> {
    identifier(&serde_json::from_str::<String>(
        required(object, "type")?.get(),
    )?)
}
fn optional_int(
    object: &Object,
    name: &'static str,
    default: i32,
    low: i32,
    high: i32,
) -> Result<i32, DecodeError> {
    optional(object, name)
        .map(|raw| int_range(raw, name, low, high))
        .transpose()
        .map(|v| v.unwrap_or(default))
}

#[derive(Clone, Debug)]
enum FeatureSize {
    TwoLayers {
        limit: i32,
        lower: i32,
        upper: i32,
    },
    ThreeLayers {
        limit: i32,
        upper_limit: i32,
        lower: i32,
        middle: i32,
        upper: i32,
    },
}
impl FeatureSize {
    fn decode(raw: &RawValue) -> Result<(Self, Option<i32>), DecodeError> {
        let object: Object = serde_json::from_str(raw.get())?;
        let clipped = optional(&object, "min_clipped_height")
            .map(|raw| int_range(raw, "min_clipped_height", 0, 80))
            .transpose()?;
        let size = match kind(&object)?.as_str() {
            "minecraft:two_layers_feature_size" => Self::TwoLayers {
                limit: optional_int(&object, "limit", 1, 0, 81)?,
                lower: optional_int(&object, "lower_size", 0, 0, 16)?,
                upper: optional_int(&object, "upper_size", 1, 0, 16)?,
            },
            "minecraft:three_layers_feature_size" => Self::ThreeLayers {
                limit: optional_int(&object, "limit", 1, 0, 80)?,
                upper_limit: optional_int(&object, "upper_limit", 1, 0, 80)?,
                lower: optional_int(&object, "lower_size", 0, 0, 16)?,
                middle: optional_int(&object, "middle_size", 1, 0, 16)?,
                upper: optional_int(&object, "upper_size", 1, 0, 16)?,
            },
            _ => return Err(DecodeError::Field("feature size type")),
        };
        Ok((size, clipped))
    }
    fn size_at_height(&self, tree_height: i32, yo: i32) -> i32 {
        match *self {
            Self::TwoLayers {
                limit,
                lower,
                upper,
            } => {
                if yo < limit {
                    lower
                } else {
                    upper
                }
            }
            Self::ThreeLayers {
                limit,
                upper_limit,
                lower,
                middle,
                upper,
            } => {
                if yo < limit {
                    lower
                } else if yo >= tree_height.wrapping_sub(upper_limit) {
                    upper
                } else {
                    middle
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
struct MangroveRoots {
    can_grow_through: Arc<StateSet>,
    muddy_roots_in: Arc<StateSet>,
    muddy_roots_provider: BlockStateProvider,
    max_root_width: i32,
    max_root_length: i32,
    random_skew_chance: f32,
}
#[derive(Clone, Debug)]
struct RootPlacer {
    trunk_offset_y: IntProvider,
    root_provider: BlockStateProvider,
    above: Option<(BlockStateProvider, f32)>,
    mangrove: MangroveRoots,
}
impl RootPlacer {
    fn decode(raw: &RawValue, decoder: &mut TreeDecoder<'_, '_>) -> Result<Self, DecodeError> {
        let object: Object = serde_json::from_str(raw.get())?;
        if kind(&object)? != "minecraft:mangrove_root_placer" {
            return Err(DecodeError::Field("root placer type"));
        }
        let trunk_offset_y = IntProvider::decode(
            required(&object, "trunk_offset_y")?,
            decoder.depth + 1,
            decoder.remaining,
        )?;
        let root_provider = decoder.provider(required(&object, "root_provider")?)?;
        let above = optional(&object, "above_root_placement")
            .map(|raw| -> Result<_, DecodeError> {
                let above: Object = serde_json::from_str(raw.get())?;
                Ok((
                    decoder.provider(required(&above, "above_root_provider")?)?,
                    unit_float(
                        required(&above, "above_root_placement_chance")?,
                        "above_root_placement_chance",
                    )?,
                ))
            })
            .transpose()?;
        let placement: Object =
            serde_json::from_str(required(&object, "mangrove_root_placement")?.get())?;
        let mangrove = MangroveRoots {
            can_grow_through: decoder.block_set(required(&placement, "can_grow_through")?)?,
            muddy_roots_in: decoder.block_set(required(&placement, "muddy_roots_in")?)?,
            muddy_roots_provider: decoder
                .provider(required(&placement, "muddy_roots_provider")?)?,
            max_root_width: int_range(
                required(&placement, "max_root_width")?,
                "max_root_width",
                1,
                12,
            )?,
            max_root_length: int_range(
                required(&placement, "max_root_length")?,
                "max_root_length",
                1,
                64,
            )?,
            random_skew_chance: unit_float(
                required(&placement, "random_skew_chance")?,
                "random_skew_chance",
            )?,
        };
        Ok(Self {
            trunk_offset_y,
            root_provider,
            above,
            mangrove,
        })
    }
    fn can_place_root<W: FeatureWorld, R>(
        &self,
        run: &mut Run<'_, W, R>,
        tree: &TreeFeature,
        position: [i32; 3],
    ) -> TreeResult<bool, W::Error> {
        let state = read(run.world, position)?;
        Ok(tree.blocks.valid_tree_pos(state) || self.mangrove.can_grow_through.contains(&state))
    }
    fn waterlogged<W: FeatureWorld>(
        tree: &TreeFeature,
        world: &mut W,
        position: [i32; 3],
        state: BlockStateId,
    ) -> TreeResult<BlockStateId, W::Error> {
        if tree.blocks.has(state, tb::WATERLOGGABLE) {
            let here = read(world, position)?;
            Ok(tree
                .blocks
                .waterlogged(state, tree.blocks.has(here, tb::WATER_FLUID)))
        } else {
            Ok(state)
        }
    }
    fn place_root<W: FeatureWorld + PlacementContext, R: RandomSource>(
        &self,
        run: &mut Run<'_, W, R>,
        tree: &TreeFeature,
        position: [i32; 3],
    ) -> TreeResult<(), W::Error> {
        let here = read(run.world, position)?;
        if self.mangrove.muddy_roots_in.contains(&here) {
            let state = sample_state(
                &self.mangrove.muddy_roots_provider,
                run.world,
                run.random,
                position,
            )?;
            let state = Self::waterlogged(tree, run.world, position, state)?;
            return run.set(Layer::Root, position, state);
        }
        if !self.can_place_root(run, tree, position)? {
            return Ok(());
        }
        let state = sample_state(&self.root_provider, run.world, run.random, position)?;
        let state = Self::waterlogged(tree, run.world, position, state)?;
        run.set(Layer::Root, position, state)?;
        if let Some((provider, chance)) = &self.above {
            let above = tb::offset(position, 0, 1, 0);
            if run.random.next_float() < *chance && tree.blocks.is_air(read(run.world, above)?) {
                let state = sample_state(provider, run.world, run.random, above)?;
                let state = Self::waterlogged(tree, run.world, above, state)?;
                run.set(Layer::Root, above, state)?;
            }
        }
        Ok(())
    }
    fn place_roots<W: FeatureWorld + PlacementContext, R: RandomSource>(
        &self,
        run: &mut Run<'_, W, R>,
        tree: &TreeFeature,
        origin: [i32; 3],
        trunk_origin: [i32; 3],
    ) -> TreeResult<bool, W::Error> {
        let mut column = origin;
        while column[1] < trunk_origin[1] {
            if !self.can_place_root(run, tree, column)? {
                return Ok(false);
            }
            column[1] = column[1].wrapping_add(1);
        }
        let mut roots = vec![tb::offset(trunk_origin, 0, -1, 0)];
        for direction in tb::HORIZONTAL {
            let start = tb::relative(trunk_origin, direction, 1);
            let mut positions = Vec::new();
            if !self.simulate(run, tree, start, direction, trunk_origin, &mut positions, 0)? {
                return Ok(false);
            }
            roots.extend(positions);
            roots.push(start);
        }
        for root in roots {
            self.place_root(run, tree, root)?;
        }
        Ok(true)
    }
    fn simulate<W: FeatureWorld, R: RandomSource>(
        &self,
        run: &mut Run<'_, W, R>,
        tree: &TreeFeature,
        position: [i32; 3],
        direction: Direction,
        origin: [i32; 3],
        positions: &mut Vec<[i32; 3]>,
        layer: i32,
    ) -> TreeResult<bool, W::Error> {
        let max = self.mangrove.max_root_length;
        if layer == max || positions.len() as i64 > i64::from(max) {
            return Ok(false);
        }
        for next in self.potential(run.random, position, direction, origin)? {
            if self.can_place_root(run, tree, next)? {
                positions.push(next);
                if !self.simulate(run, tree, next, direction, origin, positions, layer + 1)? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
    #[allow(clippy::if_same_then_else)] // Native branch order controls random draws.
    fn potential<E>(
        &self,
        random: &mut impl RandomSource,
        position: [i32; 3],
        direction: Direction,
        origin: [i32; 3],
    ) -> TreeResult<Vec<[i32; 3]>, E> {
        let below = tb::offset(position, 0, -1, 0);
        let next_to = tb::relative(position, direction, 1);
        let width = tb::dist_manhattan(position, origin);
        let max = self.mangrove.max_root_width;
        let skew = self.mangrove.random_skew_chance;
        Ok(if width > max - 3 && width <= max {
            if random.next_float() < skew {
                vec![below, tb::offset(next_to, 0, -1, 0)]
            } else {
                vec![below]
            }
        } else if width > max {
            vec![below]
        } else if random.next_float() < skew {
            vec![below]
        } else if random.next_boolean() {
            vec![next_to]
        } else {
            vec![below]
        })
    }
}

#[derive(Clone, Debug)]
pub struct TreeFeature {
    trunk_provider: BlockStateProvider,
    trunk_placer: TrunkPlacer,
    foliage_provider: BlockStateProvider,
    foliage_placer: FoliagePlacer,
    root_placer: Option<RootPlacer>,
    minimum_size: FeatureSize,
    min_clipped_height: Option<i32>,
    decorators: Vec<TreeDecorator>,
    ignore_vines: bool,
    below_trunk_provider: BlockStateProvider,
    blocks: Arc<TreeBlocks>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layer {
    Root,
    Trunk,
    Foliage,
    Decoration,
}
#[derive(Default)]
pub(crate) struct Sets {
    roots: PosSet,
    trunks: PosSet,
    foliage: PosSet,
    decorations: PosSet,
}
pub(crate) struct Run<'a, W, R> {
    pub world: &'a mut W,
    pub random: &'a mut R,
    sets: Sets,
    /// Fallen trees write decorations without recording them.
    track: bool,
}
impl<W: FeatureWorld, R> Run<'_, W, R> {
    pub(crate) fn set(
        &mut self,
        layer: Layer,
        position: [i32; 3],
        state: BlockStateId,
    ) -> TreeResult<(), W::Error> {
        if self.track {
            match layer {
                Layer::Root => self.sets.roots.insert(position),
                Layer::Trunk => self.sets.trunks.insert(position),
                Layer::Foliage => self.sets.foliage.insert(position),
                Layer::Decoration => self.sets.decorations.insert(position),
            };
        }
        write(self.world, position, state, 19)?;
        Ok(())
    }
    pub(crate) fn foliage_contains(&self, position: [i32; 3]) -> bool {
        self.sets.foliage.contains(position)
    }
}

impl TreeFeature {
    pub(crate) fn decode(
        json: &str,
        bindings: &FeatureBlockBindings<'_>,
        depth: usize,
        remaining: &mut usize,
        nested: &decorator::NestedDecoder<'_>,
    ) -> Result<Self, DecodeError> {
        let object: Object = serde_json::from_str(json)?;
        if kind(&object)? != "minecraft:tree" {
            return Err(DecodeError::Field("tree feature type"));
        }
        let blocks = bindings.tree_blocks()?;
        let mut decoder = TreeDecoder {
            bindings,
            depth,
            remaining,
        };
        let trunk_provider = decoder.provider(required(&object, "trunk_provider")?)?;
        let trunk_placer = TrunkPlacer::decode(required(&object, "trunk_placer")?, &mut decoder)?;
        let foliage_provider = decoder.provider(required(&object, "foliage_provider")?)?;
        let foliage_placer =
            FoliagePlacer::decode(required(&object, "foliage_placer")?, &mut decoder)?;
        let root_placer = optional(&object, "root_placer")
            .map(|raw| RootPlacer::decode(raw, &mut decoder))
            .transpose()?;
        let (minimum_size, min_clipped_height) =
            FeatureSize::decode(required(&object, "minimum_size")?)?;
        let decorators = TreeDecorator::decode_list(
            required(&object, "decorators")?,
            &mut decoder,
            optional(&object, decorator::GROUND_FEATURE_KEY),
            nested,
        )?;
        let ignore_vines = optional(&object, "ignore_vines")
            .map(|raw| serde_json::from_str::<bool>(raw.get()))
            .transpose()?
            .unwrap_or(false);
        let below_trunk_provider = decoder.provider(required(&object, "below_trunk_provider")?)?;
        Ok(Self {
            trunk_provider,
            trunk_placer,
            foliage_provider,
            foliage_placer,
            root_placer,
            minimum_size,
            min_clipped_height,
            decorators,
            ignore_vines,
            below_trunk_provider,
            blocks,
        })
    }

    /// The tree, its Part lookups reading the tables published when it started.
    pub(crate) fn place<W: FeatureWorld + PlacementContext, R: RandomSource>(
        &self,
        world: &mut W,
        random: &mut R,
        origin: [i32; 3],
        nested: &mut NestedPlacer<'_, W, R>,
    ) -> TreeResult<bool, W::Error> {
        crate::native_worldgen_hooks::feature(|| self.place_tree(world, random, origin, nested))
    }

    fn place_tree<W: FeatureWorld + PlacementContext, R: RandomSource>(
        &self,
        world: &mut W,
        random: &mut R,
        origin: [i32; 3],
        nested: &mut NestedPlacer<'_, W, R>,
    ) -> TreeResult<bool, W::Error> {
        let mut run = Run {
            world,
            random,
            sets: Sets::default(),
            track: true,
        };
        let result = self.do_place(&mut run, origin)?;
        if !result || (run.sets.trunks.is_empty() && run.sets.foliage.is_empty()) {
            return Ok(false);
        }
        if !self.decorators.is_empty() {
            let lists = decorator::Lists::new(
                run.sets.trunks.to_vec(),
                run.sets.foliage.to_vec(),
                run.sets.roots.to_vec(),
            );
            for decorator in &self.decorators {
                decorator.place(&mut run, &self.blocks, &lists, nested)?;
            }
        }
        let mut bounds: Option<([i32; 3], [i32; 3])> = None;
        for set in [
            &run.sets.roots,
            &run.sets.trunks,
            &run.sets.foliage,
            &run.sets.decorations,
        ] {
            for p in set.iter() {
                bounds = Some(match bounds {
                    None => (p, p),
                    Some((lo, hi)) => (
                        std::array::from_fn(|i| lo[i].min(p[i])),
                        std::array::from_fn(|i| hi[i].max(p[i])),
                    ),
                });
            }
        }
        let Some((low, high)) = bounds else {
            return Ok(false);
        };
        let shape = update_leaves(&mut run, &self.blocks, low, high)?;
        update_shape_at_edge(run.world, &shape, low, 3)?;
        Ok(true)
    }

    fn do_place<W: FeatureWorld + PlacementContext, R: RandomSource>(
        &self,
        run: &mut Run<'_, W, R>,
        origin: [i32; 3],
    ) -> TreeResult<bool, W::Error> {
        let tree_height = self.trunk_placer.tree_height(run.random)?;
        let foliage_height = self
            .foliage_placer
            .foliage_height(run.random, tree_height)?;
        let trunk_height = tree_height.wrapping_sub(foliage_height);
        let leaf_radius = self
            .foliage_placer
            .foliage_radius(run.random, trunk_height)?;
        let trunk_origin = match &self.root_placer {
            Some(root) => tb::offset(origin, 0, root.trunk_offset_y.sample(run.random)?, 0),
            None => origin,
        };
        let min_y = origin[1].min(trunk_origin[1]);
        let max_y = origin[1]
            .max(trunk_origin[1])
            .wrapping_add(tree_height)
            .wrapping_add(1);
        let world_min = run.world.min_y().map_err(FeatureExecutionError::Query)?;
        let world_max = run.world.max_y().map_err(FeatureExecutionError::Query)?;
        if min_y < world_min.wrapping_add(1) || max_y > world_max.wrapping_add(1) {
            return Ok(false);
        }
        let clipped = self.max_free_tree_height(run, tree_height, trunk_origin)?;
        if clipped < tree_height && self.min_clipped_height.is_none_or(|min| clipped < min) {
            return Ok(false);
        }
        if let Some(root) = &self.root_placer
            && !root.place_roots(run, self, origin, trunk_origin)?
        {
            return Ok(false);
        }
        let attachments = self
            .trunk_placer
            .place_trunk(run, self, clipped, trunk_origin)?;
        for attachment in attachments {
            self.foliage_placer.create_foliage(
                run,
                self,
                clipped,
                attachment,
                foliage_height,
                leaf_radius,
            )?;
        }
        Ok(true)
    }

    fn max_free_tree_height<W: FeatureWorld, R>(
        &self,
        run: &mut Run<'_, W, R>,
        max_tree_height: i32,
        tree_pos: [i32; 3],
    ) -> TreeResult<i32, W::Error> {
        let mut y = 0;
        while y <= max_tree_height.wrapping_add(1) {
            let r = self.minimum_size.size_at_height(max_tree_height, y);
            for x in -r..=r {
                for z in -r..=r {
                    let p = tb::offset(tree_pos, x, y, z);
                    let state = read(run.world, p)?;
                    if !self.trunk_placer.is_free(&self.blocks, state)
                        || (!self.ignore_vines && self.blocks.has(state, tb::VINE))
                    {
                        return Ok(y - 2);
                    }
                }
            }
            y += 1;
        }
        Ok(max_tree_height)
    }

    /// FoliagePlacer.tryPlaceLeaf.
    pub(crate) fn try_place_leaf<W: FeatureWorld + PlacementContext, R: RandomSource>(
        &self,
        run: &mut Run<'_, W, R>,
        position: [i32; 3],
    ) -> TreeResult<bool, W::Error> {
        let here = read(run.world, position)?;
        if self.blocks.has(here, tb::PERSISTENT) || !self.blocks.valid_tree_pos(here) {
            return Ok(false);
        }
        let mut state = sample_state(&self.foliage_provider, run.world, run.random, position)?;
        if self.blocks.has(state, tb::WATERLOGGABLE) {
            // Sampling a state provider never writes `position`, so the
            // water check reuses the state read above.
            state = self
                .blocks
                .waterlogged(state, self.blocks.has(here, tb::WATER_SOURCE));
        }
        run.set(Layer::Foliage, position, state)?;
        Ok(true)
    }
}

/// Voxel occupancy over the tree's bounding box.
pub(crate) struct Shape {
    size: [i32; 3],
    bits: Vec<u8>,
}
impl Shape {
    fn new(size: [i32; 3]) -> Self {
        let len = size.iter().map(|v| *v as usize).product();
        Self {
            size,
            bits: vec![0; len],
        }
    }
    fn index(&self, [x, y, z]: [i32; 3]) -> usize {
        ((x * self.size[1] + y) * self.size[2] + z) as usize
    }
    /// The index next to `index`, of `p` in the box, unless that is outside.
    #[inline]
    fn beside(&self, [x, y, z]: [i32; 3], index: usize, direction: Direction) -> Option<usize> {
        let row = self.size[2] as usize;
        let slab = self.size[1] as usize * row;
        match direction {
            Direction::Down => (y > 0).then(|| index - row),
            Direction::Up => (y + 1 < self.size[1]).then_some(index + row),
            Direction::North => (z > 0).then(|| index - 1),
            Direction::South => (z + 1 < self.size[2]).then_some(index + 1),
            Direction::West => (x > 0).then(|| index - slab),
            Direction::East => (x + 1 < self.size[0]).then_some(index + slab),
        }
    }
    fn fill(&mut self, p: [i32; 3]) {
        let i = self.index(p);
        self.bits[i] = 1;
    }
}

const MAX_TREE_SPAN: i64 = 512;
fn inside(low: [i32; 3], high: [i32; 3], p: [i32; 3]) -> bool {
    (0..3).all(|i| p[i] >= low[i] && p[i] <= high[i])
}

/// TreeFeature.updateLeaves (26.4): layered breadth-first distance pass over
/// two lists. The current layer is popped from the end (LIFO); leaves are
/// rewritten with distance = layer + 1 as they are discovered, and pushed to
/// the next layer while that distance is below 7. Afterwards every foliage
/// position is filled into the shape (TreeFeature.place's lambda), including
/// leaves the pass never reached, before the edge shape update.
fn update_leaves<W: FeatureWorld, R>(
    run: &mut Run<'_, W, R>,
    blocks: &TreeBlocks,
    low: [i32; 3],
    high: [i32; 3],
) -> TreeResult<Shape, W::Error> {
    let span: [i64; 3] = std::array::from_fn(|i| i64::from(high[i]) - i64::from(low[i]) + 1);
    if span.iter().any(|s| *s > MAX_TREE_SPAN) {
        return Err(FeatureExecutionError::WorkLimit);
    }
    let mut shape = Shape::new(span.map(|v| v as i32));
    let local = |p: [i32; 3]| -> [i32; 3] { std::array::from_fn(|i| p[i].wrapping_sub(low[i])) };
    for p in run
        .sets
        .trunks
        .iter()
        .chain(run.sets.decorations.iter())
        .chain(run.sets.roots.iter())
    {
        if inside(low, high, p) {
            shape.fill(local(p));
        }
    }
    let mut current: Vec<[i32; 3]> = run.sets.trunks.to_vec();
    let mut next: Vec<[i32; 3]> = Vec::new();
    let mut depth = 0usize;
    while !current.is_empty() || !next.is_empty() {
        if current.is_empty() {
            current.append(&mut next);
            depth += 1;
        }
        let Some(pos) = current.pop() else {
            return Err(FeatureExecutionError::InvalidState);
        };
        let distance = depth + 1;
        let at = local(pos);
        let index = shape.index(at);
        for direction in Direction::ALL {
            // Every position in the lists is inside the box, so one step leaves it along one axis.
            let Some(beside) = shape.beside(at, index, direction) else {
                continue;
            };
            if shape.bits[beside] != 0 {
                continue;
            }
            let neighbor = tb::relative(pos, direction, 1);
            let state = read(run.world, neighbor)?;
            if let Some(current_distance) = blocks.leaf_distance(state) {
                if (current_distance as usize) < distance {
                    continue;
                }
                let updated = blocks
                    .with_distance(state, distance)
                    .ok_or(FeatureExecutionError::InvalidState)?;
                write(run.world, neighbor, updated, 19)?;
                shape.bits[beside] = 1;
                if distance + 1 < 7 {
                    next.push(neighbor);
                }
            }
        }
    }
    // TreeFeature.place fills every foliage position into the shape after the
    // leaf pass, so leaves it never reached (distance 7+, or persistent
    // leaves the pass skips) are not mistaken for outer faces at the edge.
    for p in run.sets.foliage.iter() {
        if inside(low, high, p) {
            shape.fill(local(p));
        }
    }
    Ok(shape)
}

/// StructureTemplate.updateShapeAtEdge face traversal (DiscreteVoxelShape.forAllFaces).
pub(crate) fn update_shape_at_edge<W: FeatureWorld + PlacementContext>(
    world: &mut W,
    shape: &Shape,
    start: [i32; 3],
    flags: i32,
) -> TreeResult<(), W::Error> {
    // Along each line, a face lies wherever a filled cell meets an empty one or the box's end:
    // (faces before and after a cell, outer axis, inner axis, axis of the line).
    let passes = [
        (Direction::North, Direction::South, 0, 1, 2),
        (Direction::Down, Direction::Up, 2, 0, 1),
        (Direction::West, Direction::East, 1, 2, 0),
    ];
    let strides = [
        (shape.size[1] * shape.size[2]) as usize,
        shape.size[2] as usize,
        1,
    ];
    for (negative, positive, outer, inner, line) in passes {
        for a in 0..shape.size[outer] {
            for b in 0..shape.size[inner] {
                let first = a as usize * strides[outer] + b as usize * strides[inner];
                let length = shape.size[line];
                let cells = shape.bits[first..].iter().step_by(strides[line]);
                let cells = cells.take(length as usize).chain(std::iter::once(&0));
                let mut last = 0;
                for (c, &full) in (0..).zip(cells) {
                    if full != last {
                        let (direction, c) = if full != 0 {
                            (negative, c)
                        } else {
                            (positive, c - 1)
                        };
                        let mut p = start;
                        for (axis, offset) in [(outer, a), (inner, b), (line, c)] {
                            p[axis] = p[axis].wrapping_add(offset);
                        }
                        world
                            .update_shape_at_face(p, direction, flags)
                            .map_err(FeatureExecutionError::Query)?;
                    }
                    last = full;
                }
            }
        }
    }
    Ok(())
}
