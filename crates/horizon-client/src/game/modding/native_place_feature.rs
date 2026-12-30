//! Server mod host calls for placing configured features (`LevelRef::place_feature`) and
//! placed features (`LevelRef::place_placed_feature`).
use super::Game;
use horizon_world::worldgen::live::PlacedFeatureOutcome;
use mod_api::{LevelRef, PlaceFeatureRefusal};

impl Game<'_> {
    fn check_place_feature_access(
        &self,
        level: LevelRef,
        feature: &str,
        pos: [i32; 3],
    ) -> Result<(), PlaceFeatureRefusal> {
        if !self.is_logical_server() {
            return Err(PlaceFeatureRefusal::Client);
        }
        if !self.level_handle_current(level) {
            return Err(PlaceFeatureRefusal::Stale);
        }
        if self.dim.key() != level.dimension() {
            return Err(PlaceFeatureRefusal::NotInPlace);
        }
        if !self.native_level_write_allowed(level, pos) {
            return Err(PlaceFeatureRefusal::NotLoaded);
        }
        let (cx, cz) = (pos[0] >> 4, pos[2] >> 4);
        for x in (cx - 1)..=(cx + 1) {
            for z in (cz - 1)..=(cz + 1) {
                if !self.world.chunks.contains_key(&(x, z)) {
                    return Err(PlaceFeatureRefusal::NotLoaded);
                }
            }
        }
        if !feature.contains(':') {
            return Err(PlaceFeatureRefusal::UnknownFeature);
        }
        Ok(())
    }

    /// Place a `worldgen/configured_feature` by id at `pos`, matching `/place feature`.
    pub(super) fn level_place_feature(
        &mut self,
        level: LevelRef,
        feature: &str,
        pos: [i32; 3],
    ) -> Result<bool, PlaceFeatureRefusal> {
        self.check_place_feature_access(level, feature, pos)?;
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let (placed, entities) = self
            .with_level(|b, level, ticks| b.place_feature(level, ticks, feature, at))
            .ok_or(PlaceFeatureRefusal::UnknownFeature)?;
        for entity in entities {
            self.spawn_entity_from_nbt(horizon_core::nbt::Tag::Compound(entity));
        }
        let _ = self.process_level_events();
        Ok(placed)
    }

    /// Place a `worldgen/placed_feature` by id at `pos` using direct placement (no top feature).
    pub(super) fn level_place_placed_feature(
        &mut self,
        level: LevelRef,
        feature: &str,
        pos: [i32; 3],
    ) -> Result<bool, PlaceFeatureRefusal> {
        self.check_place_feature_access(level, feature, pos)?;
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let (outcome, entities) =
            self.with_level(|b, level, ticks| b.place_placed_feature(level, ticks, feature, at));
        if matches!(outcome, PlacedFeatureOutcome::UnknownFeature) {
            return Err(PlaceFeatureRefusal::UnknownFeature);
        }
        for entity in entities {
            self.spawn_entity_from_nbt(horizon_core::nbt::Tag::Compound(entity));
        }
        let _ = self.process_level_events();
        match outcome {
            PlacedFeatureOutcome::Placed(placed) => Ok(placed),
            PlacedFeatureOutcome::BiomeFilter => Err(PlaceFeatureRefusal::BiomeFilter),
            PlacedFeatureOutcome::UnknownFeature => Err(PlaceFeatureRefusal::UnknownFeature),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_client::chunk::Chunk;
    use std::sync::Arc;

    fn load_ring(game: &mut Game<'_>, center: [i32; 2]) {
        for cx in (center[0] - 1)..=(center[0] + 1) {
            for cz in (center[1] - 1)..=(center[1] + 1) {
                game.world
                    .chunks
                    .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn place_feature_places_tree_and_leaves_stone_untouched_when_no_room() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.install_live_features();
            load_ring(game, [0, 0]);
            let registry = &game.pack.assets.registry;
            let grass = registry.default_state("minecraft:grass_block").unwrap();
            let stone = registry.default_state("minecraft:stone").unwrap();
            game.world.set(0, 63, 0, grass).unwrap();
            let level = game.level(game.dim.id()).unwrap();
            assert_eq!(
                game.level_place_feature(level, "minecraft:oak", [0, 64, 0]),
                Ok(true)
            );
            let trunk = game.world.block(0, 64, 0);
            assert_eq!(&*game.res.facts().get(trunk).name, "minecraft:oak_log");

            // Bury the origin in stone: no room -> Ok(false) and stone stays untouched.
            for x in -2..=2 {
                for y in 63..=72 {
                    for z in -2..=2 {
                        game.world.set(8 + x, y, 8 + z, stone).unwrap();
                    }
                }
            }
            assert_eq!(
                game.level_place_feature(level, "minecraft:oak", [8, 64, 8]),
                Ok(false)
            );
            assert_eq!(game.world.block(8, 64, 8), stone);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn place_feature_refuses_stale_not_in_place_not_loaded_and_unknown() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let level = game.level(game.dim.id()).unwrap();

            // Stale epoch.
            let stale = LevelRef::new(mod_api::WorldEpoch::new(0), level.dimension());
            assert_eq!(
                game.level_place_feature(stale, "minecraft:oak", [0, 64, 0]),
                Err(PlaceFeatureRefusal::Stale)
            );

            // Different dimension (not in place).
            let nether = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
            assert_eq!(
                game.level_place_feature(nether, "minecraft:oak", [0, 64, 0]),
                Err(PlaceFeatureRefusal::NotInPlace)
            );

            // Missing ring chunk -> NotLoaded.
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            assert_eq!(
                game.level_place_feature(level, "minecraft:oak", [0, 64, 0]),
                Err(PlaceFeatureRefusal::NotLoaded)
            );

            // Load full 3x3 ring.
            load_ring(game, [0, 0]);

            // Out of build height -> NotLoaded.
            assert_eq!(
                game.level_place_feature(level, "minecraft:oak", [0, 10_000, 0]),
                Err(PlaceFeatureRefusal::NotLoaded)
            );

            // Missing namespace -> UnknownFeature.
            assert_eq!(
                game.level_place_feature(level, "oak", [0, 64, 0]),
                Err(PlaceFeatureRefusal::UnknownFeature)
            );

            // Unknown id -> UnknownFeature.
            assert_eq!(
                game.level_place_feature(level, "minecraft:nope", [0, 64, 0]),
                Err(PlaceFeatureRefusal::UnknownFeature)
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn place_placed_feature_places_without_biome_filter_and_refuses_biome_filter() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.install_live_features();
            load_ring(game, [0, 0]);
            let registry = &game.pack.assets.registry;
            let grass = registry.default_state("minecraft:grass_block").unwrap();
            game.world.set(0, 63, 0, grass).unwrap();
            let level = game.level(game.dim.id()).unwrap();

            // `minecraft:oak_checked` has only a block_predicate_filter (no biome filter).
            assert_eq!(
                game.level_place_placed_feature(level, "minecraft:oak_checked", [0, 64, 0]),
                Ok(true)
            );
            let trunk = game.world.block(0, 64, 0);
            assert_eq!(&*game.res.facts().get(trunk).name, "minecraft:oak_log");

            // `minecraft:ore_dirt` always reaches its biome filter -> refused as BiomeFilter
            // (`minecraft:trees_plains` mostly rolls no tree before it).
            assert_eq!(
                game.level_place_placed_feature(level, "minecraft:ore_dirt", [0, 64, 0]),
                Err(PlaceFeatureRefusal::BiomeFilter)
            );

            // Unknown placed feature id -> UnknownFeature.
            assert_eq!(
                game.level_place_placed_feature(level, "minecraft:nope", [0, 64, 0]),
                Err(PlaceFeatureRefusal::UnknownFeature)
            );
        });
    }
}
