#[test]
#[ignore = "daily"]
fn block_part_allows_weak_power_in_real_game_level() {
    mod_platform::__private::part_tests::weak_power_game_thread();
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry;
        let glass = registry.default_state("minecraft:glass").unwrap();
        let source = registry
            .resolve(&horizon_world::chunk::BlockState {
                name: "minecraft:lever".into(),
                properties: [("face", "wall"), ("facing", "east"), ("powered", "true")]
                    .into_iter()
                    .map(|(key, value)| (key.into(), value.into()))
                    .collect(),
            })
            .unwrap();
        let pos = BlockPos::new(5, 64, 5);
        game.world.set(5, 64, 5, glass).unwrap();
        game.world.set(6, 64, 5, source).unwrap();
        let signal = game.with_level(|b, level, ticks| {
            b.best_neighbor_signal(level, ticks, BlockPos::new(pos.x - 1, pos.y, pos.z))
        });
        assert_eq!(signal, 15);
    });
}

#[test]
#[ignore = "daily"]
fn a_soil_part_answers_for_the_plants_above_it_in_a_real_game_level() {
    // The fixture's parts: glass sustains any plant, grass sustains none.
    mod_platform::__private::part_tests::sustain_plant_game_thread();
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry.clone();
        let state = |name: &str| registry.default_state(name).unwrap();
        let dandelion = state("minecraft:dandelion");
        let survives = |game: &mut super::super::Game<'_>, soil: &str| {
            game.world.set(5, 64, 5, state(soil)).unwrap();
            game.with_level(|b, level, ticks| {
                b.can_survive(level, ticks, BlockPos::new(5, 65, 5), dandelion)
            })
        };
        // Allow: vanilla refuses a dandelion on glass; the soil's part lets it stand.
        assert!(survives(game, "minecraft:glass"));
        // Deny: vanilla lets a dandelion stand on grass; the soil's part refuses it.
        assert!(!survives(game, "minecraft:grass_block"));
        // Default: soils with no part answer as vanilla's plant rule does.
        assert!(survives(game, "minecraft:dirt"));
        assert!(!survives(game, "minecraft:stone"));
        // A client's copy of the level does not ask the part.
        game.options.dedicated = None;
        game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
        assert!(!survives(game, "minecraft:glass"));
        assert!(survives(game, "minecraft:grass_block"));
    });
}

#[test]
#[ignore = "daily"]
fn a_block_part_decides_whether_the_tool_harvests() {
    use horizon_core::position::ChunkPos;

    // The fixture's parts: stone is harvested by any tool, dirt by none.
    mod_platform::__private::part_tests::harvest_game_thread();
    with_game(|game| {
        let scratch = std::env::temp_dir().join(format!(
            "horizon-harvest-part-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&scratch).unwrap();
        game.world_root = scratch.clone();
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 62.0, 4.5)).unwrap());
        game.player.as_mut().unwrap().ground.on_ground = true;
        game.creative = false;
        game.build_registries();
        game.set_allow_commands(true);
        assert!(game.run_command("gamemode survival"));
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        let registry = &game.pack.assets.registry.clone();
        let pos = [5, 63, 4];
        // The dig's progress and the drops of a break by bare hand: (block, its hardness, what
        // vanilla drops by hand, and what the drop is). Vanilla's own rule: a block that
        // requires a tool drops nothing by hand, and the dig is 3.33 times slower for it.
        for (block, hardness, part, by_hand, drop) in [
            // Stone needs a pickaxe; the part harvests it anyway.
            (
                "minecraft:stone",
                1.5_f32,
                Some(true),
                false,
                "minecraft:cobblestone",
            ),
            // Dirt needs none; the part refuses it.
            ("minecraft:dirt", 0.5, Some(false), true, "minecraft:dirt"),
            // No part: vanilla's rule alone, both ways.
            (
                "minecraft:cobblestone",
                2.0,
                None,
                false,
                "minecraft:cobblestone",
            ),
            ("minecraft:grass_block", 0.6, None, true, "minecraft:dirt"),
        ] {
            let state = registry.default_state(block).unwrap();
            let harvest = !part.unwrap_or(by_hand);
            game.world.set(pos[0], pos[1], pos[2], state).unwrap();
            let divisor = if harvest { 30.0 } else { 100.0 };
            assert_eq!(
                game.destroy_progress(pos),
                1.0 / hardness / divisor,
                "{block}"
            );
            game.dropped.clear();
            game.break_block(pos).unwrap();
            let dropped = game.dropped.iter().any(|item| &*item.stack.item == drop);
            assert_eq!(dropped, harvest, "{block}: drops {drop}");
        }
        std::fs::remove_dir_all(scratch).unwrap();
    });
}

/// A block part's `destroy_progress` answer replaces the dig's progress, read from the
/// state's properties (#21830); a negative answer never breaks the block; a part scaling the
/// vanilla answer it is told halves it; a state the part leaves unanswered and a block
/// without a part keep vanilla's rule; and an answer on an unbreakable block (hardness
/// -1) breaks it on the dig tick, where an unanswered one only counts ticks.
#[test]
#[ignore = "daily"]
fn a_block_part_answers_the_digs_progress_from_the_state() {
    mod_platform::__private::part_tests::destroy_progress_game_thread();
    with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 62.0, 4.5)).unwrap());
        game.player.as_mut().unwrap().ground.on_ground = true;
        game.creative = false;
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry.clone();
        let pos = [5, 63, 4];
        let lit = |lit: &str| {
            registry
                .resolve(&horizon_world::chunk::BlockState {
                    name: "minecraft:furnace".into(),
                    properties: [("facing", "north"), ("lit", lit)]
                        .into_iter()
                        .map(|(key, value)| (key.into(), value.into()))
                        .collect(),
                })
                .unwrap()
        };
        // (state, progress): vanilla's is 1 / hardness / 100 by hand for a block that
        // needs a pickaxe (furnace 3.5, cobblestone 2.0).
        for (state, progress, what) in [
            (lit("true"), 1.0_f32, "lit furnace: the part's answer"),
            (
                lit("false"),
                1.0 / 3.5 / 100.0,
                "unlit furnace: unanswered, vanilla's",
            ),
            (
                registry.default_state("minecraft:stone").unwrap(),
                0.0,
                "stone: negative is 0",
            ),
            // Dirt by hand: 1 / 0.5 / 30 vanilla, halved by the part.
            (
                registry.default_state("minecraft:dirt").unwrap(),
                1.0 / 0.5 / 30.0 * 0.5,
                "dirt: half the vanilla answer the part is told",
            ),
            (
                registry.default_state("minecraft:cobblestone").unwrap(),
                1.0 / 2.0 / 100.0,
                "cobblestone: no part, vanilla's",
            ),
            (
                registry.default_state("minecraft:bedrock").unwrap(),
                1.0,
                "bedrock (hardness -1): the part's answer",
            ),
            (
                registry.default_state("minecraft:barrier").unwrap(),
                0.0,
                "barrier (hardness -1, no part): vanilla's 0",
            ),
        ] {
            game.world.set(pos[0], pos[1], pos[2], state).unwrap();
            assert_eq!(game.destroy_progress(pos), progress, "{what}");
        }
        // The dig tick itself: an answered unbreakable block breaks at once, an
        // unanswered one keeps counting ticks and stays.
        let hit = |pos: [i32; 3]| crate::game::Hit {
            inside: false,
            pos,
            face: [0, 1, 0],
            point: [
                f64::from(pos[0]) + 0.5,
                f64::from(pos[1]) + 1.0,
                f64::from(pos[2]) + 0.5,
            ],
        };
        game.left = true;
        let bedrock = registry.default_state("minecraft:bedrock").unwrap();
        game.world.set(pos[0], pos[1], pos[2], bedrock).unwrap();
        game.forced_hit = Some(hit(pos));
        game.tick_mining().unwrap();
        game.forced_hit = None;
        assert_ne!(
            game.world.block(pos[0], pos[1], pos[2]),
            bedrock,
            "bedrock: the part's answer breaks it on the dig tick"
        );
        let barrier = registry.default_state("minecraft:barrier").unwrap();
        game.world.set(pos[0], pos[1], pos[2], barrier).unwrap();
        game.mining = None;
        game.destroy_delay = 0;
        game.forced_hit = Some(hit(pos));
        game.tick_mining().unwrap();
        game.forced_hit = None;
        assert_eq!(
            game.world.block(pos[0], pos[1], pos[2]),
            barrier,
            "barrier: unanswered, the dig tick does not break it"
        );
        assert_eq!(
            game.mining.as_ref().map(|m| m.ticks),
            Some(1),
            "barrier: its destroy tick is still counted"
        );
    });
}

/// A world with block `support` at (5, 64, 5) and a powered lever on its east face.
fn lever_on(game: &mut super::super::Game<'_>, support: &str) {
    game.options.dedicated = Some(Vec::new());
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let registry = &game.pack.assets.registry;
    let support = registry.default_state(support).unwrap();
    let lever = registry
        .resolve(&horizon_world::chunk::BlockState {
            name: "minecraft:lever".into(),
            properties: [("face", "wall"), ("facing", "east"), ("powered", "true")]
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        })
        .unwrap();
    game.world.set(5, 64, 5, support).unwrap();
    game.world.set(6, 64, 5, lever).unwrap();
}

#[test]
#[ignore = "daily"]
fn a_level_handle_reads_redstone_as_signal_getter_does() {
    use horizon_core::geometry::Direction::{East, North, West};

    with_game(|game| {
        lever_on(game, "minecraft:stone");
        let level = game.level(game.dim.id()).unwrap();
        let (stone, lever, beside, far) = ([5, 64, 5], [6, 64, 5], [4, 64, 5], [5, 64, 9]);
        // A powered lever: weak 15 every way, strong 15 only into the block it hangs on,
        // which lies the way it faces from that block (LeverBlock.getDirectSignal).
        assert_eq!(level.signal(game, lever, North), Some(15));
        assert_eq!(level.direct_signal(game, lever, East), Some(15));
        assert_eq!(level.direct_signal(game, lever, North), Some(0));
        // Stone conducts the strong power to the block west of it.
        assert_eq!(level.direct_signal_to(game, stone), Some(15));
        assert_eq!(level.signal(game, stone, West), Some(15));
        assert_eq!(level.best_neighbor_signal(game, beside), Some(15));
        assert!(level.has_neighbor_signal(game, beside));
        // Nothing gives strong power into `beside`, and nothing reaches `far`.
        assert_eq!(level.direct_signal_to(game, beside), Some(0));
        assert_eq!(level.best_neighbor_signal(game, far), Some(0));
        assert!(!level.has_neighbor_signal(game, far));
    });
    // Glass is no conductor: the lever's power stops at it.
    with_game(|game| {
        lever_on(game, "minecraft:glass");
        let level = game.level(game.dim.id()).unwrap();
        assert_eq!(level.best_neighbor_signal(game, [4, 64, 5]), Some(0));
        assert_eq!(level.signal(game, [5, 64, 5], West), Some(0));
    });
}

#[test]
#[ignore = "daily"]
fn a_level_fills_a_box_of_biome_cells_and_refuses_whole() {
    use mod_api::BiomeFillRefusal;

    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level(game.dim.id()).unwrap();
        let target = usize::from(game.world.chunks[&(0, 0)].biome(0, 64, 0) == 0);
        let name = world_biomes!(game).list[target].name.clone();
        // Two cells in x, one in y (64..68), two in z: four 4x4x4 cells.
        assert_eq!(
            game.level_fill_biome(level, [0, 64, 0], [8, 68, 8], &name),
            Ok(4)
        );
        assert_eq!(
            usize::from(game.world.chunks[&(0, 0)].biome(7, 67, 7)),
            target,
            "the last cell of the box changed"
        );
        assert_eq!(
            game.level_fill_biome(level, [0, 64, 0], [8, 68, 8], &name),
            Ok(0),
            "already set"
        );
        assert_eq!(
            game.level_fill_biome(level, [0, 64, 0], [8, 68, 8], "minecraft:nope"),
            Err(BiomeFillRefusal::UnknownBiome)
        );
        assert_eq!(
            game.level_fill_biome(level, [100_000, 64, 0], [100_008, 68, 8], &name),
            Err(BiomeFillRefusal::NotLoaded),
            "unloaded columns refuse the whole box"
        );
        assert_eq!(
            game.level_fill_biome(level, [4, 64, 4], [4, 68, 8], &name),
            Ok(0),
            "an empty box"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_level_generates_an_oak_tree_and_refuses_an_unknown_feature() {
    use mod_api::FeatureRefusal;

    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.install_live_features();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry;
        let grass = registry.default_state("minecraft:grass_block").unwrap();
        game.world.set(0, 63, 0, grass).unwrap();
        let level = game.level(game.dim.id()).unwrap();
        assert_eq!(
            game.level_generate_tree(level, [0, 64, 0], "minecraft:oak"),
            Ok(true)
        );
        let trunk = game.world.block(0, 64, 0);
        assert_eq!(
            &*game.res.facts().get(trunk).name,
            "minecraft:oak_log",
            "the trunk starts at the given position"
        );
        assert_eq!(
            game.level_generate_tree(level, [0, 64, 0], "minecraft:nope"),
            Err(FeatureRefusal::UnknownFeature)
        );
        assert_eq!(
            game.level_generate_tree(level, [100_000, 64, 0], "minecraft:oak"),
            Ok(false),
            "unloaded"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_level_generates_a_structure_and_refuses_an_unknown_one() {
    use mod_api::StructureRefusal;

    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level(game.dim.id()).unwrap();
        assert_eq!(
            game.level_generate_structure(level, [0, 64, 0], "minecraft:nope"),
            Err(StructureRefusal::UnknownStructure)
        );
        assert_eq!(
            game.level_generate_structure(level, [100_000, 64, 0], "minecraft:shipwreck"),
            Ok(false),
            "unloaded"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_level_uses_items_on_a_block_with_no_player() {
    use horizon_core::geometry::Direction;
    use horizon_items::items::ItemStack;
    use mod_api::{InteractionResult, UseRefusal};

    with_game(|game| {
        // A server with its stone floor and a bystander fake; the actor is made per call.
        crate::game::native_server::fake_action_tests::fake(game, None, 0);
        let registry = &game.pack.assets.registry;
        let dirt = registry.default_state("minecraft:dirt").unwrap();
        let copper = registry.default_state("minecraft:copper_block").unwrap();
        game.world.set(-2, 64, 0, dirt).unwrap();
        game.world.set(2, 64, 0, copper).unwrap();
        let level = game.level(game.dim.id()).unwrap();
        let stack = |item| ItemStack::new(item, 1);
        // A hoe tills dirt with air above it.
        assert_eq!(
            game.level_use_item_on_block(
                level,
                [-2, 64, 0],
                stack("minecraft:iron_hoe"),
                Direction::Up
            ),
            Ok(InteractionResult::Success)
        );
        let tilled = game.world.block(-2, 64, 0);
        assert_eq!(&*game.res.facts().get(tilled).name, "minecraft:farmland");
        // Honeycomb waxes copper.
        assert_eq!(
            game.level_use_item_on_block(
                level,
                [2, 64, 0],
                stack("minecraft:honeycomb"),
                Direction::Up
            ),
            Ok(InteractionResult::Success)
        );
        let waxed = game.world.block(2, 64, 0);
        assert_eq!(
            &*game.res.facts().get(waxed).name,
            "minecraft:waxed_copper_block"
        );
        // An item with no use on a block passes; an empty stack is refused; an unloaded
        // position fails.
        assert_eq!(
            game.level_use_item_on_block(
                level,
                [-2, 64, 0],
                stack("minecraft:diamond"),
                Direction::Up
            ),
            Ok(InteractionResult::Pass)
        );
        assert_eq!(
            game.level_use_item_on_block(
                level,
                [-2, 64, 0],
                ItemStack::new("minecraft:iron_hoe", 0),
                Direction::Up
            ),
            Err(UseRefusal::UnknownItem)
        );
        assert_eq!(
            game.level_use_item_on_block(
                level,
                [100_000, 64, 0],
                stack("minecraft:iron_hoe"),
                Direction::Up
            ),
            Ok(InteractionResult::Fail)
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_level_places_a_block_item_on_every_face() {
    use horizon_core::geometry::Direction;
    use horizon_items::items::ItemStack;

    with_game(|game| {
        crate::game::native_server::fake_action_tests::fake(game, None, 0);
        let registry = &game.pack.assets.registry;
        let dirt = registry.default_state("minecraft:dirt").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        game.world.set(4, 70, 4, dirt).unwrap();
        let level = game.level(game.dim.id()).unwrap();
        for face in Direction::ALL {
            assert_eq!(
                game.level_use_item_on_block(
                    level,
                    [4, 70, 4],
                    ItemStack::new("minecraft:stone", 1),
                    face
                ),
                Ok(mod_api::InteractionResult::Success),
                "{face:?}"
            );
            let [x, y, z] = face.normal();
            assert_eq!(game.world.block(4 + x, 70 + y, 4 + z), stone, "{face:?}");
        }
    });
}

#[test]
#[ignore = "daily"]
fn a_level_bone_meals_a_block_and_sets_a_biome_cell() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry;
        let farmland = registry.default_state("minecraft:farmland").unwrap();
        let wheat = registry.default_state("minecraft:wheat").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        game.world.set(0, 63, 0, farmland).unwrap();
        game.world.set(0, 64, 0, wheat).unwrap();
        game.world.set(5, 64, 5, stone).unwrap();
        let level = game.level(game.dim.id()).unwrap();
        assert!(game.level_bone_meal(level, [0, 64, 0]));
        assert_ne!(game.world.block(0, 64, 0), wheat, "the crop grew");
        assert!(!game.level_bone_meal(level, [5, 64, 5]), "stone");
        assert!(!game.level_bone_meal_flower(level, [5, 64, 5]), "stone");
        assert!(
            !game.level_bone_meal_flower(level, [100_000, 64, 0]),
            "unloaded"
        );
        assert!(!game.level_bone_meal(level, [100_000, 64, 0]), "unloaded");

        let current = usize::from(game.world.chunks[&(0, 0)].biome(0, 64, 0));
        let target = usize::from(current == 0);
        let name = world_biomes!(game).list[target].name.clone();
        assert!(game.level_set_biome(level, [0, 64, 0], &name));
        assert_eq!(
            usize::from(game.world.chunks[&(0, 0)].biome(3, 67, 3)),
            target,
            "the whole 4x4x4 cell changed"
        );
        assert!(game.world.modified.contains(&(0, 0)));
        assert!(
            !game.level_set_biome(level, [0, 64, 0], &name),
            "already set"
        );
        assert!(!game.level_set_biome(level, [0, 64, 0], "minecraft:nope"));
        assert!(!game.level_set_biome(level, [100_000, 64, 0], &name));
    });
}

#[test]
#[ignore = "daily"]
fn a_level_can_survive_asks_the_blocks_own_rule() {
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry;
        let grass = registry.default_state("minecraft:grass_block").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let sapling = registry.default_state("minecraft:oak_sapling").unwrap();
        game.world.set(0, 64, 0, grass).unwrap();
        assert!(game.level_can_survive([0, 65, 0], sapling));
        game.world.set(0, 64, 0, stone).unwrap();
        assert!(!game.level_can_survive([0, 65, 0], sapling));
        assert!(
            !game.level_can_survive([0, 65, 0], horizon_world::registry::BlockStateId(u32::MAX))
        );
        assert!(!game.level_can_survive([100, 65, 100], sapling));
    });
}

#[test]
#[ignore = "daily"]
fn a_level_handle_updates_neighbours_as_vanillas_writes_do() {
    use horizon_core::geometry::Direction::East;
    use mod_api::NeighbourUpdate::{Neighbours, NeighboursExcept, OutputSignal};

    let lit = |game: &super::super::Game<'_>, [x, y, z]: [i32; 3]| {
        let state = game.world.block(x, y, z);
        game.block_state_property(state, "lit") == Some("true")
    };
    let set = |game: &mut super::super::Game<'_>, [x, y, z]: [i32; 3], name: &str| {
        let state = game.pack.assets.registry.default_state(name).unwrap();
        game.world.set(x, y, z, state).unwrap();
    };
    // The powered lever at (6, 64, 5) on stone; unlit lamps beside it, east and above,
    // placed without updates, so they don't know it powers them yet.
    let (lever, east, above) = ([6, 64, 5], [7, 64, 5], [6, 65, 5]);
    with_game(|game| {
        lever_on(game, "minecraft:stone");
        let level = game.level(game.dim.id()).unwrap();
        let state = game.world.block(6, 64, 5);
        set(game, east, "minecraft:redstone_lamp");
        set(game, above, "minecraft:redstone_lamp");
        // `updateNeighborsAtExceptFromFacing(lever, East)`: every neighbour but the east one.
        assert_eq!(
            level.update_neighbors(
                game,
                lever,
                state.try_into_api().unwrap(),
                NeighboursExcept(East)
            ),
            Ok(true)
        );
        assert!(lit(game, above) && !lit(game, east));
        // `updateNeighborsAt(lever)`: the east lamp hears it too.
        assert_eq!(
            level.update_neighbors(game, lever, state.try_into_api().unwrap(), Neighbours),
            Ok(true)
        );
        assert!(lit(game, east));
    });
    // `Level.neighborChanged(east, lever)`: only that lamp hears.
    with_game(|game| {
        lever_on(game, "minecraft:stone");
        let level = game.level(game.dim.id()).unwrap();
        let state = game.world.block(6, 64, 5);
        set(game, east, "minecraft:redstone_lamp");
        set(game, above, "minecraft:redstone_lamp");
        assert_eq!(
            level.neighbor_changed(game, east, state.try_into_api().unwrap()),
            Ok(true)
        );
        assert!(lit(game, east) && !lit(game, above));
    });
    // A repeater in front of the lever, reading it, schedules its own tick when told (a
    // diode's `checkTickOnNeighbor`), through the level's queue; told again while that tick
    // is pending, it schedules no second one (`willTickThisTick` / `hasScheduledTick`).
    // Hooks that run inside the update get level hosts, not a `ServerHost`, so a mod
    // can't call `update_neighbors` from within one: re-entry goes through the queue.
    with_game(|game| {
        lever_on(game, "minecraft:stone");
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        let level = game.level(game.dim.id()).unwrap();
        set(game, [7, 63, 5], "minecraft:stone");
        let repeater = game
            .pack
            .assets
            .registry
            .resolve(&horizon_world::chunk::BlockState {
                name: "minecraft:repeater".into(),
                properties: [
                    ("facing", "west"),
                    ("delay", "1"),
                    ("locked", "false"),
                    ("powered", "false"),
                ]
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
            })
            .unwrap();
        game.world.set(7, 64, 5, repeater).unwrap();
        let block = game.res.behaviours().block(repeater);
        let at = BlockPos::new(7, 64, 5);
        let state = game.world.block(6, 64, 5);
        assert!(!game.block_ticks.has_block_tick(at, block));
        assert_eq!(
            level.update_neighbors(game, lever, state.try_into_api().unwrap(), Neighbours),
            Ok(true)
        );
        assert!(game.block_ticks.has_block_tick(at, block));
        assert_eq!(
            level.update_neighbors(game, lever, state.try_into_api().unwrap(), Neighbours),
            Ok(true)
        );
        assert!(game.block_ticks.has_block_tick(at, block));
        assert_eq!(
            game.world.block(7, 64, 5),
            repeater,
            "unpowered until its tick runs"
        );
    });
    // `updateNeighbourForOutputSignal(cake)`: the comparator reading the cake, which
    // outputs 14 when whole while the comparator still reads 0, schedules its tick.
    with_game(|game| {
        lever_on(game, "minecraft:stone");
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        let level = game.level(game.dim.id()).unwrap();
        // Both stand on stone, as they must to survive a neighbour update.
        set(game, [10, 63, 5], "minecraft:stone");
        set(game, [11, 63, 5], "minecraft:stone");
        set(game, [10, 64, 5], "minecraft:cake");
        let comparator = game
            .pack
            .assets
            .registry
            .resolve(&horizon_world::chunk::BlockState {
                name: "minecraft:comparator".into(),
                properties: [
                    ("facing", "west"),
                    ("mode", "compare"),
                    ("powered", "false"),
                ]
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
            })
            .unwrap();
        game.world.set(11, 64, 5, comparator).unwrap();
        let block = game.res.behaviours().block(comparator);
        let at = BlockPos::new(11, 64, 5);
        assert!(!game.block_ticks.has_block_tick(at, block));
        let cake = game.world.block(10, 64, 5);
        assert_eq!(
            level.update_neighbors(
                game,
                [10, 64, 5],
                cake.try_into_api().unwrap(),
                OutputSignal
            ),
            Ok(true)
        );
        assert!(game.block_ticks.has_block_tick(at, block));
        // Off the level in place: refused, nothing done.
        assert_eq!(
            level.update_neighbors(
                game,
                [10, 64, 500_000],
                cake.try_into_api().unwrap(),
                OutputSignal
            ),
            Ok(false)
        );
        // A source that is no block state: refused, not a panic.
        let known: mod_api::BlockState = cake.try_into_api().unwrap();
        let unknown: mod_api::BlockState =
            mod_api::BlockStateRecord::new(known.block(), u16::MAX).into();
        assert_eq!(
            level.update_neighbors(game, [10, 64, 5], unknown, Neighbours),
            Err(mod_api::LevelWriteError::InvalidState(
                mod_api::BlockStateError::UnknownState
            ))
        );
        assert_eq!(
            level.neighbor_changed(game, [11, 64, 5], unknown),
            Err(mod_api::LevelWriteError::InvalidState(
                mod_api::BlockStateError::UnknownState
            ))
        );
    });
}

#[test]
#[ignore = "daily"]
fn neighbor_changed_reads_its_inputs_and_its_tick_fires_at_its_delay() {
    use mod_platform::__private::part_tests::{
        SignalRead, signal_reader_game_thread, signal_reads,
    };

    // The fixture's part on glass reads its inputs in `neighbor_changed` and schedules
    // its own tick 2 ticks later, as a diode does.
    signal_reader_game_thread();
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        let registry = &game.pack.assets.registry;
        let glass = registry.default_state("minecraft:glass").unwrap();
        let lever = |powered: &str| {
            registry
                .resolve(&horizon_world::chunk::BlockState {
                    name: "minecraft:lever".into(),
                    properties: [("face", "wall"), ("facing", "east"), ("powered", powered)]
                        .into_iter()
                        .map(|(key, value)| (key.into(), value.into()))
                        .collect(),
                })
                .unwrap()
        };
        // A block-ticking chunk: lit, its neighbours loaded, with its tick list, as
        // loading gives one.
        for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
            let mut chunk = Chunk::empty(x, z);
            chunk.lit = true;
            game.world.chunks.insert((x, z), Arc::new(chunk));
        }
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        // A lever on the east face of stone, and glass north of the lever: the lever's
        // weak power reaches it from the south.
        let stone = registry.default_state("minecraft:stone").unwrap();
        game.world.set(5, 64, 5, stone).unwrap();
        game.world.set(6, 64, 4, glass).unwrap();
        game.world.set(6, 64, 5, lever("false")).unwrap();
        let dimension = game.dim.id().to_owned();
        let start = game.world.game_time;
        assert!(signal_reads().is_empty());

        // Pulling the lever updates its neighbours (`Block.UPDATE_ALL`), the glass among them.
        assert!(game.native_set_block(&dimension, [6, 64, 5], lever("true"), 3));
        assert_eq!(
            signal_reads(),
            [SignalRead::Changed([6, 64, 4], true, 15, true)]
        );
        // The tick it scheduled runs through the level's own queue, 2 ticks later, and
        // reads the lever south of it from `tick_block` (`LevelWriteHost: LevelTicksHost`).
        for (elapsed, reads) in [(1, vec![]), (2, vec![SignalRead::Ticked([6, 64, 4], 15)])] {
            game.world.game_time = start + elapsed;
            game.tick_scheduled().unwrap();
            assert_eq!(signal_reads(), reads, "after {elapsed} ticks");
        }
    });
}

/// `tick_block`'s host updates neighbours as `Level.updateNeighborsAt` and its kin do, and
/// tells one block of a change (`Level.neighborChanged`), inside the tick's write; a block
/// part's `on_place` runs where `onPlace` does and may write and handle it (#21398). TNT
/// shows each: it primes (and leaves) on a neighbour update while powered, and on placement
/// beside power unless the part handles that.
#[test]
#[ignore = "daily"]
fn the_tick_host_updates_neighbours_and_a_part_handles_on_place() {
    use mod_platform::__private::part_tests::{
        on_places, tick_neighbours_and_on_place_game_thread, tick_writes,
    };

    tick_neighbours_and_on_place_game_thread();
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        let registry = &game.pack.assets.registry.clone();
        let state = |name: &str| registry.default_state(name).unwrap();
        for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
            let mut chunk = Chunk::empty(x, z);
            chunk.lit = true;
            game.world.chunks.insert((x, z), Arc::new(chunk));
        }
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        // Put down without telling anyone: glass, the redstone block two east of it, and TNT
        // east of and south of the redstone block, powered and not yet primed.
        let (glass, power, east, south) = ([4, 64, 5], [6, 64, 5], [7, 64, 5], [6, 64, 6]);
        for (pos, name) in [
            (glass, "minecraft:glass"),
            (power, "minecraft:redstone_block"),
            (east, "minecraft:tnt"),
            (south, "minecraft:tnt"),
        ] {
            game.world.set(pos[0], pos[1], pos[2], state(name)).unwrap();
        }
        let at = |p: [i32; 3]| BlockPos::new(p[0], p[1], p[2]);
        let block = |game: &mut super::super::Game<'_>, p: [i32; 3]| {
            let id = game.world.block(p[0], p[1], p[2]);
            registry.state(id).unwrap().name.clone()
        };
        let tick_glass = |game: &mut super::super::Game<'_>| {
            game.with_level(|b, level, ticks| b.schedule_tick(level, ticks, at(glass), 1));
            game.world.game_time += 1;
            game.tick_scheduled().unwrap();
        };
        // First tick: the redstone block's neighbours but its south side. The east TNT
        // primes and goes; the south one is not told.
        tick_glass(game);
        assert_eq!(tick_writes(), [true]);
        assert_eq!(&*block(game, east), "minecraft:air");
        assert_eq!(&*block(game, south), "minecraft:tnt");
        // Second tick: the south TNT alone is told, and primes.
        tick_glass(game);
        assert_eq!(tick_writes(), [true]);
        assert_eq!(&*block(game, south), "minecraft:air");

        // TNT set on the redstone block: its part is told where it landed, writes stone on
        // top of it and handles the placement, so the TNT doesn't prime.
        let dimension = game.dim.id().to_owned();
        let top = [6, 65, 5];
        assert!(game.native_set_block(&dimension, top, state("minecraft:tnt"), 3));
        assert_eq!(on_places(), [(top, false)]);
        assert_eq!(&*block(game, top), "minecraft:tnt");
        assert_eq!(&*block(game, [6, 66, 5]), "minecraft:stone");
    });
}

#[test]
#[ignore = "daily"]
fn neighbor_changed_writes_blocks_immediately_and_bounds_recursion() {
    use mod_api::{
        BlockKey, BlockPart, Hooks, LevelWriteHost, ModEntry, Mods, NeighborChangedV2Event,
        Registrar, RegistrationContext,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ImmediateToggle {
        lamp_pos: [i32; 3],
    }
    #[mod_api::horizon_part]
    impl BlockPart for ImmediateToggle {
        fn neighbor_changed_v2(
            &self,
            level: &mut dyn LevelWriteHost,
            event: &mut NeighborChangedV2Event,
        ) {
            let pos = [event.pos.x, event.pos.y, event.pos.z];
            if level.has_neighbor_signal(pos)
                && let Some(state) = level
                    .block_state(self.lamp_pos)
                    .and_then(|state| level.state_with_property(state, "lit", "true"))
            {
                level.set_block(
                    self.lamp_pos,
                    state,
                    BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS,
                );
            }
        }
    }

    struct PingPong {
        own: BlockKey,
        other: BlockKey,
        calls: Arc<AtomicUsize>,
    }
    #[mod_api::horizon_part]
    impl BlockPart for PingPong {
        fn neighbor_changed_v2(
            &self,
            level: &mut dyn LevelWriteHost,
            event: &mut NeighborChangedV2Event,
        ) {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let target = if event.state.block() == self.other {
                self.own
            } else {
                self.other
            };
            if let Some(next) = level.block_state_default(target) {
                level.set_block(
                    [event.pos.x, event.pos.y, event.pos.z],
                    next,
                    BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS,
                );
            }
        }
    }

    struct WriterMod {
        lamp_pos: [i32; 3],
        calls: Arc<AtomicUsize>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for WriterMod {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let glass = r.block_key("minecraft:glass");
            r.block_part(
                glass,
                ImmediateToggle {
                    lamp_pos: self.lamp_pos,
                },
            );
            let white = r.block_key("minecraft:white_wool");
            let black = r.block_key("minecraft:black_wool");
            r.block_part(
                white,
                PingPong {
                    own: white,
                    other: black,
                    calls: self.calls.clone(),
                },
            );
            r.block_part(
                black,
                PingPong {
                    own: black,
                    other: white,
                    calls: self.calls.clone(),
                },
            );
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let lamp_pos = [6, 64, 3];
    let mods: Mods = vec![ModEntry::new(
        "neighbor_write_test",
        Box::new(WriterMod {
            lamp_pos,
            calls: calls.clone(),
        }),
    )]
    .into();

    mod_platform::testing::with_mods(mods.clone(), || {
        mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let registry = &game.pack.assets.registry;
            let glass = registry.default_state("minecraft:glass").unwrap();
            let stone = registry.default_state("minecraft:stone").unwrap();
            let redstone = registry.default_state("minecraft:redstone_block").unwrap();
            let unlit_lamp = registry.default_state("minecraft:redstone_lamp").unwrap();
            let lit_lamp = registry
                .resolve(&horizon_world::chunk::BlockState {
                    name: "minecraft:redstone_lamp".into(),
                    properties: [("lit", "true")]
                        .into_iter()
                        .map(|(k, v)| (k.into(), v.into()))
                        .collect(),
                })
                .unwrap();
            let wool_white = registry.default_state("minecraft:white_wool").unwrap();
            for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
                let mut chunk = Chunk::empty(x, z);
                chunk.lit = true;
                game.world.chunks.insert((x, z), Arc::new(chunk));
            }
            let dimension = game.dim.id().to_owned();

            // 1. Immediate same-tick block write: powering glass toggles the lamp at
            //    `lamp_pos` synchronously inside `neighbor_changed`, with no scheduled tick.
            game.world.set(6, 64, 4, glass).unwrap();
            game.world
                .set(lamp_pos[0], lamp_pos[1], lamp_pos[2], unlit_lamp)
                .unwrap();
            assert!(game.native_set_block(&dimension, [6, 64, 5], redstone, 3));
            assert_eq!(
                game.world.block(lamp_pos[0], lamp_pos[1], lamp_pos[2]),
                lit_lamp,
                "lamp must be lit immediately in the same tick inside neighbor_changed"
            );

            // 2. Bounded recursive neighbour writes: two adjacent wool blocks toggle each
            //    other on every `neighbor_changed`, bounded cleanly by maxChainedNeighborUpdates.
            game.world.set(10, 64, 10, wool_white).unwrap();
            game.world.set(11, 64, 10, wool_white).unwrap();
            game.world.set(9, 64, 10, stone).unwrap();
            game.block_ticks.set_max_chained_neighbor_updates(12);
            assert!(game.native_set_block(&dimension, [9, 64, 10], redstone, 3));
            let total = calls.load(Ordering::Relaxed);
            assert!(
                total > 2,
                "recursive neighbour writes should chain across adjacent parts (got {total})"
            );
            assert!(
                total <= 80,
                "recursive neighbour writes must stay bounded by maxChainedNeighborUpdates (got {total})"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_level_handle_reads_redstone_through_should_check_weak_power() {
    use horizon_core::geometry::Direction::West;

    // The fixture's part lets glass conduct (`should_check_weak_power`).
    mod_platform::__private::part_tests::weak_power_game_thread();
    with_game(|game| {
        lever_on(game, "minecraft:glass");
        let level = game.level(game.dim.id()).unwrap();
        assert_eq!(level.signal(game, [5, 64, 5], West), Some(15));
        assert_eq!(level.best_neighbor_signal(game, [4, 64, 5]), Some(15));
        // Strong power into the glass is its own; the part changes only what it conducts.
        assert_eq!(level.direct_signal_to(game, [5, 64, 5]), Some(15));
        assert_eq!(level.direct_signal_to(game, [4, 64, 5]), Some(0));
    });
}

#[test]
#[ignore = "daily"]
fn a_placement_view_reads_redstone_and_collision_shapes() {
    use horizon_core::geometry::Direction::{East, North, West};
    use mod_api::LevelHost;

    with_game(|game| {
        lever_on(game, "minecraft:stone");
        let (stone, lever, beside, far, unloaded) = (
            [5, 64, 5],
            [6, 64, 5],
            [4, 64, 5],
            [5, 64, 9],
            [1000, 64, 1000],
        );
        game.with_level(|_, level, ticks| {
            // Plain `GameLevel` answers `collision_shape`, and returns `None` for signals.
            assert_eq!(level.try_has_neighbor_signal(beside), None);
            assert_eq!(level.try_best_neighbor_signal(beside), None);
            assert_eq!(level.try_direct_signal_to(stone), None);
            assert_eq!(level.try_signal(lever, North), None);
            assert_eq!(level.try_direct_signal(lever, East), None);
            assert_eq!(
                level.collision_shape(stone),
                Some(vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]])
            );
            assert_eq!(level.collision_shape(far), Some(vec![]));
            assert_eq!(level.collision_shape(unloaded), None);
            assert_eq!(level.collision_shape([5, -100, 5]), None);

            // `LevelView` (what `state_for_placement` and `can_survive` receive) answers both.
            let view = super::super::mod_api_host::LevelView::new(&*level, &*ticks);
            assert_eq!(view.try_has_neighbor_signal(beside), Some(true));
            assert_eq!(view.try_best_neighbor_signal(beside), Some(15));
            assert_eq!(view.try_direct_signal_to(stone), Some(15));
            assert_eq!(view.try_direct_signal_to(beside), Some(0));
            assert_eq!(view.try_signal(lever, North), Some(15));
            assert_eq!(view.try_direct_signal(lever, East), Some(15));
            assert_eq!(view.try_direct_signal(lever, North), Some(0));
            assert_eq!(view.try_signal(stone, West), Some(15));
            assert_eq!(view.try_has_neighbor_signal(far), Some(false));
            assert_eq!(view.try_best_neighbor_signal(far), Some(0));
            assert_eq!(
                view.collision_shape(stone),
                Some(vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]])
            );
            assert_eq!(view.collision_shape(far), Some(vec![]));
            assert_eq!(view.collision_shape(unloaded), None);
        });
    });
}

#[test]
#[ignore = "daily"]
fn block_part_answers_is_pathfindable_once_per_state_and_type() {
    use mod_api::entity::mobs::PathComputationType::{self, Air, Land, Water};

    // Before any part: every state answers as the vanilla export says.
    with_game(|game| {
        let data = &game.res.rest().mob_data;
        for (i, vanilla) in data.states.iter().enumerate() {
            for (kind, bit) in [(Land, 1), (Water, 2), (Air, 4)] {
                let state = horizon_world::registry::BlockStateId(i as u32);
                assert_eq!(data.pathfindable(state, kind), vanilla.flags & bit != 0);
            }
        }
    });
    mod_platform::__private::part_tests::pathfindable_game_thread();
    with_game(|game| {
        let registry = &game.pack.assets.registry;
        let asks = |name: &str, kind: PathComputationType| {
            let state = registry.default_state(name).unwrap();
            game.res.rest().mob_data.pathfindable(state, kind)
        };
        // Glass: land and air answered, water left to the block (vanilla: none of them).
        assert!(asks("minecraft:glass", Land));
        assert!(asks("minecraft:glass", Air));
        assert!(!asks("minecraft:glass", Water));
        // Air: land refused, water allowed, air left to the block.
        assert!(!asks("minecraft:air", Land));
        assert!(asks("minecraft:air", Water));
        assert!(asks("minecraft:air", Air));
        // A block with no part answers as before.
        assert!(!asks("minecraft:stone", Land));
        // A reload without the mod's answers takes them back.
        game.res.mob_data().resolve_parts(
            game.res.facts(),
            &horizon_client::mobs::data::PartAnswers::default(),
        );
        assert!(!asks("minecraft:glass", Land));
        assert!(asks("minecraft:air", Land));
    });
}

#[test]
#[ignore = "daily"]
fn block_part_asks_neighbours_to_update_when_its_block_is_removed() {
    mod_platform::__private::part_tests::removal_game_thread();
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry.clone();
        let glass = registry.default_state("minecraft:glass").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let lamp_state = |lit: &str| {
            registry
                .resolve(&horizon_world::chunk::BlockState {
                    name: "minecraft:redstone_lamp".into(),
                    properties: [("lit".into(), lit.into())].into_iter().collect(),
                })
                .unwrap()
        };
        let power = registry.default_state("minecraft:redstone_block").unwrap();
        // An unlit lamp beside a redstone block lights when told a neighbour changed, and
        // set into the world it hears nothing: the proof the update reached it. Moved by a
        // piston, a removal tells no neighbour itself, so only the part's request can.
        let lamp = BlockPos::new(6, 64, 5);
        for (state, heard) in [(stone, false), (glass, true)] {
            game.world.set(5, 64, 5, state).unwrap();
            game.world.set(6, 64, 5, lamp_state("false")).unwrap();
            game.world.set(7, 64, 5, power).unwrap();
            let lit = game.with_level(|b, level, ticks| {
                // Flags 82: how a piston pushes a block out (`PistonBaseBlock.moveBlocks`).
                use horizon_world::level::flags;
                let flags = flags::UPDATE_MOVE_BY_PISTON
                    | flags::UPDATE_KNOWN_SHAPE
                    | flags::UPDATE_CLIENTS;
                b.set_block(
                    level,
                    ticks,
                    BlockPos::new(5, 64, 5),
                    registry.default_state("minecraft:air").unwrap(),
                    flags,
                );
                horizon_world::level::LevelAccess::block_state(level, lamp) == lamp_state("true")
            });
            assert_eq!(lit, heard);
        }
    });
}

/// A plain piston pushing east at (5, `y`, 5) with `block` at (6, `y`, 5) and `above` on top
/// of it, powered from (4, `y`, 5): whether the block above moved with the one below. Moved,
/// its old cell is air once the push started. Each scenario has its own `y`, so none meets
/// the moving blocks of another.
fn piston_pulls_above(game: &mut super::Game<'_>, y: i32, block: &str, above: &str) -> bool {
    let registry = &game.pack.assets.registry.clone();
    let state = |name: &str| registry.default_state(name).unwrap();
    let air = state("minecraft:air");
    game.with_level(|b, level, ticks| {
        let piston = |extended: &str| {
            registry
                .resolve(&horizon_world::chunk::BlockState {
                    name: "minecraft:piston".into(),
                    properties: [
                        ("facing".into(), "east".into()),
                        ("extended".into(), extended.into()),
                    ]
                    .into_iter()
                    .collect(),
                })
                .unwrap()
        };
        let mut place = |pos: [i32; 3], s| {
            let flags = horizon_world::level::flags::UPDATE_ALL;
            b.set_block(
                level,
                ticks,
                BlockPos::new(pos[0], pos[1], pos[2]),
                s,
                flags,
            );
        };
        place([5, y, 5], piston("false"));
        place([6, y, 5], state(block));
        place([6, y + 1, 5], state(above));
        place([4, y, 5], state("minecraft:redstone_block"));
        b.run_block_events(level, ticks);
        assert_eq!(
            horizon_world::level::LevelAccess::block_state(level, BlockPos::new(5, y, 5)),
            piston("true"),
            "{block}: the piston extended"
        );
        horizon_world::level::LevelAccess::block_state(level, BlockPos::new(6, y + 1, 5)) == air
    })
}

#[test]
#[ignore = "daily"]
fn block_parts_decide_what_a_piston_pulls_along() {
    mod_platform::__private::part_tests::sticky_game_thread();
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        // The block below, the block on top of it, and whether the top one moves.
        for ((block, above, pulled), y) in [
            // No part: vanilla's slime and honey, and nothing else sticks.
            ("minecraft:slime_block", "minecraft:stone", true),
            ("minecraft:honey_block", "minecraft:stone", true),
            ("minecraft:slime_block", "minecraft:honey_block", false),
            ("minecraft:stone", "minecraft:stone", false),
            // A sticky part pulls whatever its `can_stick_to` allows: diamond all of it,
            // gold only gold.
            ("minecraft:diamond_block", "minecraft:stone", true),
            ("minecraft:diamond_block", "minecraft:honey_block", true),
            ("minecraft:gold_block", "minecraft:gold_block", true),
            ("minecraft:gold_block", "minecraft:stone", false),
            ("minecraft:gold_block", "minecraft:honey_block", false),
            // Either side may refuse: honey is held back by gold's rule though it is sticky.
            ("minecraft:honey_block", "minecraft:gold_block", false),
            // A slime part is kept apart from honey as slime is.
            ("minecraft:emerald_block", "minecraft:honey_block", false),
            ("minecraft:emerald_block", "minecraft:stone", true),
        ]
        .into_iter()
        .zip((8..).step_by(4))
        {
            assert_eq!(
                piston_pulls_above(game, y, block, above),
                pulled,
                "{above} on {block}"
            );
        }
    });
}

/// The restitution an entity landing on a block reads is asked of the block's parts in the
/// entity's level, on the side that ticks it, with the entity and the block's position; a
/// block without a part is not asked, and a non-finite answer is ignored.
#[test]
#[ignore = "daily"]
fn a_block_part_changes_the_bounce_restitution_an_entity_reads() {
    use horizon_client::block_contact::{Contact, bounce_restitution};

    let heard = mod_platform::__private::part_tests::restitution_game_thread();
    crate::game::native_hooks::install_block_contact_hooks();
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry;
        let state = |name: &str| registry.default_state(name).unwrap();
        let (glass, stone, slime) = (
            state("minecraft:glass"),
            state("minecraft:stone"),
            state("minecraft:slime_block"),
        );
        let pos = BlockPos::new(3, 64, 5);
        let mut read = |block, own, client_side| {
            game.world.set(pos.x, pos.y, pos.z, block).unwrap();
            let contact = Contact {
                entity: 7,
                kind: "minecraft:pig",
                state: block,
                position: pos,
            };
            let level = horizon_client::health::DamageLevel::of(
                &mut game.world,
                registry,
                None,
                Some(&game.pack.block_registries),
                &game.damage_hooks,
            );
            bounce_restitution(&mut level.on_client(client_side), contact, own)
        };
        // Glass's part answers whatever the block's own value: 0.5 on a server, 0.25 on a
        // client predicting its own bounce.
        assert_eq!(read(glass, 0.0, false), 0.5);
        assert_eq!(read(glass, 1.0, true), 0.25);
        // A block with no part keeps its own: slime bounces fully.
        assert_eq!(read(slime, 1.0, false), 1.0);
        // Stone's part answers not a number, which is ignored.
        assert_eq!(read(stone, 0.0, false), 0.0);
        let pig = |client| (client, 7, "minecraft:pig".to_owned(), pos, true);
        assert_eq!(*heard.lock().unwrap(), [pig(false), pig(true)]);
    });
}

#[test]
#[ignore = "daily"]
fn block_part_connects_wire_in_a_real_game_level() {
    use horizon_core::geometry::Direction;

    mod_platform::__private::part_tests::redstone_game_thread();
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry.clone();
        let wire = registry.default_state("minecraft:redstone_wire").unwrap();
        let glass = registry.default_state("minecraft:glass").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let pos = BlockPos::new(5, 64, 5);
        let neighbour = BlockPos::new(6, 64, 5);
        game.world.set(5, 63, 5, stone).unwrap();
        game.world.set(6, 64, 5, glass).unwrap();
        let connected = game.with_level(|b, level, ticks| {
            b.update_shape(level, ticks, wire, pos, Direction::East, neighbour, glass)
        });
        assert_eq!(
            registry.state(connected).unwrap().properties["east"],
            "side"
        );
        game.world.set(6, 64, 5, stone).unwrap();
        let vanilla = game.with_level(|b, level, ticks| {
            b.update_shape(level, ticks, wire, pos, Direction::East, neighbour, stone)
        });
        assert_eq!(registry.state(vanilla).unwrap().properties["east"], "none");
    });
}

#[test]
#[ignore = "daily"]
fn block_part_flips_fence_wall_and_pane_connections_in_a_real_game_level() {
    use horizon_core::geometry::Direction;

    mod_platform::__private::part_tests::connection_game_thread();
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry.clone();
        let state = |name: &str| registry.default_state(name).unwrap();
        let stone = state("minecraft:stone");
        let torch = state("minecraft:torch");
        let pos = BlockPos::new(5, 64, 5);
        let neighbour = BlockPos::new(6, 64, 5);
        let side = |game: &mut crate::game::Game<'_>, block, beside| {
            game.world.set(6, 64, 5, beside).unwrap();
            let shaped = game.with_level(|b, level, ticks| {
                b.update_shape(level, ticks, block, pos, Direction::East, neighbour, beside)
            });
            registry.state(shaped).unwrap().properties["east"].clone()
        };
        game.world.set(5, 63, 5, stone).unwrap();
        // Vanilla joins each to a sturdy face and not to a torch. The part on
        // the oak fence, cobblestone wall and glass pane flips both answers;
        // the spruce fence, brick wall and iron bars have none.
        for (block, with_part, yes, no) in [
            ("oak_fence", true, "true", "false"),
            ("spruce_fence", false, "true", "false"),
            ("cobblestone_wall", true, "low", "none"),
            ("brick_wall", false, "low", "none"),
            ("glass_pane", true, "true", "false"),
            ("iron_bars", false, "true", "false"),
        ] {
            let block_state = state(&format!("minecraft:{block}"));
            let (sturdy, not) = if with_part { (no, yes) } else { (yes, no) };
            assert_eq!(side(game, block_state, stone), sturdy, "{block} by stone");
            assert_eq!(side(game, block_state, torch), not, "{block} by a torch");
        }
    });
}
