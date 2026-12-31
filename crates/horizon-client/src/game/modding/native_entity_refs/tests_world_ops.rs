#[test]
#[ignore = "daily"]
fn level_sturdy_uses_gameplay_support() {
    use mod_api::BlockFace as Face;
    use mod_api::SupportType as Support;
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level(game.dim.id()).unwrap();
        let slab = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone_slab")
            .unwrap();
        game.world.set(0, 64, 0, slab).unwrap();
        assert_eq!(
            level.block_face_sturdy(game, [0, 64, 0], Face::Down, Support::Full),
            Some(true)
        );
        assert_eq!(
            level.block_face_sturdy(game, [0, 64, 0], Face::North, Support::Full),
            Some(false)
        );
        let wall = game
            .pack
            .assets
            .registry
            .default_state("minecraft:cobblestone_wall")
            .unwrap();
        game.world.set(0, 64, 0, wall).unwrap();
        assert_eq!(
            level.block_face_sturdy(game, [0, 64, 0], Face::Up, Support::Center),
            Some(true)
        );
        assert_eq!(
            level.block_face_sturdy(game, [16, 64, 0], Face::Down, Support::Full),
            None
        );
        assert_eq!(
            level.block_face_sturdy(game, [0, 10000, 0], Face::Down, Support::Full),
            None
        );
        assert!(
            game.enter_command_level(super::super::Dim::Nether)
                .is_some()
        );
        assert_eq!(
            level.block_face_sturdy(game, [0, 64, 0], Face::Up, Support::Center),
            Some(true)
        );
        assert!(
            game.enter_command_level(super::super::Dim::Overworld)
                .is_some()
        );
        let shulker = game
            .pack
            .assets
            .registry
            .default_state("minecraft:shulker_box")
            .unwrap();
        game.world.set(0, 64, 0, shulker).unwrap();
        use horizon_client::block_entity_anim::{Shulker, ShulkerStatus};
        // The early guest packet pass changes opener status before entity
        // hooks run, and before tick_block_entities synchronizes animations.
        // Exercise that producer with both an absent and a closed snapshot.
        for had_snapshot in [false, true] {
            game.be_anims.shulkers.remove(&[0, 64, 0]);
            game.world.shulkers.remove(&[0, 64, 0]);
            if had_snapshot {
                game.world.shulkers.insert([0, 64, 0], Shulker::default());
            }
            for support in [Support::Full, Support::Center, Support::Rigid] {
                assert_eq!(
                    level.block_face_sturdy(game, [0, 64, 0], Face::Up, support),
                    Some(true),
                );
            }
            assert!(game.container_openers_changed((0, 64, 0), true));
            assert_eq!(
                game.be_anims.shulkers[&[0, 64, 0]].status,
                ShulkerStatus::Opening
            );
            for parked in [false, true] {
                if parked {
                    assert!(
                        game.enter_command_level(super::super::Dim::Nether)
                            .is_some()
                    );
                }
                for support in [Support::Full, Support::Center, Support::Rigid] {
                    assert_eq!(
                        level.block_face_sturdy(game, [0, 64, 0], Face::Up, support),
                        Some(false),
                    );
                    assert_eq!(
                        level.block_face_sturdy(game, [0, 64, 0], Face::Down, support),
                        Some(true),
                    );
                }
            }
            assert!(
                game.enter_command_level(super::super::Dim::Overworld)
                    .is_some()
            );
            assert!(game.container_openers_changed((0, 64, 0), false));
            assert_eq!(
                game.world.shulkers[&[0, 64, 0]].status,
                ShulkerStatus::Closing
            );
            for support in [Support::Full, Support::Center, Support::Rigid] {
                assert_eq!(
                    level.block_face_sturdy(game, [0, 64, 0], Face::Up, support),
                    Some(false),
                );
            }
        }
        game.be_anims.shulkers.remove(&[0, 64, 0]);
        for status in [
            ShulkerStatus::Closed,
            ShulkerStatus::Opening,
            ShulkerStatus::Opened,
            ShulkerStatus::Closing,
        ] {
            game.world.shulkers.insert(
                [0, 64, 0],
                Shulker {
                    status,
                    ..Default::default()
                },
            );
            for support in [Support::Full, Support::Center, Support::Rigid] {
                assert_eq!(
                    level.block_face_sturdy(game, [0, 64, 0], Face::Up, support),
                    Some(status == ShulkerStatus::Closed),
                );
                assert_eq!(
                    level.block_face_sturdy(game, [0, 64, 0], Face::Down, support),
                    Some(true),
                );
            }
        }
        assert!(
            game.enter_command_level(super::super::Dim::Nether)
                .is_some()
        );
        assert_eq!(
            level.block_face_sturdy(game, [0, 64, 0], Face::Up, Support::Full),
            Some(false),
        );
        assert!(
            game.enter_command_level(super::super::Dim::Overworld)
                .is_some()
        );
        game.world.shulkers.remove(&[0, 64, 0]);
        assert_eq!(
            level.block_face_sturdy(game, [0, 64, 0], Face::Up, Support::Full),
            Some(true),
        );
        let moving = game
            .pack
            .assets
            .registry
            .default_state("minecraft:moving_piston")
            .unwrap();
        game.world.set(0, 64, 0, moving).unwrap();
        assert_eq!(
            level.block_face_sturdy(game, [0, 64, 0], Face::Up, Support::Full),
            Some(false),
        );
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.moving_pistons.push((
            [0, 64, 0],
            horizon_world::piston_shape::MovingPistonState {
                moved_state: stone,
                direction: horizon_core::geometry::Direction::East,
                extending: true,
                source: false,
                progress: 1.0,
                previous_progress: 1.0,
            },
        ));
        assert_eq!(
            level.block_face_sturdy(game, [0, 64, 0], Face::Up, Support::Full),
            Some(true),
        );
        game.world.moving_pistons[0].1.progress = 0.5;
        game.world.moving_pistons[0].1.previous_progress = 0.5;
        assert_eq!(
            level.block_face_sturdy(game, [0, 64, 0], Face::Up, Support::Full),
            Some(false),
        );
        let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        assert_eq!(
            stale.block_face_sturdy(game, [0, 64, 0], Face::Down, Support::Full),
            None
        );
    });
}

#[test]
#[ignore = "daily"]
fn level_clip_reads_parked_world_and_refuses_unloaded() {
    use mod_api::{
        BlockFace as Face, ClipBlock as Block, ClipError, ClipFluid as Fluid, ClipOutcome,
        CollisionContext,
    };
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level(game.dim.id()).unwrap();
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(1, 64, 0, stone).unwrap();
        let from = [0.5, 64.5, 0.5];
        let to = [2.5, 64.5, 0.5];
        for mode in [Block::Collider, Block::Outline, Block::Visual] {
            let ClipOutcome::Hit(hit) = level
                .clip_typed(game, from, to, mode, Fluid::None, CollisionContext::Empty)
                .unwrap()
            else {
                panic!("expected clip hit");
            };
            assert!(!hit.miss);
            assert_eq!(hit.block, [1, 64, 0]);
            assert_eq!(hit.face, Face::West);
            assert_eq!(hit.location, [1.0, 64.5, 0.5]);
            assert!(!hit.inside && !hit.world_border);
        }
        let glass = game
            .pack
            .assets
            .registry
            .default_state("minecraft:glass")
            .unwrap();
        game.world.set(1, 65, 0, glass).unwrap();
        let glass_from = [0.5, 65.5, 0.5];
        let glass_to = [2.5, 65.5, 0.5];
        let collider_glass = level
            .clip(game, glass_from, glass_to, Block::Collider, Fluid::None)
            .unwrap();
        assert!(!collider_glass.miss);
        assert_eq!(collider_glass.block, [1, 65, 0]);
        let visual_glass = level
            .clip(game, glass_from, glass_to, Block::Visual, Fluid::None)
            .unwrap();
        assert!(visual_glass.miss);
        // Soul sand's visual shape is the full cube though its collision
        // shape stops at 0.875: a ray at 0.95 hits only visually.
        let soul_sand = game
            .pack
            .assets
            .registry
            .default_state("minecraft:soul_sand")
            .unwrap();
        game.world.set(1, 66, 0, soul_sand).unwrap();
        let sand_from = [0.5, 66.95, 0.5];
        let sand_to = [2.5, 66.95, 0.5];
        let collider_sand = level
            .clip(game, sand_from, sand_to, Block::Collider, Fluid::None)
            .unwrap();
        assert!(collider_sand.miss);
        let visual_sand = level
            .clip(game, sand_from, sand_to, Block::Visual, Fluid::None)
            .unwrap();
        assert!(!visual_sand.miss);
        assert_eq!(visual_sand.block, [1, 66, 0]);
        // Four snow layers: the outline (visual shape) reaches 0.5, the
        // collision shape only 0.375, so a ray at 0.45 hits visually only.
        let snow = {
            let registry = &game.pack.assets.registry;
            let mut state = registry
                .state(registry.default_state("minecraft:snow").unwrap())
                .unwrap()
                .clone();
            state.properties.insert("layers".into(), "4".into());
            registry.id(&state).unwrap()
        };
        game.world.set(1, 68, 0, snow).unwrap();
        let snow_from = [0.5, 68.45, 0.5];
        let snow_to = [2.5, 68.45, 0.5];
        let collider_snow = level
            .clip(game, snow_from, snow_to, Block::Collider, Fluid::None)
            .unwrap();
        assert!(collider_snow.miss);
        let visual_snow = level
            .clip(game, snow_from, snow_to, Block::Visual, Fluid::None)
            .unwrap();
        assert!(!visual_snow.miss);
        assert_eq!(visual_snow.block, [1, 68, 0]);
        assert_eq!(
            level.clip_typed(
                game,
                [15.5, 64.5, 0.5],
                [17.5, 64.5, 0.5],
                Block::Collider,
                Fluid::None,
                CollisionContext::Empty,
            ),
            Ok(ClipOutcome::Unloaded { at: [16, 64, 0] })
        );
        assert_eq!(
            level.clip_typed(
                game,
                [0.5, 67.5, 0.5],
                [2.5, 67.5, 0.5],
                Block::Collider,
                Fluid::None,
                CollisionContext::Empty,
            ),
            Ok(ClipOutcome::Miss)
        );
        // Cells outside build height inside a loaded column read as air.
        assert_eq!(
            level.clip_typed(
                game,
                [0.5, f64::from(game.world.top_y()) + 5.5, 0.5],
                [2.5, f64::from(game.world.top_y()) + 5.5, 0.5],
                Block::Collider,
                Fluid::None,
                CollisionContext::Empty,
            ),
            Ok(ClipOutcome::Miss)
        );
        let ClipOutcome::Hit(inside) = level
            .clip_typed(
                game,
                [1.5, 64.5, 0.5],
                [2.5, 64.5, 0.5],
                Block::Collider,
                Fluid::None,
                CollisionContext::Empty,
            )
            .unwrap()
        else {
            panic!("expected inside clip hit");
        };
        assert!(inside.inside && !inside.miss);
        assert_eq!(
            level.clip_typed(
                game,
                [f64::NAN, 64.0, 0.0],
                to,
                Block::Collider,
                Fluid::None,
                CollisionContext::Empty,
            ),
            Err(ClipError::NonFiniteRay)
        );
        assert_eq!(
            level.clip_typed(
                game,
                from,
                [f64::INFINITY, 64.0, 0.0],
                Block::Collider,
                Fluid::None,
                CollisionContext::Empty,
            ),
            Err(ClipError::NonFiniteRay)
        );
        let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        assert_eq!(
            stale.clip_typed(
                game,
                from,
                to,
                Block::Collider,
                Fluid::None,
                CollisionContext::Empty,
            ),
            Err(ClipError::StaleLevel)
        );
        use horizon_world::world_ray::RayWorld;
        let mut ordinary = super::super::explosion::ColliderRays {
            scene: horizon_client::collisions::SceneCollisions {
                world: &game.world,
                binding: game.collision,
                subject: None,
            },
            context: horizon_world::collision_context::CollisionContext::empty(false),
            clip_data: None,
        };
        assert!(
            ordinary
                .interaction_shape(
                    horizon_world::registry::BlockStateId(u32::MAX),
                    horizon_core::position::BlockPos::new(0, 0, 0)
                )
                .unwrap()
                .is_empty()
        );
        let plant = game
            .pack
            .assets
            .registry
            .default_state("minecraft:dandelion")
            .unwrap();
        game.world.set(4, 64, 4, plant).unwrap();
        let facts = game.res.facts().get(plant);
        assert!(facts.outline_offset);
        let offset = game.pack.context.tables.offset(plant, 4, 4).unwrap();
        assert_ne!(offset[0], 0.0);
        let b = facts.outline[0];
        let y = 64.0 + offset[1] + (b[1] + b[4]) / 2.0;
        let z = 4.0 + offset[2] + (b[2] + b[5]) / 2.0;
        let ClipOutcome::Hit(plant_hit) = level
            .clip_typed(
                game,
                [3.0, y, z],
                [5.0, y, z],
                Block::Outline,
                Fluid::None,
                CollisionContext::Empty,
            )
            .unwrap()
        else {
            panic!("expected plant outline hit");
        };
        assert_eq!(plant_hit.block, [4, 64, 4]);
        assert!((plant_hit.location[0] - (4.0 + offset[0] + b[0])).abs() < 1e-9);
        let cauldron = game
            .pack
            .assets
            .registry
            .default_state("minecraft:cauldron")
            .unwrap();
        game.world.set(0, 64, 2, cauldron).unwrap();
        let ClipOutcome::Hit(bowl) = level
            .clip_typed(
                game,
                [0.5, 65.27, 0.5],
                [0.5, 64.85, 3.5],
                Block::Outline,
                Fluid::None,
                CollisionContext::Empty,
            )
            .unwrap()
        else {
            panic!("expected cauldron outline hit");
        };
        assert!(!bowl.miss);
        assert_eq!(bowl.block, [0, 64, 2]);
        assert_eq!(bowl.face, Face::Up);
        super::super::native_clip::assert_entity_collision_context_clips(game, level);
        assert!(
            game.enter_command_level(super::super::Dim::Nether)
                .is_some()
        );
        let ClipOutcome::Hit(parked) = level
            .clip_typed(
                game,
                from,
                to,
                Block::Collider,
                Fluid::None,
                CollisionContext::Empty,
            )
            .unwrap()
        else {
            panic!("expected parked world hit");
        };
        assert_eq!(parked.block, [1, 64, 0]);
    });
}

#[test]
#[ignore = "daily"]
fn living_attributes_answer_for_mobs_stands_and_the_dragon() {
    use horizon_client::entities::ArmorStand;
    with_game(|game| {
        let zombie = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        game.mobs.push(Mob::new(12, zombie, Vec3::ZERO, 0.0));
        game.armor_stands.push(ArmorStand::new(13, Vec3::ZERO, 0.0));
        let mut dragon = super::super::dragon::Dragon::new(Vec3::ZERO, 0.0, 0);
        dragon.id = 14;
        game.dragon.replace(dragon);
        for (id, max) in [(12, 20.0), (13, 20.0), (14, 200.0)] {
            let living = game.living(game.entity(id).unwrap()).unwrap();
            assert_eq!(
                living.attribute_base(game, "minecraft:max_health"),
                Some(max)
            );
            assert_eq!(
                living.attribute_value(game, "minecraft:max_health"),
                Some(max)
            );
            assert_eq!(living.attribute_value(game, "missing:attribute"), None);
        }
    });
}

#[test]
#[ignore = "daily"]
fn level_shapes_use_empty_context() {
    use super::super::{Audio, Game, Options, Progress, Settings, load_resources};
    use mod_api::BlockShapeKind;
    use std::time::Instant;

    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        Instant::now(),
        false,
        super::super::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = super::super::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.native_lifecycle
        .begin_open(Authority::IntegratedServer);

    let level = game.level("minecraft:overworld").unwrap();
    assert!(
        game.enter_command_level(super::super::Dim::Nether)
            .is_some()
    );
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    game.world.set(0, 64, 0, stone).unwrap();
    assert!(
        game.enter_command_level(super::super::Dim::Overworld)
            .is_some()
    );
    let nether = game.level("minecraft:the_nether").unwrap();
    let host: &dyn mod_api::ServerHost = &game;
    assert_eq!(host.levels().list_levels(), vec![level, nether]);
    let cube = vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]];
    assert_eq!(
        game.level_block_shape(nether, stone, [0, 64, 0], BlockShapeKind::Outline),
        Some(cube.clone())
    );
    assert_eq!(
        game.level_block_shape(nether, stone, [0, 64, 0], BlockShapeKind::Collision),
        Some(cube)
    );
    let shape = |game: &mut Game<'_>, name: &str, kind| {
        let state = game.pack.assets.registry.default_state(name).unwrap();
        game.world.set(0, 64, 0, state).unwrap();
        game.level_block_shape(level, state, [0, 64, 0], kind)
            .unwrap()
    };
    game.inventory[game.selected] =
        Some(horizon_client::items::ItemStack::new("minecraft:light", 1));
    assert!(shape(&mut game, "minecraft:light", BlockShapeKind::Outline).is_empty());
    assert_eq!(
        game.outline_boxes([0, 64, 0]),
        vec![[0.0, 64.0, 0.0, 1.0, 65.0, 1.0]]
    );
    game.inventory[game.selected].as_mut().unwrap().item = "minecraft:scaffolding".into();
    let scaffolding = shape(&mut game, "minecraft:scaffolding", BlockShapeKind::Outline);
    assert!(!scaffolding.is_empty());
    assert_ne!(scaffolding, vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]);
    assert_eq!(
        game.outline_boxes([0, 64, 0]),
        vec![[0.0, 64.0, 0.0, 1.0, 65.0, 1.0]]
    );
    assert_eq!(
        shape(&mut game, "minecraft:stone_slab", BlockShapeKind::Outline),
        vec![[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]]
    );
    assert_eq!(
        shape(&mut game, "minecraft:stone_slab", BlockShapeKind::Collision),
        vec![[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]]
    );
    let contains = |boxes: &[[f64; 6]], p: [f64; 3]| {
        boxes
            .iter()
            .any(|b| (0..3).all(|i| b[i] < p[i] && p[i] < b[i + 3]))
    };
    let stair = shape(&mut game, "minecraft:oak_stairs", BlockShapeKind::Outline);
    assert!(contains(&stair, [0.25, 0.25, 0.25]));
    let upper = [
        [0.25, 0.75, 0.25],
        [0.75, 0.75, 0.25],
        [0.25, 0.75, 0.75],
        [0.75, 0.75, 0.75],
    ];
    assert_eq!(
        upper.into_iter().filter(|p| contains(&stair, *p)).count(),
        2
    );
    let fence = shape(&mut game, "minecraft:oak_fence", BlockShapeKind::Outline);
    assert!(contains(&fence, [0.5, 0.5, 0.5]));
    assert!(!contains(&fence, [0.1, 0.5, 0.1]));
    let lectern = shape(&mut game, "minecraft:lectern", BlockShapeKind::Collision);
    assert!(contains(&lectern, [0.5, 0.5, 0.5]));
    assert!(!contains(&lectern, [0.1, 0.5, 0.1]));
    assert!(shape(&mut game, "minecraft:powder_snow", BlockShapeKind::Visual).is_empty());
    assert_eq!(
        shape(&mut game, "minecraft:oak_fence", BlockShapeKind::Visual),
        fence
    );
    assert_eq!(
        shape(&mut game, "minecraft:mud", BlockShapeKind::Visual),
        vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]
    );
    assert_eq!(
        shape(&mut game, "minecraft:stone_slab", BlockShapeKind::Visual),
        vec![[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]]
    );
}

#[test]
fn uuid_words_are_most_significant_first() {
    let words = [0x0102_0304, -1, 0, 0x7fff_ffff];
    assert_eq!(
        super::uuid_from_words(words),
        0x0102_0304_ffff_ffff_0000_0000_7fff_ffff
    );
}
#[test]
#[ignore = "daily"]
fn level_block_writes_validate_and_change_world() {
    use super::super::{Audio, Game, Options, Progress, Settings, load_resources};
    use horizon_client::items::ItemStack;
    use mod_api::HostTransaction;
    use std::time::Instant;

    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        Instant::now(),
        false,
        super::super::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = super::super::execution_role::ExecutionRole::IntegratedServer;
    options.dedicated = Some(Vec::new());
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.native_lifecycle
        .begin_open(Authority::IntegratedServer);

    let level = game.level("minecraft:overworld").unwrap();
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    let chest = game
        .pack
        .assets
        .registry
        .default_state("minecraft:chest")
        .unwrap();
    let air = game
        .pack
        .assets
        .registry
        .default_state("minecraft:air")
        .unwrap();
    // Exercise the generated typed boundary, not only the native engine-input helpers.
    let api_stone: mod_api::BlockState = stone.try_into_api().unwrap();
    let invalid: mod_api::BlockState =
        mod_api::BlockStateRecord::new(api_stone.block(), u16::MAX).into();
    assert_eq!(
        level.set_block(&mut game, [0, 64, 0], invalid, BlockUpdateFlags::NONE),
        Err(mod_api::LevelWriteError::InvalidState(
            mod_api::BlockStateError::UnknownState
        ))
    );
    assert_eq!(game.world.block(0, 64, 0), air);
    {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Setup);
        assert_eq!(
            level.set_block(&mut game, [0, 64, 0], api_stone, BlockUpdateFlags::NONE),
            Err(mod_api::LevelWriteError::Unavailable)
        );
    }
    assert_eq!(game.world.block(0, 64, 0), air);
    game.world.block_log = Some(Vec::new());
    assert_eq!(
        level.update_neighbors(
            &mut game,
            [0, 64, 0],
            invalid,
            mod_api::NeighbourUpdate::Neighbours
        ),
        Err(mod_api::LevelWriteError::InvalidState(
            mod_api::BlockStateError::UnknownState
        ))
    );
    assert_eq!(
        level.neighbor_changed(&mut game, [0, 64, 0], invalid),
        Err(mod_api::LevelWriteError::InvalidState(
            mod_api::BlockStateError::UnknownState
        ))
    );
    assert_eq!(game.world.block(0, 64, 0), air);
    assert!(game.world.block_log.as_ref().unwrap().is_empty());
    // Flag-aware writes log only client updates; ordinary World::set still logs by default.
    assert_eq!(
        game.level_set_block(level, [2, 64, 0], stone, BlockUpdateFlags::NONE),
        Ok(true)
    );
    assert!(game.world.block_log.as_ref().unwrap().is_empty());
    assert_eq!(
        game.level_set_block(level, [3, 64, 0], stone, BlockUpdateFlags::CLIENTS),
        Ok(true)
    );
    assert_eq!(game.world.block_log.as_ref().unwrap(), &vec![(3, 64, 0)]);
    assert_eq!(
        game.level_set_block(
            level,
            [4, 64, 0],
            stone,
            BlockUpdateFlags::CLIENTS | BlockUpdateFlags::INVISIBLE
        ),
        Ok(true)
    );
    assert_eq!(
        game.world.block_log.as_ref().unwrap(),
        &vec![(3, 64, 0), (4, 64, 0)]
    );
    // `sendBlockUpdated` queues the block again without writing; out of height it queues nothing.
    game.world.modified.clear();
    let dirty_before = game.world.modified.clone();
    let block_before = game.world.block(5, 64, 0);
    assert!(game.level_send_block_updated(level, [5, 64, 0]));
    assert!(game.level_send_block_updated(level, [5, 64, 0]));
    assert_eq!(game.world.modified.clone(), dirty_before);
    assert_eq!(game.world.block(5, 64, 0), block_before);
    let host: &mut dyn mod_api::ServerHost = &mut game;
    let aborted: Result<(), ()> = host.transaction(|host, _| {
        assert!(level.send_block_updated(host, [6, 64, 0]));
        Err(())
    });
    assert!(aborted.is_err());
    assert!(game.world.block_log.as_ref().unwrap().contains(&(6, 64, 0)));
    assert!(!game.level_send_block_updated(level, [5, 10_000, 0]));
    assert_eq!(
        game.world.block_log.as_ref().unwrap(),
        &vec![(3, 64, 0), (4, 64, 0), (5, 64, 0), (6, 64, 0)]
    );
    // A bare hand mines at the base speed; an unloaded position has none.
    assert_eq!(
        game.level_block_break_speed(level, [3, 64, 0], None),
        Some(1.0)
    );
    assert_eq!(
        game.level_block_break_speed(level, [3, 10_000, 0], None),
        None
    );
    let mut pickaxe = ItemStack::new("minecraft:iron_pickaxe", 1);
    assert_eq!(
        game.level_block_break_speed(level, [3, 64, 0], Some(&pickaxe)),
        Some(6.0)
    );
    pickaxe.enchant("minecraft:efficiency", 5);
    assert_eq!(
        game.level_block_break_speed(level, [3, 64, 0], Some(&pickaxe)),
        Some(6.0)
    );
    let mut custom_tool = ItemStack::new("minecraft:stick", 1);
    let components = horizon_client::item_data::command_components(
        r#"[tool={rules:[{blocks:"stone",speed:7.0f}],default_mining_speed:2.0f}]"#,
    )
    .unwrap();
    (custom_tool.damage, custom_tool.extra) =
        horizon_client::item_data::decode_components(Some(&components));
    assert_eq!(
        game.level_block_break_speed(level, [3, 64, 0], Some(&custom_tool)),
        Some(7.0)
    );
    assert_eq!(
        game.level_block_break_speed(level, [5, 64, 0], Some(&custom_tool)),
        Some(2.0)
    );
    // Server-side game: the client-only crack is refused.
    assert!(!game.level_set_client_break_progress(level, 1, [3, 64, 0], 4));
    game.world.block_log = None;
    let waterlogged = game
        .pack
        .assets
        .registry
        .resolve(&horizon_world::chunk::BlockState {
            name: "minecraft:oak_slab".into(),
            properties: [
                ("type".into(), "bottom".into()),
                ("waterlogged".into(), "true".into()),
            ]
            .into_iter()
            .collect(),
        })
        .unwrap();
    let water = game
        .pack
        .assets
        .registry
        .default_state("minecraft:water")
        .unwrap();
    for moved in [false, true] {
        game.world.set(5, 64, 0, waterlogged).unwrap();
        assert!(game.level_remove_block(level, [5, 64, 0], moved));
        assert_eq!(game.world.block(5, 64, 0), water);
        game.world.set(5, 64, 0, waterlogged).unwrap();
        let removed = game.with_level(|_, level, ticks| {
            let mut host = super::super::mod_api_host::LevelTicks::new(level, ticks);
            mod_api::LevelWriteHost::remove_block(&mut host, [5, 64, 0], moved)
        });
        assert!(removed);
        assert_eq!(game.world.block(5, 64, 0), water);
    }
    let flags = BlockUpdateFlags::NEIGHBORS;
    assert_eq!(
        game.level_set_block(level, [0, 64, 0], stone, flags),
        Ok(true)
    );
    assert_eq!(game.world.block(0, 64, 0), stone);
    assert_eq!(
        game.level_set_block(level, [16, 64, 0], stone, flags),
        Ok(false)
    );
    assert_eq!(
        game.level_set_block(level, [0, 10000, 0], stone, flags),
        Ok(false)
    );
    let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
    assert_eq!(
        game.level_set_block(stale, [0, 64, 0], stone, flags),
        Err(mod_api::LevelWriteError::Stale)
    );
    assert!(
        game.level_destroy_block(stale, [0, 64, 0], true, None, false)
            .is_none()
    );
    let fill_chest = |game: &mut Game<'_>| {
        let Some(super::super::BlockEntity::Chest(items)) =
            game.world.block_entities.get_mut(&(0, 64, 0))
        else {
            panic!("chest block entity missing")
        };
        items[0] = Some(horizon_client::items::ItemStack::new(
            "minecraft:diamond",
            3,
        ));
    };
    assert_eq!(
        game.level_set_block(level, [0, 64, 0], chest, flags),
        Ok(true)
    );
    fill_chest(&mut game);
    assert_eq!(
        game.level_set_block(level, [0, 64, 0], air, flags),
        Ok(true)
    );
    assert_eq!(
        game.dropped
            .iter()
            .filter(|item| item.stack.item.as_ref() == "minecraft:diamond")
            .map(|item| item.stack.count)
            .sum::<u32>(),
        3
    );
    game.dropped.clear();
    assert_eq!(
        game.level_set_block(level, [0, 64, 0], chest, flags),
        Ok(true)
    );
    fill_chest(&mut game);
    assert_eq!(
        game.level_set_block(
            level,
            [0, 64, 0],
            air,
            BlockUpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS
        ),
        Ok(true)
    );
    assert!(!game.world.block_entities.contains_key(&(0, 64, 0)));
    assert!(game.dropped.is_empty());
    assert_eq!(
        game.level_set_block(level, [0, 64, 0], stone, flags),
        Ok(true)
    );
    assert!(
        game.level_destroy_block(level, [0, 64, 0], false, None, false)
            .is_some()
    );
    assert!(game.dropped.is_empty());
    assert_eq!(game.world.block(0, 64, 0), air);
    assert_eq!(
        game.level_set_block(level, [0, 64, 0], stone, flags),
        Ok(true)
    );
    assert!(
        game.level_destroy_block(level, [0, 64, 0], true, None, false)
            .is_some()
    );
    assert!(
        game.dropped
            .iter()
            .any(|item| item.stack.item.as_ref() == "minecraft:cobblestone")
    );
    assert!(
        game.level_destroy_block(level, [0, 64, 0], true, None, false)
            .is_none()
    );
    game.dropped.clear();
    let copper = game
        .pack
        .assets
        .registry
        .default_state("minecraft:copper_chest")
        .unwrap();
    let exposed = game
        .pack
        .assets
        .registry
        .default_state("minecraft:exposed_copper_chest")
        .unwrap();
    assert_eq!(
        game.level_set_block(level, [0, 64, 0], copper, flags),
        Ok(true)
    );
    fill_chest(&mut game);
    assert_eq!(
        game.level_set_block(level, [0, 64, 0], exposed, flags),
        Ok(true)
    );
    let Some(super::super::BlockEntity::Chest(items)) = game.world.block_entities.get(&(0, 64, 0))
    else {
        panic!("copper chest entity missing")
    };
    assert_eq!(items[0].as_ref().unwrap().count, 3);
    assert!(game.dropped.is_empty());
    let sensor = game
        .pack
        .assets
        .registry
        .default_state("minecraft:sculk_sensor")
        .unwrap();
    assert_eq!(
        game.level_set_block(level, [0, 64, 0], sensor, flags),
        Ok(true)
    );
    assert!(matches!(
        game.world.block_entities.get(&(0, 64, 0)),
        Some(super::super::BlockEntity::Sculk(_))
    ));
    assert_eq!(
        game.level_set_block(level, [0, 64, 0], chest, flags),
        Ok(true)
    );
    assert!(matches!(
        game.world.block_entities.get(&(0, 64, 0)),
        Some(super::super::BlockEntity::Chest(_))
    ));
    assert!(
        game.enter_command_level(super::super::Dim::Nether)
            .is_some()
    );
    assert_eq!(
        game.level_set_block(level, [0, 64, 0], stone, flags),
        Err(mod_api::LevelWriteError::Unavailable)
    );
    assert!(
        game.level_destroy_block(level, [0, 64, 0], true, None, false)
            .is_none()
    );
}

#[test]
#[ignore = "daily"]
fn destroy_block_passes_breaker_to_loot_and_game_event() {
    use horizon_client_core::who::Who;
    use mod_api::{
        BlockDropsEvent, EnchantedBlockLootEvent, EntityRef, Flow, HookId, Hooks, LevelHost,
        VanillaGameEventEvent,
    };
    use std::sync::Mutex;

    struct Capture {
        breakers: Arc<Mutex<Vec<Option<EntityRef>>>>,
        causes: Arc<Mutex<Vec<Option<u32>>>>,
        loot_entities: Arc<Mutex<Vec<Option<u32>>>>,
    }
    impl Hooks for Capture {
        fn subscribed(&self) -> &'static [Option<HookId>] {
            &[
                Some(HookId::BlockDrops),
                Some(HookId::VanillaGameEvent),
                Some(HookId::EnchantedBlockLoot),
            ]
        }
        fn block_drops(&self, _: &dyn LevelHost, event: &mut BlockDropsEvent<'_>) -> Flow {
            self.breakers.lock().unwrap().push(event.breaker_entity);
            Flow::Continue
        }
        fn vanilla_game_event(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut VanillaGameEventEvent<'_>,
        ) -> Flow {
            if event.event == "minecraft:block_destroy" {
                self.causes.lock().unwrap().push(event.cause);
            }
            Flow::Continue
        }
        fn enchanted_block_loot(&self, _: &dyn LevelHost, event: &mut EnchantedBlockLootEvent<'_>) {
            self.loot_entities
                .lock()
                .unwrap()
                .push(event.entity.map(|entity| entity.id()));
        }
    }

    let breakers = Arc::new(Mutex::new(Vec::new()));
    let causes = Arc::new(Mutex::new(Vec::new()));
    let loot_entities = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "capture_destroy_breaker",
        Box::new(Capture {
            breakers: Arc::clone(&breakers),
            causes: Arc::clone(&causes),
            loot_entities: Arc::clone(&loot_entities),
        }),
    )]
    .into();

    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            // The server write path and a loaded chunk, as the level tests
            // above set up: without them no placement below can land.
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let level = game.level(game.dim.id()).unwrap();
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
            let flags = BlockUpdateFlags::NEIGHBORS;
            let pos = [2, 64, 2];

            // Spawn a resident mob to act as the breaker.
            let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            game.mobs
                .push(Mob::new(77, kind.clone(), Vec3::new(2.5, 65.0, 2.5), 0.0));
            let mob = game.entity(77).unwrap();

            // Stale epoch breaker is refused without breaking the block.
            assert_eq!(game.level_set_block(level, pos, stone, flags), Ok(true));
            let stale_breaker = EntityRef::new(WorldEpoch::new(level.epoch().get() + 1), 77);
            assert!(
                game.level_destroy_block_with_entity(
                    level,
                    pos,
                    true,
                    Some(stale_breaker),
                    None,
                    true
                )
                .is_none()
            );
            assert_eq!(game.world.block(pos[0], pos[1], pos[2]), stone);

            // Non-existent entity id is refused without breaking the block.
            let missing = EntityRef::new(level.epoch(), 9999);
            assert!(
                game.level_destroy_block_with_entity(level, pos, true, Some(missing), None, true)
                    .is_none()
            );
            assert_eq!(game.world.block(pos[0], pos[1], pos[2]), stone);

            // Resident mob breaker passes breaker_entity to block_drops, the
            // mob to the enchanted loot read, and attributes the primary
            // minecraft:block_destroy game event to that mob; the torch it
            // cascades off posts sourceless.
            let torch = game
                .pack
                .assets
                .registry
                .default_state("minecraft:torch")
                .unwrap();
            assert_eq!(
                game.level_set_block(level, [2, 65, 2], torch, flags),
                Ok(true)
            );
            super::super::sculk::TEST_POSTED_EVENTS
                .with(|events| *events.borrow_mut() = Some(Vec::new()));
            causes.lock().unwrap().clear();
            let drops = game
                .level_destroy_block_with_entity(level, pos, true, Some(mob), None, true)
                .expect("resident breaker should destroy the block");
            assert_eq!(game.world.block(pos[0], pos[1], pos[2]), air);
            assert!(
                drops
                    .iter()
                    .any(|stack| &*stack.item == "minecraft:cobblestone")
            );
            // The cascaded torch break follows with no breaker, as its
            // game event posts sourceless below.
            assert_eq!(*breakers.lock().unwrap(), vec![Some(mob), None]);
            // The torch's event queues inside the block write, ahead of the
            // primary event the break then posts.
            assert_eq!(*causes.lock().unwrap(), vec![None, Some(77)]);
            super::super::sculk::TEST_POSTED_EVENTS.with(|events| {
                let posted = events.borrow();
                let posted = posted.as_ref().unwrap();
                assert!(posted.contains(&(
                    "minecraft:block_destroy",
                    [2.5, 64.5, 2.5],
                    Some(Who::Mob(77))
                )));
                assert!(posted.contains(&("minecraft:block_destroy", [2.5, 65.5, 2.5], None)));
            });

            // The enchanted block loot read names the breaker as its entity.
            let gravel = game
                .pack
                .assets
                .registry
                .default_state("minecraft:gravel")
                .unwrap();
            let mut fortune = horizon_client::items::ItemStack::new("minecraft:iron_pickaxe", 1);
            fortune.enchant("minecraft:fortune", 3);
            assert_eq!(game.level_set_block(level, pos, gravel, flags), Ok(true));
            loot_entities.lock().unwrap().clear();
            assert!(
                game.level_destroy_block_with_entity(
                    level,
                    pos,
                    true,
                    Some(mob),
                    Some(&fortune),
                    true
                )
                .is_some()
            );
            let reads = loot_entities.lock().unwrap();
            assert!(
                !reads.is_empty() && reads.iter().all(|entity| *entity == Some(77)),
                "enchanted reads named {reads:?}, not the mob breaker"
            );
            drop(reads);

            // A resident item breaker keeps its full entity source on the
            // primary event (cause is the item's id), not a living actor.
            // The chorus flower's loot table requires `this` to be present.
            let registry = &game.pack.assets.registry;
            let end_stone = registry.default_state("minecraft:end_stone").unwrap();
            let flower = registry.default_state("minecraft:chorus_flower").unwrap();
            assert_eq!(
                game.level_set_block(level, [2, 63, 2], end_stone, flags),
                Ok(true)
            );
            assert_eq!(game.level_set_block(level, pos, flower, flags), Ok(true));
            game.spawn_item(
                horizon_client::items::ItemStack::new("minecraft:stone", 1),
                [3.5, 65.0, 2.5],
                [0.0; 3],
                0,
            );
            let item_id = game.dropped.last().unwrap().id;
            let item = game.entity(item_id).unwrap();
            breakers.lock().unwrap().clear();
            causes.lock().unwrap().clear();
            let drops = game
                .level_destroy_block_with_entity(level, pos, true, Some(item), None, true)
                .unwrap();
            assert_eq!(drops.len(), 1);
            assert_eq!(&*drops[0].item, "minecraft:chorus_flower");
            assert_eq!(*breakers.lock().unwrap(), vec![Some(item)]);
            assert_eq!(*causes.lock().unwrap(), vec![Some(item_id)]);

            // Without a breaker the same flower drops nothing and the event has no cause.
            breakers.lock().unwrap().clear();
            causes.lock().unwrap().clear();
            assert_eq!(game.level_set_block(level, pos, flower, flags), Ok(true));
            super::super::sculk::TEST_POSTED_EVENTS
                .with(|events| *events.borrow_mut() = Some(Vec::new()));
            let drops = game
                .level_destroy_block_with_entity(level, pos, true, None, None, true)
                .unwrap();
            assert!(drops.is_empty());
            assert_eq!(*breakers.lock().unwrap(), vec![None]);
            assert_eq!(*causes.lock().unwrap(), vec![None]);
            super::super::sculk::TEST_POSTED_EVENTS.with(|events| {
                assert!(events.borrow().as_ref().unwrap().contains(&(
                    "minecraft:block_destroy",
                    [2.5, 64.5, 2.5],
                    None
                )));
            });
            super::super::sculk::TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = None);

            // A breaker resident in another dimension refuses without breaking.
            assert_eq!(game.level_set_block(level, pos, stone, flags), Ok(true));
            let original = game.dim;
            game.enter_command_level(super::super::Dim::Nether).unwrap();
            game.mobs
                .push(Mob::new(78, kind.clone(), Vec3::new(2.5, 65.0, 2.5), 0.0));
            let nether_mob = game.entity(78).unwrap();
            game.enter_command_level(original).unwrap();
            assert!(
                game.level_destroy_block_with_entity(
                    level,
                    pos,
                    true,
                    Some(nether_mob),
                    None,
                    true
                )
                .is_none()
            );
            assert_eq!(game.world.block(pos[0], pos[1], pos[2]), stone);
        });

        // A guest player breaker attributes the event as the player's, inside
        // the guest's own scope.
        with_game(|game| {
            use crate::game::native_item_places::tests::open_to_lan;
            use crate::game::native_sound_refs::tests::guest;
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            open_to_lan(game);
            let (guest, _receiver) = guest(7, 99, [2.5, 64.0, 1.5]);
            let guest_id = guest.entity_id as u32;
            game.lan.as_mut().unwrap().hub.guests.push(guest);
            let level = game.level(game.dim.id()).unwrap();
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
            let pos = [2, 64, 2];
            assert_eq!(
                game.level_set_block(level, pos, stone, BlockUpdateFlags::NEIGHBORS),
                Ok(true)
            );
            let breaker = game.entity(guest_id).unwrap();
            breakers.lock().unwrap().clear();
            causes.lock().unwrap().clear();
            super::super::sculk::TEST_POSTED_EVENTS
                .with(|events| *events.borrow_mut() = Some(Vec::new()));
            assert!(
                game.level_destroy_block_with_entity(level, pos, true, Some(breaker), None, true)
                    .is_some()
            );
            assert_eq!(game.world.block(pos[0], pos[1], pos[2]), air);
            assert_eq!(*breakers.lock().unwrap(), vec![Some(breaker)]);
            assert_eq!(*causes.lock().unwrap(), vec![Some(guest_id)]);
            super::super::sculk::TEST_POSTED_EVENTS.with(|events| {
                assert!(events.borrow().as_ref().unwrap().contains(&(
                    "minecraft:block_destroy",
                    [2.5, 64.5, 2.5],
                    Some(Who::Player)
                )));
            });
            super::super::sculk::TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = None);
        });
    });
}
