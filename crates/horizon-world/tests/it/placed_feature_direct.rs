use horizon_core::random::{LegacyRandom, RandomSource};
use horizon_world::{
    heightmap::HeightmapType,
    registry::BlockStateId,
    worldgen::{
        anchor::WorldGenerationContext,
        feature::{FeatureBlocks, FeatureWorld},
        feature_graph::{FeatureDefinition, FeatureExecutionError, PlacedFeatureDefinition},
        placement::{PlacementContext, PlacementModifier, PlacementQueryError},
        value_provider::IntProvider,
    },
};
use std::collections::HashMap;

#[derive(Default)]
struct RecordingWorld {
    blocks: HashMap<[i32; 3], BlockStateId>,
}

impl PlacementContext for RecordingWorld {
    fn generation(&self) -> WorldGenerationContext {
        WorldGenerationContext::new(0, 64, 32)
    }
    fn min_y(&mut self) -> Result<i32, PlacementQueryError> {
        Ok(0)
    }
    fn height(&mut self, _: HeightmapType, _: i32, _: i32) -> Result<i32, PlacementQueryError> {
        Ok(0)
    }
    fn block_state(&mut self, position: [i32; 3]) -> Result<BlockStateId, PlacementQueryError> {
        Ok(self
            .blocks
            .get(&position)
            .copied()
            .unwrap_or(BlockStateId(0)))
    }
}

impl FeatureWorld for RecordingWorld {
    type Error = std::convert::Infallible;
    fn block(&mut self, pos: [i32; 3]) -> Result<BlockStateId, Self::Error> {
        Ok(self.blocks.get(&pos).copied().unwrap_or(BlockStateId(0)))
    }
    fn set_block(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        _flags: i32,
    ) -> Result<bool, Self::Error> {
        self.blocks.insert(pos, state);
        Ok(true)
    }
}

fn blocks() -> FeatureBlocks {
    FeatureBlocks {
        air: BlockStateId(0),
        stone: BlockStateId(1),
        cobblestone: BlockStateId(2),
        end_stone: BlockStateId(3),
        obsidian: BlockStateId(4),
    }
}

#[test]
fn direct_placed_feature_reaching_biome_filter_returns_missing_top_feature() {
    let feature = PlacedFeatureDefinition {
        feature: Box::new(FeatureDefinition::NoOp),
        placement: vec![PlacementModifier::Biome],
    };
    let mut world = RecordingWorld::default();
    let mut random = LegacyRandom::new(123);
    assert!(matches!(
        feature.place(&mut world, &mut random, [0, 10, 0], blocks()),
        Err(FeatureExecutionError::Query(
            PlacementQueryError::MissingTopFeature
        ))
    ));
    assert!(world.blocks.is_empty());
}

#[test]
fn earlier_modifier_rejecting_positions_skips_biome_filter_and_keeps_random_draws() {
    // Rarity(1_000_000) draws once via next_float() and rejects; Biome is never reached.
    let feature = PlacedFeatureDefinition {
        feature: Box::new(FeatureDefinition::NoOp),
        placement: vec![
            PlacementModifier::Rarity(1_000_000),
            PlacementModifier::Biome,
        ],
    };
    let mut world = RecordingWorld::default();
    let mut random = LegacyRandom::new(42);
    let mut expected = LegacyRandom::new(42);
    let draw = expected.next_float();
    assert!(
        draw >= 1.0 / 1_000_000.0,
        "seed 42 should fail rarity filter"
    );

    assert!(
        !feature
            .place(&mut world, &mut random, [0, 10, 0], blocks())
            .unwrap()
    );
    assert_eq!(
        random.next_long(),
        expected.next_long(),
        "random draws from the earlier modifier are retained"
    );
}

#[test]
fn nested_biome_filter_refusal_does_not_roll_back_earlier_sibling_placement() {
    let first = PlacedFeatureDefinition {
        feature: Box::new(FeatureDefinition::Basic(
            horizon_world::worldgen::feature::BasicFeature::EndPlatform,
        )),
        placement: vec![PlacementModifier::Count(IntProvider::Constant(1))],
    };
    let second = PlacedFeatureDefinition {
        feature: Box::new(FeatureDefinition::NoOp),
        placement: vec![PlacementModifier::Biome],
    };
    let root = PlacedFeatureDefinition {
        feature: Box::new(FeatureDefinition::Sequence(vec![first, second])),
        placement: vec![],
    };
    let mut world = RecordingWorld::default();
    let mut random = LegacyRandom::new(7);
    assert!(matches!(
        root.place(&mut world, &mut random, [0, 10, 0], blocks()),
        Err(FeatureExecutionError::Query(
            PlacementQueryError::MissingTopFeature
        ))
    ));
    assert!(
        !world.blocks.is_empty(),
        "blocks placed before an inner BiomeFilter refusal remain without rollback"
    );
}
