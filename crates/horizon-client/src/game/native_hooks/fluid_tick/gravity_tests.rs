use super::{BlockPos, BlockStateId, Game};
use mod_api::{Direction, FluidGravityEvent, Hooks, LevelHost};
use std::sync::Arc;

struct Corner;

#[mod_api::__subscriptions]
impl Hooks for Corner {
    fn fluid_gravity(&self, _: &dyn LevelHost, event: &mut FluidGravityEvent<'_>) {
        if event.fluid == "water" {
            *event.down = if event.pos.x < 10 {
                Direction::East
            } else {
                Direction::North
            };
        }
    }
}

fn with_corner(test: impl FnOnce(&mut Game<'_>)) {
    let mods = vec![mod_api::ModEntry::new("corner", Box::new(Corner))].into();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            test(game);
        });
    });
}

fn water(game: &Game<'_>, level: &str) -> BlockStateId {
    game.pack
        .assets
        .registry
        .resolve(&horizon_world::chunk::BlockState {
            name: "minecraft:water".into(),
            properties: [("level".into(), level.into())].into(),
        })
        .unwrap()
}

fn tick(game: &mut Game<'_>, pos: BlockPos, authoritative: bool) {
    game.with_level(|behaviours, level, ticks| {
        level.native_authoritative = authoritative;
        behaviours.scheduled_fluid_tick(level, ticks, pos);
    });
}

#[test]
#[ignore = "daily"]
fn a_fall_turns_at_the_next_cells_tick_only_on_the_server() {
    with_corner(|game| {
        let source = water(game, "0");
        let falling = water(game, "8");
        let air = game
            .pack
            .assets
            .registry
            .default_state("minecraft:air")
            .unwrap();
        game.world.set(9, 64, 7, source).unwrap();
        tick(game, BlockPos::new(9, 64, 7), true);
        assert_eq!(game.world.block(10, 64, 7), falling);
        assert_eq!(game.world.block(9, 63, 7), air);
        tick(game, BlockPos::new(10, 64, 7), true);
        // The source is now beside the flow. Water loses one level before it falls north.
        assert_eq!(game.world.block(10, 64, 7), water(game, "1"));
        assert_eq!(game.world.block(10, 64, 6), falling);
        assert_eq!(game.world.block(11, 64, 7), air);

        game.world.set(3, 64, 7, source).unwrap();
        tick(game, BlockPos::new(3, 64, 7), false);
        assert_eq!(game.world.block(3, 63, 7), falling);
        assert_eq!(game.world.block(4, 64, 7), air);
    });
}

#[test]
#[ignore = "daily"]
fn sideways_slope_search_finds_the_opening_two_blocks_up() {
    with_corner(|game| {
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let air = game
            .pack
            .assets
            .registry
            .default_state("minecraft:air")
            .unwrap();
        for y in 59..=69 {
            for z in 2..=12 {
                if (y, z) != (66, 7) {
                    game.world.set(9, y, z, stone).unwrap();
                }
            }
        }
        game.world.set(8, 64, 7, water(game, "0")).unwrap();
        tick(game, BlockPos::new(8, 64, 7), true);
        assert_eq!(game.world.block(8, 65, 7), water(game, "1"));
        for (y, z) in [(63, 7), (64, 6), (64, 8)] {
            assert_eq!(game.world.block(8, y, z), air);
        }
    });
}

#[test]
#[ignore = "daily"]
fn water_can_fall_through_the_open_side_of_a_waterlogged_bottom_slab() {
    with_corner(|game| {
        let slab = game
            .pack
            .assets
            .registry
            .resolve(&horizon_world::chunk::BlockState {
                name: "minecraft:oak_slab".into(),
                properties: [
                    ("type".into(), "bottom".into()),
                    ("waterlogged".into(), "true".into()),
                ]
                .into(),
            })
            .unwrap();
        game.world.set(8, 64, 7, slab).unwrap();
        tick(game, BlockPos::new(8, 64, 7), true);
        assert_eq!(game.world.block(9, 64, 7), water(game, "8"));
    });
}

#[test]
#[ignore = "daily"]
fn two_vertical_sources_regenerate_water_against_a_wall() {
    with_corner(|game| {
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let source = water(game, "0");
        game.world.set(9, 64, 7, stone).unwrap();
        game.world.set(8, 63, 7, source).unwrap();
        game.world.set(8, 65, 7, source).unwrap();
        game.world.set(8, 64, 7, water(game, "1")).unwrap();
        tick(game, BlockPos::new(8, 64, 7), true);
        assert_eq!(game.world.block(8, 64, 7), source);
    });
}
