use crate::chunk::{Chunk, MIN_Y, SECTIONS};
use crate::world::World;
use horizon_world::registry::BlockStateId;
use std::sync::Arc;

#[test]
fn cardinal_blocks_matches_individual_reads_everywhere() {
    let mut world = World::new(BlockStateId(99), 0);
    let mut c0 = Chunk::empty(0, 0);
    // Non-uniform section at y=64..80 with distinct neighbours around interior & border cells.
    for (x, y, z, v) in [
        (5, 70, 5, 1),
        (5, 69, 5, 2),
        (5, 71, 5, 3),
        (5, 70, 4, 4),
        (5, 70, 6, 5),
        (4, 70, 5, 6),
        (6, 70, 5, 7),
        // Section boundary at y=63/64 and y=79/80.
        (5, 63, 5, 8),
        (5, 64, 5, 9),
        (5, 65, 5, 10),
        (5, 79, 5, 11),
        (5, 80, 5, 12),
        // Chunk borders x=0, x=15, z=0, z=15.
        (0, 70, 5, 13),
        (15, 70, 5, 14),
        (5, 70, 0, 15),
        (5, 70, 15, 16),
    ] {
        c0.set(x, y, z, v);
    }
    let mut c1 = Chunk::empty(1, 0);
    c1.set(0, 70, 5, 21);
    c1.set(1, 70, 5, 22);
    world.chunks.insert((0, 0), Arc::new(c0));
    world.chunks.insert((1, 0), Arc::new(c1));

    let max_y = MIN_Y + SECTIONS as i32 * 16;
    for (x, y, z) in [
        // Interior of non-uniform section.
        (5, 70, 5),
        // Interior of uniform air section.
        (5, 22, 5),
        // Section Y boundaries (both uniform and non-uniform).
        (5, 64, 5),
        (5, 79, 5),
        (5, 16, 5),
        (5, 31, 5),
        // Chunk X/Z borders adjacent to loaded (1, 0) and unloaded (-1, 0), (0, -1), (0, 1).
        (0, 70, 5),
        (15, 70, 5),
        (16, 70, 5),
        (5, 70, 0),
        (5, 70, 15),
        (0, 70, 0),
        (15, 70, 15),
        // Unloaded chunk interior and border next to loaded chunk.
        (-5, 70, 5),
        (-1, 70, 5),
        (5, 70, -1),
        // Out-of-bounds Y in loaded chunk (interior and border).
        (5, MIN_Y, 5),
        (5, MIN_Y - 1, 5),
        (5, MIN_Y - 10, 5),
        (5, max_y - 1, 5),
        (5, max_y, 5),
        (5, max_y + 10, 5),
    ] {
        let expected = [
            world.block(x, y - 1, z),
            world.block(x, y + 1, z),
            world.block(x, y, z - 1),
            world.block(x, y, z + 1),
            world.block(x - 1, y, z),
            world.block(x + 1, y, z),
        ];
        assert_eq!(
            world.cardinal_blocks(x, y, z),
            expected,
            "mismatch at ({x}, {y}, {z})"
        );
    }
}
