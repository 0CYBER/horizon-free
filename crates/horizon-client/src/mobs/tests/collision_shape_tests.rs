use super::collision_changes;

/// `ServerLevel.sendBlockUpdated` asks for a recompute when
/// `Shapes.joinIsNotEmpty(old, new, BooleanOp.NOT_SAME)`: the shapes'
/// symmetric difference, not their bounds. Opposite-facing stairs keep
/// the full-cube bounds but swap which half is missing, so only the
/// shape compare sees the change; the same shape in another block (oak
/// stairs for stone stairs, facing alike) asks for nothing.
#[test]
#[ignore = "daily"]
fn a_shape_change_with_the_same_bounds_is_a_collision_change() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    assert!(crate::mobs::world::with_resource_test_world(
        &root,
        &[],
        true,
        true,
        |_, _| {},
        |world, _| {
            let registry = world.registry;
            let facing = |name: &str, facing: &str| {
                registry
                    .tolerant_state_id(name, &[("facing", facing)])
                    .unwrap()
                    .0
            };
            let north = facing("minecraft:oak_stairs", "north");
            let south = facing("minecraft:oak_stairs", "south");
            let stone_north = facing("minecraft:stone_stairs", "north");
            let stone = registry.default_state("minecraft:stone").unwrap().0;
            let air = registry.default_state("minecraft:air").unwrap().0;
            // The premise: opposite stairs have the same bounds, so a
            // bounds compare cannot tell them apart.
            let at = [0, 0, 0];
            let north_id = horizon_world::registry::BlockStateId(north);
            let south_id = horizon_world::registry::BlockStateId(south);
            assert_eq!(
                world.collision_bounds_of(north_id, at),
                world.collision_bounds_of(south_id, at),
                "opposite stairs share bounds",
            );
            let writes = [
                ((0, 0, 0), north, south, 20),
                ((1, 0, 0), north, north, 21),
                ((2, 0, 0), north, stone_north, 22),
                ((3, 0, 0), stone, air, 23),
            ];
            assert_eq!(
                collision_changes(world, &writes),
                [([0, 0, 0], 20), ([3, 0, 0], 23)]
            );
        },
    ));
}
