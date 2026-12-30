//! `fire_odds` answered by a block Part with the asked block's position and face (arismoko/horizon#3185): the
//! Part's answer for one face makes the fire beside that face valid, and the other faces keep
//! vanilla's table.
use super::native_entity_refs::tests::with_game;
use horizon_core::{geometry::Direction, position::BlockPos};
use mod_api::{self, BlockPart, FireOddsEvent, Hooks, LevelHost, Registrar};

/// Glass that ignites from its west face only.
struct WestFace;

#[mod_api::horizon_part]
impl BlockPart for WestFace {
    fn fire_odds(&self, _: &dyn LevelHost, event: &mut FireOddsEvent) -> Option<(i32, i32)> {
        (event.face == Direction::West).then_some((5, 0))
    }
}

struct FireOddsMod;

#[mod_api::__subscriptions]
impl Hooks for FireOddsMod {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let glass = r.block_key("minecraft:glass");
        r.block_part(glass, WestFace);
    }
}

#[test]
#[ignore = "daily"]
fn a_block_part_answers_fire_odds_for_one_face() {
    use horizon_client::chunk::Chunk;
    use std::sync::Arc;

    let mods: mod_api::Mods =
        vec![mod_api::ModEntry::new("fire_odds", Box::new(FireOddsMod))].into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = &game.pack.assets.registry;
            let glass = registry.default_state("minecraft:glass").unwrap();
            let fire = registry.default_state("minecraft:fire").unwrap();
            game.world.set(1, 65, 0, glass).unwrap();
            // Fire in the air at `x`, beside the glass, with air below it: it
            // stands only beside a flammable face.
            let stands = |game: &mut super::Game<'_>, x: i32| {
                game.with_level(|b, level, ticks| {
                    b.can_survive(level, ticks, BlockPos::new(x, 65, 0), fire)
                })
            };
            assert!(stands(game, 0), "the Part makes the west face flammable");
            assert!(!stands(game, 2), "the east face keeps vanilla's never");
            // A client's copy of the level asks no Part.
            game.options.dedicated = None;
            game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
            assert!(!stands(game, 0));
        })
    });
}

#[test]
#[ignore = "daily"]
fn the_fire_odds_read_takes_the_parts_answer_then_vanillas_table() {
    use crate::game::api_values::TryIntoApi;
    use horizon_client::chunk::Chunk;
    use horizon_world::level::BlockMaps;
    use mod_api::{LevelReadError, LevelRef, WorldEpoch};
    use serde_json::json;
    use std::sync::Arc;

    let mods: mod_api::Mods =
        vec![mod_api::ModEntry::new("fire_odds", Box::new(FireOddsMod))].into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = &game.pack.assets.registry;
            let glass = registry
                .default_state("minecraft:glass")
                .unwrap()
                .try_into_api()
                .unwrap();
            let planks = registry
                .default_state("minecraft:oak_planks")
                .unwrap()
                .try_into_api()
                .unwrap();
            let wool = registry
                .default_state("minecraft:white_wool")
                .unwrap()
                .try_into_api()
                .unwrap();
            let wet_slab = game
                .block_state_id("minecraft:oak_slab[waterlogged=true]")
                .unwrap()
                .try_into_api()
                .unwrap();

            let level = game.level("minecraft:overworld").unwrap();
            let pos = [1, 65, 0];

            // Block part answers for its west face; other faces fall through to vanilla's table.
            assert_eq!(
                level.fire_odds(game, pos, glass, Direction::West),
                Ok((5, 0))
            );
            assert_eq!(
                level.fire_odds(game, pos, glass, Direction::East),
                Ok((0, 0))
            );

            // Vanilla flammability table.
            assert_eq!(
                level.fire_odds(game, pos, planks, Direction::Up),
                Ok((5, 20))
            );
            assert_eq!(
                level.fire_odds(game, pos, wool, Direction::North),
                Ok((30, 60))
            );

            // Waterlogged states never burn.
            assert_eq!(
                level.fire_odds(game, pos, wet_slab, Direction::Up),
                Ok((0, 0))
            );

            // Data map sits between the block part and vanilla's table.
            let flammable = json!({"ignite_odds": 7, "burn_odds": 40});
            let b = game.res.behaviours();
            let rank = |name: &str| {
                b.table
                    .block_by_name(name)
                    .map_or(u32::MAX, |id| u32::from(id.0))
            };
            b.set_block_maps(Some(Arc::new(BlockMaps::from_values(
                [("minecraft:glass", &flammable)],
                std::iter::empty::<(&str, &serde_json::Value)>(),
                std::iter::empty::<(&str, &serde_json::Value)>(),
                rank,
            ))));
            assert_eq!(
                level.fire_odds(game, pos, glass, Direction::West),
                Ok((5, 0)),
                "block part takes priority over neoforge:flammable data map"
            );
            assert_eq!(
                level.fire_odds(game, pos, glass, Direction::East),
                Ok((7, 40)),
                "neoforge:flammable data map takes priority over vanilla table"
            );
            b.set_block_maps(None);

            // Unloaded and out-of-height positions return Unavailable; stale level returns Stale.
            assert_eq!(
                level.fire_odds(game, [100, 65, 0], planks, Direction::Up),
                Err(LevelReadError::Unavailable)
            );
            assert_eq!(
                level.fire_odds(game, [1, 4000, 0], planks, Direction::Up),
                Err(LevelReadError::Unavailable)
            );
            let stale = LevelRef::new(WorldEpoch::new(u64::MAX), level.dimension());
            assert_eq!(
                stale.fire_odds(game, pos, planks, Direction::Up),
                Err(LevelReadError::Stale)
            );
        })
    });
}

#[test]
#[ignore = "daily"]
fn fire_odds_view_answers_has_item_capability() {
    use crate::game::api_values::TryIntoApi;
    use horizon_client::{chunk::Chunk, containers::BlockEntity};
    use std::sync::{Arc, Mutex};

    struct InspectItemCap(Arc<Mutex<Vec<Option<bool>>>>);

    #[mod_api::horizon_part]
    impl BlockPart for InspectItemCap {
        fn fire_odds(&self, level: &dyn LevelHost, _: &mut FireOddsEvent) -> Option<(i32, i32)> {
            let mut seen = self.0.lock().unwrap();
            seen.push(level.has_item_capability([2, 65, 0], None));
            seen.push(level.has_item_capability([3, 65, 0], None));
            seen.push(level.has_item_capability([100, 65, 0], None));
            Some((1, 2))
        }
    }

    struct InspectMod(Arc<Mutex<Vec<Option<bool>>>>);

    #[mod_api::__subscriptions]
    impl Hooks for InspectMod {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let glass = r.block_key("minecraft:glass");
            r.block_part(glass, InspectItemCap(Arc::clone(&self.0)));
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "fire_odds_item_cap",
        Box::new(InspectMod(Arc::clone(&seen))),
    )]
    .into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = &game.pack.assets.registry;
            let glass = registry
                .default_state("minecraft:glass")
                .unwrap()
                .try_into_api()
                .unwrap();
            let chest = registry.default_state("minecraft:chest").unwrap();
            let stone = registry.default_state("minecraft:stone").unwrap();
            game.world.set(2, 65, 0, chest).unwrap();
            game.world.block_entities.insert(
                (2, 65, 0),
                BlockEntity::for_block("minecraft:chest").unwrap(),
            );
            game.world.set(3, 65, 0, stone).unwrap();

            let level = game.level("minecraft:overworld").unwrap();
            assert_eq!(
                level.fire_odds(game, [1, 65, 0], glass, Direction::West),
                Ok((1, 2))
            );
            assert_eq!(
                *seen.lock().unwrap(),
                vec![Some(true), Some(false), None],
                "FireOddsView must answer has_item_capability for resident blocks and None for unloaded"
            );
            assert!(!game.world.loaded(100, 0));
        })
    });
}
