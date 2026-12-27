//! Compiled material rule composition, sharing the condition worker's context.
use super::{
    CachedNoise, Compiled, Context, DepthRange, Facts, Kind, MaterialCondition, MaterialConditions,
    MaterialSurfaceQueries, PossibleBiomes, density::MaterialDensitySources, gradient,
};
use crate::{chunk::replace::SectionRows, registry::BlockStateId, worldgen::DecodeError};
use horizon_core::{
    density::{DensitySampler, SamplerContext},
    noise::Noise,
    position::BlockPos,
    random::{PositionalRandom, RandomSource},
};
use std::{borrow::Cow, sync::Arc};

#[derive(Clone, Debug)]
pub enum MaterialRule {
    Block(BlockStateId),
    Reference(Arc<MaterialRule>),
    /// Density roots must be compiled for the same world and sampler context.
    OreVein {
        ore: BlockStateId,
        raw_ore: BlockStateId,
        filler: BlockStateId,
        raw_ore_chance: f32,
        density: Arc<dyn DensitySampler>,
        richness: Arc<dyn DensitySampler>,
        filler_gap: Arc<dyn DensitySampler>,
        /// Inclusive y bounds outside which `density` is never positive, so
        /// the vein places nothing there (`DensityGraph::positive_y_bounds`);
        /// `[i32::MIN, i32::MAX]` when unknown.
        positive_y: [i32; 2],
        /// Whether each of `density`, `richness`, `filler_gap` ignores Y
        /// (vanilla `DensityFunction.domainAxes` without the Y bit), which
        /// selects the 2D prefill plane in `PrefillableDensityGetter`.
        two_d: [bool; 3],
    },
    Sequence(Vec<MaterialRule>),
    Condition {
        if_true: MaterialCondition,
        then_run: Box<MaterialRule>,
    },
    /// Vanilla calls this rule "bandlands"; it queries terracotta bands.
    Bandlands,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaterialRuleError {
    UnknownRule,
    UnknownCondition,
    MissingBiomeProvider,
    BiomeQueryFailed,
    MissingBiome,
    CachedConditionUnavailable,
    MissingBandProvider,
    MissingDensityProvider,
    Density(horizon_core::density::SampleError),
    InvalidBandIndex,
}
impl std::fmt::Display for MaterialRuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Self::Density(error) = self {
            return error.fmt(f);
        }
        f.write_str(match self {
            Self::Density(_) => unreachable!(),
            Self::MissingDensityProvider => "missing material density provider",
            Self::UnknownRule => "unknown material rule",
            Self::UnknownCondition => "unknown material condition",
            Self::MissingBiomeProvider => "missing material biome provider",
            Self::BiomeQueryFailed => "material biome lookup failed",
            Self::MissingBiome => "material position has no biome",
            Self::CachedConditionUnavailable => "condition was updated without a cached result",
            Self::MissingBandProvider => "missing material band provider",
            Self::InvalidBandIndex => "negative material band index",
        })
    }
}
impl std::error::Error for MaterialRuleError {}
impl From<horizon_core::density::SampleError> for MaterialRuleError {
    fn from(error: horizon_core::density::SampleError) -> Self {
        Self::Density(error)
    }
}

pub(super) enum CompiledRule<R: RandomSource> {
    Empty,
    Block(BlockStateId),
    OreVein {
        blocks: [BlockStateId; 3],
        raw_ore_chance: f32,
        densities: [usize; 3],
        random: R::Positional,
        positive_y: [i32; 2],
        two_d: [bool; 3],
    },
    Sequence(Vec<Self>),
    Condition {
        condition: Compiled<R>,
        rule: Box<Self>,
    },
    Bandlands,
}
impl<R: RandomSource> CompiledRule<R> {
    fn compile<S: MaterialSurfaceQueries>(
        rule: MaterialRule,
        root: &R::Positional,
        context: &mut Context<S>,
        depth: usize,
        nodes: &mut usize,
    ) -> Result<Self, DecodeError> {
        *nodes += 1;
        if depth >= 256 || *nodes > 65536 {
            return Err(DecodeError::Field("material rule size"));
        }
        Ok(match rule {
            MaterialRule::Block(block) => Self::Block(block),
            MaterialRule::Reference(value) => {
                return Self::compile((*value).clone(), root, context, depth + 1, nodes);
            }
            MaterialRule::OreVein {
                ore,
                raw_ore,
                filler,
                raw_ore_chance,
                density,
                richness,
                filler_gap,
                positive_y,
                two_d,
            } => {
                let revision = |i: usize| {
                    if two_d[i] {
                        context.column_revision
                    } else {
                        context.block_revision
                    }
                };
                let density = context.surface.bind_vein_density(
                    density,
                    true,
                    two_d[0],
                    revision(0),
                    positive_y,
                )?;
                let richness = context.surface.bind_vein_density(
                    richness,
                    false,
                    two_d[1],
                    revision(1),
                    positive_y,
                )?;
                let gap =
                    context
                        .surface
                        .bind_density_rows(filler_gap, false, two_d[2], revision(2))?;
                let random = root.from_hash_of("minecraft:ore").fork_positional();
                Self::OreVein {
                    blocks: [ore, raw_ore, filler],
                    raw_ore_chance,
                    densities: [density, richness, gap],
                    random,
                    positive_y,
                    two_d,
                }
            }
            MaterialRule::Bandlands => Self::Bandlands,
            MaterialRule::Condition { if_true, then_run } => {
                // Compile the predicate before the nested rule, regardless of
                // whether the predicate will match any subsequent position.
                let condition = Compiled::compile(if_true, root, context, depth + 1)?;
                let rule = Box::new(Self::compile(*then_run, root, context, depth + 1, nodes)?);
                // Compile both sides first: binding and errors must retain their order.
                match condition.constant_result() {
                    Some(false) => Self::Empty,
                    Some(true) => *rule,
                    None => Self::Condition { condition, rule },
                }
            }
            MaterialRule::Sequence(mut children) => {
                if children.len() == 1 {
                    return Self::compile(children.pop().unwrap(), root, context, depth + 1, nodes);
                }
                let mut result = Vec::with_capacity(children.len());
                for child in children {
                    let child = Self::compile(child, root, context, depth + 1, nodes)?;
                    if !matches!(child, Self::Empty) {
                        result.push(child);
                    }
                }
                match result.len() {
                    0 => Self::Empty,
                    1 => result.pop().unwrap(),
                    _ => Self::Sequence(result),
                }
            }
        })
    }
    fn apply<S: MaterialSurfaceQueries>(
        &mut self,
        position: BlockPos,
        context: &mut Context<S>,
    ) -> Result<Option<BlockStateId>, MaterialRuleError> {
        match self {
            Self::Empty => Ok(None),
            Self::Block(block) => Ok(Some(*block)),
            Self::OreVein {
                blocks,
                raw_ore_chance,
                densities,
                random,
                positive_y: [low, high],
                two_d,
            } => {
                // The density is never positive there, and the chunk's volume
                // need not hold it (`MaterialRule::ore_vein_top`).
                if context.position.y < *low || context.position.y > *high {
                    return Ok(None);
                }
                // Densities use the context; randomness uses application coordinates.
                let revision = |i: usize| {
                    if two_d[i] {
                        context.column_revision
                    } else {
                        context.block_revision
                    }
                };
                let density =
                    context
                        .surface
                        .density(densities[0], context.position, revision(0))?;
                if density <= 0.0 {
                    return Ok(None);
                }
                let mut random = random.at(position);
                if random.next_float() > density {
                    return Ok(None);
                }
                let richness =
                    context
                        .surface
                        .density(densities[1], context.position, revision(1))?;
                if random.next_float() < richness
                    && context
                        .surface
                        .density(densities[2], context.position, revision(2))?
                        < 0.0
                {
                    Ok(Some(if random.next_float() < *raw_ore_chance {
                        blocks[1]
                    } else {
                        blocks[0]
                    }))
                } else {
                    Ok(Some(blocks[2]))
                }
            }
            Self::Bandlands => context.surface.band(position).map(Some),
            Self::Condition { condition, rule } => {
                if condition.test(context)? {
                    rule.apply(position, context)
                } else {
                    Ok(None)
                }
            }
            Self::Sequence(children) => {
                for child in children {
                    // A condition's test, in the loop: most children are one
                    // condition, so this saves a call and a dispatch each.
                    let child = match child {
                        Self::Condition { condition, rule } => {
                            if !condition.test(context)? {
                                continue;
                            }
                            &mut **rule
                        }
                        child => child,
                    };
                    if let Some(block) = child.apply(position, context)? {
                        return Ok(Some(block));
                    }
                }
                Ok(None)
            }
        }
    }
    /// Retained cache budget units for this rule tree: AST nodes plus owned
    /// biome-mask / biome-name storage inside every condition.
    fn retained_cost(&self) -> usize {
        match self {
            Self::Empty | Self::Block(_) | Self::OreVein { .. } | Self::Bandlands => 1,
            Self::Condition { condition, rule } => 1usize
                .saturating_add(condition.retained_cost())
                .saturating_add(rule.retained_cost()),
            Self::Sequence(children) => children.iter().fold(1usize, |acc, child| {
                acc.saturating_add(child.retained_cost())
            }),
        }
    }
    /// The first y of each band in which this rule specialises differently
    /// from the band below, unordered, whether the preliminary surface is
    /// asked for, and the distinct floor `StoneDepth` ranges.
    fn inputs(&self, starts: &mut Vec<i32>, surface: &mut bool, floors: &mut Vec<DepthRange>) {
        match self {
            Self::Condition { condition, rule } => {
                condition.inputs(starts, surface, floors);
                rule.inputs(starts, surface, floors);
            }
            Self::Sequence(children) => {
                for child in children {
                    child.inputs(starts, surface, floors);
                }
            }
            Self::OreVein {
                positive_y: [low, high],
                ..
            } if low <= high => {
                if *low != i32::MIN {
                    starts.push(*low);
                }
                if *high != i32::MAX {
                    starts.push(high + 1);
                }
            }
            _ => {}
        }
    }
}
impl<R: RandomSource> CompiledRule<R>
where
    R::Positional: Clone,
{
    /// This rule where `facts` hold: conditions they decide are folded away,
    /// with what can no longer produce a block, and a sequence stops at its
    /// first child that always produces one. For every position the facts
    /// cover it gives the block the whole rule gives.
    fn specialize(&self, facts: Facts, below_floors: bool) -> Self {
        match self {
            Self::Empty => Self::Empty,
            Self::Block(block) => Self::Block(*block),
            Self::Bandlands => Self::Bandlands,
            Self::OreVein {
                blocks,
                raw_ore_chance,
                densities,
                random,
                positive_y: [low, high],
                two_d,
            } => {
                // A non-positive density returns before the vein's
                // positional random is drawn: nothing else is consumed.
                if low > high || facts.high < *low || facts.low > *high {
                    return Self::Empty;
                }
                Self::OreVein {
                    blocks: *blocks,
                    raw_ore_chance: *raw_ore_chance,
                    densities: *densities,
                    random: random.clone(),
                    positive_y: [*low, *high],
                    two_d: *two_d,
                }
            }
            Self::Condition { condition, rule } => match condition.decided(facts, below_floors) {
                Some(false) => Self::Empty,
                Some(true) => rule.specialize(facts, below_floors),
                None => match rule.specialize(facts, below_floors) {
                    // Preserve the outer query when only the new floor shortcut
                    // eliminated its child. A failed provider must still stop generation.
                    Self::Empty
                        if !below_floors
                            || !condition.queries_provider()
                            || matches!(rule.specialize(facts, false), Self::Empty) =>
                    {
                        Self::Empty
                    }
                    rule => Self::Condition {
                        condition: condition.clone(),
                        rule: Box::new(rule),
                    },
                },
            },
            Self::Sequence(children) => {
                let mut result = Vec::new();
                for child in children {
                    let child = child.specialize(facts, below_floors);
                    if matches!(child, Self::Empty) {
                        continue;
                    }
                    let last = child.always_produces();
                    result.push(child);
                    if last {
                        break;
                    }
                }
                match result.len() {
                    0 => Self::Empty,
                    1 => result.pop().unwrap(),
                    _ => Self::Sequence(result),
                }
            }
        }
    }
    /// This rule as `compile` makes it for a chunk with `possible` biomes
    /// (a copy without them): the biome conditions they decide are constant,
    /// and folded away as `compile` folds them.
    fn fold_biomes(&self, possible: Option<&PossibleBiomes>) -> Self {
        match self {
            Self::Empty => Self::Empty,
            Self::Block(block) => Self::Block(*block),
            Self::Bandlands => Self::Bandlands,
            Self::OreVein {
                blocks,
                raw_ore_chance,
                densities,
                random,
                positive_y,
                two_d,
            } => Self::OreVein {
                blocks: *blocks,
                raw_ore_chance: *raw_ore_chance,
                densities: *densities,
                random: random.clone(),
                positive_y: *positive_y,
                two_d: *two_d,
            },
            Self::Condition { condition, rule } => {
                let condition = match possible {
                    Some(possible) => condition.fold_biomes(possible),
                    None => condition.clone(),
                };
                let rule = rule.fold_biomes(possible);
                match condition.constant_result() {
                    Some(false) => Self::Empty,
                    Some(true) => rule,
                    None => Self::Condition {
                        condition,
                        rule: Box::new(rule),
                    },
                }
            }
            Self::Sequence(children) => {
                let mut result: Vec<_> = children
                    .iter()
                    .map(|child| child.fold_biomes(possible))
                    .filter(|child| !matches!(child, Self::Empty))
                    .collect();
                match result.len() {
                    0 => Self::Empty,
                    1 => result.pop().unwrap(),
                    _ => Self::Sequence(result),
                }
            }
        }
    }
    /// `Some` when applying this rule gives `block` at every position where
    /// none of its ore veins places one: the rule is that block alone, or ore
    /// veins and then it. Each vein begins with its first density, and a
    /// density that is not positive returns `None` before any random is drawn
    /// or another density is read, so a position every vein misses there gives
    /// exactly `block`. Vertical gradients that place a block each may come before it too
    /// (`SurfaceFill::edges`).
    fn fill(&self) -> Option<SurfaceFill> {
        let (block, veins) = match self {
            Self::Block(block) => (*block, &[][..]),
            Self::Sequence(children) => {
                let (last, veins) = children.split_last()?;
                match last {
                    Self::Block(block) => (*block, veins),
                    _ => return None,
                }
            }
            _ => return None,
        };
        let mut fill = SurfaceFill {
            block,
            veins: [0; SurfaceFill::MAX_VEINS],
            vein_count: 0,
            edges: false,
        };
        for child in veins {
            match child {
                Self::OreVein { densities, .. } => {
                    *fill.veins.get_mut(fill.vein_count)? = densities[0];
                    fill.vein_count += 1;
                }
                _ if child.edge().is_some() => fill.edges = true,
                _ => return None,
            }
        }
        Some(fill)
    }
    /// The vertical gradient and the block it places, when this rule is only those: how bedrock
    /// and deepslate begin.
    fn edge(&self) -> Option<(i32, i32, &R::Positional, BlockStateId)> {
        match self {
            Self::Condition { condition, rule } => match (&condition.kind, &**rule) {
                (Kind::Gradient { low, high, random }, Self::Block(block)) => {
                    Some((*low, *high, random, *block))
                }
                _ => None,
            },
            _ => None,
        }
    }
    /// Whether applying this rule never gives `None` (only an error).
    fn always_produces(&self) -> bool {
        match self {
            Self::Block(_) | Self::Bandlands => true,
            Self::Sequence(children) => children.iter().any(Self::always_produces),
            Self::Empty | Self::OreVein { .. } | Self::Condition { .. } => false,
        }
    }
}
impl MaterialRule {
    /// The highest y at which an ore vein of this rule can place a block
    /// (`MaterialRule::OreVein::positive_y`), `i32::MIN` without veins.
    pub fn ore_vein_top(&self) -> i32 {
        self.ore_vein_top_within(0, &mut 0)
    }
    fn ore_vein_top_within(&self, depth: usize, nodes: &mut usize) -> i32 {
        *nodes += 1;
        // Larger rules fail to compile (`CompiledRule::compile`); do not
        // bound them.
        if depth >= 256 || *nodes > 65536 {
            return i32::MAX;
        }
        match self {
            Self::Block(_) | Self::Bandlands => i32::MIN,
            Self::Reference(rule) => rule.ore_vein_top_within(depth + 1, nodes),
            Self::OreVein {
                positive_y: [low, high],
                ..
            } => {
                if low > high {
                    i32::MIN
                } else {
                    *high
                }
            }
            Self::Sequence(children) => {
                let mut top = i32::MIN;
                for child in children {
                    top = top.max(child.ore_vein_top_within(depth + 1, nodes));
                }
                top
            }
            Self::Condition { then_run, .. } => then_run.ore_vein_top_within(depth + 1, nodes),
        }
    }
}
/// A rule specialised (`CompiledRule::specialize`) for each band of y between
/// its vertical gradients' bounds and its ore veins' `positive_y` bounds, and
/// below and at or above the preliminary surface when the rule asks for it:
/// most blocks of a column, deep stone, then evaluate only the few rules that
/// can apply there. Above the preliminary surface each band has one more
/// variant for blocks deeper into their solid run than every floor `StoneDepth`
/// condition reaches. Each variant is made when first asked for.
pub struct SurfaceVariants {
    /// The rule the variants specialise.
    base: usize,
    /// The first y of each band after the first, ascending.
    starts: Box<[i32]>,
    /// The band of each y from the first of `starts` up to the last, when those are close.
    near: Box<[u8]>,
    /// Per band (two per band, below then above the surface, when
    /// `surface`): the variant once made, `Some(None)` when it gives no block.
    /// With `floors`, one more per band follows, below all of them.
    rules: Box<[Option<Option<BandRule>>]>,
    /// The rule's floor `StoneDepth` ranges, those that read the secondary
    /// surface noise last.
    floors: Box<[DepthRange]>,
    /// The run fills the variants' `BandRule::Fill` refer to.
    fills: Vec<SurfaceFill>,
    /// Retained budget units across `base` and every materialized band variant
    /// (AST nodes plus owned biome-mask / biome-name storage).
    retained_units: usize,
    pub surface: bool,
}
/// One band's specialised rule, as `build_surface_shared` applies it.
#[derive(Clone, Copy, Debug)]
pub enum BandRule {
    /// Apply this rule at each position.
    Rule(usize),
    /// Apply this rule at each position, except that a whole run of blocks it
    /// gives one block wherever none of its ore veins places one may be
    /// written at once (`MaterialConditions::veins_miss`).
    Fill(usize, usize),
    /// As `Fill`, but some positions then get the block `MaterialConditions::edge_rows` gives.
    Edge(usize, usize),
}
impl BandRule {
    /// The rule to apply at one position.
    pub fn rule(self) -> usize {
        match self {
            Self::Rule(rule) | Self::Fill(rule, _) | Self::Edge(rule, _) => rule,
        }
    }
}
/// A rule that gives one block wherever none of its ore veins places one, and
/// the veins that can stop it: `BandRule::Fill`'s run fill, tested through
/// `MaterialConditions::veins_miss`.
#[derive(Clone, Copy, Debug)]
pub struct SurfaceFill {
    /// The block of every position no vein places one at, nor an edge.
    pub block: BlockStateId,
    /// The veins' first density bindings, in application order.
    pub veins: [usize; Self::MAX_VEINS],
    pub vein_count: usize,
    /// Whether vertical gradients choose other blocks at some positions.
    pub edges: bool,
}
impl SurfaceFill {
    /// Most veins one run fill tests.
    pub const MAX_VEINS: usize = 4;
    /// The veins' density bindings.
    #[inline]
    pub fn veins(&self) -> &[usize] {
        &self.veins[..self.vein_count]
    }
}
impl SurfaceVariants {
    fn from_rule<R: RandomSource>(base: usize, rule: &CompiledRule<R>) -> Self {
        let (mut starts, mut surface, mut floors) = (Vec::new(), false, Vec::new());
        rule.inputs(&mut starts, &mut surface, &mut floors);
        starts.sort_unstable();
        starts.dedup();
        floors.sort_unstable_by_key(|r| {
            (
                r.secondary_depth_range != 0,
                r.secondary_depth_range,
                r.add_surface_depth,
                r.offset,
            )
        });
        floors.dedup();
        let starts = starts.into_boxed_slice();
        let near = match (starts.first(), starts.last()) {
            (Some(&first), Some(&last)) if starts.len() < 256 && last.abs_diff(first) < 1024 => {
                let band = |y| starts.partition_point(|&start| start <= y) as u8;
                (first..=last).map(band).collect()
            }
            _ => Box::default(),
        };
        let sides = if surface { 2 } else { 1 } + usize::from(!floors.is_empty());
        Self {
            base,
            rules: vec![None; (starts.len() + 1) * sides].into_boxed_slice(),
            floors: floors.into_boxed_slice(),
            fills: Vec::new(),
            starts,
            near,
            retained_units: rule.retained_cost(),
            surface,
        }
    }
    /// Retained cache budget units across `base`, every materialized band
    /// variant (including owned biome-mask / biome-name storage), band tables,
    /// and the `key_words`-word `possible_ids` cache key.
    fn retained_cost(&self, key_words: usize) -> usize {
        self.retained_units
            .saturating_add(self.starts.len())
            .saturating_add(self.near.len() / 8)
            .saturating_add(self.rules.len())
            .saturating_add(self.floors.len())
            .saturating_add(self.fills.len())
            .saturating_add(key_words)
    }
    /// The band holding `y`.
    #[inline]
    pub fn band(&self, y: i32) -> usize {
        match self.starts.first() {
            Some(&first) if y >= first && !self.near.is_empty() => {
                let near = self.near.get(y.abs_diff(first) as usize);
                near.map_or(self.starts.len(), |&band| usize::from(band))
            }
            _ => self.starts.partition_point(|&start| start <= y),
        }
    }
    /// The run fill `BandRule::Fill` index refers to.
    pub fn fill(&self, index: usize) -> &SurfaceFill {
        &self.fills[index]
    }
    /// The inclusive y bounds of `band`.
    #[inline]
    pub fn band_bounds(&self, band: usize) -> [i32; 2] {
        let low = if band == 0 {
            i32::MIN
        } else {
            self.starts[band - 1]
        };
        let high = self.starts.get(band).map_or(i32::MAX, |&next| next - 1);
        [low, high]
    }
}
impl<R: RandomSource, S: MaterialSurfaceQueries> MaterialConditions<R, S>
where
    R::Positional: Clone,
{
    /// The bands of the specialised variants of rule `index`
    /// (`SurfaceVariants`); `surface_variant` makes each.
    pub fn surface_variants(&mut self, index: usize) -> Result<SurfaceVariants, MaterialRuleError> {
        let rule = self
            .rules
            .get(index)
            .ok_or(MaterialRuleError::UnknownRule)?;
        Ok(SurfaceVariants::from_rule(index, rule))
    }
    /// The variant for `band`, `above` the preliminary surface (ignored unless
    /// `variants.surface`), or `None` when it gives no block at any position
    /// of the band.
    #[inline]
    pub fn surface_variant(
        &mut self,
        variants: &mut SurfaceVariants,
        band: usize,
        above: bool,
    ) -> Option<BandRule> {
        let slot = if variants.surface {
            band * 2 + usize::from(above)
        } else {
            band
        };
        if let Some(rule) = variants.rules[slot] {
            return rule;
        }
        self.make_surface_variant(variants, band, above, false, slot)
    }
    /// The variant for `band` below every floor range (`below_floors`), above
    /// the preliminary surface where the rule asks for it.
    fn below_floors_variant(
        &mut self,
        variants: &mut SurfaceVariants,
        band: usize,
    ) -> Option<BandRule> {
        let sides = if variants.surface { 2 } else { 1 };
        let slot = (variants.starts.len() + 1) * sides + band;
        if let Some(rule) = variants.rules[slot] {
            return rule;
        }
        self.make_surface_variant(variants, band, true, true, slot)
    }
    /// Whether the rule has floor `StoneDepth` conditions and none of them
    /// holds `stone_above` blocks into a solid run of the current column. Then
    /// none holds further down the run either.
    pub(crate) fn below_floors(&mut self, variants: &SurfaceVariants, stone_above: i32) -> bool {
        !variants.floors.is_empty()
            && variants
                .floors
                .iter()
                .all(|range| stone_above > range.limit(&mut self.context))
    }
    #[cold]
    fn make_surface_variant(
        &mut self,
        variants: &mut SurfaceVariants,
        band: usize,
        above: bool,
        below_floors: bool,
        slot: usize,
    ) -> Option<BandRule> {
        let [low, high] = variants.band_bounds(band);
        let facts = Facts {
            low,
            high,
            above_surface: variants.surface.then_some(above),
        };
        let rule = match self.rules[variants.base].specialize(facts, below_floors) {
            CompiledRule::Empty => None,
            rule => {
                variants.retained_units =
                    variants.retained_units.saturating_add(rule.retained_cost());
                let index = self.rules.len();
                let fill = rule.fill();
                self.rules.push(rule);
                let slot = variants.fills.len();
                variants.fills.extend(fill);
                Some(match fill {
                    Some(fill) if fill.edges => BandRule::Edge(index, slot),
                    Some(_) => BandRule::Fill(index, slot),
                    None => BandRule::Rule(index),
                })
            }
        };
        variants.rules[slot] = Some(rule);
        rule
    }
    /// A descending column can use this rule down to the returned inclusive
    /// Y. Keep the general rule until it actually asks for the preliminary
    /// surface: unreachable branches must not cause a new sampler call.
    /// `below_floors` must hold (`Self::below_floors`) for every block the
    /// rule is then applied to, with the depth it is applied with.
    pub(crate) fn descending_band(
        &mut self,
        variants: &mut SurfaceVariants,
        y: i32,
        below_floors: bool,
    ) -> (i32, Option<BandRule>) {
        if variants.surface && self.context.minimum_revision != self.context.column_revision {
            return (y, Some(BandRule::Rule(variants.base)));
        }
        let band = variants.band(y);
        let mut low = variants.band_bounds(band)[0];
        let above = variants.surface && y >= self.context.minimum;
        if above {
            low = low.max(self.context.minimum);
        }
        let rule = if below_floors && (above || !variants.surface) {
            self.below_floors_variant(variants, band)
        } else {
            self.surface_variant(variants, band, above)
        };
        (low, rule)
    }
    /// The blocks a `BandRule::Edge` gives instead of its fill's.
    pub(crate) fn edge_states(&self, rule: usize) -> impl Iterator<Item = BlockStateId> + '_ {
        let children = match &self.rules[rule] {
            CompiledRule::Sequence(children) => children.as_slice(),
            _ => &[],
        };
        children.iter().filter_map(|child| Some(child.edge()?.3))
    }
    /// Takes from `rows`, positions of the section whose first block is `minimum`, those that get
    /// another block than its fill's from a `BandRule::Edge` where its veins all miss, and calls
    /// `place` with them.
    pub(crate) fn edge_rows(
        &self,
        rule: usize,
        minimum: BlockPos,
        rows: &mut SectionRows,
        mut place: impl FnMut(&SectionRows, BlockStateId),
    ) {
        let CompiledRule::Sequence(children) = &self.rules[rule] else {
            return;
        };
        for child in children {
            if matches!(child, CompiledRule::Block(_)) {
                break;
            }
            let Some((low, high, random, block)) = child.edge() else {
                continue;
            };
            let mut hits: SectionRows = [[0; 16]; 16];
            for (y, (rows, hits)) in (minimum.y..).zip(rows.iter_mut().zip(&mut hits)) {
                for (z, (row, hits)) in (minimum.z..).zip(rows.iter_mut().zip(hits)) {
                    let mut left = *row;
                    while left != 0 {
                        let x = left.trailing_zeros();
                        left &= left - 1;
                        let position = BlockPos::new(minimum.x + x as i32, y, z);
                        *hits |= u16::from(gradient([low, high], random, position)) << x;
                    }
                    *row &= !*hits;
                }
            }
            place(&hits, block);
        }
    }
    /// Whether every ore vein of `fill` places nothing at `position`: each
    /// begins with a density test, and a density that is not positive returns
    /// `None` before any random is drawn or another density is read.
    pub fn veins_miss(
        &mut self,
        fill: &SurfaceFill,
        position: BlockPos,
    ) -> Result<bool, MaterialRuleError> {
        for &index in fill.veins() {
            if self
                .context
                .surface
                .density(index, position, self.context.block_revision)?
                > 0.0
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
/// Cached biome-folded rule tree and its lazily populated `SurfaceVariants`,
/// keyed by the trimmed possible-biome bitset of a chunk's 3x3 region.
struct CachedVariantSet<R: RandomSource> {
    possible_ids: Box<[u64]>,
    rules: Vec<CompiledRule<R>>,
    variants: SurfaceVariants,
}

const VARIANT_CACHE_LIMIT: usize = 16;
/// Maximum retained budget units per `CachedVariantSet`, charging rule and
/// condition AST nodes, owned biome-mask `u64` words (and biome-name storage)
/// across `base` and every materialized variant, band tables, and the
/// `possible_ids` cache key words. Entries that grow past this budget still
/// build band variants on demand for the active chunk (leaving generated
/// blocks unchanged) but are dropped when the chunk finishes instead of
/// remaining cached on the worker.
const VARIANT_ENTRY_BUDGET: usize = 4096;

fn trim_words(words: &[u64]) -> &[u64] {
    let mut len = words.len();
    while len > 0 && words[len - 1] == 0 {
        len -= 1;
    }
    &words[..len]
}

/// A world's surface rule compiled once for every chunk of a generator
/// worker: the rule before any chunk's possible biomes fold it, the noises it
/// bound, and the densities (ore veins) it binds to each chunk's volume, in
/// the order it bound them.
pub struct CompiledSurfaceRule<R: RandomSource> {
    /// `MaterialRule::ore_vein_top`.
    pub(crate) ore_vein_top: i32,
    generation: super::WorldGenerationContext,
    rule: CompiledRule<R>,
    noises: Vec<((Arc<str>, bool), Arc<dyn Noise>)>,
    densities: Vec<DensityBinding>,
    /// Monotonic revision watermark across chunks reusing cached variant trees,
    /// ensuring cached `Compiled` condition nodes never match a prior chunk's revision.
    next_revision: i64,
    cached: Vec<CachedVariantSet<R>>,
}
impl<R: RandomSource> CompiledSurfaceRule<R> {
    /// Whether binding this compiled rule to a worker samples any density
    /// eagerly.
    pub(crate) fn has_eager_density_bindings(&self) -> bool {
        self.densities.iter().any(|(_, eager, ..)| *eager)
    }
}
/// A density a rule binds: its root, whether it is sampled over the volume,
/// whether it ignores Y, and the rows its vein reads when it is sampled so.
type DensityBinding = (Arc<dyn DensitySampler>, bool, bool, Option<[i32; 2]>);
/// The densities `CompiledRule::compile` binds for `rule`, in its order,
/// with whether it samples each over the volume and whether it ignores Y.
fn density_bindings(rule: &MaterialRule, out: &mut Vec<DensityBinding>) {
    match rule {
        MaterialRule::Reference(value) => density_bindings(value, out),
        MaterialRule::OreVein {
            density,
            richness,
            filler_gap,
            two_d,
            positive_y,
            ..
        } => out.extend([
            (Arc::clone(density), true, two_d[0], Some(*positive_y)),
            (Arc::clone(richness), false, two_d[1], Some(*positive_y)),
            (Arc::clone(filler_gap), false, two_d[2], None),
        ]),
        MaterialRule::Condition { then_run, .. } => density_bindings(then_run, out),
        MaterialRule::Sequence(children) => {
            for child in children {
                density_bindings(child, out);
            }
        }
        MaterialRule::Block(_) | MaterialRule::Bandlands => {}
    }
}
impl<R: RandomSource, S: MaterialSurfaceQueries> MaterialConditions<R, S>
where
    R::Positional: Clone,
{
    fn build_surface_variants(&self, index: usize) -> SurfaceVariants {
        SurfaceVariants::from_rule(index, &self.rules[index])
    }

    fn compile_shared_entry(
        &mut self,
        rule: &MaterialRule,
    ) -> Result<CompiledSurfaceRule<R>, DecodeError> {
        let possible = self.context.possible_biomes.take();
        let prev_fold = self.context.fold_possible;
        self.context.fold_possible = false;
        let compiled =
            CompiledRule::compile(rule.clone(), &self.root, &mut self.context, 0, &mut 0);
        self.context.fold_possible = prev_fold;
        self.context.possible_biomes = possible;
        let compiled = compiled?;
        let noises = self
            .context
            .noises
            .iter()
            .map(|cached| {
                (
                    (Arc::clone(&cached.name), cached.is_3d),
                    Arc::clone(&cached.sampler),
                )
            })
            .collect();
        let mut densities = Vec::new();
        density_bindings(rule, &mut densities);
        Ok(CompiledSurfaceRule {
            ore_vein_top: rule.ore_vein_top(),
            generation: self.context.generation,
            rule: compiled,
            noises,
            densities,
            next_revision: 0,
            cached: Vec::new(),
        })
    }

    fn bind_shared_resources(
        &mut self,
        cached: &CompiledSurfaceRule<R>,
    ) -> Result<(), DecodeError> {
        for ((name, is_3d), sampler) in &cached.noises {
            self.context.noises.push(CachedNoise {
                name: Arc::clone(name),
                sampler: Arc::clone(sampler),
                is_3d: *is_3d,
                revision: if *is_3d {
                    self.context.block_revision
                } else {
                    self.context.column_revision
                }
                .wrapping_sub(1),
                value: 0.0,
            });
        }
        self.context.noises_indexed = false;
        for (sampler, eager, two_d, rows) in &cached.densities {
            let revision = if *two_d {
                self.context.column_revision
            } else {
                self.context.block_revision
            };
            let (sampler, surface) = (Arc::clone(sampler), &mut self.context.surface);
            match rows {
                Some(rows) => surface.bind_vein_density(sampler, *eager, *two_d, revision, *rows),
                None => surface.bind_density_rows(sampler, *eager, *two_d, revision),
            }?;
        }
        Ok(())
    }

    /// Resolve possible biomes into a trimmed borrowed-or-owned bitset when the
    /// surface numbers biomes (borrowing `possible_biome_ids` directly, or
    /// converting `possible_biomes` via `biome_index`). Returns `Err(())` if
    /// `possible_biomes` contains a biome the surface does not number.
    fn resolve_possible_ids(&self) -> Result<Option<Cow<'_, [u64]>>, ()> {
        if !self.context.fold_possible {
            return Ok(None);
        }
        if let Some(ids) = self.context.surface.possible_biome_ids() {
            return Ok(Some(Cow::Borrowed(trim_words(ids))));
        }
        let Some(names) = &self.context.possible_biomes else {
            return Ok(None);
        };
        let mut ids = Vec::new();
        for name in names {
            let Some(Some(id)) = self.context.surface.biome_index(name) else {
                return Err(());
            };
            let word = id as usize / 64;
            if ids.len() <= word {
                ids.resize(word + 1, 0);
            }
            ids[word] |= 1 << (id % 64);
        }
        while ids.last() == Some(&0) {
            ids.pop();
        }
        Ok(Some(Cow::Owned(ids)))
    }

    /// `add_rule`, compiling `rule` only the first time `shared` is used:
    /// later workers take the compiled rule and its noises, bind its densities
    /// to their own volume in the same order, and fold it with their own
    /// possible biomes as `compile` does. A worker that already holds rules or
    /// noises, or a possible biome the surface doesn't number, compiles as
    /// `add_rule` does.
    pub fn add_shared_rule(
        &mut self,
        rule: &MaterialRule,
        shared: &mut Option<CompiledSurfaceRule<R>>,
    ) -> Result<usize, DecodeError> {
        let fresh = self.rules.is_empty() && self.context.noises.is_empty();
        if !fresh || self.rules.len() >= 8192 {
            return self.add_rule(rule.clone());
        }
        // Only materialize an owned bitset when converting `possible_biomes`;
        // a surface's borrowed `possible_biome_ids()` slice is re-borrowed below
        // after binding shared resources without allocating.
        let owned_ids =
            if !self.context.fold_possible || self.context.surface.possible_biome_ids().is_some() {
                None
            } else {
                match self.resolve_possible_ids() {
                    Ok(Some(Cow::Owned(ids))) => Some(ids),
                    Ok(Some(Cow::Borrowed(_))) | Ok(None) => None,
                    Err(()) => return self.add_rule(rule.clone()),
                }
            };
        if let Some(cached) = shared.as_ref()
            && cached.generation == self.context.generation
        {
            self.bind_shared_resources(cached)?;
        } else {
            *shared = Some(self.compile_shared_entry(rule)?);
        }
        let shared = shared.as_ref().expect("compiled above");
        let ids: Option<Cow<'_, [u64]>> = if !self.context.fold_possible {
            None
        } else {
            match owned_ids {
                Some(ids) => Some(Cow::Owned(ids)),
                None => self
                    .context
                    .surface
                    .possible_biome_ids()
                    .map(|ids| Cow::Borrowed(trim_words(ids))),
            }
        };
        let possible = ids.as_deref().map(|ids| PossibleBiomes {
            names: self.context.possible_biomes.as_ref(),
            ids,
        });
        let folded = shared.rule.fold_biomes(possible.as_ref());
        let index = self.rules.len();
        self.rules.push(folded);
        Ok(index)
    }

    /// Prepare a chunk's folded surface rule and cached `SurfaceVariants`,
    /// reusing a previously folded + band-specialized tree when a chunk's 3x3
    /// neighborhood has the same possible-biome bitset. Must be paired with
    /// [`Self::finish_shared_surface`].
    pub(crate) fn prepare_shared_surface(
        &mut self,
        rule: &MaterialRule,
        shared: &mut Option<CompiledSurfaceRule<R>>,
    ) -> Result<(SurfaceVariants, Option<Box<[u64]>>), DecodeError> {
        let fresh = self.rules.is_empty() && self.context.noises.is_empty();
        if !fresh || self.rules.len() >= 8192 {
            let id = self.add_rule(rule.clone())?;
            let variants = self.build_surface_variants(id);
            return Ok((variants, None));
        }
        if !self.context.fold_possible {
            let id = self.add_shared_rule(rule, shared)?;
            let variants = self.build_surface_variants(id);
            return Ok((variants, None));
        }
        let owned_ids = if self.context.surface.possible_biome_ids().is_some() {
            None
        } else {
            match self.resolve_possible_ids() {
                Ok(Some(Cow::Owned(ids))) => Some(ids),
                Ok(Some(Cow::Borrowed(_))) => None,
                Ok(None) | Err(()) => {
                    let id = self.add_shared_rule(rule, shared)?;
                    let variants = self.build_surface_variants(id);
                    return Ok((variants, None));
                }
            }
        };
        if shared
            .as_ref()
            .is_none_or(|cached| cached.generation != self.context.generation)
        {
            *shared = Some(self.compile_shared_entry(rule)?);
        } else {
            let cached = shared.as_mut().expect("checked above");
            if cached.next_revision > i64::MAX - (1 << 30) {
                cached.cached.clear();
                cached.next_revision = 0;
            }
            let base = cached.next_revision;
            self.context.column_revision = base;
            self.context.block_revision = base;
            self.context.secondary_revision = base.wrapping_sub(1);
            self.context.minimum_revision = base.wrapping_sub(1);
            self.bind_shared_resources(cached)?;
        }
        let cached = shared.as_mut().expect("compiled above");
        let ids: Cow<'_, [u64]> = match owned_ids {
            Some(ids) => Cow::Owned(ids),
            None => Cow::Borrowed(trim_words(
                self.context
                    .surface
                    .possible_biome_ids()
                    .expect("checked above"),
            )),
        };
        if let Some(pos) = cached
            .cached
            .iter()
            .position(|entry| entry.possible_ids.as_ref() == ids.as_ref())
        {
            let entry = cached.cached.remove(pos);
            self.rules = entry.rules;
            return Ok((entry.variants, Some(entry.possible_ids)));
        }
        let possible = PossibleBiomes {
            names: self.context.possible_biomes.as_ref(),
            ids: ids.as_ref(),
        };
        let folded = cached.rule.fold_biomes(Some(&possible));
        let variants = SurfaceVariants::from_rule(0, &folded);
        let cached_slot =
            (variants.retained_cost(ids.len()) <= VARIANT_ENTRY_BUDGET).then(|| match ids {
                Cow::Owned(vec) => vec.into_boxed_slice(),
                Cow::Borrowed(slice) => slice.into(),
            });
        self.rules.push(folded);
        Ok((variants, cached_slot))
    }

    /// Return the chunk's folded rule + specialized `SurfaceVariants` to `shared`
    /// and advance the revision watermark past all revisions used by this chunk.
    /// Entries whose accumulated specialized variants and cache key exceed
    /// [`VARIANT_ENTRY_BUDGET`] are dropped instead of persisting across chunks.
    pub(crate) fn finish_shared_surface(
        &mut self,
        shared: &mut Option<CompiledSurfaceRule<R>>,
        variants: SurfaceVariants,
        cached_slot: Option<Box<[u64]>>,
    ) {
        let Some(cached) = shared.as_mut() else {
            return;
        };
        let used_max = self
            .context
            .column_revision
            .max(self.context.block_revision);
        cached.next_revision = cached.next_revision.max(used_max.wrapping_add(2));
        if let Some(possible_ids) = cached_slot
            && variants.retained_cost(possible_ids.len()) <= VARIANT_ENTRY_BUDGET
        {
            if cached.cached.len() >= VARIANT_CACHE_LIMIT {
                cached.cached.remove(0);
            }
            cached.cached.push(CachedVariantSet {
                possible_ids,
                rules: std::mem::take(&mut self.rules),
                variants,
            });
        }
    }
}
impl<R: RandomSource, T: MaterialSurfaceQueries> MaterialConditions<R, MaterialDensitySources<T>> {
    /// The shared sampler context the density bindings sample through, for
    /// callers that interleave aquifer queries with rule evaluation.
    pub fn sampler_context_mut(&mut self) -> &mut SamplerContext {
        self.context.surface.sampler_context_mut()
    }
    /// Re-target the per-cell density bindings for a reused worker.
    pub fn retarget_surface_densities(&mut self, position: [i32; 3]) -> Result<(), DecodeError> {
        self.context.surface.retarget(position)
    }
}
impl<R: RandomSource, S: MaterialSurfaceQueries> MaterialConditions<R, S> {
    /// Compile all children in order, even after an unconditional block rule.
    /// Failed compilation never adds a partial rule to this worker.
    pub fn add_rule(&mut self, rule: MaterialRule) -> Result<usize, DecodeError> {
        if self.rules.len() >= 8192 {
            return Err(DecodeError::Field("material rule count"));
        }
        let compiled = CompiledRule::compile(rule, &self.root, &mut self.context, 0, &mut 0)?;
        let index = self.rules.len();
        self.rules.push(compiled);
        Ok(index)
    }
    /// Predicates read the worker's updated context. Position arguments are
    /// forwarded to block-producing rules independently, as in vanilla.
    pub fn try_apply(
        &mut self,
        index: usize,
        position: BlockPos,
    ) -> Result<Option<BlockStateId>, MaterialRuleError> {
        self.rules
            .get_mut(index)
            .ok_or(MaterialRuleError::UnknownRule)?
            .apply(position, &mut self.context)
    }
}

#[cfg(test)]
mod tests;
