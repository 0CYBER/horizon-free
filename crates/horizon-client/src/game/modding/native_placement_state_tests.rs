//! `LevelRef::state_for_placement`: dry-run `Block.getStateForPlacement(BlockPlaceContext)`
//! through the public server level handle without mutating the world, advancing RNG,
//! scheduling live ticks, or draining queued spills.

use super::native_entity_refs::tests::with_game;
use crate::game::execution_role::ExecutionRole;
use horizon_client::chunk::Chunk;
use horizon_core::{geometry::Direction, position::BlockPos, random::RandomSource};
use mod_api::{
    self, BlockKey, BlockPart, BlockState, Hooks, LevelHost, LevelReadError, PlacementContext,
    PlacementSource, Registrar, StateForPlacementEvent, WorldEpoch,
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU8, Ordering},
};

fn setup_loaded(game: &mut super::Game<'_>) -> mod_api::LevelRef {
    game.options.dedicated = Some(Vec::new());
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.level(game.dim.id()).unwrap()
}

fn state_prop(game: &super::Game<'_>, state: BlockState, key: &str) -> Option<String> {
    use super::api_values::TryIntoEngine;
    let id: horizon_world::registry::BlockStateId = state.try_into_engine(&()).ok()?;
    let entry = game.pack.assets.registry.state(id)?;
    entry
        .properties
        .iter()
        .find(|(k, _)| k.as_str() == key)
        .map(|(_, v)| v.to_string())
}

#[test]
#[ignore = "daily"]
fn vanilla_placement_candidates_nether_bounds_and_no_side_effects() {
    with_game(|game| {
        let level = setup_loaded(game);
        let stairs = game.block_key("minecraft:oak_stairs").unwrap();
        let log = game.block_key("minecraft:oak_log").unwrap();
        let lamp = game.block_key("minecraft:redstone_lamp").unwrap();
        let door = game.block_key("minecraft:oak_door").unwrap();
        let air = game.world.block(4, 64, 4);

        // Queue a spill to prove the dry-run query never flushes/drains it.
        game.spill.orbs.push(([4.5, 64.5, 4.5], 5, 1));
        let spill_before = game.spill.orbs.len();
        let rng_next_before = game.world.random.clone().next_int();
        let ticks_before = game.block_ticks.blocks.count();

        // 1. Oak stairs: facing from yaw (facing east = -90), top half from hit.y > 0.5.
        let mut ctx = PlacementContext::new(BlockPos::new(4, 64, 4), Direction::North, None);
        ctx.source = PlacementSource::Player {
            yaw: -90.0,
            pitch: 0.0,
            sneaking: false,
        };
        ctx.hit = [4.5, 64.75, 4.0];
        let placed_stairs = level
            .state_for_placement(game, stairs, &ctx)
            .unwrap()
            .expect("oak_stairs should yield a state");
        assert_eq!(
            state_prop(game, placed_stairs, "facing").as_deref(),
            Some("east")
        );
        assert_eq!(
            state_prop(game, placed_stairs, "half").as_deref(),
            Some("top")
        );

        let directional =
            PlacementContext::directional(ctx.pos, Direction::West, Direction::Up, None);
        let placed = level
            .state_for_placement(game, stairs, &directional)
            .unwrap()
            .unwrap();
        assert_eq!(state_prop(game, placed, "facing").as_deref(), Some("west"));

        // 2. Oak log: axis follows clicked face (East -> x, Up -> y, South -> z).
        for (face, expected_axis) in [
            (Direction::East, "x"),
            (Direction::Up, "y"),
            (Direction::South, "z"),
        ] {
            let ctx = PlacementContext::new(BlockPos::new(4, 64, 4), face, None);
            let placed_log = level
                .state_for_placement(game, log, &ctx)
                .unwrap()
                .expect("oak_log should yield a state");
            assert_eq!(
                state_prop(game, placed_log, "axis").as_deref(),
                Some(expected_axis)
            );
        }

        // 3. Redstone lamp reads live neighbour signal without modifying the world.
        let redstone_block = game
            .pack
            .assets
            .registry
            .default_state("minecraft:redstone_block")
            .unwrap();
        let unlit_ctx = PlacementContext::new(BlockPos::new(4, 64, 4), Direction::Up, None);
        let unlit = level
            .state_for_placement(game, lamp, &unlit_ctx)
            .unwrap()
            .expect("redstone_lamp unlit");
        assert_eq!(state_prop(game, unlit, "lit").as_deref(), Some("false"));

        game.world.set(5, 64, 4, redstone_block).unwrap();
        let lit = level
            .state_for_placement(game, lamp, &unlit_ctx)
            .unwrap()
            .expect("redstone_lamp lit");
        assert_eq!(state_prop(game, lit, "lit").as_deref(), Some("true"));

        // 4. Verify zero side effects on world cells, RNG, scheduled ticks, and spills.
        assert_eq!(game.world.block(4, 64, 4), air, "destination stayed air");
        assert_eq!(
            game.world.block(5, 64, 4),
            redstone_block,
            "neighbour stayed unchanged"
        );
        assert_eq!(
            game.world.random.clone().next_int(),
            rng_next_before,
            "live random did not advance"
        );
        assert_eq!(
            game.block_ticks.blocks.count(),
            ticks_before,
            "live tick queue stayed unchanged"
        );
        assert_eq!(
            game.spill.orbs.len(),
            spill_before,
            "queued spill was not drained"
        );

        // 5. Nether-style logical ceiling (min_y = 0, height = 256, logical_height = 128):
        //    door at y=126 fits (upper half at 127), door at y=127 returns Ok(None),
        //    and log at y=128 is outside logical bounds -> Ok(None).
        let old_shape = game.world.shape;
        game.world.shape.min_y = 0;
        game.world.shape.height = 256;
        game.world.shape.logical_height = 128;
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(4, 125, 4, stone).unwrap();
        let door_126 = PlacementContext::new(BlockPos::new(4, 126, 4), Direction::Up, None);
        assert!(
            level
                .state_for_placement(game, door, &door_126)
                .unwrap()
                .is_some(),
            "door at y=126 fits below logical ceiling 128"
        );
        game.world.set(4, 126, 4, stone).unwrap();
        let door_127 = PlacementContext::new(BlockPos::new(4, 127, 4), Direction::Up, None);
        assert_eq!(
            level.state_for_placement(game, door, &door_127),
            Ok(None),
            "door at y=127 cannot place upper half at logical ceiling 128"
        );
        let log_128 = PlacementContext::new(BlockPos::new(4, 128, 4), Direction::Up, None);
        assert_eq!(
            level.state_for_placement(game, log, &log_128),
            Ok(None),
            "log at y=128 is outside logical build bounds"
        );
        game.world.shape = old_shape;
    });
}

#[test]
#[ignore = "daily"]
fn part_substitution_refusal_fallback_and_fluid_context() {
    // 0 = fallback (None), 1 = substitute facing=east, 2 = refuse (Some(None)),
    // 3 = another block's state (falls back to vanilla).
    static MODE: AtomicU8 = AtomicU8::new(0);
    static SEEN: Mutex<Option<(BlockState, BlockPos, bool, bool)>> = Mutex::new(None);

    struct FurnacePlacementPart {
        stone: BlockKey,
    }

    #[mod_api::horizon_part]
    impl BlockPart for FurnacePlacementPart {
        fn fire_odds(
            &self,
            _: &dyn LevelHost,
            event: &mut mod_api::FireOddsEvent,
        ) -> Option<(i32, i32)> {
            (event.face == Direction::West).then_some((5, 0))
        }

        fn state_for_placement(
            &self,
            host: &dyn LevelHost,
            event: &mut StateForPlacementEvent,
        ) -> Option<Option<BlockState>> {
            *SEEN.lock().unwrap() = Some((
                event.state,
                event.context.pos,
                matches!(
                    event.context.source,
                    PlacementSource::Player { sneaking: true, .. }
                ),
                !event.fluid.is_empty(),
            ));
            match MODE.load(Ordering::SeqCst) {
                1 => {
                    let east = host.state_with_property(event.state, "facing", "east")?;
                    Some(Some(east))
                }
                2 => Some(None),
                3 => {
                    let stone_state = host.block_state_default(self.stone)?;
                    Some(Some(stone_state))
                }
                _ => None,
            }
        }
    }

    struct PlacementPartMod;

    #[mod_api::__subscriptions]
    impl Hooks for PlacementPartMod {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let furnace = r.block_key("minecraft:furnace");
            let stone = r.block_key("minecraft:stone");
            r.block_part(furnace, FurnacePlacementPart { stone });
        }
    }

    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "placement_state_part",
        Box::new(PlacementPartMod),
    )]
    .into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let level = setup_loaded(game);
            let furnace = game.block_key("minecraft:furnace").unwrap();
            let neighbour = game
                .pack
                .assets
                .registry
                .default_state("minecraft:furnace")
                .unwrap();
            game.world.set(5, 64, 4, neighbour).unwrap();
            let fire = game.block_key("minecraft:fire").unwrap();
            let fire_ctx = PlacementContext::new(BlockPos::new(4, 64, 4), Direction::Up, None);
            let candidate = level
                .state_for_placement(game, fire, &fire_ctx)
                .unwrap()
                .unwrap();
            assert_eq!(state_prop(game, candidate, "east").as_deref(), Some("true"));

            let water = game
                .pack
                .assets
                .registry
                .default_state("minecraft:water")
                .unwrap();
            game.world.set(6, 64, 6, water).unwrap();

            let mut ctx = PlacementContext::new(BlockPos::new(6, 64, 6), Direction::Up, None);
            ctx.source = PlacementSource::Player {
                yaw: 0.0,
                pitch: 0.0,
                sneaking: true,
            };

            // Mode 1: Part substitutes facing=east and sees water fluid + sneaking.
            MODE.store(1, Ordering::SeqCst);
            let chosen = level
                .state_for_placement(game, furnace, &ctx)
                .unwrap()
                .expect("Part returned facing=east");
            assert_eq!(state_prop(game, chosen, "facing").as_deref(), Some("east"));
            let seen = SEEN.lock().unwrap().take().expect("Part was invoked");
            assert_eq!(seen.1, BlockPos::new(6, 64, 6));
            assert!(seen.2, "Part saw sneaking");
            assert!(seen.3, "Part saw water fluid at destination");
            assert_eq!(
                game.world.block(6, 64, 6),
                water,
                "water at destination was not overwritten"
            );

            // Mode 2: Part refuses with Some(None) -> Ok(None).
            MODE.store(2, Ordering::SeqCst);
            assert_eq!(level.state_for_placement(game, furnace, &ctx), Ok(None));

            // Mode 0: Part returns None -> vanilla rule runs (yaw 0 -> facing=north).
            MODE.store(0, Ordering::SeqCst);
            let vanilla = level
                .state_for_placement(game, furnace, &ctx)
                .unwrap()
                .expect("vanilla furnace state");
            assert_eq!(
                state_prop(game, vanilla, "facing").as_deref(),
                Some("north")
            );

            // Mode 3: Part returns another block's state -> falls back to vanilla.
            MODE.store(3, Ordering::SeqCst);
            let fallback = level
                .state_for_placement(game, furnace, &ctx)
                .unwrap()
                .expect("fallback to vanilla furnace state");
            assert_eq!(
                state_prop(game, fallback, "facing").as_deref(),
                Some("north")
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn refusals_for_stale_unavailable_parked_phase_and_invalid_context() {
    with_game(|game| {
        let level = setup_loaded(game);
        let stairs = game.block_key("minecraft:oak_stairs").unwrap();
        let valid_ctx = PlacementContext::new(BlockPos::new(2, 64, 2), Direction::Up, None);

        // Stale epoch and nonexistent dimension -> Err(Stale).
        let stale =
            mod_api::LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        let missing_dim = mod_api::LevelRef::new(
            level.epoch(),
            mod_api::__private::dimension_key("missing:level"),
        );
        for handle in [stale, missing_dim] {
            assert_eq!(
                handle.state_for_placement(game, stairs, &valid_ctx),
                Err(LevelReadError::Stale)
            );
        }

        // Parked level -> Err(Unavailable) even though its world is open in game.levels.
        let overworld = level;
        game.enter_level(super::Dim::Nether).unwrap();
        assert_eq!(
            overworld.state_for_placement(game, stairs, &valid_ctx),
            Err(LevelReadError::Unavailable)
        );
        game.enter_level(super::Dim::Overworld).unwrap();

        // Outside World phase -> Err(Unavailable) without unwinding.
        {
            let _scope = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Setup);
            assert_eq!(
                level.state_for_placement(game, stairs, &valid_ctx),
                Err(LevelReadError::Unavailable)
            );
        }

        // Unloaded chunk and out-of-bounds positions -> Ok(None).
        let unloaded = PlacementContext::new(BlockPos::new(1600, 64, 1600), Direction::Up, None);
        assert_eq!(level.state_for_placement(game, stairs, &unloaded), Ok(None));
        for pos in [
            BlockPos::new(2, -100, 2),
            BlockPos::new(2, 400, 2),
            BlockPos::new(30_000_000, 64, 2),
        ] {
            let oob = PlacementContext::new(pos, Direction::Up, None);
            assert_eq!(level.state_for_placement(game, stairs, &oob), Ok(None));
        }

        // Non-finite hit, yaw, or pitch -> Ok(None).
        for bad in [
            {
                let mut c = valid_ctx.clone();
                c.hit[0] = f64::NAN;
                c
            },
            {
                let mut c = valid_ctx.clone();
                c.hit[1] = f64::INFINITY;
                c
            },
            {
                let mut c = valid_ctx.clone();
                c.hit[2] = f64::NEG_INFINITY;
                c
            },
            {
                let mut c = valid_ctx.clone();
                c.source = PlacementSource::Player {
                    yaw: f32::NAN,
                    pitch: 0.0,
                    sneaking: false,
                };
                c
            },
            {
                let mut c = valid_ctx.clone();
                c.source = PlacementSource::Player {
                    yaw: 0.0,
                    pitch: f32::INFINITY,
                    sneaking: false,
                };
                c
            },
        ] {
            assert_eq!(level.state_for_placement(game, stairs, &bad), Ok(None));
        }

        // Client execution role -> Err(Unavailable).
        game.options.execution_role = ExecutionRole::Client;
        assert_eq!(
            level.state_for_placement(game, stairs, &valid_ctx),
            Err(LevelReadError::Unavailable)
        );
    });
}
