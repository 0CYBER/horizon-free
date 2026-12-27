//! `BottleItem.use` takes the block its `SOURCE_ONLY` ray hits and asks for the
//! fluid there, so a waterlogged block fills the bottle and stays as it was.
use super::*;
use crate::game::game_tests::tests::server_game;
use horizon_client::chunk::Chunk;
use horizon_core::position::ChunkPos;

#[test]
#[ignore = "daily"]
fn a_glass_bottle_fills_from_the_waterlogged_block_it_points_at() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.world
        .chunks
        .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(8.5, 101.0, 8.5)).unwrap(),
    );
    game.selected = 0;
    game.set_mode_id(0);
    game.pitch = 90.0;
    let (full, empty) = ("minecraft:potion", "minecraft:glass_bottle");
    // The block below the player, the one under it, and what the bottle becomes.
    for (block, waterlogged, under, held) in [
        ("minecraft:oak_stairs", true, "minecraft:air", full),
        ("minecraft:oak_slab", true, "minecraft:air", full),
        ("minecraft:oak_fence", true, "minecraft:air", full),
        // A dry one has no water, and hides the source under it.
        ("minecraft:oak_stairs", false, "minecraft:water", empty),
        // Water with no block in front of it.
        ("minecraft:air", false, "minecraft:water", full),
    ] {
        let registry = &game.pack.assets.registry;
        let default = registry.default_state(block).unwrap();
        let mut state = registry.state(default).unwrap().clone();
        if waterlogged {
            state.properties.insert("waterlogged".into(), "true".into());
        }
        let state = registry.resolve(&state).unwrap();
        let under = registry.default_state(under).unwrap();
        game.world.set(8, 100, 8, state).unwrap();
        game.world.set(8, 99, 8, under).unwrap();
        let bottle = ItemStack::new("minecraft:glass_bottle", 1);
        game.inventory[0] = Some(bottle.clone());
        let used = game.use_potion_item(&bottle).unwrap();
        let case = format!("{block}, waterlogged: {waterlogged}");
        assert_eq!(used, held == full, "{case}");
        assert_eq!(game.held().map(|s| &*s.item), Some(held), "{case}");
        assert_eq!(game.world.block(8, 100, 8), state, "{case}: it stays");
    }
}
