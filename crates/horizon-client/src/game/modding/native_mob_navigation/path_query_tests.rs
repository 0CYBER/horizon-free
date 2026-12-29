use crate::game::{
    Game,
    native_entity_refs::tests::{with_client_game, with_game},
};
use horizon_client::{chunk::Chunk, mobs::Mob};
use horizon_core::geometry::Vec3;
use mod_api::{EntityRef, MobRef, PathNode, PathQueryError as Error, WorldEpoch};
use std::sync::Arc;

fn walker(game: &mut Game<'_>) -> MobRef {
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    // Two platforms separated by a four-block gap above the void.
    for x in (0..=10).chain([15]) {
        for z in 0..16 {
            game.world.set(x, 64, z, stone).unwrap();
        }
    }
    let kind = game.res.mob_types()["minecraft:zombie"].clone();
    let mut mob = Mob::new(99, kind, Vec3::new(3.5, 65.0, 3.5), 0.0);
    mob.on_ground = true;
    game.mobs.push(mob);
    game.mob(game.entity(99).unwrap()).unwrap()
}

fn straight(end: i32) -> Vec<PathNode> {
    (3..=end)
        .map(|x| PathNode::new([f64::from(x), 65., 3.]))
        .collect()
}

#[test]
#[ignore = "daily"]
fn preview_is_a_fresh_search_and_does_not_redirect_a_walk() {
    with_game(|game| {
        let mob = walker(game);
        assert_eq!(mob.current_path(game), Ok(None));
        // Ground navigation raises the stone surface by one block.
        let exact = mob.find_path(game, [10, 64, 3], 0).unwrap().unwrap();
        assert!(exact.can_reach);
        assert_eq!(exact.target, [10, 65, 3]);
        assert_eq!(exact.nodes, straight(10));
        assert_eq!(exact.next, 0);
        assert_eq!(mob.current_path(game), Ok(None));
        assert_eq!(game.mobs[0].ai.nav.target_pos, None);
        assert!(mob.move_to(game, [10.5, 65., 3.5], 1.25));
        let running = mob.current_path(game).unwrap().unwrap();
        assert_eq!(
            running.nodes,
            straight(9),
            "coordinate move accepts reach 1"
        );
        assert_eq!(running.target, [10, 65, 3]);
        assert!(running.can_reach);

        // Same target with a different reach must not reuse the active path.
        assert_eq!(mob.find_path(game, [10, 65, 3], 0), Ok(Some(exact.clone())));
        let partial = mob.find_path(game, [15, 65, 3], 0).unwrap().unwrap();
        assert!(!partial.can_reach);
        assert_eq!(partial.target, [15, 65, 3]);
        assert_eq!(partial.nodes, straight(10));
        assert_eq!(mob.find_path(game, [32, 65, 3], 0), Ok(None));
        assert_eq!(game.world.chunks.len(), 1);
        assert_eq!(mob.current_path(game), Ok(Some(running)));
        assert_eq!(mob.navigation_speed(game), Some(1.25));
        assert_eq!(game.mobs[0].ai.nav.target_pos, Some([10, 65, 3]));

        mob.move_to_path(game, exact.nodes.clone(), 0.75).unwrap();
        assert_eq!(mob.current_path(game), Ok(Some(exact.clone())));
        game.mobs[0].ai.nav.path.as_mut().unwrap().advance();
        let walking = mob.current_path(game).unwrap().unwrap();
        assert_eq!(walking.next, 1);
        assert_eq!(walking.nodes, exact.nodes);
        assert_eq!(exact.next, 0, "earlier snapshot must not move");
        game.mobs[0].ai.nav.path.as_mut().unwrap().next = exact.nodes.len();
        assert_eq!(mob.is_done(game), Some(true));
        assert_eq!(
            mob.current_path(game).unwrap().unwrap().next,
            exact.nodes.len()
        );
        assert!(mob.stop(game));
        assert_eq!(mob.current_path(game), Ok(None));
    });
}

#[test]
#[ignore = "daily"]
fn search_limit_is_shared_and_resets_at_server_tick_start() {
    with_game(|game| {
        let mob = walker(game);
        game.native_lifecycle.world_open_ready().unwrap();
        game.native_lifecycle.server_tick_start(true).unwrap();
        let mut region = crate::game::native_lifecycle::NativeLifecycle::default();
        region.share_world_from(&game.native_lifecycle);
        let target = [4, 65, 3];
        assert_eq!(mob.find_path(game, target, -1), Err(Error::InvalidTarget));
        assert_eq!(
            mob.find_path(game, [i32::MIN; 3], 0),
            Err(Error::InvalidTarget)
        );
        assert!(region.reserve_path_search());
        for _ in 1..16 {
            assert!(mob.find_path(game, target, 0).unwrap().unwrap().can_reach);
        }
        assert_eq!(mob.find_path(game, target, 0), Err(Error::SearchLimit));
        assert!(!region.reserve_path_search());
        assert!(mob.move_to(game, [9.5, 65., 3.5], 1.0));
        assert!(mob.current_path(game).unwrap().unwrap().can_reach);
        game.native_lifecycle.server_tick_end(false).unwrap();
        game.native_lifecycle.server_tick_start(false).unwrap();
        assert!(mob.find_path(game, target, 0).unwrap().unwrap().can_reach);
        assert!(region.reserve_path_search());
    });
}

fn unavailable(game: &Game<'_>, mob: MobRef) {
    assert_eq!(mob.find_path(game, [4, 65, 3], 0), Err(Error::Unavailable));
    assert_eq!(mob.current_path(game), Err(Error::Unavailable));
}

#[test]
#[ignore = "daily"]
fn unavailable_navigation_is_distinct_from_an_idle_mob() {
    with_game(|game| {
        let mob = walker(game);
        let stale = EntityRef::new(WorldEpoch::new(mob.entity().epoch().get() + 1), 99);
        unavailable(game, MobRef::new(stale));
        {
            use mod_api::__private::{ModPhase, PhaseOwner};
            let _phase = PhaseOwner::scope(ModPhase::Reloading);
            unavailable(game, mob);
        }
        let taken = game.mobs.lift();
        unavailable(game, mob);
        game.mobs.restore(
            taken,
            horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
        );
        assert_eq!(mob.current_path(game), Ok(None));
        game.mobs[0].removed = true;
        unavailable(game, mob);
    });
    with_client_game(|game| {
        let kind = game.res.mob_types()["minecraft:zombie"].clone();
        game.mobs.push(Mob::new(99, kind, Vec3::ZERO, 0.));
        let epoch = game.native_lifecycle.epoch().unwrap();
        unavailable(game, MobRef::new(EntityRef::new(epoch, 99)));
    });
}

#[test]
#[ignore = "daily"]
fn preview_does_not_consume_a_flying_mobs_random_start_draws() {
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(3, 65, 3, stone).unwrap();
        let kind = game.res.mob_types()["minecraft:parrot"].clone();
        let mut bird = Mob::new(99, kind, Vec3::new(3.5, 65., 3.5), 0.);
        let start = bird.random.state();
        let world = game.mob_world_base(&[]);
        let target = [8, 65, 3];
        let first = bird.preview_path_to(&world, target, 0);
        assert_eq!(bird.random.state(), start);
        assert_eq!(first, bird.create_path_to(&world, target, 0));
        assert_ne!(
            bird.random.state(),
            start,
            "the live search must exercise random starts"
        );
    });
}

#[test]
fn overlong_paths_are_refused_instead_of_truncated() {
    use horizon_client::mobs::path::{Path, PathNode, PathType};
    let mut path = Path {
        nodes: vec![
            PathNode {
                x: 0,
                y: 1,
                z: 2,
                kind: PathType::Walkable
            };
            32_769
        ],
        target: [0, 1, 2],
        next: 32_767,
        dist_to_target: 0.,
        reached: true,
    };
    assert_eq!(super::path_snapshot(Some(&path)), Err(Error::TooLong));
    path.nodes.pop();
    let snapshot = super::path_snapshot(Some(&path)).unwrap().unwrap();
    assert_eq!(snapshot.nodes.len(), 32_768);
    assert_eq!(snapshot.next, 32_767);
}
