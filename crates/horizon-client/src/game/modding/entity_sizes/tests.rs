use crate::game::native_entity_refs::tests::with_game;
use mod_api::{EntitySizeEvent, Hooks, Host, Pose};
use std::sync::{Arc, Mutex};

type Calls = Arc<Mutex<Vec<(Pose, [f32; 3], [f32; 3])>>>;

struct Grow(Calls);

#[mod_api::__subscriptions]
impl Hooks for Grow {
    fn entity_size(&self, _: &dyn Host, event: &mut EntitySizeEvent<'_>) {
        self.0
            .lock()
            .unwrap()
            .push((event.pose, event.old_size, *event.size));
        event.size[0] *= 2.0;
        event.size[1] *= 2.0;
    }
}

fn grow_listener() -> (Calls, mod_api::Mods) {
    let calls = Calls::default();
    let mods = vec![mod_api::ModEntry::new(
        "grow",
        Box::new(Grow(calls.clone())),
    )]
    .into();
    (calls, mods)
}

#[test]
#[ignore = "daily"]
fn a_listeners_size_sizes_the_mobs_box_until_vanilla_changes_it() {
    let (calls, mods) = grow_listener();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let id = game
                .spawn_mob_spawned(
                    "cow",
                    [1.0, 70.0, 3.0],
                    crate::game::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let i = game.mobs.iter().position(|m| m.id == id).unwrap();
            let vanilla = game.mobs[i].vanilla_dims();
            game.native_mob_sizes();
            let grown = [vanilla[0] * 2.0, vanilla[1] * 2.0, vanilla[2]];
            let m = &game.mobs[i];
            assert_eq!((m.width(), m.height()), (grown[0], grown[1]));
            assert_eq!(m.eye_height(), f64::from(vanilla[2]));
            assert!((m.bounds().size().y - f64::from(grown[1])).abs() < 1e-9);
            // Asked once for a pose and vanilla size, from the constructor's.
            game.native_mob_sizes();
            assert_eq!(
                calls.lock().unwrap().as_slice(),
                &[(m_pose(game, i), vanilla, vanilla)]
            );
            // Grown down to a baby: asked again, from the size it had.
            horizon_client::mobs::finalize::set_baby(&mut game.mobs[i], true);
            game.native_mob_sizes();
            let calls = calls.lock().unwrap();
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[1].1, grown);
            assert_eq!(calls[1].2, game.mobs[i].vanilla_dims());
        })
    });
}

struct SetSize(Arc<Mutex<[f32; 3]>>);

#[mod_api::__subscriptions]
impl Hooks for SetSize {
    fn entity_size(&self, _: &dyn Host, event: &mut EntitySizeEvent<'_>) {
        *event.size = *self.0.lock().unwrap();
    }
}

#[test]
#[ignore = "daily"]
fn invalid_size_answers_leave_the_mobs_default_box() {
    let size = Arc::new(Mutex::new([1.0; 3]));
    let mods = vec![mod_api::ModEntry::new(
        "set_size",
        Box::new(SetSize(size.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let id = game
                .spawn_mob_spawned(
                    "cow",
                    [1.0, 70.0, 3.0],
                    crate::game::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let i = game.mobs.iter().position(|m| m.id == id).unwrap();
            let vanilla = game.mobs[i].vanilla_dims();
            let default_dims = game.mobs[i].dims();
            for invalid in [
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                -1.0,
                32.001,
                1e30,
            ] {
                for axis in 0..3 {
                    let mut answer = vanilla;
                    answer[axis] = invalid;
                    *size.lock().unwrap() = answer;
                    game.mobs[i].size_answer = None;
                    game.native_mob_sizes();
                    let mob = &game.mobs[i];
                    assert_eq!(mob.size_answer.unwrap().effective(), vanilla, "{answer:?}");
                    assert_eq!(mob.dims(), default_dims, "{answer:?}");
                }
            }
            // The reported crash input must never become a pathfinding extent.
            *size.lock().unwrap() = [1e30; 3];
            game.mobs[i].size_answer = None;
            game.native_mob_sizes();
            assert_eq!(game.mobs[i].dims(), default_dims);
            // Both endpoints are valid: zero-size entities are vanilla too.
            for accepted in [0.0, 32.0] {
                *size.lock().unwrap() = [accepted; 3];
                game.mobs[i].size_answer = None;
                game.native_mob_sizes();
                assert_eq!(
                    game.mobs[i].dims(),
                    (accepted.into(), accepted.into(), accepted.into())
                );
            }
            *size.lock().unwrap() = [0.0; 3];
            game.mobs[i].size_answer = None;
            for _ in 0..4 {
                game.native_mob_sizes();
                let mob = &game.mobs[i];
                let path_mob = mob.path_mob(&game.motion.attributes, 2);
                assert_eq!((path_mob.width, path_mob.height), (0.0, 0.0));
                let world = game.mob_world_base(&[]);
                assert!(world.no_collision(mob.bounds()));
                use horizon_client::mobs::path::{Evaluator, Finder};
                for evaluator in [Evaluator::Walk, Evaluator::Swim { breach: true }] {
                    let finder = Finder::new(&world, &path_mob, evaluator);
                    let _ = finder.walk_path_type(1, 70, 3);
                    let _ = finder.find(&[[3, 70, 3]], 8.0, 0, 32);
                }
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn partial_collision_sizes_complete_navigation() {
    // Resource loading and the shared mod fixture lock are not navigation.
    // Start the deadline only once the fixture is ready, while keeping it
    // outside the worker so a saturated collision loop still fails boundedly.
    let (ready, started) = std::sync::mpsc::channel();
    let (done, result) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let size = Arc::new(Mutex::new([0.0; 3]));
        let mods = vec![mod_api::ModEntry::new(
            "set_size",
            Box::new(SetSize(size.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                ready.send(()).unwrap();
                use horizon_client::mobs::path::{Evaluator, Finder, PathType};
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
                let registry = &game.pack.assets.registry;
                let stone = registry.default_state("minecraft:stone").unwrap();
                let fence = registry.default_state("minecraft:oak_fence").unwrap();
                for x in 0..4 {
                    for z in 0..4 {
                        game.world.set(x, 69, z, stone).unwrap();
                    }
                }
                game.world.set(0, 70, 0, fence).unwrap();
                // At the block corner, even subnormal widths remain represented
                // in the box's x/z extents; the fence post is not on the route.
                let id = game
                    .spawn_mob_spawned(
                        "cow",
                        [0.0, 70.0, 0.0],
                        crate::game::creatures::SpawnSite::Plain,
                    )
                    .unwrap();
                let i = game.mobs.iter().position(|m| m.id == id).unwrap();
                let vanilla = game.mobs[i].vanilla_dims();
                for answer in [[0.0; 3], [1e-30; 3], [1e-45; 3], vanilla] {
                    *size.lock().unwrap() = answer;
                    game.mobs[i].size_answer = None;
                    game.native_mob_sizes();
                    let mut mob = game.mobs[i].path_mob(&game.motion.attributes, 2);
                    mob.on_ground = true;
                    let world = game.mob_world_base(&[]);
                    let finder = Finder::new(&world, &mob, Evaluator::Walk);
                    assert_eq!(finder.walk_path_type(0, 70, 0), PathType::Fence);
                    let path = finder.find(&[[2, 70, 0]], 8.0, 0, 32);
                    assert!(path.is_some(), "{answer:?}");
                }
                let id = game
                    .spawn_mob_spawned(
                        "silverfish",
                        [0.99, 70.0, 0.921591],
                        crate::game::creatures::SpawnSite::Plain,
                    )
                    .unwrap();
                let i = game.mobs.iter().position(|m| m.id == id).unwrap();
                game.mobs[i].extra.model_scale = 0.0625;
                *size.lock().unwrap() = game.mobs[i].vanilla_dims();
                game.native_mob_sizes();
                let mut mob = game.mobs[i].path_mob(&game.motion.attributes, 2);
                mob.on_ground = true;
                assert!((mob.width - 0.025).abs() < 1e-8);
                assert!((mob.height - 0.01875).abs() < 1e-8);
                let world = game.mob_world_base(&[]);
                let finder = Finder::new(&world, &mob, Evaluator::Walk);
                assert_eq!(finder.walk_path_type(0, 70, 0), PathType::Fence);
                assert!(finder.find(&[[-1, 70, 0]], 8.0, 0, 32).is_some());
            });
        });
        done.send(()).unwrap();
    });
    started.recv().expect("navigation fixture must initialize");
    result
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("partial-collision navigation must finish within 30 seconds");
    worker.join().unwrap();
}

/// A size in the game's float precision, as `dims` returns it, but compare-able.
fn wide(size: [f32; 3]) -> (f64, f64, f64) {
    (size[0].into(), size[1].into(), size[2].into())
}

/// A listener that records every ask and answers with its size.
struct Recorded {
    calls: Arc<Mutex<Vec<[f32; 3]>>>,
    size: Arc<Mutex<[f32; 3]>>,
}

#[mod_api::__subscriptions]
impl Hooks for Recorded {
    fn entity_size(&self, _: &dyn Host, event: &mut EntitySizeEvent<'_>) {
        self.calls.lock().unwrap().push(*event.size);
        *event.size = *self.size.lock().unwrap();
    }
}

type Crossings = Arc<Mutex<Vec<(u32, [i32; 3], [i32; 3], bool)>>>;

struct Sections(Crossings);

#[mod_api::__subscriptions]
impl Hooks for Sections {
    fn entity_entering_section(
        &self,
        _: mod_api::HostSide<'_>,
        event: &mut mod_api::EntityEnteringSectionEvent,
    ) {
        self.0.lock().unwrap().push((
            event.entity.id(),
            event.old_section,
            event.new_section,
            event.chunk_changed,
        ));
    }
}

#[test]
#[ignore = "daily"]
fn refresh_dimensions_asks_again_without_a_pose_change() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let size = Arc::new(Mutex::new([0.9, 1.4, 1.3]));
    let mods = vec![mod_api::ModEntry::new(
        "recorded",
        Box::new(Recorded {
            calls: calls.clone(),
            size: size.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let id = game
                .spawn_mob_spawned(
                    "cow",
                    [1.0, 70.0, 3.0],
                    crate::game::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let i = game.mobs.iter().position(|m| m.id == id).unwrap();
            let vanilla = game.mobs[i].vanilla_dims();
            let handle = game.entity(id).unwrap();
            game.native_mob_sizes();
            assert_eq!(calls.lock().unwrap().len(), 1);
            assert_eq!(game.mobs[i].dims(), wide([0.9, 1.4, 1.3]));
            // A new answer for the same pose and vanilla size is not asked for on its
            // own: the cache holds it.
            *size.lock().unwrap() = [2.0, 3.0, 1.5];
            game.native_mob_sizes();
            assert_eq!(calls.lock().unwrap().len(), 1);
            assert_eq!(game.mobs[i].dims(), wide([0.9, 1.4, 1.3]));
            // The mod asks for vanilla's refreshDimensions: asked at once and taken.
            assert!(game.entity_refresh_dimensions(handle));
            assert_eq!(calls.lock().unwrap().len(), 2);
            let mob = &game.mobs[i];
            assert_eq!(mob.dims(), wide([2.0, 3.0, 1.5]));
            assert_eq!(mob.eye_height(), 1.5);
            assert_eq!(mob.vanilla_dims(), vanilla);
            // The answer is for this pose and vanilla size, so the ordinary pass keeps it.
            game.native_mob_sizes();
            assert_eq!(calls.lock().unwrap().len(), 2);
            assert_eq!(game.mobs[i].dims(), wide([2.0, 3.0, 1.5]));
            // Asking again asks again, even with nothing changed.
            assert!(game.entity_refresh_dimensions(handle));
            assert_eq!(calls.lock().unwrap().len(), 3);
            // A stale handle refuses.
            game.mobs.clear();
            assert!(!game.entity_refresh_dimensions(handle));
        })
    });
}

#[test]
#[ignore = "daily"]
fn refresh_dimensions_fudges_a_mob_whose_grown_box_no_longer_fits() {
    let size = Arc::new(Mutex::new([3.0, 2.0, 1.8]));
    let mods = vec![mod_api::ModEntry::new(
        "set_size",
        Box::new(SetSize(size.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let id = game
                .spawn_mob_spawned(
                    "cow",
                    [8.5, 64.0, 8.5],
                    crate::game::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let i = game.mobs.iter().position(|m| m.id == id).unwrap();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            for x in 4..12 {
                for z in 4..12 {
                    game.world.set(x, 63, z, stone).unwrap();
                }
            }
            // A pillar beside the cow: its own box fits, a three-wide one does not.
            game.world.set(9, 64, 8, stone).unwrap();
            game.world.set(9, 65, 8, stone).unwrap();
            game.mobs[i].age = 1;
            assert!(game.entity_refresh_dimensions(game.entity(id).unwrap()));
            let mob = &game.mobs[i];
            assert_eq!(mob.dims(), wide([3.0, 2.0, 1.8]));
            // Moved out of the pillar to a free spot beside it, where it fits.
            let wall = horizon_core::geometry::Aabb::new(
                horizon_core::geometry::Vec3::new(9.0, 64.0, 8.0),
                horizon_core::geometry::Vec3::new(10.0, 66.0, 9.0),
            );
            assert!(!mob.bounds().intersects(wall));
        })
    });
}

/// A mod that holds a horse at one size at every age: a feed that grows it up does not move it.
#[test]
#[ignore = "daily"]
fn a_fed_horse_that_a_mod_keeps_small_stays_beside_a_wall() {
    let size = Arc::new(Mutex::new([0.9, 1.0, 0.8]));
    let mods = vec![mod_api::ModEntry::new("set_size", Box::new(SetSize(size)))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let id = game
                .spawn_mob_spawned(
                    "horse",
                    [8.5, 64.0, 8.5],
                    crate::game::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let i = game.mobs.iter().position(|m| m.id == id).unwrap();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(9, 64, 8, stone).unwrap();
            game.mobs[i].age = 1;
            // A negative ForcedAge turns it back into a baby at once, which asks the mod again.
            for forced_age in [0, -300] {
                horizon_client::mobs::finalize::set_age(&mut game.mobs[i], -100, None);
                game.mobs[i].extra.forced_age = forced_age;
                game.native_mob_sizes();
                let before = game.mobs[i].position;
                assert_eq!(game.age_up_fed_mount(i, 20), Some(i));
                assert_eq!(game.mobs[i].extra.age, forced_age);
                assert_eq!(game.mobs[i].position, before);
                assert_eq!(game.mobs[i].dims(), wide([0.9, 1.0, 0.8]));
            }
        })
    });
}

/// Sizes horses only, which it tells from the entity as the hook's host reads it.
struct SizeHorses(Calls, [f32; 3]);

#[mod_api::__subscriptions]
impl Hooks for SizeHorses {
    fn entity_size(&self, host: &dyn Host, event: &mut EntitySizeEvent<'_>) {
        if event
            .entity
            .kind(host)
            .is_some_and(|kind| kind.id(host) == "minecraft:horse")
        {
            self.0
                .lock()
                .unwrap()
                .push((event.pose, event.old_size, *event.size));
            *event.size = self.1;
        }
    }
}

/// A foal a tick from growing up, at rest beside a stone block and sized by the mod.
fn foal_beside_a_wall(game: &mut crate::game::Game<'_>) -> usize {
    game.world
        .chunks
        .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
    let id = game
        .spawn_mob_spawned(
            "horse",
            [8.5, 64.0, 8.5],
            crate::game::creatures::SpawnSite::Plain,
        )
        .unwrap();
    assert!(game.native_joins_flush(false, 0));
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    game.world.set(9, 64, 8, stone).unwrap();
    let i = game.mobs.iter().position(|m| m.id == id).unwrap();
    game.mobs.update(i, |m| {
        m.age = 1;
        m.no_ai = true;
        m.no_gravity = true;
        horizon_client::mobs::finalize::set_age(m, -1, None);
    });
    game.native_mob_sizes();
    i
}

/// `Entity.refreshDimensions` in the tick a foal grows up: the mod answers before the move.
#[test]
#[ignore = "daily"]
fn a_horse_that_a_mod_keeps_small_grows_up_beside_a_wall_without_moving() {
    let calls = Calls::default();
    let small = [0.9, 1.0, 0.8];
    let mods = vec![mod_api::ModEntry::new(
        "size_horses",
        Box::new(SizeHorses(calls.clone(), small)),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let i = foal_beside_a_wall(game);
            let before = game.mobs[i].position;
            calls.lock().unwrap().clear();
            game.tick_creature_entities().unwrap();
            let m = &game.mobs[i];
            assert_eq!(m.extra.age, 0);
            assert_eq!(m.position, before);
            assert_eq!(m.dims(), wide(small));
            // Once, for the adult's size.
            assert_eq!(
                calls.lock().unwrap().as_slice(),
                &[(Pose::Standing, small, m.vanilla_dims())]
            );
        })
    });
}

/// `AgeableMob.ageBoundaryReached` measures the size the mod gave the grown horse.
#[test]
#[ignore = "daily"]
fn a_horse_that_a_mod_keeps_small_grows_up_and_stays_in_its_boat() {
    for (width, stays) in [(0.9, true), (1.5, false)] {
        let mods = vec![mod_api::ModEntry::new(
            "size_horses",
            Box::new(SizeHorses(Calls::default(), [width, 1.0, 0.8])),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let i = foal_beside_a_wall(game);
                let at = game.mobs[i].position;
                game.boats
                    .push(crate::game::boats::Boat::new(9000, "oak".into(), at, 0.0));
                game.mobs.update(i, |m| {
                    m.extra.mount = Some(9000);
                    m.extra.passenger = true;
                });
                game.tick_creature_entities().unwrap();
                let m = &game.mobs[i];
                assert_eq!(m.extra.age, 0);
                assert_eq!(m.extra.mount.is_some(), stays, "{width}");
            })
        });
    }
}

/// Keeps a horse small while it does not burn, which a mob's own tick cannot read.
struct SizeUnburntHorses([f32; 3]);

#[mod_api::__subscriptions]
impl Hooks for SizeUnburntHorses {
    fn entity_size(&self, host: &dyn Host, event: &mut EntitySizeEvent<'_>) {
        if event.entity.is_on_fire(host) == Some(false) {
            *event.size = self.0;
        }
    }
}

/// An answer given without a read that the tick's view refuses does not stick.
#[test]
#[ignore = "daily"]
fn a_mod_that_reads_more_than_a_tick_can_answer_sizes_a_grown_horse_after_it() {
    let small = [0.9, 1.0, 0.8];
    let mods = vec![mod_api::ModEntry::new(
        "size_unburnt_horses",
        Box::new(SizeUnburntHorses(small)),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let i = foal_beside_a_wall(game);
            assert_eq!(game.mobs[i].dims(), wide(small));
            game.tick_creature_entities().unwrap();
            game.native_mob_sizes();
            assert_eq!(game.mobs[i].extra.age, 0);
            assert_eq!(game.mobs[i].dims(), wide(small));
        })
    });
}

struct DiscardOnCrossing;

#[mod_api::__subscriptions]
impl Hooks for DiscardOnCrossing {
    fn entity_entering_section(
        &self,
        host: mod_api::HostSide<'_>,
        event: &mut mod_api::EntityEnteringSectionEvent,
    ) {
        if let mod_api::HostSide::Server(host) = host {
            assert!(event.entity.discard(host));
        }
    }
}

/// `AbstractHorse.handleEating` goes on with a horse that a mod removed as it grew up.
#[test]
#[ignore = "daily"]
fn a_fed_horse_removed_as_it_grows_up_still_makes_its_eating_sound() {
    let mods = vec![mod_api::ModEntry::new(
        "discard",
        Box::new(DiscardOnCrossing),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            // In the air a grown box keeps its old centre, so the feet drop a section.
            let id = game
                .spawn_mob_spawned(
                    "horse",
                    [8.5, 64.1, 8.5],
                    crate::game::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let i = game.mobs.iter().position(|m| m.id == id).unwrap();
            game.mobs[i].age = 1;
            game.mobs[i].extra.tame = true;
            horizon_client::mobs::finalize::set_age(&mut game.mobs[i], -100, None);
            assert!(game.native_joins_flush(false, 0));
            game.audio.capture = Some(Vec::new());
            assert!(game.interact_mount(i, "minecraft:wheat"));
            assert!(game.mobs[i].removed);
            let sounds = game.audio.capture.take().unwrap();
            assert_eq!(sounds.len(), 1);
            assert_eq!(sounds[0].event, "minecraft:entity.horse.eat");
        })
    });
}

struct BabyOnCrossing;

#[mod_api::__subscriptions]
impl Hooks for BabyOnCrossing {
    fn entity_entering_section(
        &self,
        host: mod_api::HostSide<'_>,
        event: &mut mod_api::EntityEnteringSectionEvent,
    ) {
        if let mod_api::HostSide::Server(host) = host {
            let mob = host.mob(event.entity).unwrap();
            assert!(mob.set_baby(host, true));
        }
    }
}

/// `AgeableMob.ageUp` applies `forcedAge` only to a mount that is still aged 0 after its move.
#[test]
#[ignore = "daily"]
fn a_fed_horse_that_a_mod_turns_back_into_a_foal_stays_one() {
    let mods = vec![mod_api::ModEntry::new("baby", Box::new(BabyOnCrossing))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let id = game
                .spawn_mob_spawned(
                    "horse",
                    [8.5, 64.1, 8.5],
                    crate::game::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let i = game.mobs.iter().position(|m| m.id == id).unwrap();
            game.mobs[i].age = 1;
            horizon_client::mobs::finalize::set_age(&mut game.mobs[i], -100, None);
            game.mobs[i].extra.forced_age = 300;
            assert!(game.native_joins_flush(false, 0));
            assert_eq!(game.age_up_fed_mount(i, 20), Some(i));
            assert_eq!(game.mobs[i].extra.age, -24000);
        })
    });
}

#[test]
#[ignore = "daily"]
fn refresh_dimensions_reports_a_grown_mobs_section_crossing() {
    let size = Arc::new(Mutex::new([0.9, 0.1, 1.3]));
    let crossings = Crossings::default();
    let mods = vec![
        mod_api::ModEntry::new("set_size", Box::new(SetSize(size.clone()))),
        mod_api::ModEntry::new("sections", Box::new(Sections(crossings.clone()))),
    ]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let id = game
                .spawn_mob_spawned(
                    "cow",
                    [8.5, 112.3, 8.5],
                    crate::game::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let i = game.mobs.iter().position(|m| m.id == id).unwrap();
            game.mobs[i].age = 1;
            game.native_mob_sizes();
            assert_eq!(game.mobs[i].dims(), wide([0.9, 0.1, 1.3]));
            assert!(game.native_joins_flush(false, 0));
            assert!(crossings.lock().unwrap().is_empty());
            *size.lock().unwrap() = [0.9, 1.4, 1.3];
            assert!(game.entity_refresh_dimensions(game.entity(id).unwrap()));
            // Growing from 0.1 to 1.4 high keeps the old centre, so the mob drops from
            // y 112.3 to 111.65, from section y 7 into section y 6, told at once.
            let mob = &game.mobs[i];
            assert!((mob.position.y - 111.65).abs() < 1e-4, "{:?}", mob.position);
            assert_eq!(
                crossings.lock().unwrap().as_slice(),
                &[(id, [0, 7, 0], [0, 6, 0], false)]
            );
        })
    });
}

#[test]
#[ignore = "daily"]
fn refresh_dimensions_sizes_a_guest_and_keeps_its_feet() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let size = Arc::new(Mutex::new([0.6, 2.0, 1.8]));
    let mods = vec![mod_api::ModEntry::new(
        "recorded",
        Box::new(Recorded {
            calls: calls.clone(),
            size: size.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            super::super::bossbars::audience_tests::add_real_and_fake(game);
            let level = game.level(game.dim.id()).unwrap();
            let fake = game.fake_player(level, 2, "fake").unwrap().entity();
            let at = game
                .lan
                .as_ref()
                .and_then(|host| host.hub.guests.iter().find(|g| g.uuid == 2))
                .map(|g| g.position)
                .unwrap();
            assert!(game.entity_refresh_dimensions(fake));
            let guest = game
                .lan
                .as_ref()
                .and_then(|host| host.hub.guests.iter().find(|g| g.uuid == 2))
                .unwrap();
            let dims = guest.dimensions();
            assert_eq!((dims.width, dims.height, dims.eye_height), (0.6, 2.0, 1.8));
            // A player is never fudged: it keeps its feet.
            assert_eq!(guest.position, at);
            assert_eq!(calls.lock().unwrap().len(), 1);
            // Asking again asks again, even with nothing changed.
            assert!(game.entity_refresh_dimensions(fake));
            assert_eq!(calls.lock().unwrap().len(), 2);
        })
    });
}

#[test]
#[ignore = "daily"]
fn refresh_dimensions_sizes_the_hosts_own_player_and_keeps_its_feet() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let size = Arc::new(Mutex::new([0.6, 2.0, 1.8]));
    let mods = vec![mod_api::ModEntry::new(
        "recorded",
        Box::new(Recorded {
            calls: calls.clone(),
            size: size.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let at = horizon_core::geometry::Vec3::new(4.5, 100.0, 4.5);
            let mut body = horizon_client::motion::PlayerMotion::new(game.motion, at).unwrap();
            body.entity_id = 7;
            game.player = Some(body);
            game.bind_local_player_residency();
            let handle = game.entity(7).unwrap();
            assert!(game.entity_refresh_dimensions(handle));
            let body = game.player.as_ref().unwrap();
            assert_eq!(
                (
                    body.dimensions.width,
                    body.dimensions.height,
                    body.dimensions.eye_height
                ),
                (0.6, 2.0, 1.8)
            );
            // A player is never fudged: it keeps its feet where it stood.
            assert_eq!(body.position, at);
            assert_eq!(calls.lock().unwrap().len(), 1);
            // A new answer for the same pose and vanilla size is taken on request.
            *size.lock().unwrap() = [1.2, 3.5, 3.0];
            assert!(game.entity_refresh_dimensions(handle));
            let body = game.player.as_ref().unwrap();
            assert_eq!(body.dimensions.to_array(), [1.2, 3.5, 3.0]);
            assert_eq!(body.position, at);
            assert_eq!(calls.lock().unwrap().len(), 2);
        })
    });
}

fn m_pose(game: &crate::game::Game<'_>, i: usize) -> Pose {
    game.mobs[i].pose()
}

#[test]
fn resized_wind_charges_keep_their_lowered_bottom() {
    use super::{Projectile, ProjectileKind, Vec3, projectile_box};

    for kind in [ProjectileKind::WindCharge, ProjectileKind::BreezeWindCharge] {
        let charge = Projectile::new(kind, Vec3::new(1.0, 65.0, 2.0), None);
        let bounds = projectile_box(&charge, Some([1.5, 2.0, 0.0]));
        let bottom = 65.0 - f64::from(0.15_f32);
        assert_eq!(bounds.min_position().components(), [0.25, bottom, 1.25]);
        assert_eq!(
            bounds.max_position().components(),
            [1.75, bottom + 2.0, 2.75]
        );
    }
}

#[test]
fn falling_block_vanilla_eye_matches_f32_product_for_size_answer_holds() {
    let construction_vanilla = [0.98_f32, 0.98_f32, 0.98_f32 * 0.85_f32];
    let answer = super::SizeAnswer {
        pose: Pose::Standing,
        vanilla: construction_vanilla,
        size: Some([1.96, 1.96, 1.666]),
    };
    assert_eq!(
        answer.holds(Pose::Standing, construction_vanilla),
        Some([1.96, 1.96, 1.666])
    );
    // The decimal literal 0.833f32 is 1 ulp below 0.98f32 * 0.85f32 and must not be used.
    assert_ne!(0.833_f32, 0.98_f32 * 0.85_f32);
}

#[test]
fn non_mob_vanilla_dimension_helpers_match_vanilla() {
    use super::{
        armor_stand_vanilla_dims, cloud_vanilla_dims, interaction_vanilla_dims, make_bounding_box,
    };
    let mut stand =
        horizon_client::entities::ArmorStand::new(1, horizon_core::geometry::Vec3::ZERO, 0.0);
    assert_eq!(
        armor_stand_vanilla_dims(&stand, Pose::Standing),
        [0.5, 1.975, 1.7775]
    );
    stand.small = true;
    assert_eq!(
        armor_stand_vanilla_dims(&stand, Pose::Standing),
        [0.25, 0.9875, 0.9875]
    );
    stand.scale = 2.0;
    assert_eq!(
        armor_stand_vanilla_dims(&stand, Pose::Standing),
        [0.5, 1.975, 1.975]
    );
    stand.marker = true;
    assert_eq!(
        armor_stand_vanilla_dims(&stand, Pose::Standing),
        [0.0, 0.0, 0.0]
    );
    assert_eq!(
        armor_stand_vanilla_dims(&stand, Pose::Sleeping),
        [0.2, 0.2, 0.2]
    );
    assert_eq!(interaction_vanilla_dims(2.0, 4.0), [2.0, 4.0, 3.4]);
    assert_eq!(interaction_vanilla_dims(-1.0, -2.0), [0.0, 0.0, 0.0]);
    assert_eq!(cloud_vanilla_dims(3.0), [6.0, 0.5, 0.425]);
    let bb = make_bounding_box(horizon_core::geometry::Vec3::new(1.0, 64.0, 2.0), 2.0, 3.0);
    assert_eq!(bb.min_position().components(), [0.0, 64.0, 1.0]);
    assert_eq!(bb.max_position().components(), [2.0, 67.0, 3.0]);
}

fn with_logged_in_client(f: impl FnOnce(&mut crate::game::Game<'_>)) {
    use horizon_protocol::packets::play::{self, Clientbound as C};
    with_game(|game| {
        let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(pipe, "Steve").unwrap();
        game.handle_packet(C::Login(play::Login {
            player_id: 7,
            hardcore: false,
            levels: vec!["minecraft:overworld".into()],
            max_players: 20,
            chunk_radius: 8,
            simulation_distance: 8,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: play::SpawnInfo {
                dimension_type: 0,
                dimension: "minecraft:overworld".into(),
                game_type: 0,
                previous_game_type: None,
                flat: false,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
            online_mode: false,
            enforces_secure_chat: false,
        }))
        .unwrap();
        game.handle_packet(C::PlayerPosition(play::PlayerPosition {
            teleport: 1,
            position: [0.5, 65.0, 0.5],
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: 0,
        }))
        .unwrap();
        f(game);
    });
}

fn add_entity_packet(
    game: &crate::game::Game<'_>,
    id: i32,
    kind: &str,
    position: [f64; 3],
) -> horizon_protocol::packets::play::Clientbound {
    let builtin = &game.remote.as_ref().unwrap().builtin;
    let kind_id = builtin
        .get("minecraft:entity_type")
        .unwrap()
        .id(kind)
        .unwrap();
    horizon_protocol::packets::play::Clientbound::AddEntity(
        horizon_protocol::packets::play::AddEntity {
            id,
            uuid: id as u128,
            kind: kind_id,
            position,
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        },
    )
}

#[test]
#[ignore = "daily"]
fn a_client_copy_is_sized_before_entity_constructing() {
    use horizon_protocol::entity_data::{Value, serializer};
    use horizon_protocol::packets::play::{self, Clientbound as C};

    struct OrderHook {
        events: Arc<Mutex<Vec<&'static str>>>,
        calls: Calls,
    }

    #[mod_api::__subscriptions]
    impl Hooks for OrderHook {
        fn entity_size(&self, _: &dyn Host, event: &mut EntitySizeEvent<'_>) {
            self.events.lock().unwrap().push("entity_size");
            self.calls
                .lock()
                .unwrap()
                .push((event.pose, event.old_size, *event.size));
            event.size[0] *= 2.0;
            event.size[1] *= 2.0;
        }

        fn entity_constructing(
            &self,
            _: mod_api::HostSide<'_>,
            _: &mut mod_api::EntityConstructingEvent,
        ) {
            self.events.lock().unwrap().push("entity_constructing");
        }
    }

    let events = Arc::new(Mutex::new(Vec::new()));
    let calls = Calls::default();
    let mods = vec![mod_api::ModEntry::new(
        "order",
        Box::new(OrderHook {
            events: events.clone(),
            calls: calls.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_logged_in_client(|game| {
            // The login made the player.
            events.lock().unwrap().clear();
            let pkt = add_entity_packet(game, 50, "minecraft:cow", [2.0, 65.0, 2.0]);
            game.handle_packet(pkt).unwrap();
            assert_eq!(
                events.lock().unwrap().as_slice(),
                &["entity_size", "entity_constructing"]
            );
            let cow = game.mobs.iter().find(|m| m.id == 50).unwrap();
            let vanilla = cow.vanilla_dims();
            assert_eq!(cow.width(), vanilla[0] * 2.0);
            assert_eq!(cow.height(), vanilla[1] * 2.0);
            let entity = game.entity(50).unwrap();
            let bb = game.entity_bounding_box(entity).unwrap();
            assert!(((bb[1][1] - bb[0][1]) - f64::from(vanilla[1] * 2.0)).abs() < 1e-6);
            // Re-sending the same standing pose must not ask again.
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 50,
                values: vec![(6, serializer::POSE, Value::Id(0))],
            }))
            .unwrap();
            assert_eq!(calls.lock().unwrap().len(), 1);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_client_copy_is_sized_by_its_synched_pose_not_its_bed() {
    use horizon_protocol::entity_data::{Value, serializer};
    use horizon_protocol::packets::play::{self, Clientbound as C};

    let (calls, mods) = grow_listener();
    mod_platform::testing::with_mods(mods, || {
        with_logged_in_client(|game| {
            let pkt = add_entity_packet(game, 51, "minecraft:villager", [3.0, 65.0, 3.0]);
            game.handle_packet(pkt).unwrap();
            assert_eq!(calls.lock().unwrap().len(), 1);
            // SLEEPING_POS_ID (index 14) moves the villager without changing DATA_POSE.
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 51,
                values: vec![(
                    14,
                    serializer::OPTIONAL_BLOCK_POS,
                    Value::OptPos(Some([3, 65, 3])),
                )],
            }))
            .unwrap();
            assert_eq!(calls.lock().unwrap().len(), 1);
            // DATA_POSE = Sleeping (2) refreshes dimensions and asks again.
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 51,
                values: vec![(6, serializer::POSE, Value::Id(2))],
            }))
            .unwrap();
            let calls = calls.lock().unwrap();
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[1].0, Pose::Sleeping);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_client_copy_takes_a_new_scale_at_its_tick() {
    use horizon_protocol::packets::play::{self, Clientbound as C};

    let (calls, mods) = grow_listener();
    mod_platform::testing::with_mods(mods, || {
        with_logged_in_client(|game| {
            let pkt = add_entity_packet(game, 52, "minecraft:cow", [4.0, 65.0, 4.0]);
            game.handle_packet(pkt).unwrap();
            assert_eq!(calls.lock().unwrap().len(), 1);
            let scale_attr = game
                .motion
                .attributes
                .id("minecraft:scale")
                .unwrap()
                .registry_id();
            for base in [1.5, 2.0] {
                game.handle_packet(C::UpdateAttributes(play::UpdateAttributes {
                    id: 52,
                    values: vec![play::AttributeSnapshot {
                        attribute: scale_attr,
                        base,
                        modifiers: Vec::new(),
                    }],
                }))
                .unwrap();
            }
            // Two scale updates before a tick do not ask immediately.
            assert_eq!(calls.lock().unwrap().len(), 1);
            game.tick_remote_entities(true);
            // Asked once at the tick for the final scale (2.0).
            assert_eq!(calls.lock().unwrap().len(), 2);
            let cow = game.mobs.iter().find(|m| m.id == 52).unwrap();
            let vanilla = cow.vanilla_dims();
            assert_eq!(cow.width(), vanilla[0] * 2.0);
            assert_eq!(cow.height(), vanilla[1] * 2.0);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_floor_shulkers_client_copy_asks_as_its_lid_moves() {
    use horizon_protocol::entity_data::{Value, serializer};
    use horizon_protocol::packets::play::{self, Clientbound as C};

    let (calls, mods) = grow_listener();
    mod_platform::testing::with_mods(mods, || {
        with_logged_in_client(|game| {
            let pkt = add_entity_packet(game, 53, "minecraft:shulker", [5.0, 65.0, 5.0]);
            game.handle_packet(pkt).unwrap();
            assert_eq!(calls.lock().unwrap().len(), 1);
            // Shulker.DATA_PEEK_ID (17) sets the target peek; the lid opens on tick.
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 53,
                values: vec![(17, serializer::BYTE, Value::Byte(100))],
            }))
            .unwrap();
            assert_eq!(calls.lock().unwrap().len(), 1);
            game.tick_remote_entities(true);
            assert!(calls.lock().unwrap().len() >= 2);
            let shulker = game.mobs.iter().find(|m| m.id == 53).unwrap();
            let vanilla = shulker.vanilla_dims();
            assert!(vanilla[1] > 1.0);
            assert_eq!(shulker.height(), vanilla[1] * 2.0);
            let size = shulker.bounds().size();
            assert!((size.x - f64::from(vanilla[0] * 2.0)).abs() < 1e-6);
            assert!((size.y - f64::from(vanilla[1] * 2.0)).abs() < 1e-6);
            assert!((size.z - f64::from(vanilla[0] * 2.0)).abs() < 1e-6);
        });
    });
}

#[test]
#[ignore = "daily"]
fn client_copies_of_other_kinds_ask_and_take_the_answer() {
    use horizon_protocol::entity_data::{Value, serializer};
    use horizon_protocol::packets::play::{self, Clientbound as C};

    let (_, mods) = grow_listener();
    mod_platform::testing::with_mods(mods, || {
        with_logged_in_client(|game| {
            game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
            // Boat
            let boat_pkt = add_entity_packet(game, 60, "minecraft:oak_boat", [2.0, 65.0, 0.0]);
            game.handle_packet(boat_pkt).unwrap();
            let boat = game.boats.iter().find(|b| b.id == 60).unwrap();
            let boat_bb = game.client_boat_bounds(boat);
            assert!((boat_bb.size().x - super::super::boats::WIDTH * 2.0).abs() < 1e-4);
            assert!((boat_bb.size().y - super::super::boats::HEIGHT * 2.0).abs() < 1e-4);

            // Minecart
            let cart_pkt = add_entity_packet(game, 61, "minecraft:minecart", [4.0, 65.0, 0.0]);
            game.handle_packet(cart_pkt).unwrap();
            let cart = game.carts.iter().find(|c| c.id == 61).unwrap();
            let cart_bb = game.client_cart_bounds(cart);
            assert!((cart_bb.size().x - super::super::minecarts::WIDTH * 2.0).abs() < 1e-4);

            // Armor stand: normal, then small via DATA_CLIENT_FLAGS (15)
            let stand_pkt = add_entity_packet(game, 62, "minecraft:armor_stand", [6.0, 65.0, 0.0]);
            game.handle_packet(stand_pkt).unwrap();
            let stand = game.armor_stands.iter().find(|a| a.id == 62).unwrap();
            assert!((game.client_armor_stand_bounds(stand).size().y - 1.975 * 2.0).abs() < 1e-4);
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 62,
                values: vec![(15, serializer::BYTE, Value::Byte(1))],
            }))
            .unwrap();
            let stand = game.armor_stands.iter().find(|a| a.id == 62).unwrap();
            assert!((game.client_armor_stand_bounds(stand).size().y - 0.9875 * 2.0).abs() < 1e-4);

            // Interaction: DATA_WIDTH (8) and DATA_HEIGHT (9)
            let int_pkt = add_entity_packet(game, 63, "minecraft:interaction", [8.0, 65.0, 0.0]);
            game.handle_packet(int_pkt).unwrap();
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 63,
                values: vec![
                    (8, serializer::FLOAT, Value::Float(1.5)),
                    (9, serializer::FLOAT, Value::Float(2.5)),
                ],
            }))
            .unwrap();
            let interaction = game.interactions.get(&63).unwrap();
            let int_bb = game.client_interaction_bounds(63, interaction);
            assert!((int_bb.size().x - 3.0).abs() < 1e-4);
            assert!((int_bb.size().y - 5.0).abs() < 1e-4);
            let entity = game.entity(63).unwrap();
            let api_bb = game.entity_bounding_box(entity).unwrap();
            assert!(((api_bb[1][1] - api_bb[0][1]) - 5.0).abs() < 1e-4);

            for (id, kind) in [
                (65, "minecraft:wind_charge"),
                (66, "minecraft:breeze_wind_charge"),
            ] {
                let packet = add_entity_packet(game, id, kind, [9.0, 65.0, 0.0]);
                game.handle_packet(packet).unwrap();
                let bb = game.client_copy_bounds_for_id(id as u32).unwrap();
                assert_eq!(bb.min_position().y, 65.0 - f64::from(0.15_f32));
                assert_eq!(bb.size().y, 0.625);
            }

            // AreaEffectCloud: DATA_RADIUS (8)
            let cloud_pkt =
                add_entity_packet(game, 64, "minecraft:area_effect_cloud", [10.0, 65.0, 0.0]);
            game.handle_packet(cloud_pkt).unwrap();
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 64,
                values: vec![(8, serializer::FLOAT, Value::Float(2.0))],
            }))
            .unwrap();
            let cloud_bb = game.client_copy_bounds_for_id(64).unwrap();
            assert!((cloud_bb.size().x - 8.0).abs() < 1e-4);
            assert!((cloud_bb.size().y - 1.0).abs() < 1e-4);
        });
    });
}

#[test]
#[ignore = "daily"]
fn every_simulated_entity_family_takes_a_listeners_size() {
    use horizon_client::{
        entities::{ArmorStand, Cushion, ExperienceOrb, ItemEntity, ItemFrame, Painting},
        items::ItemStack,
        projectiles::{Projectile, ProjectileKind},
    };
    use horizon_core::{geometry::Vec3, position::BlockPos, random::EntityRandom};
    use horizon_gameplay::{
        boats::Boat,
        fireworks::Rocket,
        minecarts::{CartKind, Minecart},
        tnt::PrimedTnt,
        trident::ThrownTrident,
    };

    let (calls, mods) = grow_listener();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let mut next_id = 10_000u32;
            let mut alloc = || {
                next_id += 1;
                next_id
            };
            let at = Vec3::new(4.0, 70.0, 4.0);
            let entity_ref = |game: &crate::game::Game<'_>, id: u32| {
                mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), id)
            };
            let assert_box_size = |game: &crate::game::Game<'_>, id: u32, w: f32, h: f32| {
                let [lo, hi] = game.entity_bounding_box(entity_ref(game, id)).unwrap();
                assert!(
                    ((hi[0] - lo[0]) - f64::from(w)).abs() < 1e-6,
                    "id={id} width got {} expected {w}",
                    hi[0] - lo[0]
                );
                assert!(
                    ((hi[1] - lo[1]) - f64::from(h)).abs() < 1e-6,
                    "id={id} height got {} expected {h}",
                    hi[1] - lo[1]
                );
            };

            // 1. Dropped item
            let item_id = alloc();
            game.dropped.push(ItemEntity {
                attachment_lifetime: Default::default(),
                rotation: [0.0, 0.0],
                join: Default::default(),
                section_order: 0,
                health: 5,
                destroyed: false,
                fire_ticks: 0,
                id: item_id,
                stack: ItemStack::new("minecraft:stone", 1),
                thrower: None,
                target: None,
                position: at,
                previous: at,
                velocity: Vec3::ZERO,
                on_ground: true,
                fall_distance: 0.0,
                age: 0,
                pickup_delay: 0,
                bob_offset: 0.0,
                ticks: 0,
                needs_sync: false,
                stuck: Vec3::ZERO,
                was_touching_water: false,
                no_gravity: false,
                vertical_collision: false,
                horizontal_collision: false,
                random: EntityRandom::own(horizon_client::random_source::entity()),
                support: Default::default(),
                size_answer: None,
                last_move: None,
            });
            let item_vanilla = game.dropped.last().unwrap().vanilla_dims();
            game.native_item_sizes();
            assert_box_size(game, item_id, item_vanilla[0] * 2.0, item_vanilla[1] * 2.0);
            // Re-asking with same vanilla size does not re-fire.
            let before = calls.lock().unwrap().len();
            game.native_item_sizes();
            assert_eq!(calls.lock().unwrap().len(), before);

            // 2. Experience orb
            let orb_id = alloc();
            game.orbs.push(ExperienceOrb {
                stuck: horizon_core::geometry::Vec3::ZERO,
                attachment_lifetime: Default::default(),
                rotation: [0.0, 0.0],
                join: Default::default(),
                section_order: 0,
                id: orb_id,
                position: at,
                previous: at,
                velocity: Vec3::ZERO,
                value: 1,
                age: 0,
                on_ground: true,
                count: 1,
                ticks: 0,
                health: 5,
                air: 300,
                no_gravity: false,
                following: None,
                first_tick: false,
                fire_ticks: 0,
                fall_distance: 0.0,
                support: Default::default(),
                size_answer: None,
            });
            let orb_vanilla = game.orbs.last().unwrap().vanilla_dims();
            game.native_orb_sizes();
            assert_box_size(game, orb_id, orb_vanilla[0] * 2.0, orb_vanilla[1] * 2.0);

            // 3. Boat (including picking via boat_hit)
            let boat_id = alloc();
            game.boats.push(Boat::new(boat_id, "oak".into(), at, 0.0));
            let boat_vanilla = game.boats.last().unwrap().vanilla_dims();
            game.native_boat_sizes();
            assert_box_size(game, boat_id, boat_vanilla[0] * 2.0, boat_vanilla[1] * 2.0);

            // 4. Minecart
            let cart_id = alloc();
            game.carts
                .push(Minecart::new(cart_id, CartKind::Rideable, at));
            let cart_vanilla = game.carts.last().unwrap().vanilla_dims();
            game.native_cart_sizes();
            assert_box_size(game, cart_id, cart_vanilla[0] * 2.0, cart_vanilla[1] * 2.0);

            // 5. Projectile (large fireball — also pickable via redirectable_hit)
            let proj_id = alloc();
            let mut proj = Projectile::new(ProjectileKind::LargeFireball { power: 1 }, at, None);
            proj.id = proj_id;
            let proj_vanilla = proj.vanilla_dims();
            game.creatures.projectiles.push(proj);
            game.native_projectile_sizes();
            assert_box_size(game, proj_id, proj_vanilla[0] * 2.0, proj_vanilla[1] * 2.0);

            // 6. Armor stand + reverting when vanilla size changes (`small` toggled)
            let stand_id = alloc();
            game.armor_stands.push(ArmorStand::new(stand_id, at, 0.0));
            let stand_vanilla = game.armor_stands.last().unwrap().vanilla_dims();
            game.native_armor_stand_sizes();
            assert_box_size(
                game,
                stand_id,
                stand_vanilla[0] * 2.0,
                stand_vanilla[1] * 2.0,
            );
            let stand_idx = game.armor_stands.len() - 1;
            game.armor_stands.update(stand_idx, |s| s.small = true);
            let small_vanilla = game.armor_stands[stand_idx].vanilla_dims();
            assert_ne!(small_vanilla, stand_vanilla);
            // Before the next pass, changing vanilla size reverts to the new vanilla box.
            assert_box_size(game, stand_id, small_vanilla[0], small_vanilla[1]);
            // Next pass asks again with the new vanilla size.
            game.native_armor_stand_sizes();
            assert_box_size(
                game,
                stand_id,
                small_vanilla[0] * 2.0,
                small_vanilla[1] * 2.0,
            );

            // 7. Primed TNT
            let tnt_id = alloc();
            let (mut tnt, _) = PrimedTnt::new_with_uuid(tnt_id, at);
            tnt.on_ground = true;
            game.tnts.push(tnt);
            let tnt_vanilla = game.tnts.last().unwrap().vanilla_dims();
            game.native_tnt_sizes();
            assert_box_size(game, tnt_id, tnt_vanilla[0] * 2.0, tnt_vanilla[1] * 2.0);

            // 8. Falling block
            let falling_id = alloc();
            let sand = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sand")
                .unwrap();
            game.falling.push(Box::new(crate::game::FallingBlock {
                random: crate::game::FallingBlock::initial_random().0,
                attachment_lifetime: Default::default(),
                rotation: [0.0, 0.0],
                join: Default::default(),
                id: falling_id,
                state: sand,
                start_pos: BlockPos::new(4, 70, 4),
                position: at,
                previous: at,
                velocity: Vec3::ZERO,
                age: 0,
                no_gravity: false,
                portal: Default::default(),
                drop_item: true,
                fall_distance: 0.0,
                on_ground: false,
                stuck: Vec3::ZERO,
                touched_water: false,
                damage: Default::default(),
                saved: None,
                support: Default::default(),
                size_answer: None,
            }));
            let falling_vanilla = game.falling.last().unwrap().vanilla_dims();
            game.native_falling_sizes();
            assert_box_size(
                game,
                falling_id,
                falling_vanilla[0] * 2.0,
                falling_vanilla[1] * 2.0,
            );

            // 9. Firework rocket
            let rocket_id = alloc();
            game.rockets.push(Rocket::remote(rocket_id, at, Vec3::ZERO));
            let rocket_vanilla = game.rockets.last().unwrap().vanilla_dims();
            game.native_rocket_sizes();
            assert_box_size(
                game,
                rocket_id,
                rocket_vanilla[0] * 2.0,
                rocket_vanilla[1] * 2.0,
            );

            // 10. Thrown trident
            let trident_id = alloc();
            game.tridents
                .push(ThrownTrident::remote(trident_id, at, 0.0, 0.0));
            let trident_vanilla = game.tridents.last().unwrap().vanilla_dims();
            game.native_trident_sizes();
            assert_box_size(
                game,
                trident_id,
                trident_vanilla[0] * 2.0,
                trident_vanilla[1] * 2.0,
            );

            // 11. Painting
            let painting_id = alloc();
            game.paintings.push(Painting {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id: painting_id,
                pos: [4, 70, 4],
                facing: 0,
                variant: "minecraft:kebab".into(),
                width: 1,
                height: 1,
                check_interval: 0,
                size_answer: None,
            });
            let painting_vanilla = game.paintings.last().unwrap().vanilla_dims();
            game.native_painting_sizes();
            assert_box_size(
                game,
                painting_id,
                painting_vanilla[0] * 2.0,
                painting_vanilla[1] * 2.0,
            );

            // 12. Item frame
            let frame_id = alloc();
            game.item_frames.push(ItemFrame {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id: frame_id,
                pos: [5, 70, 4],
                facing: 3,
                glow: false,
                item: None,
                rotation: 0,
                drop_chance: 1.0,
                fixed: false,
                invisible: false,
                check_interval: 0,
                custom_name: None,
                random: EntityRandom::own(horizon_client::random_source::entity()),
                size_answer: None,
            });
            let frame_vanilla = game.item_frames.last().unwrap().vanilla_dims();
            game.native_item_frame_sizes();
            assert_box_size(
                game,
                frame_id,
                frame_vanilla[0] * 2.0,
                frame_vanilla[1] * 2.0,
            );

            // 13. Cushion
            let cushion_id = alloc();
            game.cushions.push(Cushion {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id: cushion_id,
                position: at,
                pos: [4, 70, 4],
                yaw: 0.0,
                color: 0,
                check_interval: 0,
                custom_name: None,
                size_answer: None,
            });
            let cushion_vanilla = game.cushions.last().unwrap().vanilla_dims();
            game.native_cushion_sizes();
            let (lo, hi) = game.cushions.last().unwrap().bounds();
            assert!(((hi[0] - lo[0]) - f64::from(cushion_vanilla[0] * 2.0)).abs() < 1e-6);
            assert!(((hi[1] - lo[1]) - f64::from(cushion_vanilla[1] * 2.0)).abs() < 1e-6);
        });
    });
}
