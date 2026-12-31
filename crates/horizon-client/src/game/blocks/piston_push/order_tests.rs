use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
use horizon_client::chunk::Chunk;
use horizon_core::geometry::Vec3;
use horizon_core::{geometry::Direction, position::BlockPos};
use horizon_world::level::pistons::MovingPiston;
use std::sync::Arc;

fn order_game<'a>(resources: &'a mut Option<Arc<crate::game::Resources>>, case: &str) -> Game<'a> {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.game_dir = Some(
        std::env::temp_dir().join(format!("horizon-piston-{case}-unit-{}", std::process::id())),
    );
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        resources.insert(loaded.resources),
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root,
        )),
        None,
    )
    .unwrap();
    game.build_registries();
    game.set_allow_commands(true);
    game
}

/// A stone pushes a primed TNT east, into the cell a second stone is
/// sliding north out of (half way there). The TNT collides with that
/// stone at its progress when the push happens
/// (`PistonMovingBlockEntity.getCollisionShape`): gone already when it
/// ticked first, still in the way when it ticks second (#11399). A block
/// moving the push's own way would not collide at all (`NOCLIP`).
#[test]
#[ignore = "daily"]
fn a_pushed_entity_meets_the_other_moving_blocks_as_they_are_at_its_push() {
    let mut resources = None;
    let mut game = order_game(&mut resources, "order");
    let registry = &game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    let moving = registry.default_state("minecraft:moving_piston").unwrap();
    let mut chunk = Chunk::empty(0, 0);
    for x in 0..16 {
        for z in 0..16 {
            chunk.set(x, 199, z, stone.0);
        }
    }
    chunk.set(5, 200, 5, moving.0);
    chunk.set(6, 200, 4, moving.0);
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    let piston = |id, direction, progress| MovingPiston {
        moved_state: stone,
        direction,
        extending: true,
        source: false,
        progress,
        progress_o: progress,
        last_ticked: 0,
        death_ticks: 0,
        id,
    };
    let mut moved = Vec::new();
    for far_first in [true, false] {
        // The near stone moves east from x 4; the far one north from z 5,
        // half way: its box covers z 4.5 to 5.5, then z 4 to 5.
        let near = (BlockPos::new(5, 200, 5), piston(1, Direction::East, 0.0));
        let far = (BlockPos::new(6, 200, 4), piston(2, Direction::North, 0.5));
        game.block_ticks.moving_pistons = if far_first {
            vec![far, near]
        } else {
            vec![near, far]
        };
        game.sync_moving_pistons();
        game.tnts.clear();
        assert!(game.run_command("summon tnt 5.5 200 5.5 {fuse:80,Motion:[0.0d,0.0d,0.0d]}"));
        let before = game.tnts[0].position.x;
        // PistonMovingBlockEntity.tick of each, in order: half a block on.
        let pushes: Vec<_> = game
            .block_ticks
            .moving_pistons
            .iter()
            .map(|&(pos, old)| (pos, old, old.progress + 0.5))
            .collect();
        for (_, piston) in &mut game.block_ticks.moving_pistons {
            piston.progress += 0.5;
        }
        game.push_piston_entities(pushes);
        moved.push(game.tnts[0].position.x - before);
    }
    // The near stone's box reaches the TNT's centre at x 5.5: half its
    // vanilla EntityTypes.TNT width (0.98F, widened to double) plus
    // PUSH_OFFSET. The far stone's old box stops it at x 6.
    let expected = f64::from(0.98_f32) * 0.5 + 0.01;
    assert!(
        (moved[0] - expected).abs() < 1e-9,
        "far stone gone first: {}",
        moved[0]
    );
    assert!(moved[1] < 0.02, "far stone still in the way: {}", moved[1]);
}

/// A cancelled push spends none of the piston budget (arismoko/horizon#2414, design
/// arismoko/horizon#2308: the hook fires before `limit_piston`). A listener cancels the
/// first push of a tick - the TNT does not move - and then lets the
/// second push of the same tick through: it still travels the whole
/// per-tick budget, which a spent one would have clamped to almost
/// nothing.
#[test]
#[ignore = "daily"]
fn a_cancelled_push_spends_none_of_the_piston_budget() {
    use mod_api::{EntityMoveEvent, Flow, Hooks, LoopContext};
    struct Gate(std::sync::Arc<std::sync::atomic::AtomicBool>);
    #[mod_api::__subscriptions]
    impl Hooks for Gate {
        fn entity_move(&self, _: &dyn LoopContext, _: &mut EntityMoveEvent<'_>) -> Flow {
            if self.0.load(std::sync::atomic::Ordering::Relaxed) {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "cancel_gate",
        Box::new(Gate(cancel.clone())),
    )]
    .into();
    let mut resources = None;
    let mut game = order_game(&mut resources, "budget");
    let registry = &game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    let moving = registry.default_state("minecraft:moving_piston").unwrap();
    let mut chunk = Chunk::empty(0, 0);
    for x in 0..16 {
        for z in 0..16 {
            chunk.set(x, 199, z, stone.0);
        }
    }
    chunk.set(5, 200, 5, moving.0);
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    let piston = |id, direction, progress| MovingPiston {
        moved_state: stone,
        direction,
        extending: true,
        source: false,
        progress,
        progress_o: progress,
        last_ticked: 0,
        death_ticks: 0,
        id,
    };
    mod_platform::testing::with_mods(mods, || {
        let mut travelled = Vec::new();
        for cancelled in [true, false] {
            cancel.store(cancelled, std::sync::atomic::Ordering::Relaxed);
            game.block_ticks.moving_pistons =
                vec![(BlockPos::new(5, 200, 5), piston(1, Direction::East, 0.0))];
            game.sync_moving_pistons();
            game.tnts.clear();
            assert!(game.run_command("summon tnt 5.5 200 5.5 {fuse:80,Motion:[0.0d,0.0d,0.0d]}"));
            let before = game.tnts[0].position.x;
            let pushes: Vec<_> = game
                .block_ticks
                .moving_pistons
                .iter()
                .map(|&(pos, old)| (pos, old, old.progress + 0.5))
                .collect();
            for (_, piston) in &mut game.block_ticks.moving_pistons {
                piston.progress += 0.5;
            }
            game.push_piston_entities(pushes);
            travelled.push(game.tnts[0].position.x - before);
        }
        assert!(
            travelled[0].abs() < 1e-9,
            "the cancelled push moved the TNT: {}",
            travelled[0]
        );
        assert!(
            travelled[1] > 0.4,
            "the second push of the same tick lost the budget: {}",
            travelled[1]
        );
    });
}

/// A primed TNT pushed east by a piston into a stone wall loses its
/// horizontal velocity, matching `Entity.move(MoverType.PISTON, …)`
/// restitution even in a chunk that does not tick entities (#12022).
#[test]
#[ignore = "daily"]
fn a_pushed_tnt_loses_velocity_into_a_wall() {
    let mut resources = None;
    let mut game = order_game(&mut resources, "velocity");
    let registry = &game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    let moving = registry.default_state("minecraft:moving_piston").unwrap();
    let mut chunk = Chunk::empty(0, 0);
    for x in 0..16 {
        for z in 0..16 {
            chunk.set(x, 199, z, stone.0);
        }
    }
    // Stone wall at x=6 blocks the TNT pushed east by the piston at x=5.
    chunk.set(6, 200, 5, stone.0);
    chunk.set(5, 200, 5, moving.0);
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    let piston = MovingPiston {
        moved_state: stone,
        direction: Direction::East,
        extending: true,
        source: false,
        progress: 0.0,
        progress_o: 0.0,
        last_ticked: 0,
        death_ticks: 0,
        id: 1,
    };
    game.block_ticks.moving_pistons = vec![(BlockPos::new(5, 200, 5), piston)];
    game.sync_moving_pistons();
    game.tnts.clear();
    assert!(game.run_command("summon tnt 5.5 200 5.5 {fuse:80,Motion:[0.4d,0.0d,0.0d]}"));
    assert!(
        (game.tnts[0].velocity.x - 0.4).abs() < 1.0e-9,
        "TNT starts with vx 0.4, got {:?}",
        game.tnts[0].velocity
    );
    // Piston advances from progress 0 to 0.5 and pushes the TNT east.
    let pushes: Vec<_> = game
        .block_ticks
        .moving_pistons
        .iter()
        .map(|&(pos, old)| (pos, old, old.progress + 0.5))
        .collect();
    for (_, piston) in &mut game.block_ticks.moving_pistons {
        piston.progress += 0.5;
    }
    game.push_piston_entities(pushes);
    // The stone wall at x=6 stops the TNT; its horizontal velocity must be zeroed.
    assert!(
        game.tnts[0].velocity.x.abs() < 1.0e-9,
        "TNT velocity.x should be zeroed by the wall, got {:?}",
        game.tnts[0].velocity
    );
}

/// A primed TNT pushed down by a piston onto a slime block bounces up,
/// matching vanilla's restitution even in a lazy chunk (#12022).
#[test]
#[ignore = "daily"]
fn a_pushed_tnt_bounces_on_slime() {
    let mut resources = None;
    let mut game = order_game(&mut resources, "slime");
    let registry = &game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    let slime = registry.default_state("minecraft:slime_block").unwrap();
    let moving = registry.default_state("minecraft:moving_piston").unwrap();
    let mut chunk = Chunk::empty(0, 0);
    for x in 0..16 {
        for z in 0..16 {
            chunk.set(x, 199, z, stone.0);
        }
    }
    // Slime block at y=199 under the TNT pushed down by the piston at y=200.
    chunk.set(5, 199, 5, slime.0);
    chunk.set(5, 200, 5, moving.0);
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    let piston = MovingPiston {
        moved_state: stone,
        direction: Direction::Down,
        extending: true,
        source: false,
        progress: 0.0,
        progress_o: 0.0,
        last_ticked: 0,
        death_ticks: 0,
        id: 1,
    };
    // Pinned 26.3 PistonMovingBlockEntity.moveCollidedEntities, without entity ticks.
    for (floor, y, vy, final_y, final_vy) in [
        (slime, 200.5, -0.4, 200.0, 0.3510000138133766_f64),
        (stone, 200.5, -0.4, 200.0, 0.0),
        (slime, 200.0, -0.4, 200.0, 0.3200000047683716),
        (slime, 200.00001, -0.4, 200.00001, 0.32000064476813395),
        (slime, 200.5, 0.3, 200.0, 0.0),
    ] {
        game.world.set(5, 199, 5, floor).unwrap();
        game.block_ticks.moving_pistons = vec![(BlockPos::new(5, 200, 5), piston)];
        game.sync_moving_pistons();
        game.tnts.clear();
        assert!(game.run_command(&format!(
            "summon tnt 5.5 {y} 5.5 {{fuse:80,Motion:[0.0d,{vy}d,0.0d]}}"
        )));
        assert_eq!(game.tnts[0].velocity.y, vy);
        let pushes: Vec<_> = game
            .block_ticks
            .moving_pistons
            .iter()
            .map(|&(pos, old)| (pos, old, old.progress + 0.5))
            .collect();
        for (_, piston) in &mut game.block_ticks.moving_pistons {
            piston.progress += 0.5;
        }
        game.push_piston_entities(pushes);
        assert_eq!(game.tnts[0].position, Vec3::new(5.5, final_y, 5.5));
        assert_eq!(game.tnts[0].velocity.y.to_bits(), final_vy.to_bits());
        assert!(game.tnts[0].on_ground);
    }
}

/// A continuous geyser and a moving piston pushing the same primed TNT
/// out of a cobweb (#14624): vanilla ticks both from
/// `Level.blockEntityTickers` in the order they joined it. The geyser
/// here joined at its placement, before the piston started, so its 0.2
/// lands first and the piston's push wipes the TNT's motion out (a
/// pending cobweb stuck multiplier: `Entity.move` starts a stuck entity
/// from rest); with no piston the 0.2 stands. A geyser placed after the
/// piston started joined after it, so its 0.2 stands after the push.
#[test]
#[ignore = "daily"]
fn a_geysers_push_is_wiped_by_a_piston_that_joined_after_it() {
    super::h255_mob_piston_ground_tests::with_game(|game| {
        for cmd in [
            "setblock 5 199 5 minecraft:lava",
            "setblock 5 200 5 minecraft:potent_sulfur[potent_sulfur_state=continuous]",
            "setblock 5 201 5 minecraft:water",
            "setblock 5 202 5 minecraft:cobweb",
            "summon tnt 6.2 202 5.5 {fuse:200,Motion:[0.0d,0.0d,0.0d]}",
        ] {
            assert!(game.run_command(cmd), "{cmd}");
        }
        assert!(
            game.world
                .block_entities
                .listed(horizon_client::block_entities::Listed::PotentSulfur)
                .next()
                .is_some(),
            "the geyser has a block entity"
        );
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let start = Vec3::new(6.2, 202.0, 5.5);
        let reset_tnt = |game: &mut Game<'_>| {
            game.tnts[0].position = start;
            game.tnts[0].velocity = Vec3::ZERO;
            // The stuck multiplier its cobweb contact leaves for the
            // next move, as the tick's entity pass before these left it.
            game.tnts[0].stuck = horizon_client::falling_block::web_multiplier();
        };
        let tick_both = |game: &mut Game<'_>| {
            game.world.game_time += 1;
            game.tick_moving_pistons().unwrap();
            game.tick_block_entities().unwrap();
        };

        // Control: no piston, the geyser's 0.2 stands.
        reset_tnt(game);
        tick_both(game);
        assert_eq!(
            game.tnts[0].velocity.y,
            f64::from(0.2f32),
            "control: the geyser launches the TNT"
        );
        assert_eq!(game.tnts[0].position, start);

        // The geyser joined first: a piston starting after it pushes
        // after it, and the push wipes the 0.2 out.
        assert!(game.run_command("setblock 6 202 5 minecraft:moving_piston"));
        let piston = MovingPiston {
            moved_state: stone,
            direction: Direction::West,
            extending: true,
            source: false,
            progress: 0.0,
            progress_o: 0.0,
            last_ticked: 0,
            death_ticks: 0,
            id: 0,
        };
        game.block_ticks
            .load_moving_piston(BlockPos::new(6, 202, 5), piston);
        game.sync_moving_pistons();
        reset_tnt(game);
        tick_both(game);
        assert!(
            game.tnts[0].position.x < start.x - 0.05,
            "the piston pushed the TNT: {:?}",
            game.tnts[0].position
        );
        assert_eq!(
            game.tnts[0].velocity.y, 0.0,
            "the piston push after the geyser wipes its 0.2 out"
        );

        // A geyser placed after the piston started joined after it: the
        // piston pushes first, then the geyser's 0.2 stands.
        assert!(game.run_command("setblock 5 200 5 minecraft:air"));
        game.block_ticks
            .load_moving_piston(BlockPos::new(6, 202, 5), piston);
        game.sync_moving_pistons();
        assert!(game.run_command(
            "setblock 5 200 5 minecraft:potent_sulfur[potent_sulfur_state=continuous]"
        ));
        reset_tnt(game);
        tick_both(game);
        assert!(
            game.tnts[0].position.x < start.x - 0.05,
            "the piston pushed the TNT: {:?}",
            game.tnts[0].position
        );
        assert_eq!(
            game.tnts[0].velocity.y,
            f64::from(0.2f32),
            "a geyser that joined after the piston launches after its push"
        );
    });
}
