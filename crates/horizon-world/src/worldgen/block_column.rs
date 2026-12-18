//! Ordered column obstruction checks, layer truncation and provider writes.
use super::{
    DecodeError, Object,
    block_feature::FeatureBlockBindings,
    block_predicate::BlockPredicate,
    feature::FeatureWorld,
    placement::{PlacementContext, PlacementQueryError},
    required,
    state_provider::{BlockStateProvider, StateProviderError},
    value_provider::IntProvider,
};
use horizon_core::{
    geometry::Direction,
    random::{InvalidBound, RandomSource},
};
use serde_json::value::RawValue;

#[derive(Clone, Debug)]
struct Layer {
    height: IntProvider,
    provider: BlockStateProvider,
}
#[derive(Clone, Debug)]
pub struct BlockColumnFeature {
    layers: Vec<Layer>,
    direction: Direction,
    allowed: BlockPredicate,
    prioritize_tip: bool,
}
#[derive(Debug)]
pub enum BlockColumnError<E> {
    Random(InvalidBound),
    Provider(StateProviderError<E>),
    Query(PlacementQueryError),
    World(E),
    WorkLimit,
}
impl<E: std::fmt::Display> std::fmt::Display for BlockColumnError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Random(e) => e.fmt(f),
            Self::Provider(e) => e.fmt(f),
            Self::Query(e) => e.fmt(f),
            Self::World(e) => e.fmt(f),
            Self::WorkLimit => f.write_str("block column work limit exceeded"),
        }
    }
}
impl<E: std::error::Error + 'static> std::error::Error for BlockColumnError<E> {}
impl BlockColumnFeature {
    pub fn from_json(json: &str, bindings: &FeatureBlockBindings<'_>) -> Result<Self, DecodeError> {
        Self::decode(json, bindings, 0, &mut 65536)
    }
    pub(crate) fn decode(
        json: &str,
        bindings: &FeatureBlockBindings<'_>,
        depth: usize,
        remaining: &mut usize,
    ) -> Result<Self, DecodeError> {
        if depth > 128 || *remaining == 0 {
            return Err(DecodeError::Field("block column depth or work"));
        }
        *remaining -= 1;
        let object: Object = serde_json::from_str(json)?;
        let values: Vec<Box<RawValue>> = serde_json::from_str(required(&object, "layers")?.get())?;
        let mut layers = Vec::with_capacity(values.len());
        for raw in values {
            let layer: Object = serde_json::from_str(raw.get())?;
            let height = IntProvider::decode(required(&layer, "height")?, depth + 1, remaining)?;
            if height.bounds()[0] < 0 {
                return Err(DecodeError::Field("negative block column height"));
            }
            let (providers, catalog, _) = bindings
                .simple_blocks
                .as_ref()
                .ok_or(DecodeError::Field("block column provider bindings"))?;
            let provider = catalog.provider_with_budget(
                required(&layer, "provider")?.get(),
                providers,
                depth + 1,
                remaining,
            )?;
            layers.push(Layer { height, provider });
        }
        let name: String = serde_json::from_str(required(&object, "direction")?.get())?;
        let direction = match name.as_str() {
            "down" => Direction::Down,
            "up" => Direction::Up,
            "north" => Direction::North,
            "south" => Direction::South,
            "west" => Direction::West,
            "east" => Direction::East,
            _ => return Err(DecodeError::Field("block column direction")),
        };
        let allowed = BlockPredicate::decode_with_blocks(
            required(&object, "allowed_placement")?.get(),
            depth + 1,
            remaining,
            Some(bindings),
        )?;
        let prioritize_tip = serde_json::from_str(required(&object, "prioritize_tip")?.get())?;
        Ok(Self {
            layers,
            direction,
            allowed,
            prioritize_tip,
        })
    }
    pub fn place<W: FeatureWorld + PlacementContext>(
        &self,
        world: &mut W,
        random: &mut impl RandomSource,
        origin: [i32; 3],
    ) -> Result<bool, BlockColumnError<W::Error>> {
        // Vanilla columns have a couple of layers; keep the sampled heights
        // on the stack for them instead of allocating per placement.
        const INLINE_LAYERS: usize = 8;
        const WORK_LIMIT: i32 = 1_048_576;
        let mut inline_heights = [0_i32; INLINE_LAYERS];
        let mut heap_heights: Vec<i32> = Vec::new();
        let heights: &mut [i32] = if self.layers.len() <= INLINE_LAYERS {
            &mut inline_heights[..self.layers.len()]
        } else {
            heap_heights.resize(self.layers.len(), 0);
            &mut heap_heights
        };
        let mut total = 0_i32;
        for (slot, layer) in heights.iter_mut().zip(&self.layers) {
            let height = layer
                .height
                .sample(random)
                .map_err(BlockColumnError::Random)?;
            total = total.wrapping_add(height);
            *slot = height;
        }
        if total == 0 {
            return Ok(false);
        }
        let step = self.direction.normal();
        let advance = |p: [i32; 3]| std::array::from_fn(|i| p[i].wrapping_add(step[i]));
        // Charge the work limit in bulk instead of per cell: the query phase
        // charges the cells it tested (capped at the limit, where the next
        // per-cell charge would have failed), and each write layer charges
        // the cells it wrote before the limit error is raised. The tested
        // cells, written cells, provider draws and error points are the same
        // as the per-cell charges.
        let mut budget = WORK_LIMIT as usize;
        if matches!(self.allowed, BlockPredicate::True) {
            // A true predicate accepts every cell and reads no world state.
            if total > WORK_LIMIT {
                return Err(BlockColumnError::WorkLimit);
            }
            budget -= total.max(0) as usize;
        } else {
            let query_limit = total.clamp(0, WORK_LIMIT);
            let mut query_position = advance(origin);
            let mut tested = query_limit;
            let mut refused = false;
            for index in 0..query_limit {
                if !self
                    .allowed
                    .test(world, query_position)
                    .map_err(BlockColumnError::Query)?
                {
                    truncate(heights, total, index, self.prioritize_tip);
                    tested = index + 1;
                    refused = true;
                    break;
                }
                query_position = advance(query_position);
            }
            if !refused && total > WORK_LIMIT {
                return Err(BlockColumnError::WorkLimit);
            }
            budget -= tested as usize;
        }
        let mut position = origin;
        for (layer, height) in self.layers.iter().zip(heights.iter().copied()) {
            let cells = height.max(0) as usize;
            let writable = cells.min(budget);
            for _ in 0..writable {
                let state = layer
                    .provider
                    .get_state(world, random, position)
                    .map_err(BlockColumnError::Provider)?;
                world
                    .set_block(position, state, 2)
                    .map_err(BlockColumnError::World)?;
                position = advance(position);
            }
            budget -= writable;
            if writable < cells {
                return Err(BlockColumnError::WorkLimit);
            }
        }
        Ok(true)
    }
}
fn truncate(heights: &mut [i32], total: i32, allowed: i32, prioritize_tip: bool) {
    let mut remove = total.wrapping_sub(allowed);
    for offset in 0..heights.len() {
        if remove <= 0 {
            break;
        }
        let index = if prioritize_tip {
            offset
        } else {
            heights.len() - 1 - offset
        };
        let count = heights[index].min(remove);
        remove = remove.wrapping_sub(count);
        heights[index] = heights[index].wrapping_sub(count);
    }
}

#[cfg(test)]
mod ceiling_tests {
    use super::*;
    use crate::{
        block_placement::BlockPlacementBindings,
        block_properties::BlockPropertiesRegistry,
        collision::CachedCollisionRegistry,
        heightmap::HeightmapType,
        registry::{BlockRegistry, BlockStateId},
        worldgen::{
            anchor::WorldGenerationContext,
            placement::PlacementQueryError,
            state_provider::{StateProviderBindings, StateProviderCatalog},
        },
    };
    use horizon_core::{nbt::Tag, random::LegacyRandom};
    use std::collections::{BTreeMap, BTreeSet};

    fn with_bindings<R>(f: impl FnOnce(&FeatureBlockBindings<'_>, &BlockRegistry) -> R) -> R {
        let names = [
            "minecraft:air",
            "minecraft:cave_air",
            "minecraft:void_air",
            "minecraft:stone",
        ];
        let mut states: Vec<Tag> = names
            .iter()
            .map(|name| Tag::String((*name).into()))
            .collect();
        // Placement binds all 2 * 3^4 moss transitions, even for columns that
        // only use stone. These are synthetic states, not prepared game data.
        for bottom in ["false", "true"] {
            for code in 0..81 {
                let mut n = code;
                let mut props = BTreeMap::from([("bottom".into(), Tag::String(bottom.into()))]);
                for side in ["north", "east", "south", "west"] {
                    props.insert(
                        side.into(),
                        Tag::String(["none", "low", "tall"][n % 3].into()),
                    );
                    n /= 3;
                }
                states.push(Tag::compound([
                    ("id", Tag::String("minecraft:pale_moss_carpet".into())),
                    ("properties", Tag::Compound(props)),
                ]));
            }
        }
        let mut defaults: BTreeMap<_, _> = names
            .iter()
            .enumerate()
            .map(|(i, name)| ((*name).into(), Tag::Int(i as i32)))
            .collect();
        defaults.insert("minecraft:pale_moss_carpet".into(), Tag::Int(4));
        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states.clone())),
            ("defaults", Tag::Compound(defaults)),
        ]))
        .unwrap();
        let empty = Tag::compound([
            ("x", Tag::LongArray(vec![0])),
            ("y", Tag::LongArray(vec![0])),
            ("z", Tag::LongArray(vec![0])),
            ("occupied", Tag::ByteArray(vec![])),
            ("cube", Tag::Byte(0)),
            ("cube_axes", Tag::Byte(0)),
            ("discrete_min", Tag::IntArray(vec![0; 3])),
            ("discrete_max", Tag::IntArray(vec![0; 3])),
        ]);
        let collision_tag = Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states.clone())),
            ("shapes", Tag::List(vec![empty])),
            ("cached_shapes", Tag::IntArray(vec![0; states.len()])),
        ]);
        let collisions = CachedCollisionRegistry::from_nbt(&collision_tag, &registry).unwrap();
        let blocks = names
            .iter()
            .copied()
            .chain(["minecraft:pale_moss_carpet"])
            .map(|name| (name.into(), Tag::Byte(0)))
            .collect();
        let properties = BlockPropertiesRegistry::from_nbt(
            &Tag::compound([
                ("DataVersion", Tag::Int(crate::DATA_VERSION)),
                ("states", Tag::List(states)),
                ("blocks", Tag::Compound(blocks)),
                ("occlusion", collision_tag),
            ]),
            &collisions,
        )
        .unwrap();
        let providers =
            StateProviderBindings::new(&registry, BTreeSet::new(), &BTreeMap::new()).unwrap();
        let catalog = StateProviderCatalog::from_resources(&BTreeMap::new()).unwrap();
        let placement =
            BlockPlacementBindings::new(&registry, &properties, &BTreeSet::new(), &BTreeSet::new())
                .unwrap();
        let bindings = FeatureBlockBindings::new(&registry, BTreeSet::new())
            .unwrap()
            .with_state_providers(providers, catalog, placement)
            .unwrap();
        f(&bindings, &registry)
    }

    #[test]
    fn column_layer_ceiling() {
        with_bindings(|bindings, _registry| {
            let layer = r#"{"height":0,"provider":{"id":"minecraft:stone"}}"#;
            let json = format!(
                r#"{{"layers":[{}],"direction":"up","allowed_placement":{{"type":"true"}},"prioritize_tip":false}}"#,
                vec![layer; 8193].join(",")
            );
            let feature = BlockColumnFeature::from_json(&json, bindings).unwrap();
            assert_eq!(feature.layers.len(), 8193);
            assert_eq!(feature.layers.last().unwrap().height.bounds(), [0, 0]);
        });
    }

    struct RecordingWorld {
        air: BlockStateId,
        blocks: BTreeMap<[i32; 3], BlockStateId>,
        writes: Vec<([i32; 3], BlockStateId, i32)>,
        tag_queries: usize,
    }
    impl RecordingWorld {
        fn new(registry: &BlockRegistry) -> Self {
            Self {
                air: registry.default_state("minecraft:air").unwrap(),
                blocks: BTreeMap::new(),
                writes: Vec::new(),
                tag_queries: 0,
            }
        }
        fn state_at(&self, position: [i32; 3]) -> BlockStateId {
            self.blocks.get(&position).copied().unwrap_or(self.air)
        }
        fn state(registry: &BlockRegistry, name: &str) -> BlockStateId {
            registry.default_state(name).unwrap()
        }
    }
    impl FeatureWorld for RecordingWorld {
        type Error = String;
        fn block(&mut self, position: [i32; 3]) -> Result<BlockStateId, String> {
            Ok(self.state_at(position))
        }
        fn set_block(
            &mut self,
            position: [i32; 3],
            state: BlockStateId,
            flags: i32,
        ) -> Result<bool, String> {
            self.writes.push((position, state, flags));
            Ok(true)
        }
    }
    impl PlacementContext for RecordingWorld {
        fn generation(&self) -> WorldGenerationContext {
            WorldGenerationContext::new(-64, 384, 63)
        }
        fn min_y(&mut self) -> Result<i32, PlacementQueryError> {
            Ok(-64)
        }
        fn height(&mut self, _: HeightmapType, _: i32, _: i32) -> Result<i32, PlacementQueryError> {
            Err(PlacementQueryError::Unavailable)
        }
        fn block_matches_tag(
            &mut self,
            position: [i32; 3],
            _tag: &str,
        ) -> Result<bool, PlacementQueryError> {
            self.tag_queries += 1;
            Ok(self.state_at(position) == self.air)
        }
        fn block_state(&mut self, position: [i32; 3]) -> Result<BlockStateId, PlacementQueryError> {
            Ok(self.state_at(position))
        }
    }
    const TRUE_PREDICATE: &str = "{\"type\":\"true\"}";
    const AIR_TAG_PREDICATE: &str =
        "{\"type\":\"minecraft:matching_block_tag\",\"tag\":\"minecraft:air\"}";
    fn column_feature(
        bindings: &FeatureBlockBindings<'_>,
        layers: &str,
        direction: &str,
        allowed: &str,
        prioritize_tip: bool,
    ) -> BlockColumnFeature {
        let json = format!(
            "{{\"layers\":[{layers}],\"direction\":\"{direction}\",\"allowed_placement\":{allowed},\"prioritize_tip\":{prioritize_tip}}}"
        );
        BlockColumnFeature::from_json(&json, bindings).unwrap()
    }
    fn layer(height: i32, block: &str) -> String {
        format!("{{\"height\":{height},\"provider\":{{\"id\":\"minecraft:{block}\"}}}}")
    }

    #[test]
    fn column_writes_layers_up() {
        with_bindings(|bindings, registry| {
            let stone = RecordingWorld::state(registry, "minecraft:stone");
            let cave_air = RecordingWorld::state(registry, "minecraft:cave_air");
            let layers = format!("{},{}", layer(2, "stone"), layer(1, "cave_air"));
            let feature = column_feature(bindings, &layers, "up", TRUE_PREDICATE, false);
            let mut world = RecordingWorld::new(registry);
            let mut random = LegacyRandom::new(7);
            assert!(feature.place(&mut world, &mut random, [4, 10, -2]).unwrap());
            assert_eq!(
                world.writes,
                vec![
                    ([4, 10, -2], stone, 2),
                    ([4, 11, -2], stone, 2),
                    ([4, 12, -2], cave_air, 2),
                ]
            );
            assert_eq!(world.tag_queries, 0);
        });
    }

    #[test]
    fn column_advances_along_each_axis_direction() {
        with_bindings(|bindings, registry| {
            let stone = RecordingWorld::state(registry, "minecraft:stone");
            for (direction, origin, expected) in [
                ("down", [0, 10, 0], [[0, 10, 0], [0, 9, 0]]),
                ("north", [5, 0, 5], [[5, 0, 5], [5, 0, 4]]),
                ("south", [0, 0, 5], [[0, 0, 5], [0, 0, 6]]),
                ("west", [5, 0, 0], [[5, 0, 0], [4, 0, 0]]),
                ("east", [5, 0, 0], [[5, 0, 0], [6, 0, 0]]),
            ] {
                let feature = column_feature(
                    bindings,
                    &layer(2, "stone"),
                    direction,
                    TRUE_PREDICATE,
                    false,
                );
                let mut world = RecordingWorld::new(registry);
                let mut random = LegacyRandom::new(7);
                assert!(feature.place(&mut world, &mut random, origin).unwrap());
                assert_eq!(
                    world.writes,
                    vec![(expected[0], stone, 2), (expected[1], stone, 2)]
                );
            }
        });
    }

    #[test]
    fn column_truncates_at_first_refused_cell() {
        with_bindings(|bindings, registry| {
            let stone = RecordingWorld::state(registry, "minecraft:stone");
            let cave_air = RecordingWorld::state(registry, "minecraft:cave_air");
            let layers = format!("{},{}", layer(2, "stone"), layer(3, "cave_air"));
            for (prioritize_tip, expected_state) in [(false, stone), (true, cave_air)] {
                let feature =
                    column_feature(bindings, &layers, "up", AIR_TAG_PREDICATE, prioritize_tip);
                let mut world = RecordingWorld::new(registry);
                world.blocks.insert([0, 3, 0], stone);
                let mut random = LegacyRandom::new(7);
                assert!(feature.place(&mut world, &mut random, [0, 0, 0]).unwrap());
                assert_eq!(
                    world.writes,
                    vec![
                        ([0, 0, 0], expected_state, 2),
                        ([0, 1, 0], expected_state, 2),
                    ]
                );
                assert_eq!(world.tag_queries, 3);
            }
            // Refused at the first queried cell: nothing written, still true.
            let feature = column_feature(bindings, &layers, "up", AIR_TAG_PREDICATE, false);
            let mut world = RecordingWorld::new(registry);
            world.blocks.insert([0, 1, 0], stone);
            let mut random = LegacyRandom::new(7);
            assert!(feature.place(&mut world, &mut random, [0, 0, 0]).unwrap());
            assert!(world.writes.is_empty());
            assert_eq!(world.tag_queries, 1);
        });
    }

    #[test]
    fn column_with_zero_total_height_places_nothing() {
        with_bindings(|bindings, registry| {
            let feature =
                column_feature(bindings, &layer(0, "stone"), "up", AIR_TAG_PREDICATE, false);
            let mut world = RecordingWorld::new(registry);
            let mut random = LegacyRandom::new(7);
            assert!(!feature.place(&mut world, &mut random, [0, 0, 0]).unwrap());
            assert!(world.writes.is_empty());
            assert_eq!(world.tag_queries, 0);
        });
    }

    #[test]
    fn column_query_phase_stops_at_the_work_limit() {
        with_bindings(|bindings, registry| {
            let stone = RecordingWorld::state(registry, "minecraft:stone");
            let feature = column_feature(
                bindings,
                &layer(1_048_577, "stone"),
                "up",
                AIR_TAG_PREDICATE,
                false,
            );
            let mut world = RecordingWorld::new(registry);
            world.blocks.insert([0, 1_048_577, 0], stone);
            let mut random = LegacyRandom::new(7);
            assert!(matches!(
                feature.place(&mut world, &mut random, [0, 0, 0]),
                Err(BlockColumnError::WorkLimit)
            ));
            assert!(world.writes.is_empty());
            assert_eq!(world.tag_queries, 1_048_576);
        });
    }

    #[test]
    fn column_work_limit_charges_query_and_write_phases() {
        with_bindings(|bindings, registry| {
            // Query and write charges of exactly the limit fit.
            let feature = column_feature(
                bindings,
                &layer(524_288, "stone"),
                "up",
                TRUE_PREDICATE,
                false,
            );
            let mut world = RecordingWorld::new(registry);
            let mut random = LegacyRandom::new(7);
            assert!(feature.place(&mut world, &mut random, [0, 0, 0]).unwrap());
            assert_eq!(world.writes.len(), 524_288);
            assert_eq!(world.writes.first().unwrap().0, [0, 0, 0]);
            assert_eq!(world.writes.last().unwrap().0, [0, 524_287, 0]);
            // One more cell: the write phase stops where the charge runs out.
            let feature = column_feature(
                bindings,
                &layer(524_289, "stone"),
                "up",
                TRUE_PREDICATE,
                false,
            );
            let mut world = RecordingWorld::new(registry);
            let mut random = LegacyRandom::new(7);
            assert!(matches!(
                feature.place(&mut world, &mut random, [0, 0, 0]),
                Err(BlockColumnError::WorkLimit)
            ));
            assert_eq!(world.writes.len(), 524_287);
            assert_eq!(world.writes.last().unwrap().0, [0, 524_286, 0]);
        });
    }

    #[test]
    fn column_with_many_layers_keeps_layer_order() {
        with_bindings(|bindings, registry| {
            let stone = RecordingWorld::state(registry, "minecraft:stone");
            let cave_air = RecordingWorld::state(registry, "minecraft:cave_air");
            let layers = (0..9)
                .map(|index| layer(1, if index % 2 == 0 { "stone" } else { "cave_air" }))
                .collect::<Vec<_>>()
                .join(",");
            let feature = column_feature(bindings, &layers, "up", TRUE_PREDICATE, false);
            let mut world = RecordingWorld::new(registry);
            let mut random = LegacyRandom::new(7);
            assert!(feature.place(&mut world, &mut random, [0, 0, 0]).unwrap());
            assert_eq!(world.writes.len(), 9);
            for (index, write) in world.writes.iter().enumerate() {
                assert_eq!(write.0, [0, index as i32, 0]);
                assert_eq!(write.1, if index % 2 == 0 { stone } else { cave_air });
            }
        });
    }
}
