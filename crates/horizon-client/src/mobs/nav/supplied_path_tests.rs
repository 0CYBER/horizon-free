use super::*;
use crate::mobs::world::{with_built_test_world, with_test_world};
use horizon_core::geometry::Vec3;

fn cow(types: &crate::mobs::MobTypes) -> std::sync::Arc<crate::mobs::MobType> {
    std::sync::Arc::new(types.types["minecraft:cow"].clone())
}

/// A supplied path is followed to its last node: positions are floored to
/// their block, the speed becomes the path's modifier, and the path is in
/// progress until its next-node index reaches the node count.
#[test]
#[ignore = "daily"]
fn a_supplied_path_is_followed_and_finishes_at_its_node_count() {
    with_test_world(&[], |w, types| {
        let mut m = Mob::new(1, cow(types), Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.on_ground = true;
        assert!(m.ai.nav.is_done(), "no path");
        assert!(m.nav_move_to_supplied(
            w,
            &[[0.5, 64.0, 0.5], [1.9, 64.0, 0.5], [2.9, 64.0, 0.5]],
            0.75
        ));
        let path = m.ai.nav.path.as_ref().expect("a path was taken");
        assert_eq!(
            path.nodes
                .iter()
                .map(|n| (n.x, n.y, n.z))
                .collect::<Vec<_>>(),
            vec![(0, 64, 0), (1, 64, 0), (2, 64, 0)],
            "each coordinate is floored to its block"
        );
        assert_eq!(path.target, [2, 64, 0]);
        assert_eq!(m.ai.nav.speed_modifier, 0.75);
        assert!(m.ai.nav.is_in_progress());
        assert!(!m.ai.nav.is_done());
        assert!(
            w.world.chunks.is_empty(),
            "classifying an unloaded node loads no chunk"
        );
        for (index, x) in [0.5, 1.5, 2.5].into_iter().enumerate() {
            m.position = Vec3::new(x, 64.0, 0.5);
            m.nav_tick(w);
            assert_eq!(m.ai.nav.path.as_ref().unwrap().next, index + 1);
        }
        assert_eq!(m.ai.nav.path.as_ref().unwrap().next, 3);
        assert_eq!(m.ai.nav.path.as_ref().unwrap().nodes.len(), 3);
        assert!(m.ai.nav.is_done(), "the follower reached the final node");
        assert!(!m.ai.nav.is_in_progress());
    });
}

/// Unloaded and out-of-world coordinates are accepted without loading chunks.
#[test]
#[ignore = "daily"]
fn unloaded_and_out_of_world_nodes_are_accepted_without_loading_chunks() {
    with_test_world(&[], |w, types| {
        let mut m = Mob::new(1, cow(types), Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.on_ground = true;
        assert!(m.nav_move_to_supplied(w, &[[1.0e9, 1.0e9, 1.0e9]], 0.5));
        assert!(
            m.ai.nav.path.as_ref().is_some_and(|p| p.nodes[0]
                == PathNode {
                    x: 1_000_000_000,
                    y: 1_000_000_000,
                    z: 1_000_000_000,
                    kind: p.nodes[0].kind,
                }),
            "the out-of-world node is neither moved nor clamped"
        );
        assert!(w.world.chunks.is_empty(), "still no chunk was loaded");
        assert!(
            m.ai.nav.is_in_progress(),
            "the unloaded node is still ahead"
        );
    });
}

/// Classification is information, never a filter: a node the engine calls
/// blocked is recorded as such and the path is taken whole.
#[test]
#[ignore = "daily"]
fn a_node_the_engine_calls_blocked_is_recorded_not_refused() {
    with_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let stone = registry.default_state("minecraft:stone").unwrap();
            world.set(1, 64, 0, stone).unwrap();
        },
        |w, types| {
            let mut m = Mob::new(1, cow(types), Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.on_ground = true;
            assert!(m.nav_move_to_supplied(
                w,
                &[[0.5, 64.0, 0.5], [1.5, 64.0, 0.5], [2.5, 64.0, 0.5]],
                0.5
            ));
            let path = m.ai.nav.path.as_ref().expect("the path is taken whole");
            assert_eq!(path.nodes.len(), 3);
            assert_eq!(
                path.nodes[1].kind,
                PathType::Blocked,
                "the engine's classification is recorded"
            );
        },
    );
}

/// Every `moveTo` trims: a node standing in a cauldron is raised onto its
/// rim at acceptance.
#[test]
#[ignore = "daily"]
fn a_supplied_path_is_trimmed_like_any_move_to() {
    with_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let cauldron = registry.default_state("minecraft:cauldron").unwrap();
            world.set(1, 63, 0, cauldron).unwrap();
        },
        |w, types| {
            let mut m = Mob::new(1, cow(types), Vec3::new(0.5, 63.0, 0.5), 0.0);
            m.on_ground = true;
            assert!(m.nav_move_to_supplied(
                w,
                &[[0.5, 63.0, 0.5], [1.5, 63.0, 0.5], [2.5, 63.0, 0.5]],
                0.5
            ));
            let path = m.ai.nav.path.as_ref().expect("a path was taken");
            assert_eq!(
                path.nodes[0],
                PathNode {
                    x: 0,
                    y: 63,
                    z: 0,
                    kind: path.nodes[0].kind
                }
            );
            assert_eq!(
                path.nodes[1].y, 64,
                "the cauldron node is raised onto its rim"
            );
            assert_eq!(
                path.nodes
                    .iter()
                    .map(|n| (n.x, n.y, n.z))
                    .collect::<Vec<_>>(),
                [(0, 63, 0), (1, 64, 0), (2, 64, 0)],
                "the successor is raised to the same rim"
            );
        },
    );
    with_built_test_world(
        &[],
        |world, _| {
            let mut chunk = crate::chunk::Chunk::empty(0, 0);
            let section = chunk.section_index(64).unwrap();
            let mut light = Box::new([0; 4096]);
            for x in [2, 3] {
                light[crate::chunk::index(x, 64, 0)] = 0xF0;
            }
            std::sync::Arc::make_mut(&mut chunk.sections[section]).light =
                crate::chunk::Light::full(&light);
            world.chunks.insert((0, 0), std::sync::Arc::new(chunk));
        },
        |w, types| {
            assert!(!w.can_see_sky(0, 64, 0));
            assert!(w.can_see_sky(2, 64, 0));
            let mut m = Mob::new(1, cow(types), Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.on_ground = true;
            m.ai.nav.avoid_sun = true;
            assert!(m.nav_move_to_supplied(
                w,
                &[
                    [0.5, 64.0, 0.5],
                    [1.5, 64.0, 0.5],
                    [2.5, 64.0, 0.5],
                    [3.5, 64.0, 0.5]
                ],
                0.5
            ));
            let path = m.ai.nav.path.as_ref().unwrap();
            assert_eq!(
                path.nodes
                    .iter()
                    .map(|n| (n.x, n.y, n.z))
                    .collect::<Vec<_>>(),
                [(0, 64, 0), (1, 64, 0)],
                "avoid-sun keeps only the nodes before the first sky-lit node"
            );
        },
    );
}

/// With no earlier search (`target_pos` is `None`), vanilla's
/// `recomputePath` does nothing: a block change on a supplied path keeps
/// it, and the mob continues following it.
#[test]
#[ignore = "daily"]
fn a_block_change_keeps_a_supplied_path_with_no_searched_target() {
    with_test_world(&[], |w, types| {
        let mut m = Mob::new(1, cow(types), Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.on_ground = true;
        let nodes: Vec<[f64; 3]> = (0..20).map(|x| [f64::from(x) + 0.5, 64.0, 0.5]).collect();
        assert!(m.nav_move_to_supplied(w, &nodes, 0.5));
        assert!(
            m.ai.nav.target_pos.is_none(),
            "no search has run on this navigation"
        );
        // A block on the path changed: the tick asks for a recompute.
        m.recompute_path(w);
        m.nav_tick(w);
        let path =
            m.ai.nav
                .path
                .as_ref()
                .expect("without a searched target, the supplied path is kept");
        assert_eq!(path.target, [19, 64, 0]);
        assert_eq!(path.nodes.len(), 20);
        assert!(!m.ai.nav.is_done());
        assert!(m.ai.nav.is_in_progress());
        assert!(!m.ai.nav.delayed_recompute);
        // If the gate fails (e.g. airborne) while target_pos is None,
        // vanilla sets delayed_recompute and only clears it inside the
        // target_pos != None branch, so landing leaves it set.
        m.on_ground = false;
        m.recompute_path(w);
        m.nav_tick(w);
        assert!(m.ai.nav.delayed_recompute);
        m.on_ground = true;
        m.nav_tick(w);
        assert!(m.ai.nav.delayed_recompute);
        assert!(!m.should_recompute_path([5, 64, 0]));
        assert_eq!(m.ai.nav.path.as_ref().unwrap().target, [19, 64, 0]);
    });
}

/// After an earlier search, `moveTo(Path)` leaves `target_pos` intact: a
/// block change on the supplied path re-searches to that last searched
/// target, matching vanilla `PathNavigation.recomputePath`.
#[test]
#[ignore = "daily"]
fn a_block_change_re_searches_to_the_last_searched_target() {
    with_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in 0..=12 {
                for z in 0..=4 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
        },
        |w, types| {
            let mut m = Mob::new(1, cow(types), Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.on_ground = true;
            assert!(m.nav_move_to(w, [10.5, 64.0, 0.5], 0.5));
            assert_eq!(m.ai.nav.target_pos, Some([10, 64, 0]));
            let supplied: Vec<[f64; 3]> =
                (0..=5).map(|x| [f64::from(x) + 0.5, 64.0, 2.5]).collect();
            assert!(m.nav_move_to_supplied(w, &supplied, 0.5));
            assert_eq!(
                m.ai.nav.target_pos,
                Some([10, 64, 0]),
                "supplying a path keeps the last searched target"
            );
            assert_eq!(m.ai.nav.path.as_ref().unwrap().target, [5, 64, 2]);
            // A block change triggers recompute_path, which re-searches to
            // the last searched target.
            m.recompute_path(w);
            m.nav_tick(w);
            let path =
                m.ai.nav
                    .path
                    .as_ref()
                    .expect("recompute re-searched to the last searched target");
            assert_eq!(path.target, [10, 64, 0]);
            assert!(m.ai.nav.is_in_progress());
            assert!(!m.ai.nav.delayed_recompute);
        },
    );
}

/// The stuck check stops a supplied path: afterwards `done` is true and
/// `stuck` is true.
#[test]
#[ignore = "daily"]
fn the_stuck_check_stops_a_supplied_path() {
    with_test_world(&[], |w, types| {
        let mut m = Mob::new(1, cow(types), Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.on_ground = true;
        m.ai.speed = 0.3;
        let nodes: Vec<[f64; 3]> = (0..200).map(|x| [f64::from(x) + 0.5, 64.0, 0.5]).collect();
        assert!(m.nav_move_to_supplied(w, &nodes, 0.5));
        // The first node is reached at once and `advancePath` restarts
        // the stuck check then, so it fires on the 102nd tick.
        for _ in 0..=101 {
            m.nav_tick(w);
        }
        assert!(m.ai.nav.stuck, "the 100-tick check found no progress");
        assert!(m.ai.nav.path.is_none(), "the stuck check dropped the path");
        assert!(m.ai.nav.is_done());
        assert!(!m.ai.nav.is_in_progress());
    });
}

/// The per-node timeout stops a supplied path too: afterwards `done` is
/// true, in progress false, and `stuck` is false (the timeout resets it).
#[test]
#[ignore = "daily"]
fn the_per_node_timeout_stops_a_supplied_path() {
    with_test_world(&[], |w, types| {
        let mut m = Mob::new(1, cow(types), Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.on_ground = true;
        m.ai.speed = 0.5;
        assert!(m.nav_move_to_supplied(w, &[[50.5, 64.0, 0.5], [51.5, 64.0, 0.5]], 0.5));
        let mob = Vec3::new(0.5, 64.0, 0.5);
        // The first sample sets the node's expected travel time.
        m.do_stuck_detection(w, mob);
        assert!(m.ai.nav.timeout_limit > 0.0);
        // Three times the expected travel time passes on the same node.
        m.ai.nav.last_timeout_check = w.game_time - (m.ai.nav.timeout_limit as i64 * 3 + 1);
        m.do_stuck_detection(w, mob);
        assert!(m.ai.nav.path.is_none(), "the timeout dropped the path");
        assert!(m.ai.nav.is_done());
        assert!(!m.ai.nav.is_in_progress());
        assert!(!m.ai.nav.stuck, "a timeout is not a stuck check");
    });
}

/// A walking node at the top of the `i32` range is classified and followed
/// without overflowing: the floor under it takes the walk classifier
/// through its neighbour scan, whose `x + 1` saturated badly in a checked
/// build (arismoko/horizon#4443). A finite coordinate is never refused, and the node is
/// neither moved nor clamped.
#[test]
#[ignore = "daily"]
fn an_extreme_walking_node_is_classified_and_followed() {
    with_built_test_world(
        &[],
        |world, registry| {
            // `World::set` marks the sections around a write, which steps
            // past the `i32` range at the world's edge: the fence goes into
            // its chunk directly, the block the classifier reads.
            let (cx, cz) = (i32::MAX >> 4, i32::MAX >> 4);
            let fence = registry.default_state("minecraft:oak_fence").unwrap();
            let mut chunk = crate::chunk::Chunk::empty(cx, cz);
            chunk.set(i32::MAX & 15, 63, i32::MAX & 15, fence.0);
            world.chunks.insert((cx, cz), std::sync::Arc::new(chunk));
        },
        |w, types| {
            let mut m = Mob::new(1, cow(types), Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.on_ground = true;
            assert!(
                m.nav_move_to_supplied(w, &[[i32::MAX as f64, 64.0, i32::MAX as f64]], 0.5),
                "the extreme node is taken"
            );
            let path = m.ai.nav.path.as_ref().expect("a path was taken");
            assert_eq!(
                (path.nodes[0].x, path.nodes[0].y, path.nodes[0].z),
                (i32::MAX, 64, i32::MAX),
                "the node stays where the mod put it"
            );
            assert_eq!(
                path.nodes[0].kind,
                PathType::Walkable,
                "the fence below sent the classifier through the neighbour scan"
            );
            // The follow arithmetic reads the same extreme block: one tick
            // classifies nothing new and must not overflow either.
            m.nav_tick(w);
            assert!(m.ai.nav.path.is_some(), "the path survives its follow tick");
            assert!(!m.ai.nav.is_done(), "the node is still to reach");
        },
    );
}

/// A flying node in void air at the top of the `i32` range is classified
/// and followed without overflowing: the fly classifier adds a neighbour
/// (`x + 1`) to the node itself, the exact addition of arismoko/horizon#4443.
#[test]
#[ignore = "daily"]
fn an_extreme_flying_node_is_classified_and_followed() {
    with_test_world(&[], |w, types| {
        let mut m = Mob::new(1, cow(types), Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.ai.nav.kind = NavKind::Flying;
        m.on_ground = true;
        assert!(
            m.nav_move_to_supplied(w, &[[i32::MAX as f64, 64.0, i32::MAX as f64]], 0.5),
            "void air at the saturation point is taken, not refused"
        );
        let path = m.ai.nav.path.as_ref().expect("a path was taken");
        assert_eq!(
            (path.nodes[0].x, path.nodes[0].y, path.nodes[0].z),
            (i32::MAX, 64, i32::MAX),
            "the node is neither moved nor clamped"
        );
        assert_eq!(
            path.nodes[0].kind,
            PathType::Open,
            "a fly classifier classified the extreme node itself"
        );
        m.nav_tick(w);
        assert!(m.ai.nav.path.is_some(), "the path survives its follow tick");
        assert!(!m.ai.nav.is_done(), "the node is still to reach");
    });
}
