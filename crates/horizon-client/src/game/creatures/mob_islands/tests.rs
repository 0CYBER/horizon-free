use super::*;

#[test]
fn requested_workers_never_exceed_available_hardware() {
    assert_eq!(capped_lanes(64, Some(3)), 3);
    assert_eq!(capped_lanes(64, Some(1)), 1);
    assert_eq!(capped_lanes(64, None), 1);
    assert_eq!(capped_lanes(2, Some(64)), 2);
    assert_eq!(capped_lanes(0, Some(64)), 1);
    assert_eq!(capped_lanes(64, Some(64)), 8);
}

#[test]
#[ignore = "needs the upstream-parallel-mobs feature and prepared resources"]
fn startup_and_turn_failures_release_lanes_and_preserve_payload() {
    let (sent, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for (at, expected) in [
            (
                FailAt::Spawn,
                "injected spawn failure at the OS-spawn error boundary",
            ),
            (FailAt::Setup, "injected worker setup failure"),
            (FailAt::Turn, "injected mob turn failure"),
        ] {
            let mut resources = None;
            let mut game = super::super::super::native_machines::tests::server_game(&mut resources);
            for x in [0.5, 1.5, 2.5] {
                game.spawn_mob("minecraft:cow", [x, 65.0, 0.5], true, SpawnSite::Plain)
                    .unwrap();
            }
            let mobs: Vec<Mob> = std::mem::take(&mut game.mobs).to_vec();
            let snapshot = mobs.iter().map(|m| m.seen(None, game.items())).collect();
            let base = game.mob_world_base(&[]);
            let players = super::super::super::natural_spawning::NearestPlayers::new(&[]);
            let nearest = super::super::prep::MobsNearest::new(&players, &mobs, false);
            let mut turns = Turns {
                base: &base,
                ticking: &|_, _| true,
                nearest: &nearest,
                single_player: Some(None),
                canceled: &|_| false,
                difficulty: &|_| horizon_client::mobs::spawning::LocalDifficulty::new(2, 0, 0, 0.0),
                cached_difficulty: None,
                doses: None,
            };
            let start = Start {
                events: Vec::new(),
                random: LevelRandom::for_level(horizon_core::random::LegacyRandom::new(7)),
                guests: Vec::new(),
                player: None,
                bindings: Default::default(),
                died: Default::default(),
                ticked: Default::default(),
                targets: vec![None; 3],
            };
            let shared = Shared {
                uuid: None,
                level_id: "minecraft:overworld",
                path_changes: &[],
                guest_ids: &[],
            };
            FAIL_THREADS.with(|f| {
                *f.borrow_mut() = Some(FailThreads {
                    at,
                    started: Arc::new(std::sync::Barrier::new(2)),
                });
            });
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Islands {
                    uuid: None,
                    ticking: &|| Box::new(|_, _| true),
                }
                .run(
                    Plan {
                        groups: vec![vec![0], vec![1], vec![2]],
                    },
                    mobs.clone(),
                    snapshot,
                    start,
                    &mut turns,
                    &shared,
                );
            }));
            FAIL_THREADS.with(|f| *f.borrow_mut() = None);
            let payload = caught.expect_err("injected failure reaches the server caller");
            let text = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
            assert_eq!(
                text,
                Some(expected),
                "the original panic payload reaches the caller"
            );
        }
        sent.send(()).unwrap();
    });
    finished
        .recv_timeout(std::time::Duration::from_secs(120))
        .expect("started workers finish after spawn/setup failure, with no stranded lane");
}

#[test]
#[ignore = "needs the upstream-parallel-mobs feature and prepared resources"]
fn verification_detects_snapshot_and_gaussian_only_differences() {
    use horizon_core::random::RandomSource;
    let mut resources = None;
    let mut game = super::super::super::native_machines::tests::server_game(&mut resources);
    game.spawn_mob("minecraft:cow", [0.5, 65.0, 0.5], true, SpawnSite::Plain)
        .unwrap();
    let mobs = game.mobs.to_vec();
    let snapshot = mobs
        .iter()
        .map(|m| m.seen(None, game.items()))
        .collect::<Vec<_>>();
    let mut random = LevelRandom::for_level(horizon_core::random::LegacyRandom::new(7));
    random.next_gaussian();
    let start = Start {
        events: Vec::new(),
        random,
        guests: Vec::new(),
        player: None,
        bindings: Default::default(),
        died: Default::default(),
        ticked: Default::default(),
        targets: vec![None],
    };
    let serial = Group::new(mobs.clone(), snapshot.clone(), start.clone());
    let mut grouped = Group::new(mobs, snapshot, start);
    assert_eq!(difference(&serial, &grouped), None);
    grouped.snapshot[0].position.x += 1.0;
    assert_eq!(
        difference(&serial, &grouped),
        Some("the snapshot entries differ".into())
    );
    grouped.snapshot[0] = serial.snapshot[0].clone();
    // Consuming the cached Gaussian changes no LCG bits, only the stream's cache.
    grouped.random.next_gaussian();
    assert_eq!(serial.random.state(), grouped.random.state());
    assert_eq!(
        difference(&serial, &grouped),
        Some("the level random differ".into())
    );
}

#[test]
fn extreme_plan_boxes_fall_back_without_overflow_or_visits() {
    let b = Aabb::new(Vec3::new(-1e30, 0.0, -1e30), Vec3::new(1e30, 1.0, 1e30));
    let mut budget = PLAN_BUDGET;
    assert!(Cells::visit(b, &mut budget, |_| panic!("over budget")).is_none());
}

/// A mob with a one-block body at (x, z), reading 34 blocks around it (`MIN_SENSE` + `SLACK`).
fn at(id: u32, x: f64, z: f64) -> Reach {
    let feet = Vec3::new(x, 64.0, z);
    let body = grow(Aabb::new(feet, Vec3::new(x + 1.0, 65.0, z + 1.0)), SLACK);
    Reach {
        at: (x, z),
        ticking: true,
        body,
        sense: grow(body, MIN_SENSE + SLACK),
        village_reads: None,
        claims: None,
        id,
        links: Vec::new(),
        raid: None,
        away: None,
    }
}

/// `count` mobs around (x, z), ids from `first`.
fn herd(first: u32, count: u32, x: f64, z: f64) -> Vec<Reach> {
    (0..count)
        .map(|k| at(first + k, x + f64::from(k % 8), z + f64::from(k / 8)))
        .collect()
}

/// The group holding each mob of the list.
fn group_of(plan: &Plan, n: usize) -> Vec<usize> {
    let mut of = vec![usize::MAX; n];
    for (g, members) in plan.groups.iter().enumerate() {
        for &k in members {
            assert_eq!(of[k], usize::MAX, "mob {k} is in two groups");
            of[k] = g;
        }
    }
    assert!(of.iter().all(|&g| g != usize::MAX), "a mob is in no group");
    of
}

/// Herds far apart, their mobs interleaved in the list: one group each, every group in list
/// order.
#[test]
fn far_herds_go_to_their_own_groups_in_list_order() {
    let (a, b) = (herd(0, 200, 0.0, 0.0), herd(1000, 200, 1000.0, 0.0));
    let list: Vec<Reach> = a.into_iter().zip(b).flat_map(|(a, b)| [a, b]).collect();
    let plan = islands(&list, 2).expect("two herds split");
    let of = group_of(&plan, list.len());
    for (k, r) in list.iter().enumerate() {
        assert_eq!(of[k], of[(r.id >= 1000) as usize], "mob {}", r.id);
    }
    assert_ne!(of[0], of[1]);
    assert!(plan.groups.iter().all(|g| g.is_sorted()));
}

/// A herd whose reads meet another's bodies joins it; a herd out of reach stays apart, and
/// so does one past the reach a mob's move and sense add up to.
#[test]
fn herds_within_reach_share_an_island() {
    let mut list = herd(0, 150, 0.0, 0.0);
    // 30 blocks past the first herd's edge: within its 34 blocks of sense.
    list.extend(herd(1000, 150, 38.0, 0.0));
    list.extend(herd(2000, 150, 500.0, 0.0));
    list.extend(herd(3000, 150, 1000.0, 0.0));
    let plan = islands(&list, 4).expect("three islands");
    let of = group_of(&plan, list.len());
    assert_eq!(of[0], of[150], "within reach");
    assert_ne!(of[0], of[300]);
    assert_ne!(of[300], of[450]);
    assert_eq!(plan.groups.len(), 3);
}

/// Mobs linked by id (a target, a leash, a raid...) share an island at any distance.
#[test]
fn links_join_mobs_at_any_distance() {
    let mut list = herd(0, 150, 0.0, 0.0);
    list.extend(herd(1000, 150, 1000.0, 0.0));
    list.extend(herd(2000, 150, 2000.0, 0.0));
    list.extend(herd(3000, 150, 3000.0, 0.0));
    list[5].links.push(1007);
    list[460].raid = Some(9);
    list[301].raid = Some(9);
    let plan = islands(&list, 4).expect("two islands");
    let of = group_of(&plan, list.len());
    assert_eq!(of[0], of[150], "the link");
    assert_eq!(of[300], of[450], "the raid");
    assert_ne!(of[0], of[300]);
    // An id that isn't in the list joins nothing.
    list[5].links = vec![99_999];
    assert_eq!(islands(&list, 4).expect("three islands").groups.len(), 3);
}

/// A villager's points of interest join the mobs that read the village data near them.
#[test]
fn village_readers_join_the_villagers_they_read() {
    let mut list = herd(0, 150, 0.0, 0.0);
    list.extend(herd(1000, 150, 1000.0, 0.0));
    list.extend(herd(2000, 150, 2000.0, 0.0));
    // A villager of the first herd claims a bed 600 blocks away; a mob of the third herd
    // reads the villages around it.
    let bed = point_box([600, 64, 0]);
    list[3].claims = Some(union_box(grow(list[3].body, POI_CLAIM), bed));
    list[300].village_reads = Some(grow(point_box([600, 64, 0]), 4.0));
    let plan = islands(&list, 3).expect("two islands");
    let of = group_of(&plan, list.len());
    assert_eq!(of[0], of[300]);
    assert_ne!(of[0], of[150]);
}

/// Exercise the actual Mob/Seen-to-reach conversion, not just hand-built planner boxes.
#[test]
#[ignore = "needs the upstream-parallel-mobs feature and prepared resources"]
fn actual_reaches_cover_links_villages_and_bounded_moves() {
    let mut resources = None;
    let mut game = super::super::super::native_machines::tests::server_game(&mut resources);
    game.spawn_mob("minecraft:cow", [0.5, 65.0, 0.5], true, SpawnSite::Plain)
        .unwrap();
    let kind = Arc::clone(&game.mobs[0].kind);
    let mut mobs: Vec<_> = (0..400)
        .map(|i| {
            let x = f64::from(i / 100 * 1000 + i % 8);
            let z = f64::from(i % 100 / 8);
            let key = (x as i32 >> 4, z as i32 >> 4);
            if !game.world.chunks.contains_key(&key) {
                game.world.chunks.insert(
                    key,
                    Arc::new(horizon_client::chunk::Chunk::empty(key.0, key.1)),
                );
            }
            Mob::new(i, Arc::clone(&kind), Vec3::new(x, 65.0, z), 0.0)
        })
        .collect();
    let mut snapshot: Vec<_> = mobs.iter().map(|m| m.seen(None, game.items())).collect();
    // A bell in the first herd's acquisition range, placed before `turns` borrows
    // the world (the claim assertions below read it through `reaches`).
    let bell = game
        .pack
        .assets
        .registry
        .default_state("minecraft:bell")
        .unwrap();
    game.world.set(20, 65, 0, bell).unwrap();
    let base = game.mob_world_base(&[]);
    let players = super::super::super::natural_spawning::NearestPlayers::new(&[]);
    let nearest = super::super::prep::MobsNearest::new(&players, &mobs, false);
    let turns = Turns {
        base: &base,
        ticking: &|_, _| true,
        nearest: &nearest,
        single_player: Some(None),
        canceled: &|_| false,
        difficulty: &|_| horizon_client::mobs::spawning::LocalDifficulty::new(2, 0, 0, 0.0),
        cached_difficulty: None,
        doses: None,
    };
    // The host player stands in the third herd.
    let owners = [([0, 0, 0, 7], Vec3::new(2003.5, 65.0, 3.5))];
    let plan = |mobs: &[Mob], snapshot: &[Seen]| {
        islands(&reaches(mobs, snapshot, &turns, &owners).unwrap(), 4).unwrap()
    };
    assert_eq!(plan(&mobs, &snapshot).groups.len(), 4);
    // A villager holding no point of interest, with no POI block within acquisition
    // range, claims nothing (#15519: herds of villagers ticked serially on the whole
    // acquisition box alone); the bell above at (20, 65, 0) is one a villager of the
    // first herd could claim this tick:
    snapshot[300].species = Species::Villager;
    let r = &reaches(&mobs, &snapshot, &turns, &owners).unwrap()[300];
    assert!(r.claims.is_none(), "nothing held, no POI block to claim");
    snapshot[300].species = Species::Cow;
    snapshot[0].species = Species::Villager;
    let r = &reaches(&mobs, &snapshot, &turns, &owners).unwrap()[0];
    let claimed = r.claims.expect("the bell in range is claimable");
    assert!(
        claimed.min(Axis::X) <= 20.0 && claimed.max(Axis::X) >= 21.0,
        "the bell at 20 is among its claims: {claimed:?}"
    );
    // Boxes extending past the world's Y limits must clamp rather than panic or drop POIs.
    assert!(
        horizon_client::mobs::villager_brain::pois_in_block_box(
            turns.base,
            [0, -200, -10],
            [40, 400, 10],
        )
        .contains(&[20, 65, 0]),
        "out-of-world Y bounds clamp to the world and still find the bell"
    );
    assert!(
        horizon_client::mobs::villager_brain::pois_in_block_box(
            turns.base,
            [0, 400, -10],
            [40, 500, 10],
        )
        .is_empty(),
        "boxes wholly outside the world's Y limits return no POIs"
    );
    snapshot[0].species = Species::Cow;
    assert_eq!(plan(&mobs, &snapshot).groups.len(), 4);
    for relation in 0..8 {
        let mut linked = snapshot.clone();
        match relation {
            0 => linked[0].target = Some(Who::Mob(100)),
            1 => linked[0].hurt_by = Some((Who::Mob(100), 1)),
            2 => linked[0].leash = Some(leash::Holder::Mob(100)),
            3 => linked[0].vehicle = Some(100),
            4 => linked[0].caravan = 101,
            5 => linked[0].school.0 = Some(100),
            6 => mobs[0].extra.mount = Some(100),
            _ => mobs[0].extra.rider = Some(100),
        }
        let of = group_of(&plan(&mobs, &linked), mobs.len());
        assert_eq!(of[0], of[100], "relation {relation}");
        assert_ne!(of[0], of[200]);
        mobs[0].extra.mount = None;
        mobs[0].extra.rider = None;
    }
    horizon_client::mobs::raider::state_mut(&mut mobs[0]).raid_id = Some(7);
    horizon_client::mobs::raider::state_mut(&mut mobs[100]).raid_id = Some(7);
    let of = group_of(&plan(&mobs, &snapshot), mobs.len());
    assert_eq!(of[0], of[100], "one raid cannot split");
    horizon_client::mobs::raider::state_mut(&mut mobs[0]).raid_id = None;
    horizon_client::mobs::raider::state_mut(&mut mobs[100]).raid_id = None;
    snapshot[0].species = Species::Villager;
    snapshot[0].bed = Some([2000, 65, 0]);
    snapshot[200].species = Species::IronGolem;
    let of = group_of(&plan(&mobs, &snapshot), mobs.len());
    assert_eq!(of[0], of[200], "a remote bed reaches its village reader");
    assert_ne!(of[0], of[100]);
    snapshot[0].species = Species::Cow;
    snapshot[0].bed = None;
    snapshot[200].species = Species::Cow;
    assert_eq!(plan(&mobs, &snapshot).groups.len(), 4);
    let unchanged = mobs[0].clone();
    // A wither's side head keeps its target by id (`wither::target_pos`).
    snapshot[0].species = Species::Wither;
    mobs[0].extra.ints[1] = 100;
    let of = group_of(&plan(&mobs, &snapshot), mobs.len());
    assert_eq!(of[0], of[100], "a wither's head target");
    assert_ne!(of[0], of[200]);
    mobs[0] = unchanged.clone();
    // A warden's suspect, kept in its anger.
    snapshot[0].species = Species::Warden;
    let mut warden = horizon_client::mobs::warden::Warden::default();
    warden.anger.increase(Who::Mob(300), 80);
    mobs[0].extra.warden = Some(Box::new(warden));
    let of = group_of(&plan(&mobs, &snapshot), mobs.len());
    assert_eq!(of[0], of[300], "a warden's suspect");
    assert_ne!(of[0], of[100]);
    snapshot[0].species = Species::Cow;
    mobs[0] = unchanged.clone();
    // A pet joins the mobs near its owner, and only those; another player's pet nothing.
    mobs[0].extra.owner = Some([0, 0, 0, 7]);
    let of = group_of(&plan(&mobs, &snapshot), mobs.len());
    assert_eq!(of[0], of[200], "the pet's owner stands in the third herd");
    assert_ne!(of[0], of[100]);
    assert_ne!(of[0], of[300]);
    mobs[0].extra.owner = Some([0, 0, 0, 8]);
    assert_eq!(plan(&mobs, &snapshot).groups.len(), 4, "no such owner here");
    mobs[0] = unchanged.clone();
    // Chorus fruit: half its 16-block diameter around the mob, and down to the world's floor.
    mobs[0]
        .extra
        .set_main_hand(Some("minecraft:chorus_fruit".into()));
    let r = &reaches(&mobs, &snapshot, &turns, &owners).unwrap()[0];
    let plain = &reaches(
        std::slice::from_ref(&unchanged),
        &snapshot[..1],
        &turns,
        &owners,
    )
    .unwrap()[0];
    assert!((r.body.max(Axis::X) - plain.body.max(Axis::X) - 9.0).abs() < 1e-9);
    assert!(r.body.min(Axis::Y) < -1e9);
    assert_eq!(plan(&mobs, &snapshot).groups.len(), 4, "its own herd only");
    mobs[0] = unchanged.clone();
    // Changed locomotion grows the reach by its bound, even from rest and with NoAI: a
    // Speed II effect by a few blocks, a speed of 128 to the next herd, not the one after.
    mobs[0]
        .extra
        .effects
        .push(horizon_client::mobs::StoredEffect::new(
            "minecraft:speed",
            100,
            1,
        ));
    let speedy = reaches(&mobs, &snapshot, &turns, &owners).unwrap()[0].body;
    let grown = speedy.max(Axis::X) - plain.body.max(Axis::X);
    assert!(grown > 1.0 && grown < 10.0, "{grown}");
    assert_eq!(plan(&mobs, &snapshot).groups.len(), 4);
    mobs[0] = unchanged.clone();
    for attr in [
        horizon_client::mobs::finalize::Attr::MovementSpeed,
        horizon_client::mobs::finalize::Attr::FlyingSpeed,
    ] {
        horizon_client::mobs::finalize::set_base(&mut mobs[0], attr, 128.0);
        mobs[0].no_ai = true;
        let of = group_of(&plan(&mobs, &snapshot), mobs.len());
        assert_eq!(of[0], of[100], "{attr:?}");
        assert_ne!(of[0], of[200], "{attr:?}");
        mobs[0] = unchanged.clone();
    }
    let bad = |mobs: &[Mob], snapshot: &[Seen]| {
        let bad = reaches_why(mobs, snapshot, &turns, &owners).err().unwrap();
        (bad.verdict, bad.mob.map(|m| m.0))
    };
    mobs[0].velocity.x = f64::NAN;
    assert_eq!(
        bad(&mobs, &snapshot),
        (Verdict::UnboundedState, Some(snapshot[0].id))
    );
    mobs[0] = unchanged;
    mobs[0].position.y = f64::NAN;
    assert_eq!(
        bad(&mobs, &snapshot),
        (Verdict::UnboundedState, Some(snapshot[0].id))
    );
    assert_eq!(
        bad(&mobs, &snapshot[..399]),
        (Verdict::UnboundedLists, None)
    );
}

/// A later id is visible frozen without waiting; an earlier id waits for its publication,
/// and a lane that unwinds without publishing releases the lookup instead of hanging it.
#[test]
#[ignore = "needs the upstream-parallel-mobs feature and prepared resources"]
fn foreign_lookup_observes_serial_visibility_and_unwind() {
    let mut resources = None;
    let mut game = super::super::super::native_machines::tests::server_game(&mut resources);
    game.spawn_mob("minecraft:cow", [0.5, 65.0, 0.5], true, SpawnSite::Plain)
        .unwrap();
    let template = game.mobs[0].seen(None, game.items());
    let (sent, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let draws = OrderedDraws::new(&horizon_core::random::LegacyRandom::new(7), 2);
        let mut frozen = vec![template.clone(), template];
        frozen[0].id = 10;
        frozen[1].id = 11;
        let board = Board {
            index: [(10, 0), (11, 1)].into_iter().collect(),
            frozen,
            published: vec![OnceLock::new(), OnceLock::new()],
            lane_of: vec![0, 1],
            lanes: 2,
            draws,
        };
        let foreign = Foreign {
            board: &board,
            reader: Cell::new(0),
        };
        assert_eq!(foreign.seen(11).unwrap().position, board.frozen[1].position);
        assert!(foreign.seen(999).is_none());
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut random = board.draws.lane(0);
                let _done = random.lane_done();
                random.begin_item(0);
                let publisher = Foreign {
                    board: &board,
                    reader: Cell::new(0),
                };
                let mut moved = board.frozen[0].clone();
                moved.position.x = 42.0;
                publisher.publish(0, &moved);
            });
            let later = Foreign {
                board: &board,
                reader: Cell::new(1),
            };
            assert_eq!(later.seen(10).unwrap().position.x, 42.0);
        });
        let missing = Board {
            published: vec![OnceLock::new(), OnceLock::new()],
            draws: OrderedDraws::new(&horizon_core::random::LegacyRandom::new(7), 2),
            ..board
        };
        std::thread::scope(|s| {
            let earlier = s.spawn(|| {
                let random = missing.draws.lane(0);
                let _done = random.lane_done();
                panic!("turn failed before publication");
            });
            let later = Foreign {
                board: &missing,
                reader: Cell::new(1),
            };
            assert!(later.seen(10).is_none());
            assert!(earlier.join().is_err());
        });
        let _ = sent.send(());
    });
    finished
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("foreign wait released");
}

#[test]
#[ignore = "needs the upstream-parallel-mobs feature and prepared resources"]
fn moved_riders_use_loaded_and_ticking_state_at_their_turn() {
    let mut resources = None;
    let mut game = super::super::super::native_machines::tests::server_game(&mut resources);
    game.spawn_mob("minecraft:cow", [0.5, 65.0, 0.5], true, SpawnSite::Plain)
        .unwrap();
    let kind = Arc::clone(&game.mobs[0].kind);
    game.world.chunks.insert(
        (62, 0),
        Arc::new(horizon_client::chunk::Chunk::empty(62, 0)),
    );
    let mut mobs: Vec<_> = [1.5, 0.5, 1001.5, 1001.5]
        .into_iter()
        .enumerate()
        .map(|(i, x)| {
            let mut m = Mob::new(
                i as u32 + 10,
                Arc::clone(&kind),
                Vec3::new(x, 65.0, 0.5),
                0.0,
            );
            m.no_ai = true;
            m.persistent = true;
            m
        })
        .collect();
    horizon_client::mobs::riders::link_slots(&mut mobs, 11, 10);
    horizon_client::mobs::riders::link_slots(&mut mobs, 13, 12);
    let snapshot: Vec<_> = mobs.iter().map(|m| m.seen(None, game.items())).collect();
    // A passenger is repositioned after the initial snapshot: one enters the ticking area,
    // another leaves the loaded area. The turn must not reuse those initial roles.
    mobs[1].position.x = 1.5;
    mobs[3].position.x = 1024.5;
    let base = game.mob_world_base(&[]);
    let players = super::super::super::natural_spawning::NearestPlayers::new(&[]);
    let nearest = super::super::prep::MobsNearest::new(&players, &mobs, false);
    let ticking = |x: i32, _: i32| x.rem_euclid(1000) >= 1;
    let mut turns = Turns {
        base: &base,
        ticking: &ticking,
        nearest: &nearest,
        single_player: Some(None),
        canceled: &|_| false,
        difficulty: &|_| horizon_client::mobs::spawning::LocalDifficulty::new(2, 0, 0, 0.0),
        cached_difficulty: None,
        doses: None,
    };
    let start = Start {
        events: Vec::new(),
        random: LevelRandom::for_level(horizon_core::random::LegacyRandom::new(7)),
        guests: Vec::new(),
        player: None,
        bindings: Default::default(),
        died: Default::default(),
        ticked: Default::default(),
        targets: vec![None; 4],
    };
    let shared = Shared {
        uuid: None,
        level_id: "minecraft:overworld",
        path_changes: &[],
        guest_ids: &[],
    };
    let mut serial = Group::new(mobs.clone(), snapshot.clone(), start.clone());
    serial.run(&mut turns, &shared, None);
    turns.cached_difficulty = None;
    let grouped = Islands {
        uuid: None,
        ticking: &|| Box::new(ticking),
    }
    .run(
        Plan {
            groups: vec![vec![0, 1], vec![2, 3]],
        },
        mobs,
        snapshot,
        start,
        &mut turns,
        &shared,
    );
    let expected: FxHashSet<_> = [10, 11, 12].into_iter().collect();
    assert_eq!(serial.ticked, expected);
    assert_eq!(grouped.ticked, expected);
    assert_eq!(difference(&serial, &grouped), None);
}

/// The loop stays serial with too few ticking mobs, one island holding most of them, or one
/// lane; resting mobs weigh nothing.
#[test]
fn small_or_lopsided_loops_run_serially() {
    let mut list = herd(0, 100, 0.0, 0.0);
    list.extend(herd(1000, 100, 1000.0, 0.0));
    assert!(islands(&list, 2).is_none(), "200 ticking mobs");
    list.extend(herd(2000, 100, 2000.0, 0.0));
    assert!(islands(&list, 2).is_some());
    assert!(islands(&list, 1).is_none(), "one lane");
    let mut lopsided = herd(0, 400, 0.0, 0.0);
    lopsided.extend(herd(1000, 100, 1000.0, 0.0));
    assert!(islands(&lopsided, 2).is_none(), "one island holds 4 in 5");
    // The small herd's resting mobs leave the big one 400 of 400 ticking mobs.
    let mut resting = herd(0, 300, 0.0, 0.0);
    resting.extend(herd(1000, 300, 1000.0, 0.0).into_iter().map(|r| Reach {
        ticking: false,
        ..r
    }));
    assert!(islands(&resting, 2).is_none());
}

/// A serial tick says why: the verdict the `mob_islands.ticks` counter is labelled with, and
/// what the plan found (how many tick, how many islands, the largest) when it got that far.
#[test]
fn a_serial_tick_names_its_rule() {
    let why = |list: &[Reach], lanes| {
        let mut census = Census::default();
        let verdict = islands_why(list, lanes, &mut census).err();
        (verdict, (census.ticking, census.islands, census.largest))
    };
    let mut few = herd(0, 100, 0.0, 0.0);
    few.extend(herd(1000, 100, 1000.0, 0.0));
    assert_eq!(why(&few, 2), (Some(Verdict::FewTicking), (200, 0, 0)));
    let mut three = few.clone();
    three.extend(herd(2000, 100, 2000.0, 0.0));
    assert_eq!(why(&three, 1), (Some(Verdict::OneLane), (300, 0, 0)));
    assert_eq!(why(&three, 2), (None, (300, 3, 100)));
    let mut lopsided = herd(0, 400, 0.0, 0.0);
    lopsided.extend(herd(1000, 100, 1000.0, 0.0));
    assert_eq!(why(&lopsided, 2), (Some(Verdict::OneIsland), (500, 2, 400)));
}

fn separated_herds_game<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> Game<'a> {
    let mut game = super::super::super::native_machines::tests::server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    let feet = Vec3::new(104.5, 65.0, 8.5);
    game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, feet).unwrap());
    for x in -3..=16 {
        for z in -3..=3 {
            let chunk = horizon_client::chunk::Chunk::empty(x, z);
            game.world.chunks.insert((x, z), Arc::new(chunk));
        }
    }
    game.update_chunk_tickets();
    let stone = game.pack.assets.registry.default_state("minecraft:stone");
    let kinds = [
        "pig",
        "cow",
        "sheep",
        "chicken",
        "wolf",
        "rabbit",
        "goat",
        "frog",
        "armadillo",
        "camel",
    ];
    for herd in 0..3 {
        let x0 = 96 * herd;
        for x in x0..x0 + 20 {
            for z in 0..20 {
                game.world.set(x, 64, z, stone.unwrap()).unwrap();
            }
        }
        // Packed 0.6 blocks apart: they push each other.
        for k in 0..110 {
            let x = f64::from(x0 + 2) + f64::from(k % 10) * 0.6;
            let z = 2.0 + f64::from(k / 10) * 0.6;
            let kind = kinds[k as usize % kinds.len()];
            assert!(game.run_command(&format!("summon {kind} {x:.2} 66 {z:.2}")));
        }
    }
    game
}

/// Mob ticks in islands on several threads leave every mob, the level random and the death
/// marks as the serial loop does: three herds of animals far apart, packed so they push each
/// other, some with brains that draw from the level random (no villagers: their village reads
/// reach the next herd).
#[test]
#[ignore = "needs the upstream-parallel-mobs feature and prepared resources"]
fn islands_tick_their_mobs_as_one_thread_does() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            LANES.with(|l| l.set(None));
            VERIFY.with(|v| v.set(false));
        }
    }
    let _reset = Reset;
    let mut resources = None;
    let mut game = separated_herds_game(&mut resources);
    let (mobs, random, died) = (
        game.mobs.clone(),
        game.world.random.clone(),
        game.died.clone(),
    );
    let mut runs = Vec::new();
    let mut seeds = None;
    for lanes in [1, 3] {
        (game.mobs, game.world.random, game.died) = (mobs.clone(), random.clone(), died.clone());
        LANES.with(|l| l.set(Some(lanes)));
        RAN.with(|r| r.set(0));
        let tick = || {
            for _ in 0..20 {
                game.tick_creature_entities().unwrap();
            }
        };
        if lanes == 1 {
            seeds = Some(horizon_client::random_source::record_seeds(tick).1);
        } else {
            let seeds = seeds.as_ref().unwrap();
            horizon_client::random_source::replay_seeds(Arc::clone(seeds), tick);
            assert!(seeds.complete(), "the same new RNGs were created");
        }
        // `section_seq`'s counter runs on across the runs (see `difference`).
        let left: Vec<String> = game
            .mobs
            .iter()
            .map(|m| {
                let mut m = m.clone();
                m.extra.section_seq = 0;
                format!("{m:?}")
            })
            .collect();
        let mut died: Vec<u32> = game.died.iter().copied().collect();
        died.sort_unstable();
        runs.push((
            left,
            format!("{:?}", game.world.random),
            died,
            RAN.with(Cell::get),
        ));
    }
    assert_eq!(runs[0].3, 0, "one lane runs serially");
    let available = capped_lanes(
        3,
        std::thread::available_parallelism().ok().map(usize::from),
    );
    let grouped = if available > 1 { available } else { 0 };
    assert_eq!(
        runs[1].3, grouped,
        "the islands ran on available hardware, or fell back to serial"
    );
    assert_eq!(runs[0].0.len(), 330);
    assert!(
        runs[0]
            .0
            .iter()
            .zip(&mobs)
            .any(|(a, b)| *a != format!("{b:?}"))
    );
    for (a, b) in runs[0].0.iter().zip(&runs[1].0) {
        assert_eq!(a, b);
    }
    assert_eq!(runs[0].1, runs[1].1, "the level random");
    assert_eq!(runs[0].2, runs[1].2, "the death marks");
    (game.mobs, game.world.random, game.died) = (mobs, random, died);
    VERIFY.with(|v| v.set(true));
    CHECK.with(|c| c.set((0, 0)));
    for _ in 0..20 {
        game.tick_creature_entities().unwrap();
    }
    assert_eq!(
        CHECK.with(Cell::get),
        (if grouped > 1 { 20 } else { 0 }, 0),
        "verify checked every grouped tick, or the hardware cap kept it serial"
    );
}

/// A lingering cloud doses each mob at its place in the join order with the islands on, as
/// with one thread (#12183): a cloud that joined between two pigs doses the first after its
/// turn and the second before it, and one that joined after every mob doses after them all.
/// Expected: the 26.3 server's values (`potions/cloud_dose_order_tests.rs`). The first cloud's
/// dose tick runs serially, so verify checks every other tick and not that one.
#[test]
#[ignore = "needs the upstream-parallel-mobs feature and prepared resources"]
fn cloud_doses_keep_the_join_order_on_islands() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            LANES.with(|l| l.set(None));
            VERIFY.with(|v| v.set(false));
        }
    }
    let _reset = Reset;
    fn pig(game: &mut Game<'_>, n: i32, (x, z): (f64, f64)) {
        let summon = format!("summon pig {x} 65 {z} {{UUID:[I;0,12183,0,{n}],NoAI:1b,Silent:1b}}");
        assert!(game.run_command(&summon), "{summon}");
    }
    fn cloud(game: &mut Game<'_>, (x, z): (f64, f64)) {
        let summon = format!(
            "summon area_effect_cloud {x} 65 {z} {{Radius:1.5f,WaitTime:0,Duration:200,\
                 potion_contents:{{custom_effects:[{{id:\"minecraft:speed\",duration:100}},\
                 {{id:\"minecraft:instant_damage\"}}]}}}}"
        );
        assert!(game.run_command(&summon), "{summon}");
    }
    // Pig `n`: its Speed ticks left, hurt timer and health.
    fn values(game: &Game<'_>, n: i32) -> (i32, i32, f32) {
        let m = game
            .mobs
            .iter()
            .find(|m| game.persist.uuid_of(m.id) == Some([0, 12183, 0, n]))
            .expect("the pig is there");
        let speed = m.extra.effects.iter().find(|e| e.id == "minecraft:speed");
        (speed.map_or(0, |e| e.duration), m.hurt_time, m.health)
    }
    let mut runs = Vec::new();
    for lanes in [1, 3] {
        let mut resources = None;
        let mut game = separated_herds_game(&mut resources);
        // Beside the first herd: pig 1, a cloud, then pig 2; pig 3 under the cloud that
        // joins a tick later, after every mob.
        pig(&mut game, 1, (15.5, 15.5));
        cloud(&mut game, (15.5, 15.5));
        pig(&mut game, 2, (15.5, 15.5));
        pig(&mut game, 3, (15.5, 2.5));
        LANES.with(|l| l.set(Some(lanes)));
        VERIFY.with(|v| v.set(lanes > 1));
        CHECK.with(|c| c.set((0, 0)));
        let (mut ran, mut doses) = (Vec::new(), Vec::new());
        for tick in 1..=6 {
            if tick == 2 {
                cloud(&mut game, (15.5, 2.5));
            }
            RAN.with(|r| r.set(0));
            game.tick_potion_clouds();
            game.tick_creature_entities().unwrap();
            ran.push(RAN.with(Cell::get));
            // The first cloud's dose tick (its fifth), then the second's.
            match tick {
                5 => doses.extend([values(&game, 1), values(&game, 2)]),
                6 => doses.push(values(&game, 3)),
                _ => {}
            }
        }
        runs.push((doses, ran, CHECK.with(Cell::get)));
    }
    // Before its cloud: Speed 100 and hurt timer 10; after it: 99 and 9.
    let want = vec![(100, 10, 7.0), (99, 9, 7.0), (100, 10, 7.0)];
    assert_eq!(runs[0], (want.clone(), vec![0; 6], (0, 0)), "one lane");
    assert_eq!(runs[1].0, want, "three lanes");
    let groups = groups_for(3);
    assert_eq!(runs[1].1[0], groups, "the islands ran before any dose");
    assert_eq!(runs[1].1[5], groups, "and with the doses after every mob");
    let grouped = runs[1].1.iter().filter(|&&g| g > 1).count();
    assert_eq!(runs[1].2, (grouped, 0), "verify checked the grouped ticks");
    assert!(
        grouped == 0 || runs[1].1[4] == 0,
        "the doses between turns ran serially"
    );
}

/// The groups a plan of `islands` islands runs in on three requested lanes, on this machine.
fn groups_for(islands: usize) -> usize {
    let lanes = capped_lanes(
        3,
        std::thread::available_parallelism().ok().map(usize::from),
    );
    if lanes > 1 { islands.min(lanes) } else { 0 }
}

/// Ticks `game`'s mobs `ticks` times serially and then on three lanes from the same start,
/// once plain and once under verify. Each grouped run leaves the mobs, the level random and
/// the death marks as its serial run does and creates the same RNGs, and verify finds no
/// difference. Each grouped run replays its own serial run's seeds: the process-wide counter
/// moves on between runs. `each` runs before every tick, as a goal would. Returns the groups
/// the first grouped tick ran in; `game` is left as the last run left it.
fn grouped_as_serial<'a>(
    game: &mut Game<'a>,
    ticks: usize,
    what: &str,
    each: fn(&mut Game<'a>),
) -> usize {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            LANES.with(|l| l.set(None));
            VERIFY.with(|v| v.set(false));
        }
    }
    let _reset = Reset;
    let (mobs, random, died) = (
        game.mobs.clone(),
        game.world.random.clone(),
        game.died.clone(),
    );
    let mut first = None;
    for verify in [false, true] {
        let mut expected = None;
        let mut seeds = None;
        for requested in [1, 3] {
            (game.mobs, game.world.random, game.died) =
                (mobs.clone(), random.clone(), died.clone());
            LANES.with(|l| l.set(Some(requested)));
            VERIFY.with(|v| v.set(verify && requested > 1));
            CHECK.with(|c| c.set((0, 0)));
            let mut ran = Vec::new();
            let tick = || {
                for _ in 0..ticks {
                    each(game);
                    RAN.with(|r| r.set(0));
                    game.tick_creature_entities().unwrap();
                    ran.push(RAN.with(Cell::get));
                }
            };
            if requested == 1 {
                seeds = Some(horizon_client::random_source::record_seeds(tick).1);
                assert!(
                    ran.iter().all(|&g| g == 0),
                    "{what}: one lane runs serially"
                );
            } else {
                let seeds = seeds.take().unwrap();
                horizon_client::random_source::replay_seeds(Arc::clone(&seeds), tick);
                assert!(seeds.complete(), "{what}: the same new RNGs were created");
                first.get_or_insert(ran[0]);
                let grouped = ran.iter().filter(|&&g| g > 1).count();
                let checked = if verify { grouped } else { 0 };
                assert_eq!(CHECK.with(Cell::get), (checked, 0), "{what}: verify");
            }
            let left: Vec<String> = game
                .mobs
                .iter()
                .map(|m| format!("{:?}", without_counters(m)))
                .collect();
            let mut died: Vec<u32> = game.died.iter().copied().collect();
            died.sort_unstable();
            let result = (left, format!("{:?}", game.world.random), died);
            match &expected {
                Some(expected) => assert_eq!(&result, expected, "{what}: grouped as serial"),
                None => expected = Some(result),
            }
        }
    }
    first.unwrap()
}

/// A pet teleports to its owner (`FollowOwnerGoal`) from one herd into another: the plan joins
/// it with the herd around its owner, and the herd far from both still ticks in a group of its
/// own.
#[test]
#[ignore = "needs the upstream-parallel-mobs feature and prepared resources"]
fn a_pet_teleports_to_its_owner_while_a_far_herd_ticks_apart() {
    let mut resources = None;
    let mut game = separated_herds_game(&mut resources);
    // Keep the neighbors in place while pets cross the 96-block gap.
    for m in &mut game.mobs {
        m.no_ai = true;
    }
    let herds = game.mobs.clone();
    for species in ["wolf", "cat", "parrot"] {
        game.mobs = herds.clone();
        game.spawn_mob(
            &format!("minecraft:{species}"),
            [2.5, 65.0, 2.5],
            true,
            SpawnSite::Plain,
        )
        .unwrap();
        let mut pet = game.mobs.pop().unwrap();
        horizon_client::mobs::tame::set_tame(&mut pet, true);
        pet.extra.owner = Some(game.level.player_uuid.unwrap_or_default());
        pet.random =
            horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(7));
        // Its destination neighbors come later, so they must see its moved snapshot.
        game.mobs.insert(0, pet);
        // The pet's herd and its owner's herd, and the third one.
        let groups = grouped_as_serial(&mut game, 20, species, |_| {});
        assert_eq!(groups, groups_for(2), "{species}");
        let pet = &game.mobs[0];
        assert!(
            pet.position.x > 96.0 && pet.position.x < 112.0,
            "{species} really teleported from the origin herd: {:?}",
            pet.position
        );
    }
}

/// With the villagers on their own random (`parallel::villagers_own_random`), villagers in one
/// herd tick in groups beside the other herds and leave the mobs and the level random as the
/// serial loop does, since the serial loop draws the same way while the switch is on.
#[test]
#[ignore = "needs the upstream-parallel-mobs feature and prepared resources"]
fn villagers_on_their_own_random_tick_in_groups_as_serial() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            horizon_client::parallel::OWN_RANDOM_TEST
                .store(false, std::sync::atomic::Ordering::Relaxed);
        }
    }
    let _reset = Reset;
    horizon_client::parallel::OWN_RANDOM_TEST.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut resources = None;
    let mut game = separated_herds_game(&mut resources);
    for k in 0..12 {
        let x = 4.0 + f64::from(k % 6) * 2.0;
        let z = 14.0 + f64::from(k / 6) * 2.0;
        assert!(game.run_command(&format!("summon villager {x:.1} 66 {z:.1}")));
    }
    let groups = grouped_as_serial(&mut game, 30, "villagers", |_| {});
    assert_eq!(groups, groups_for(3));
}

/// The level random after three ticks of the herds with four cod among them, each leading a
/// school of `followers` (a leader rolls one in 200 on the level's stream every tick,
/// `aquatic::school_tick`).
fn level_random_after_ticks(own: bool, followers: i32) -> String {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            super::super::mob_group::OWN_RANDOM.with(|o| o.set(false));
        }
    }
    let _reset = Reset;
    super::super::mob_group::OWN_RANDOM.with(|o| o.set(own));
    let mut resources = None;
    let mut game = separated_herds_game(&mut resources);
    for k in 0..4 {
        let x = 100.0 + f64::from(k) * 2.0;
        assert!(game.run_command(&format!("summon cod {x:.1} 66 14.0")));
        let cod = game.mobs.last_mut().unwrap();
        assert_eq!(cod.kind.id, "minecraft:cod");
        cod.extra.followers = followers;
        cod.persistent = true;
    }
    // A mob's first tick does not run its step.
    for _ in 0..3 {
        game.tick_creature_entities().unwrap();
    }
    format!("{:?}", game.world.random)
}

/// With the mobs on their own random (`parallel::mobs_own_random`), a turn takes nothing from
/// the level's stream, so no lane waits for it: the school leaders' rolls, which move the
/// level random otherwise, leave it where a tick without them does.
#[test]
#[ignore = "needs the upstream-parallel-mobs feature and prepared resources"]
fn mobs_on_their_own_random_leave_the_level_stream_alone() {
    assert_ne!(
        level_random_after_ticks(false, 3),
        level_random_after_ticks(false, 0),
        "a school leader draws from the level random"
    );
    assert_eq!(
        level_random_after_ticks(true, 3),
        level_random_after_ticks(true, 0)
    );
}

/// The raiders of one raid order their hurts across it (`raids.rs`): one in each of two herds
/// joins them, and the herd between ticks in a group of its own.
#[test]
#[ignore = "needs the upstream-parallel-mobs feature and prepared resources"]
fn a_raid_shares_one_group_beside_a_herd() {
    let mut resources = None;
    let mut game = separated_herds_game(&mut resources);
    for x in [2.5, 194.5] {
        game.spawn_mob("minecraft:pillager", [x, 66.0, 2.5], true, SpawnSite::Plain)
            .unwrap();
        let raider = game.mobs.len() - 1;
        let state = horizon_client::mobs::raider::state_mut(&mut game.mobs[raider]);
        state.raid_id = Some(42);
        state.active_raid = true;
    }
    let groups = grouped_as_serial(&mut game, 20, "raid", |_| {});
    assert_eq!(groups, groups_for(2));
}

/// A fox that finishes a chorus fruit teleports to the first ground below a point within the
/// item's diameter, a fall of any length: 85 blocks above one herd, it joins that herd's
/// island, and the two others tick apart.
#[test]
#[ignore = "needs the upstream-parallel-mobs feature and prepared resources"]
fn a_fox_eating_chorus_fruit_joins_the_herd_below() {
    let mut resources = None;
    let mut game = separated_herds_game(&mut resources);
    for m in &mut game.mobs {
        m.no_ai = true;
    }
    // The fox waits 85 blocks above the second herd, far outside every read of it, and
    // finishes its fruit this tick (`TICKS_SINCE_EATEN` is 600; the tick makes it 601).
    game.spawn_mob("minecraft:fox", [2.5, 65.0, 2.5], true, SpawnSite::Plain)
        .unwrap();
    let mut fox = game.mobs.pop().unwrap();
    // It stands on a one-block pillar, so `travel` keeps it on the ground until it eats.
    let pillar = game.pack.assets.registry.default_state("minecraft:stone");
    game.world.set(106, 149, 10, pillar.unwrap()).unwrap();
    fox.position = Vec3::new(106.5, 150.0, 10.5);
    fox.previous = fox.position;
    fox.velocity = Vec3::ZERO;
    fox.on_ground = true;
    fox.ai.goals = Default::default();
    fox.ai.targets = Default::default();
    fox.extra
        .set_main_hand(Some("minecraft:chorus_fruit".into()));
    fox.random =
        horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(7));
    // The herd's mobs come later, so the serial loop shows them the landed fox.
    game.mobs.insert(0, fox);
    // One tick settles it on the pillar (the first tick of a mob does not run its step);
    // it has just started eating, so it does not finish yet.
    game.tick_creature_entities().unwrap();
    assert_eq!(game.mobs[0].position, Vec3::new(106.5, 150.0, 10.5));
    game.mobs[0].extra.ints[1] = 600;
    let groups = grouped_as_serial(&mut game, 1, "fox", |_| {});
    assert_eq!(groups, groups_for(3));
    let fox = &game.mobs[0];
    assert!(
        fox.position.y < 100.0 && fox.extra.main_hand_id().is_none(),
        "the fox ate its fruit and really teleported down to the herd: {:?}",
        fox.position
    );
}

/// `MoveControl` accelerates a stationary mob with a movement speed of 8 into the next herd,
/// 96 blocks on: its locomotion bound joins that herd, not the one past it, and the pushes
/// at the destination come out as serially.
#[test]
#[ignore = "needs the upstream-parallel-mobs feature and prepared resources"]
fn a_fast_mob_joins_only_the_herds_its_bound_reaches() {
    let mut resources = None;
    let mut game = separated_herds_game(&mut resources);
    for m in &mut game.mobs {
        m.no_ai = true;
        m.position.y = 65.0;
        m.on_ground = true;
        m.velocity = Vec3::ZERO;
    }
    game.spawn_mob("minecraft:cow", [2.5, 65.0, 2.5], true, SpawnSite::Plain)
        .unwrap();
    let mut fast = game.mobs.pop().unwrap();
    // A road from its herd's floor to the next herd's, so it runs rather than falls.
    let stone = game.pack.assets.registry.default_state("minecraft:stone");
    for x in 20..212 {
        for z in 0..5 {
            game.world.set(x, 64, z, stone.unwrap()).unwrap();
        }
    }
    fast.on_ground = true;
    fast.velocity = Vec3::ZERO;
    fast.yaw = -90.0;
    fast.ai.goals = Default::default();
    fast.ai.targets = Default::default();
    horizon_client::mobs::finalize::set_base(
        &mut fast,
        horizon_client::mobs::finalize::Attr::MovementSpeed,
        8.0,
    );
    // Destination mobs come later, so the serial loop applies these pushes at their turn.
    game.mobs.insert(0, fast);
    // A goal sets the move control again every tick; `MoveControl.tick` lets it go after one.
    let groups = grouped_as_serial(&mut game, 20, "fast cow", |game| {
        game.mobs[0].ai.mov.set_wanted(110.0, 65.0, 2.5, 1.0);
    });
    assert_eq!(groups, groups_for(2));
    let fast = &game.mobs[0];
    assert!(
        fast.position.x > 96.0,
        "it really ran into the destination herd: {:?}",
        fast.position
    );
}

/// Islands are packed heaviest first, each into the lightest group.
#[test]
fn islands_are_packed_into_the_lightest_group() {
    let mut list = herd(0, 200, 0.0, 0.0);
    list.extend(herd(1000, 100, 1000.0, 0.0));
    list.extend(herd(2000, 100, 2000.0, 0.0));
    let plan = islands(&list, 2).expect("two groups");
    let of = group_of(&plan, list.len());
    assert_ne!(of[0], of[200]);
    assert_eq!(of[200], of[300], "both small herds fill the lighter group");
}
