//! Vanilla 26.4 `minecraft:crevasse`: connected surface columns carved and
//! optionally filled, with external sides and filled bottoms sealed.
use super::{
    DecodeError, Object,
    block_feature::FeatureBlockBindings,
    block_predicate::BlockPredicate,
    feature::FeatureWorld,
    feature_graph::FeatureExecutionError,
    int_range, number_text,
    placement::{PlacementContext, PlacementQueryError},
    required,
    state_provider::BlockStateProvider,
    tree::{TreeDecoder, TreeResult, kind, read, sample_optional, write},
    tree_blocks::HORIZONTAL,
    value_provider::IntProvider,
};
use crate::{
    fluid::FluidKind,
    registry::{BlockRegistry, BlockStateId},
};
use horizon_core::{geometry::Direction, jmath, random::RandomSource};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

fn query<E>(error: PlacementQueryError) -> FeatureExecutionError<E> {
    FeatureExecutionError::Query(error)
}

#[derive(Clone, Debug)]
pub struct CrevasseFeature {
    max_width: i32,
    max_length: i32,
    min_footprint: i32,
    cursor_surface_search_range: i32,
    column_surface_search_range: i32,
    twistiness: f32,
    tapering: f32,
    turn_factor: f32,
    carve_depth: IntProvider,
    fill_depth: IntProvider,
    surface_block: BlockStateProvider,
    fill_block: BlockStateProvider,
    carvable_blocks: BlockPredicate,
    acceptable_barrier: BlockPredicate,
    air: [BlockStateId; 3],
    defaults: Arc<Vec<BlockStateId>>,
}

#[derive(Clone, Copy, Debug)]
struct Surface {
    pos: [i32; 3],
    block: BlockStateId,
}

#[derive(Clone, Copy, Debug)]
struct CarveColumn {
    surface: Surface,
    depth: i32,
}

impl CarveColumn {
    fn bottom_y(self) -> i32 {
        self.surface.pos[1].wrapping_sub(self.depth)
    }

    fn contains_y(self, y: i32) -> bool {
        y >= self.bottom_y() && y <= self.surface.pos[1]
    }
}

type Columns = BTreeMap<[i32; 2], CarveColumn>;

fn float_range(
    raw: &serde_json::value::RawValue,
    name: &'static str,
    low: f32,
    high: f32,
) -> Result<f32, DecodeError> {
    let value: f32 = number_text(raw)?
        .parse()
        .map_err(|_| DecodeError::Field(name))?;
    if (low..=high).contains(&value) {
        Ok(value)
    } else {
        Err(DecodeError::Field(name))
    }
}

fn offset(position: [i32; 3], direction: Direction) -> [i32; 3] {
    let normal = direction.normal();
    std::array::from_fn(|i| position[i].wrapping_add(normal[i]))
}

fn block_defaults(registry: &BlockRegistry) -> Arc<Vec<BlockStateId>> {
    Arc::new(
        (0..registry.len())
            .map(|index| {
                let state = BlockStateId(index as u32);
                let name = &registry.state(state).expect("registered block state").name;
                registry
                    .default_state(name)
                    .expect("registered block has a default state")
            })
            .collect(),
    )
}

impl CrevasseFeature {
    pub(crate) fn decode(
        json: &str,
        bindings: &FeatureBlockBindings<'_>,
        depth: usize,
        remaining: &mut usize,
    ) -> Result<Self, DecodeError> {
        let object: Object = serde_json::from_str(json)?;
        if kind(&object)? != "minecraft:crevasse" {
            return Err(DecodeError::Field("crevasse type"));
        }
        let mut decoder = TreeDecoder {
            bindings,
            depth,
            remaining,
        };
        let surface_block = decoder.provider(required(&object, "surface_block")?)?;
        let fill_block = decoder.provider(required(&object, "fill_block")?)?;
        let carve_depth = decoder.int_provider(required(&object, "carve_depth")?, 1, i32::MAX)?;
        let fill_depth = decoder.int_provider(required(&object, "fill_depth")?, 1, i32::MAX)?;
        let carvable_blocks = BlockPredicate::decode_with_blocks(
            required(&object, "carvable_blocks")?.get(),
            depth + 1,
            remaining,
            Some(bindings),
        )?;
        let acceptable_barrier = BlockPredicate::decode_with_blocks(
            required(&object, "acceptable_barrier")?.get(),
            depth + 1,
            remaining,
            Some(bindings),
        )?;
        Ok(Self {
            max_width: int_range(required(&object, "max_width")?, "max_width", 2, 8)?,
            max_length: int_range(required(&object, "max_length")?, "max_length", 4, 16)?,
            min_footprint: int_range(required(&object, "min_footprint")?, "min_footprint", 1, 32)?,
            cursor_surface_search_range: int_range(
                required(&object, "cursor_surface_search_range")?,
                "cursor_surface_search_range",
                1,
                i32::MAX,
            )?,
            column_surface_search_range: int_range(
                required(&object, "column_surface_search_range")?,
                "column_surface_search_range",
                1,
                i32::MAX,
            )?,
            twistiness: float_range(required(&object, "twistiness")?, "twistiness", 0.0, 16.0)?,
            tapering: float_range(required(&object, "tapering")?, "tapering", 0.0, 1.0)?,
            turn_factor: float_range(required(&object, "turn_factor")?, "turn_factor", 0.0, 1.0)?,
            carve_depth,
            fill_depth,
            surface_block,
            fill_block,
            carvable_blocks,
            acceptable_barrier,
            air: bindings.air,
            defaults: block_defaults(bindings.registry()),
        })
    }

    fn is_air(&self, state: BlockStateId) -> bool {
        self.air.contains(&state)
    }

    fn same_block(&self, left: BlockStateId, right: BlockStateId) -> bool {
        self.defaults
            .get(left.0 as usize)
            .zip(self.defaults.get(right.0 as usize))
            .is_some_and(|(left, right)| left == right)
    }

    /// `CrevasseFeature.wouldExposeSideLiquid`.
    fn would_expose_side_liquid<W: FeatureWorld + PlacementContext>(
        &self,
        world: &mut W,
        position: [i32; 3],
    ) -> TreeResult<bool, W::Error> {
        for direction in HORIZONTAL {
            if world
                .fluid_state(offset(position, direction))
                .map_err(FeatureExecutionError::Query)?
                .kind()
                != FluidKind::Empty
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `CrevasseFeature.findCarvableSurface`.
    fn find_carvable_surface<W: FeatureWorld + PlacementContext>(
        &self,
        world: &mut W,
        center: [i32; 3],
        search_range: i32,
        budget: &mut usize,
    ) -> TreeResult<Option<Surface>, W::Error> {
        let mut y = center[1].wrapping_add(search_range / 2);
        let mut above_empty = self.is_air(read(world, [center[0], y.wrapping_add(1), center[2]])?);
        let min_y = world
            .min_y()
            .map_err(FeatureExecutionError::Query)?
            .max(y.wrapping_sub(search_range));
        while y >= min_y {
            spend(budget)?;
            let position = [center[0], y, center[2]];
            let state = read(world, position)?;
            if self.carvable_blocks.test(world, position).map_err(query)? && above_empty {
                return Ok(Some(Surface {
                    pos: position,
                    block: state,
                }));
            }
            above_empty = self.is_air(state);
            y = y.wrapping_sub(1);
        }
        Ok(None)
    }

    /// `CrevasseFeature.getFillLevel`.
    fn fill_level(&self, columns: &Columns, origin_y: i32, fill_depth: i32) -> i32 {
        let lowest = columns
            .values()
            .map(|column| column.surface.pos[1])
            .min()
            .expect("nonempty crevasse footprint");
        origin_y
            .wrapping_sub(fill_depth)
            .min(lowest.wrapping_sub(1))
    }

    /// `CrevasseFeature.hasSteepNeighbor`.
    fn has_steep_neighbor(&self, columns: &Columns, column: CarveColumn) -> bool {
        HORIZONTAL.iter().any(|direction| {
            let neighbor_pos = offset(column.surface.pos, *direction);
            columns
                .get(&[neighbor_pos[0], neighbor_pos[2]])
                .is_some_and(|neighbor| {
                    column.surface.pos[1]
                        .wrapping_sub(neighbor.surface.pos[1])
                        .wrapping_abs()
                        > 1
                })
        })
    }

    /// `CrevasseFeature.removeDisconnectedColumns`.
    fn remove_disconnected_columns(&self, columns: &mut Columns, origin: [i32; 3]) {
        let Some(&origin_column) = columns.get(&[origin[0], origin[2]]) else {
            columns.clear();
            return;
        };
        if self.has_steep_neighbor(columns, origin_column) {
            columns.clear();
            return;
        }
        let mut connected = vec![origin_column];
        let mut processed = BTreeSet::from([[origin[0], origin[2]]]);
        let mut index = 0;
        while index < connected.len() {
            let column = connected[index];
            index += 1;
            for direction in HORIZONTAL {
                let neighbor_pos = offset(column.surface.pos, direction);
                let key = [neighbor_pos[0], neighbor_pos[2]];
                let Some(&neighbor) = columns.get(&key) else {
                    continue;
                };
                if !processed.contains(&key) && !self.has_steep_neighbor(columns, neighbor) {
                    processed.insert(key);
                    connected.push(neighbor);
                }
            }
        }
        columns.retain(|key, _| processed.contains(key));
    }

    /// `CrevasseFeature.appendBranchColumns`.
    fn append_branch_columns<W: FeatureWorld + PlacementContext, R: RandomSource>(
        &self,
        columns: &mut Columns,
        world: &mut W,
        random: &mut R,
        origin: [i32; 3],
        branch_length: i32,
        carve_depth: i32,
        mut yaw: f32,
        budget: &mut usize,
    ) -> TreeResult<(), W::Error> {
        let mut cursor_x = f64::from(origin[0]);
        let mut cursor_z = f64::from(origin[2]);
        let mut previous_surface_y = origin[1];
        let mut yaw_acceleration = 0.0_f32;
        for step in 0..branch_length {
            cursor_x += jmath::cos(f64::from(yaw));
            cursor_z += jmath::sin(f64::from(yaw));
            let turn_direction = random.next_gaussian() as f32;
            let turn_magnitude = random.next_float();
            let half_acceleration = yaw_acceleration * 0.5;
            yaw_acceleration =
                half_acceleration + turn_direction * turn_magnitude * self.twistiness;
            yaw += yaw_acceleration * self.turn_factor;
            let block_x = cursor_x.floor() as i32;
            let block_z = cursor_z.floor() as i32;
            let Some(surface) = self.find_carvable_surface(
                world,
                [block_x, previous_surface_y, block_z],
                self.cursor_surface_search_range,
                budget,
            )?
            else {
                continue;
            };
            let progress = step as f32 / branch_length as f32;
            let taper = 1.0 - progress * self.tapering;
            let radius = (self.max_width as f32 * 0.5 * taper).max(0.5);
            let radius_squared = radius * radius;
            let max_depth = ((carve_depth as f32 * taper) as i32).max(1);
            let expanded_radius = radius.ceil() as i32;
            for x in block_x.wrapping_sub(expanded_radius)..=block_x.wrapping_add(expanded_radius) {
                for z in
                    block_z.wrapping_sub(expanded_radius)..=block_z.wrapping_add(expanded_radius)
                {
                    let dx = x.wrapping_sub(block_x) as f32;
                    let dz = z.wrapping_sub(block_z) as f32;
                    if dx * dx + dz * dz > radius_squared {
                        continue;
                    }
                    let key = [x, z];
                    if columns.contains_key(&key) {
                        continue;
                    }
                    let Some(column_surface) = self.find_carvable_surface(
                        world,
                        [x, surface.pos[1], z],
                        self.column_surface_search_range,
                        budget,
                    )?
                    else {
                        continue;
                    };
                    let mut depth = 1;
                    let mut test_pos = [x, column_surface.pos[1].wrapping_sub(1), z];
                    while depth < max_depth
                        && self.carvable_blocks.test(world, test_pos).map_err(query)?
                    {
                        spend(budget)?;
                        depth += 1;
                        test_pos[1] = test_pos[1].wrapping_sub(1);
                    }
                    columns.insert(
                        key,
                        CarveColumn {
                            surface: column_surface,
                            depth: depth - 1,
                        },
                    );
                }
            }
            previous_surface_y = surface.pos[1];
        }
        Ok(())
    }

    /// `CrevasseFeature.sealExternalSides`.
    fn seal_external_sides<W: FeatureWorld + PlacementContext>(
        &self,
        world: &mut W,
        columns: &Columns,
        column: CarveColumn,
        position: [i32; 3],
        placement_block: BlockStateId,
    ) -> TreeResult<(), W::Error> {
        for direction in HORIZONTAL {
            let neighbor = offset(position, direction);
            if self
                .acceptable_barrier
                .test(world, neighbor)
                .map_err(query)?
            {
                continue;
            }
            let neighbor_column = columns.get(&[neighbor[0], neighbor[2]]);
            if neighbor_column.is_some_and(|neighbor| neighbor.contains_y(position[1])) {
                continue;
            }
            let state = read(world, neighbor)?;
            if !self.same_block(state, placement_block) {
                write(world, neighbor, column.surface.block, 2)?;
            }
        }
        Ok(())
    }

    /// `CrevasseFeature.sealFilledBottom`.
    fn seal_filled_bottom<W: FeatureWorld + PlacementContext>(
        &self,
        world: &mut W,
        column: CarveColumn,
        position: [i32; 3],
        fill_block: BlockStateId,
    ) -> TreeResult<(), W::Error> {
        let below = offset(position, Direction::Down);
        if self.acceptable_barrier.test(world, below).map_err(query)? {
            return Ok(());
        }
        let state = read(world, below)?;
        if !self.same_block(state, fill_block) {
            write(world, below, column.surface.block, 2)?;
        }
        Ok(())
    }

    /// `CrevasseFeature.carveColumn`.
    fn carve_column<W: FeatureWorld + PlacementContext, R: RandomSource>(
        &self,
        world: &mut W,
        random: &mut R,
        columns: &Columns,
        column: CarveColumn,
        fill_level: i32,
    ) -> TreeResult<(), W::Error> {
        let air = self.air[0];
        let bottom = column.bottom_y();
        let mut carved_any = false;
        let mut y = column.surface.pos[1];
        while y >= bottom {
            let position = [column.surface.pos[0], y, column.surface.pos[2]];
            let fill = sample_optional(&self.fill_block, world, random, position)?;
            let should_fill = fill.is_some() && y <= fill_level;
            if !should_fill && self.would_expose_side_liquid(world, position)? {
                break;
            }
            let placement = if should_fill {
                fill.expect("fill state was selected")
            } else {
                air
            };
            self.seal_external_sides(world, columns, column, position, placement)?;
            write(world, position, placement, 2)?;
            if should_fill && y == bottom {
                self.seal_filled_bottom(world, column, position, placement)?;
            }
            carved_any = true;
            y = y.wrapping_sub(1);
        }
        if carved_any {
            let surface = sample_optional(&self.surface_block, world, random, column.surface.pos)?;
            if let Some(surface) = surface {
                write(world, column.surface.pos, surface, 2)?;
            }
        }
        Ok(())
    }

    /// `CrevasseFeature.place`.
    pub(crate) fn place<W: FeatureWorld + PlacementContext, R: RandomSource>(
        &self,
        world: &mut W,
        random: &mut R,
        origin: [i32; 3],
    ) -> TreeResult<bool, W::Error> {
        let carve_depth = self.carve_depth.sample(random)?;
        let min_y = world.min_y().map_err(FeatureExecutionError::Query)?;
        if origin[1] <= min_y.wrapping_add(carve_depth) {
            return Ok(false);
        }
        let branch_length = self.max_length / 2;
        let yaw = random.next_float() * (std::f64::consts::PI * 2.0) as f32;
        let fill_depth = self.fill_depth.sample(random)?;
        let mut columns = Columns::new();
        let mut budget = WORK_LIMIT;
        for direction in 0..2 {
            self.append_branch_columns(
                &mut columns,
                world,
                random,
                origin,
                branch_length,
                carve_depth,
                yaw + direction as f32 * std::f64::consts::PI as f32,
                &mut budget,
            )?;
        }
        self.remove_disconnected_columns(&mut columns, origin);
        if columns.len() < self.min_footprint as usize {
            return Ok(false);
        }
        let fill_level = self.fill_level(&columns, origin[1], fill_depth);
        for column in columns.values().copied() {
            self.carve_column(world, random, &columns, column, fill_level)?;
        }
        Ok(true)
    }
}

/// Surface and depth search steps one crevasse may take. Vanilla's ice crevasse (search ranges 8, length 16,
/// width 4, depth up to 10) takes a few thousand; a data pack's search range up to `i32::MAX` would take
/// billions, so placement stops with a work-limit error instead. Searches that finish within it keep their
/// results and random draws.
const WORK_LIMIT: usize = 1 << 20;

fn spend<E>(budget: &mut usize) -> TreeResult<(), E> {
    *budget = budget
        .checked_sub(1)
        .ok_or(FeatureExecutionError::WorkLimit)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        heightmap::HeightmapType,
        worldgen::{anchor::WorldGenerationContext, state_provider::StateProviderBindings},
    };
    use horizon_core::{nbt::Tag, random::LegacyRandom};

    /// Air everywhere above y -64: with nothing carvable every surface search runs its whole range.
    struct OpenAir;
    impl PlacementContext for OpenAir {
        fn generation(&self) -> WorldGenerationContext {
            WorldGenerationContext::new(-64, 384, 8)
        }
        fn min_y(&mut self) -> Result<i32, PlacementQueryError> {
            Ok(-64)
        }
        fn height(&mut self, _: HeightmapType, _: i32, _: i32) -> Result<i32, PlacementQueryError> {
            panic!("a crevasse reads no heightmap")
        }
    }
    impl FeatureWorld for OpenAir {
        type Error = std::convert::Infallible;
        fn block(&mut self, _: [i32; 3]) -> Result<BlockStateId, Self::Error> {
            Ok(BlockStateId(0))
        }
        fn set_block(&mut self, _: [i32; 3], _: BlockStateId, _: i32) -> Result<bool, Self::Error> {
            panic!("nothing is carvable")
        }
    }

    fn registry() -> BlockRegistry {
        let names = ["minecraft:air", "minecraft:stone"];
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            (
                "states",
                Tag::List(
                    names
                        .iter()
                        .map(|name| Tag::compound([("id", Tag::String((*name).into()))]))
                        .collect(),
                ),
            ),
            (
                "defaults",
                Tag::Compound(
                    names
                        .iter()
                        .enumerate()
                        .map(|(id, name)| ((*name).into(), Tag::Int(id as i32)))
                        .collect(),
                ),
            ),
        ]))
        .unwrap()
    }

    /// A data pack's crevasse may search 100,000,000 blocks for each surface (50 million steps down from y 64,
    /// 16 times over); placement stops at the shared work limit instead. Vanilla's range of 8 finishes as before.
    #[test]
    fn a_crevasse_with_a_huge_surface_search_stops_at_the_work_limit() {
        let registry = registry();
        let providers =
            StateProviderBindings::new(&registry, BTreeSet::new(), &BTreeMap::new()).unwrap();
        let stone =
            BlockStateProvider::from_json(r#"{"id":"minecraft:stone"}"#, &providers).unwrap();
        let crevasse = |range: i32| CrevasseFeature {
            max_width: 4,
            max_length: 16,
            min_footprint: 1,
            cursor_surface_search_range: range,
            column_surface_search_range: 8,
            twistiness: 0.0,
            tapering: 0.0,
            turn_factor: 0.0,
            carve_depth: IntProvider::Constant(1),
            fill_depth: IntProvider::Constant(1),
            surface_block: stone.clone(),
            fill_block: stone.clone(),
            carvable_blocks: BlockPredicate::Not(Box::new(BlockPredicate::True)),
            acceptable_barrier: BlockPredicate::True,
            air: [BlockStateId(0); 3],
            defaults: block_defaults(&registry),
        };
        let place =
            |range: i32| crevasse(range).place(&mut OpenAir, &mut LegacyRandom::new(5), [0, 64, 0]);
        assert!(matches!(place(8), Ok(false)));
        assert!(matches!(
            place(100_000_000),
            Err(FeatureExecutionError::WorkLimit)
        ));
    }
}
