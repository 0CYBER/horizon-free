use super::super::game_tests::tests::server_game;

/// A box's exposure by the blast's collider table and the cell walk is, bit for bit, the exposure by
/// `clip_world`'s rays: among full blocks, partial shapes (slabs, fences, panes), blocks without a collision
/// shape (grass, water), contextual shapes (scaffolding, powder snow) and open air, for boxes of an item's,
/// a primed TNT's and a mob's size, near and far, past the table's reach, resting on the floor and on cell
/// borders, and with a block written between two centres of one cell (which keep the table's columns).
#[test]
#[ignore = "daily"]
fn exposure_by_the_table_and_the_cell_walk_is_the_rays_exposure() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    // The four chunks the setup fills into: in the world, as an opened one has them, and in the block ticks.
    for (x, z) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        game.world.chunks.insert(
            (x, z),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(x, z)),
        );
        let _ = game
            .block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(x, z));
    }
    for command in [
        "fill 4 200 4 27 200 27 stone",
        "fill 10 201 10 12 203 12 tnt",
        "fill 14 201 8 14 202 20 oak_fence",
        "fill 8 201 16 20 201 16 stone_slab",
        "fill 18 201 18 22 201 22 short_grass",
        "fill 20 201 10 22 203 10 glass_pane",
        "fill 6 201 6 6 204 6 oak_leaves",
        "setblock 16 201 12 scaffolding",
        "setblock 12 201 20 powder_snow",
        "setblock 16 201 22 water",
    ] {
        assert!(game.run_command(command), "{command}");
    }
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let (mut partial, mut open, mut hidden) = (0, 0, 0);
    for (center, write) in [
        ([16.5, 201.06, 14.5], ""),
        ([16.7, 201.3, 14.2], ""),
        ([16.6, 201.2, 14.4], "setblock 15 202 14 stone"),
        ([11.0, 204.5, 11.0], ""),
        ([19.3, 202.2, 19.7], ""),
        ([13.5, 201.5, 9.5], ""),
        ([16.5, 230.0, 16.5], ""),
    ] {
        assert!(write.is_empty() || game.run_command(write), "{write}");
        for k in 0..500 {
            let reach = if k % 5 == 0 { 30.0 } else { 14.0 };
            let half = [0.125, 0.49, 0.3][k % 3];
            let mut feet: [f64; 3] = std::array::from_fn(|i| center[i] + (next() - 0.5) * reach);
            if k % 4 == 0 {
                feet[1] = 201.0;
            }
            if k % 7 == 0 {
                feet = [feet[0].round() + half, feet[1], feet[2].round()];
            }
            let min = [feet[0] - half, feet[1], feet[2] - half];
            let max = [
                feet[0] + half,
                feet[1] + 2.0 * half * (1.0 + next()),
                feet[2] + half,
            ];
            let rays = game.seen_percent_rays(center, min, max, None, false);
            let fast = game.seen_percent(center, min, max);
            assert_eq!(
                fast.to_bits(),
                rays.to_bits(),
                "box {min:?}..{max:?}, centre {center:?}: {fast} against the rays' {rays}"
            );
            if rays == 0.0 {
                hidden += 1;
            } else if rays == 1.0 {
                open += 1;
            } else {
                partial += 1;
            }
        }
    }
    assert!(
        partial > 50 && open > 50 && hidden > 50,
        "the case must have open, hidden and half-hidden boxes: {open} {hidden} {partial}"
    );
}
