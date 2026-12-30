//! `UpgradeData.upgrade` against what vanilla's `BlockFixers` answer.
use super::*;
use crate::level::tests::{World, fixture};
use crate::level::{LevelEvent, UpgradeData};
use horizon_core::{nbt::parse_snbt, ticks::TickTypeId};

fn data(snbt: &str) -> UpgradeData {
    UpgradeData::from_nbt(&parse_snbt(snbt).unwrap().0)
}

fn upgrade(world: &mut World, chunk: (i32, i32), data: &UpgradeData) -> Vec<(BlockPos, BlockPos)> {
    let behaviours = world.b();
    behaviours.upgrade_chunk(&mut world.level, &mut world.ticks, chunk, data)
}

/// `getIntOr` rounds a fraction down, `Codec.INT` cuts it, and a section is looked up by
/// `String.valueOf`.
#[test]
fn numbers_and_section_keys_are_read_as_vanilla_reads_them() {
    let read = |sides: &str, delay: &str| {
        data(&format!(
            "{{Sides:{sides},Indices:{{\"01\":[I;1],\"+1\":[I;2],\"1\":[I;3]}},\
             neighbor_fluid_ticks:[{{i:\"minecraft:water\",x:1,y:64,z:2,t:{delay},p:0}}]}}"
        ))
    };
    let expected = |sides, delay| UpgradeData {
        sides,
        indices: vec![(1, vec![3])],
        block_ticks: vec![],
        fluid_ticks: vec![SavedTick {
            kind: "minecraft:water".into(),
            pos: [1, 64, 2],
            delay,
            priority: 0,
        }],
    };
    assert_eq!(read("4.0d", "5.0d"), expected(4, 5));
    // -2 is every side but the first.
    assert_eq!(read("-1.5d", "-1.5d"), expected(0b1111_1110, -1));
}

#[test]
#[ignore = "daily"]
fn indices_pair_chests_and_pop_the_unsupported() {
    let mut world = World::new(fixture());
    let north = world.id(
        "chest",
        &[
            ("facing", "north"),
            ("type", "single"),
            ("waterlogged", "false"),
        ],
    );
    let torch = world.id("torch", &[]);
    let gravel = world.id("gravel", &[]);
    // Section 4 of a level from y=0 upwards holds y=64..80.
    let (west, east) = (BlockPos::new(3, 64, 2), BlockPos::new(4, 64, 2));
    // Apart, as a popped block updates its neighbours.
    let (floating, falls) = (BlockPos::new(8, 70, 8), BlockPos::new(11, 70, 8));
    world.put(west, north);
    world.put(east, north);
    world.put(floating, torch);
    world.put(falls, gravel);
    let at = |pos: BlockPos| (pos.y & 15) << 8 | (pos.z & 15) << 4 | (pos.x & 15);
    let section = (64 - world.level.min_y()) / 16;
    let data = data(&format!(
        "{{Indices:{{\"{section}\":[I;{},{},{}],\"{}\":[I;0]}}}}",
        at(west),
        at(floating),
        at(falls),
        // No level has this section; times 16 it is 0 again.
        1u64 << 60
    ));
    let swaps = upgrade(&mut world, (0, 0), &data);
    // `direction == facing.getClockWise()` is the left half, which facing
    // north swaps with its new partner.
    assert_eq!(
        world.get(west),
        world.id(
            "chest",
            &[
                ("facing", "north"),
                ("type", "left"),
                ("waterlogged", "false")
            ]
        )
    );
    assert_eq!(
        world.get(east),
        world.id(
            "chest",
            &[
                ("facing", "north"),
                ("type", "right"),
                ("waterlogged", "false")
            ]
        )
    );
    assert_eq!(swaps, [(west, east)]);
    assert_eq!(world.get(floating), world.id("air", &[]));
    assert!(
        world.level.events.iter().any(
            |event| matches!(event, LevelEvent::DropResources { pos, .. } if *pos == floating)
        )
    );
    // Falling blocks are on the blacklist: no tick asks them to fall.
    assert_eq!(world.get(falls), gravel);
    let block = world.b().block(gravel);
    assert!(!world.ticks.has_block_tick(falls, block));
}

#[test]
#[ignore = "daily"]
fn sides_connect_only_the_named_border() {
    let mut world = World::new(fixture());
    let fence = world.id(
        "oak_fence",
        &[
            ("east", "false"),
            ("north", "false"),
            ("south", "false"),
            ("waterlogged", "false"),
            ("west", "false"),
        ],
    );
    let stone = world.id("stone", &[]);
    // East border (x=15), west border (x=0) and the corner the east side leaves out.
    let (east, west, corner) = (
        BlockPos::new(15, 64, 8),
        BlockPos::new(0, 64, 8),
        BlockPos::new(15, 64, 15),
    );
    for pos in [east, west, corner] {
        world.put(pos, fence);
    }
    world.put(BlockPos::new(16, 64, 8), stone);
    world.put(BlockPos::new(-1, 64, 8), stone);
    world.put(BlockPos::new(16, 64, 15), stone);
    // `Direction8.EAST` is bit 2.
    upgrade(&mut world, (0, 0), &data("{Sides:4b}"));
    assert_eq!(
        world.get(east),
        world.id(
            "oak_fence",
            &[
                ("east", "true"),
                ("north", "false"),
                ("south", "false"),
                ("waterlogged", "false"),
                ("west", "false")
            ]
        )
    );
    assert_eq!(world.get(west), fence);
    assert_eq!(world.get(corner), fence);
    // `Direction8.SOUTH_EAST` is bit 3: the corner column.
    upgrade(&mut world, (0, 0), &data("{Sides:8b}"));
    assert_ne!(world.get(corner), fence);
}

#[test]
#[ignore = "daily"]
fn neighbor_ticks_reach_the_neighbour_chunk() {
    let mut world = World::new(fixture());
    let water = world.id("water", &[("level", "0")]);
    let pos = BlockPos::new(-1, 21, 6);
    world.put(pos, water);
    upgrade(
        &mut world,
        (0, 0),
        &data("{neighbor_fluid_ticks:[{i:\"minecraft:water\",x:-1,y:21,z:6,t:5,p:0}]}"),
    );
    let kind = world.b().fluid_kind(water);
    assert!(
        world
            .ticks
            .fluids
            .has_scheduled(pos, TickTypeId(kind.tick_type_id()))
    );
}
