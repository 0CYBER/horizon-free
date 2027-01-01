//! Portal arrivals between the games of a server with regions, and their file: what a world opened again after the
//! server died, or stopped, still has. The regions take their turns on the test's thread.
use super::*;
use crate::game::region_tasks::SERVER;
use crate::game::regions::{Born, ResidentSet, SetShared, Slot, tests as regions_tests};
use horizon_client::chunk::Chunk;
use horizon_client::mobs::Mob;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

type Uuid = [i32; 4];
const REGION: super::super::region_map::RegionId = 7;

/// A server's game, and region 7 with the ground around chunk (0, 0).
fn with_region(
    test: impl FnOnce(&mut Game<'_>, Box<Game<'static>>, Arc<SetShared>) + Send + 'static,
) {
    crate::game::region_teleport_tests::on_server_stack(|| {
        regions_tests::region_of_two_far_players(|server, mut region, shared, _| {
            let world = tempfile::tempdir().unwrap();
            server.world_root = world.path().to_path_buf();
            region.dim = server.dim;
            region.save = Arc::clone(&server.save);
            region.world_root = server.world_root.clone();
            region.regions.tasks = Arc::clone(&server.regions.tasks);
            region.regions.global = Arc::clone(&server.regions.global);
            region.regions.link = server.regions.link.take();
            region.regions.worker = true;
            server.regions.worker = false;
            assert_eq!(server.regions.tasks.owner(server.dim, (0, 0)), SERVER);
            test(server, region, shared);
        });
    });
}

/// A new cow of `game` leaves through an End portal for the block (8, 70, 8) of `dim`: its UUID.
fn cow_leaves(game: &mut Game<'_>, id: u32, dim: Dim) -> Uuid {
    let uuid = [25473, 0, 0, id as i32];
    let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
    let from = Vec3::new(40.5, 64.0, -24.5);
    game.mobs.push(Mob::new(id, cow, from, 0.0));
    game.persist.uuids.insert(id, uuid);
    let plan = Plan::end_portal(Dim::End, dim, BlockPos::new(8, 70, 8), 0.9, 1.4);
    let (tag, state) = game.take_vehicle_tree_transfer(id).unwrap();
    game.remove_portal_vehicle_tree(id);
    let state = TransferredArrivalState::VehicleTree(state);
    game.queue_arrival(plan, tag, Some(state), None, false);
    uuid
}

/// The server's save of the list, on the disk.
fn save(server: &mut Game<'_>) {
    server.save_portal_arrivals(true);
}

/// Which of these entities a game that opens the world now has on their way.
fn on_their_way(server: &mut Game<'_>, all: &[Uuid]) -> Vec<bool> {
    let mut opened = regions_tests::spare_game(server);
    opened.world_root = server.world_root.clone();
    opened.load_portal_arrivals();
    assert!(
        opened.portals.arrivals.len() <= all.len(),
        "one is there twice"
    );
    all.iter().map(|&u| opened.arrival_pending(u)).collect()
}

fn cows(game: &Game<'_>, uuid: Uuid) -> usize {
    let has = |m: &&Mob| game.persist.uuids.get(&m.id) == Some(&uuid);
    game.mobs.iter().filter(has).count()
}

/// How many copies of it the saved chunk of the exit has.
fn on_the_disk(game: &Game<'_>, uuid: Uuid) -> usize {
    game.save.flush().unwrap();
    let saved = game.save.try_load_entities(0, 0).unwrap();
    let same = |tag: &&Tag| horizon_client::entity_nbt::uuid(tag) == Some(uuid);
    saved.iter().filter(same).count()
}

/// The chunks around the exit are there and lit.
fn light_the_exit(game: &mut Game<'_>) {
    for z in -1..=1 {
        for x in -1..=1 {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, z));
        }
    }
}

fn file(game: &Game<'_>) -> std::path::PathBuf {
    game.world_root.join("data/horizon_portal_arrivals.dat")
}

/// A portal arrival joins the destination worker before its entity-pass cutoffs:
/// the pearl flies during this tick, not one tick after it has landed.
#[test]
#[ignore = "daily"]
fn an_arriving_pearl_moves_in_its_regions_first_tick() {
    regions_tests::with_worker_region(Dim::Overworld, |region, _| {
        light_the_exit(region);
        // Out of the End, the shared spawn's column top is the arrival point.
        // Leave air above the stone and keep the pearl clear of the players.
        let stone = region
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        region.world.set(4, 79, 4, stone).unwrap();
        let plan = Plan::end_portal(Dim::End, region.dim, BlockPos::new(4, 80, 4), 0.25, 0.25);
        let uuid = [7, 7, 7, 28316];
        let (tag, _) = horizon_core::nbt::parse_snbt(
            r#"{id:"minecraft:ender_pearl",Pos:[0d,80d,0d],Motion:[0.3d,0d,0d],NoGravity:1b,UUID:[I;7,7,7,28316]}"#,
        )
        .unwrap();
        region.queue_arrival(plan, tag, None, Some(PROJECTILE_DELAY), false);
        assert!(region.arrival_pending(uuid));
        assert!(region.creatures.projectiles.is_empty());

        // The real worker tick resolves, joins and ticks the arrival. Calling
        // land_portal_arrivals directly would bypass the ordering under test.
        region
            .with_residency_tick(|w| w.tick_region_phases())
            .unwrap();

        assert!(!region.arrival_pending(uuid), "the queued pearl landed");
        let mut pearls = region.creatures.projectiles.iter().filter(|p| {
            p.kind == horizon_client::projectiles::ProjectileKind::EnderPearl
                && region.persist.uuids.get(&p.id) == Some(&uuid)
        });
        let pearl = pearls.next().expect("the arriving pearl");
        assert!(pearls.next().is_none(), "the pearl landed only once");
        let advance = pearl.position.x - 4.5;
        // The destination is x=4.5. One unobstructed tick at the captured
        // speed 0.3 advances by about 0.3 after air drag; no tick gives 0.
        assert!(
            (0.25..0.35).contains(&advance),
            "the pearl must move on its arrival tick: {:?}",
            pearl.position
        );
    });
}

/// An armor stand in a portal leaves as its tick opens, before it falls on: on the regional tick too.
#[test]
#[ignore = "daily"]
fn a_falling_stand_leaves_its_region_before_it_moves() {
    regions_tests::with_worker_region(Dim::Overworld, |region, _| {
        let registry = &region.pack.assets.registry;
        let portal = registry.default_state("minecraft:nether_portal").unwrap();
        region.world.set(4, 80, 4, portal).unwrap();
        let stand = horizon_client::entities::ArmorStand::new(1, Vec3::new(4.5, 80.5, 4.5), 0.0);
        region.armor_stands.push(stand);
        for left in [false, true] {
            region
                .with_residency_tick(|w| w.tick_region_phases())
                .unwrap();
            assert_eq!(region.armor_stands.is_empty(), left);
        }
        // The region has handed it to the server. It fell for one tick: gravity 0.08, then the air's drag of 0.98.
        let sent = region.regions.tasks.arrivals.take(SERVER, None);
        let fall = horizon_client::entity_nbt::motion(&sent[0].0[0].tag).y;
        assert!((fall + 0.0784).abs() < 1e-6, "{fall}");
    });
}

#[test]
#[ignore = "daily"]
fn an_arrival_a_region_waits_to_land_survives_a_crash_after_the_autosave() {
    with_region(|server, mut region, shared| {
        let uuid = cow_leaves(server, 930, server.dim);
        save(server);
        assert_eq!(on_their_way(server, &[uuid]), [true]);
        server.route_portal_arrivals(Some(&shared));
        region.run_region_tasks();
        assert!(!server.arrival_pending(uuid) && region.arrival_pending(uuid));
        save(server);
        assert_eq!(on_their_way(server, &[uuid]), [true]);
        // The region writes its part of a save, the cow lands, and only then the server writes the list.
        light_the_exit(&mut region);
        region.save_entities(true).unwrap();
        region.land_portal_arrivals();
        assert_eq!(cows(&region, uuid), 1);
        save(server);
        assert_eq!(on_the_disk(server, uuid), 0);
        assert_eq!(on_their_way(server, &[uuid]), [true]);
        // The next save has it with the region's entities.
        let set = ResidentSet {
            games: vec![Slot::new(region, REGION)],
            lent: Default::default(),
            shared,
        };
        server.regions.resident.insert(server.dim, set);
        server.save_game().unwrap();
        assert_eq!(on_the_disk(server, uuid), 1);
        assert_eq!(on_their_way(server, &[uuid]), [false]);
    });
}

/// Fails as the first entity joins the level.
#[derive(Default)]
struct FailsOnJoin(Arc<AtomicU32>);
#[mod_api::horizon_mod]
impl mod_api::Hooks for FailsOnJoin {
    fn entity_join_level(
        &self,
        _: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::EntityJoinLevelEvent<'_>,
    ) -> mod_api::Flow {
        assert!(
            self.0.fetch_add(1, Ordering::Relaxed) > 0,
            "test: the region fails"
        );
        mod_api::Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn an_arrival_whose_region_fails_as_it_lands_is_the_servers_again() {
    with_region(|server, mut region, shared| {
        let uuid = cow_leaves(server, 930, server.dim);
        server.route_portal_arrivals(Some(&shared));
        region.run_region_tasks();
        light_the_exit(&mut region);
        let calls = Arc::new(AtomicU32::new(0));
        let failing = Box::new(FailsOnJoin(Arc::clone(&calls)));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("fails-on-join", failing)].into();
        mod_platform::testing::with_mods(mods, || {
            mod_api::__private::mark_game_thread();
            let lands = std::panic::AssertUnwindSafe(|| region.land_portal_arrivals());
            std::panic::catch_unwind(lands).unwrap_err();
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let slot = Slot::new(region, REGION);
        let mut set = ResidentSet {
            games: vec![slot],
            lent: Default::default(),
            shared,
        };
        let failed = set.games[0].game.take();
        server.let_region_go(&mut set, 0, failed, "its tick failed (test)");
        save(server);
        assert_eq!(on_their_way(server, &[uuid]), [true]);
        light_the_exit(server);
        server.land_portal_arrivals();
        assert_eq!(cows(server, uuid), 1);
    });
}

#[test]
#[ignore = "daily"]
fn a_save_whose_arrivals_file_is_not_written_fails() {
    with_region(|server, _region, _| {
        server.load_portal_arrivals();
        let uuid = cow_leaves(server, 930, Dim::Nether);
        // No rename replaces a folder.
        std::fs::create_dir_all(file(server).join("in the way")).unwrap();
        for _ in 0..2 {
            let error = server.save_game().unwrap_err().to_string();
            assert!(error.contains("horizon_portal_arrivals.dat"), "{error}");
        }
        assert!(server.world_root.join("level.dat").exists());
        std::fs::remove_dir_all(file(server)).unwrap();
        server.save_game().unwrap();
        assert_eq!(on_their_way(server, &[uuid]), [true]);
    });
}

#[test]
#[ignore = "daily"]
fn failed_arrivals_quarantine_prevents_autosave_success_until_retry() {
    with_region(|server, _region, _| {
        let path = file(server);
        std::fs::create_dir_all(&path).unwrap();
        server.portals.loaded = false;
        server.load_portal_arrivals();
        let uuid = cow_leaves(server, 930, Dim::Nether);
        server.message = None;
        let error = server.save_game_with(false).unwrap_err().to_string();
        assert!(error.contains("horizon_portal_arrivals.dat"), "{error}");
        server.finish_player_autosaves(true).unwrap();
        assert!(server.message.is_none());
        assert!(path.is_dir());

        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, b"damaged arrivals").unwrap();
        server.save_game_with(false).unwrap();
        server.save.flush().unwrap();
        if server.finish_arrivals_save() {
            server.save_portal_arrivals(false);
        }
        server.finish_player_autosaves(true).unwrap();
        assert!(server.message.is_some());
        assert_eq!(on_their_way(server, &[uuid]), [true]);
        assert_eq!(
            std::fs::read(path.with_extension("dat.corrupt")).unwrap(),
            b"damaged arrivals"
        );
    });
}

#[test]
#[ignore = "daily"]
fn failed_pause_save_retries_once_after_resume() {
    use crate::game::levels::AUTOSAVE_RETRY_TICKS;

    with_region(|server, _region, _| {
        let path = file(server);
        std::fs::create_dir_all(&path).unwrap();
        server.portals.loaded = false;
        server.load_portal_arrivals();
        cow_leaves(server, 930, Dim::Nether);
        server.message = None;
        server.ticks_until_autosave = 6000;

        server.save_on_pause();
        server.tick_server(true).unwrap();
        assert_eq!(server.ticks_until_autosave, i64::from(AUTOSAVE_RETRY_TICKS));
        assert!(server.check_portal_arrivals_saved().is_err());
        assert!(server.message.is_none());

        server.tick_server(false).unwrap();
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, b"damaged arrivals").unwrap();
        for _ in 1..AUTOSAVE_RETRY_TICKS {
            assert!(server.message.is_none());
            server.tick_server(false).unwrap();
        }
        server.save.flush().unwrap();
        if server.finish_arrivals_save() {
            server.save_portal_arrivals(false);
        }
        server.finish_player_autosaves(true).unwrap();
        assert_eq!(server.message.take().unwrap().0, "Saved the game");
        assert!(path.is_file());
        server.finish_player_autosaves(false).unwrap();
        assert!(server.message.is_none());
    });
}

/// What the last ticks before a stop sent to a region and to the server, which neither will take in a tick.
#[test]
#[ignore = "daily"]
fn a_stop_keeps_the_arrivals_and_runs_the_tasks_still_queued() {
    with_region(|server, mut region, shared| {
        let to_region = cow_leaves(server, 930, server.dim);
        server.route_portal_arrivals(Some(&shared));
        let to_server = cow_leaves(&mut region, 931, Dim::Nether);
        region.route_portal_arrivals(None);
        assert!(!server.has_portal_arrivals() && !region.has_portal_arrivals());
        let ran = Arc::new(AtomicU32::new(0));
        for game in [REGION, SERVER] {
            let ran = Arc::clone(&ran);
            let run = move |w: &mut Game<'_>| {
                assert_eq!(w.queue_id(), game);
                ran.fetch_add(1, Ordering::Relaxed);
            };
            server.regions.tasks.region(game, run, None);
        }
        let set = ResidentSet {
            games: vec![Slot::new(region, REGION)],
            lent: Default::default(),
            shared,
        };
        server.regions.resident.insert(server.dim, set);
        server.stop_regions();
        save(server);
        assert_eq!(on_their_way(server, &[to_region, to_server]), [true; 2]);
        assert_eq!(ran.load(Ordering::Relaxed), 2);
    });
}

/// The region a raid was sent to is gone, and the server stops with another level in place.
#[test]
#[ignore = "daily"]
fn a_raid_still_queued_at_the_stop_goes_back_to_its_own_level() {
    with_region(|server, _region, shared| {
        let level = server.dim;
        server.load_raids();
        let raids = &mut server.raiding.raids;
        raids.create_or_extend([8, 64, 8], 2, None, 1);
        server.offer_level_owned(&shared);
        assert!(server.raiding.raids.map.is_empty(), "sent to its region");
        server.regions.tasks.merge_region(REGION, SERVER);

        server.enter_level(Dim::Nether).unwrap();
        server.stop_regions();
        assert_eq!(server.dim, Dim::Nether);
        assert!(server.raiding.raids.map.is_empty(), "a raid in the Nether");
        server.enter_level(level).unwrap();
        let raids = server.raiding.raids.map.values();
        assert_eq!(raids.map(|r| r.center).collect::<Vec<_>>(), [[8, 64, 8]]);
    });
}

#[test]
#[ignore = "daily"]
fn arrivals_of_a_region_the_watchdog_lets_go_land_once_though_it_wakes_up() {
    with_region(|server, mut region, shared| {
        let held = cow_leaves(server, 930, server.dim);
        server.route_portal_arrivals(Some(&shared));
        region.run_region_tasks();
        let queued = cow_leaves(server, 931, server.dim);
        server.route_portal_arrivals(Some(&shared));
        // Its thread holds its game: the slot has none.
        let mut slot = Slot::new(region, REGION);
        let mut region = slot.game.take().unwrap();
        let mut set = ResidentSet {
            games: vec![slot],
            lent: Default::default(),
            shared,
        };
        server.let_region_go(&mut set, 0, None, "its tick hangs (test)");
        save(server);
        assert_eq!(on_their_way(server, &[held, queued]), [true; 2]);

        // It wakes up in the middle of its tick, with its copy of the first and the exit's chunks lit.
        light_the_exit(&mut region);
        region.run_region_tasks();
        region.land_portal_arrivals();
        region.route_portal_arrivals(None);
        assert_eq!((cows(&region, held), cows(&region, queued)), (0, 0));

        server.run_region_tasks();
        light_the_exit(server);
        for _ in 0..2 {
            server.land_portal_arrivals();
            assert_eq!((cows(server, held), cows(server, queued)), (1, 1));
        }
        server.save_game().unwrap();
        assert_eq!(on_their_way(server, &[held, queued]), [false; 2]);
        std::mem::forget(region);
    });
}

/// A file from before the source fields loads, an entry whose level does not read or is not there goes back into the
/// file, and a file that does not read is kept beside the new one.
#[test]
#[ignore = "daily"]
fn the_arrivals_file_is_never_replaced_by_one_with_less() {
    with_region(|server, _region, _| {
        let old = cow_leaves(server, 930, server.dim);
        let mut entry = arrival_tag(&server.portals.arrivals[0]);
        let known = entry.clone();
        let mut elsewhere = entry.clone();
        if let (Tag::Compound(a), Tag::Compound(b)) = (&mut entry, &mut elsewhere) {
            a.insert("dimension".into(), Tag::Int(3));
            b.insert("dimension".into(), Tag::String("removed_mod:moon".into()));
        }
        let entries = Tag::List(vec![known, entry.clone(), elsewhere.clone()]);
        let root = Tag::compound([("arrivals", entries)]);
        horizon_client::save::write_dat(&file(server), root).unwrap();

        let mut opened = regions_tests::spare_game(server);
        opened.world_root = server.world_root.clone();
        let new = cow_leaves(&mut opened, 931, Dim::Nether);
        save(&mut opened);
        assert_eq!(on_their_way(server, &[old, new]), [true; 2]);
        let saved = horizon_client::save::read_dat(&file(server)).unwrap();
        let Some(Tag::List(entries)) = saved.get("arrivals") else {
            panic!("no list");
        };
        assert!(entries.contains(&entry), "the unknown entry is gone");
        assert!(entries.contains(&elsewhere), "the removed level's is gone");
        let left = entries
            .iter()
            .find(|e| e.get("from_dimension").is_some())
            .unwrap();
        assert_eq!(left.get("from_chunk_x"), Some(&Tag::Int(2)));
        assert_eq!(left.get("from_chunk_z"), Some(&Tag::Int(-2)));

        std::fs::write(file(server), b"not NBT").unwrap();
        let mut opened = regions_tests::spare_game(server);
        opened.world_root = server.world_root.clone();
        opened.load_portal_arrivals();
        save(&mut opened);
        assert_eq!(std::fs::read(file(server)).unwrap(), b"not NBT");
        let new = cow_leaves(&mut opened, 932, Dim::Nether);
        save(&mut opened);
        assert_eq!(on_their_way(server, &[new]), [true]);
        let kept = file(server).with_extension("dat.corrupt");
        assert_eq!(std::fs::read(kept).unwrap(), b"not NBT");
    });
}

/// The region is the server's only one in this level.
fn resident(server: &mut Game<'_>, region: Box<Game<'static>>, shared: Arc<SetShared>) {
    let set = ResidentSet {
        games: vec![Slot::new(region, REGION)],
        lent: Default::default(),
        shared,
    };
    server.regions.resident.insert(server.dim, set);
}

#[test]
#[ignore = "daily"]
fn a_late_arrivals_write_failure_prevents_autosave_success() {
    with_region(|server, mut region, shared| {
        let uuid = cow_leaves(server, 930, server.dim);
        server.route_portal_arrivals(Some(&shared));
        region.run_region_tasks();
        light_the_exit(&mut region);
        region.land_portal_arrivals();
        resident(server, region, shared);
        // The server writes the shulker before the region can finish. Its stack ID
        // belongs to the live census now, even if the arrivals write later fails.
        use horizon_core::provenance::{BLOCK_SELF_SLOT, Loaded, Location, StackId};
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\nlog=''\ncheckpoint_mb=0",
            &server.world_root,
        ) else {
            panic!("expected ledger")
        };
        server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));
        server.save.set_provenance(true);
        let state = server
            .pack
            .assets
            .registry
            .default_state("minecraft:shulker_box")
            .unwrap();
        let id = StackId::from_raw(77);
        let at = Location::Block {
            dim: horizon_client::lan::provenance::dimension_id(server.dim.id()),
            pos: [4802, 64, 2],
            slot: BLOCK_SELF_SLOT,
        };
        server.world.set(4802, 64, 2, state).unwrap();
        server.world.set_block_stack_id((4802, 64, 2), id);
        server.world.mark_dirty((300, 0));
        server.message = None;
        server.save_game_with(false).unwrap();
        // Drain the first snapshot and every player while the region still owes its part.
        assert!(!server.finish_player_autosaves(true).unwrap());
        assert!(sink.live_at(id, at));
        assert!(sink.last_checkpoint_write().is_none());
        assert!(server.message.is_none());
        assert_eq!(on_their_way(server, &[uuid]), [true]);

        let ask = server.save_ask();
        let set = server.regions.resident.get_mut(&server.dim).unwrap();
        let region = set.games[0].game.as_deref_mut().unwrap();
        region.take_save_ask(ask);
        region.save_region_if_due();
        server.save.flush().unwrap();
        assert!(server.finish_arrivals_save());
        let blocker = file(server).with_extension("dat_new");
        std::fs::create_dir(&blocker).unwrap();
        server.save_portal_arrivals(false);
        server.finish_player_autosaves(true).unwrap_err();
        server.finish_player_autosaves(false).unwrap();
        assert!(sink.live_at(id, at));
        assert!(sink.last_checkpoint_write().is_none());
        assert!(server.message.is_none());
        assert_eq!(on_their_way(server, &[uuid]), [true]);

        std::fs::remove_dir(blocker).unwrap();
        server.save_game().unwrap();
        assert!(sink.live_at(id, at));
        assert!(server.message.is_some());
        assert_eq!(on_their_way(server, &[uuid]), [false]);
    });
}

/// An autosave has begun, and the region comes home before it has written its part: it does so then, unless that
/// fails. Then the server dies.
#[test]
#[ignore = "daily"]
fn an_arrival_in_a_region_that_came_home_before_its_save_is_kept() {
    for fails in [false, true] {
        with_region(move |server, mut region, shared| {
            let uuid = cow_leaves(server, 930, server.dim);
            server.route_portal_arrivals(Some(&shared));
            region.run_region_tasks();
            light_the_exit(&mut region);
            region.land_portal_arrivals();
            assert_eq!(cows(&region, uuid), 1);
            resident(server, region, shared);
            server.message = None;
            server.save_game_with(false).unwrap();
            assert!(!server.finish_player_autosaves(true).unwrap());
            // A save with an entity pass outstanding fails.
            let pass = fails.then(horizon_client::join_seq::visibility::PassLease::enter);
            server.land_residents();
            drop(pass);
            assert_eq!(cows(server, uuid), 1);
            assert_eq!(on_the_disk(server, uuid), usize::from(!fails));
            server.finish_arrivals_save();
            save(server);
            assert_eq!(on_their_way(server, &[uuid]), [fails]);
            server.finish_player_autosaves(true).unwrap();
            assert_eq!(server.message.is_some(), !fails);
            server.message = None;
            server.save_game().unwrap();
            assert!(server.message.is_some());
            assert_eq!(on_the_disk(server, uuid), 1);
            assert_eq!(on_their_way(server, &[uuid]), [false]);
        });
    }
}

/// The region splits while a save runs, and only the part without the arrival has written the save. The server's
/// thread has not taken the other part in yet.
#[test]
#[ignore = "daily"]
fn an_arrival_in_a_region_split_off_during_a_save_is_kept_until_that_one_has_saved() {
    for reported in [false, true] {
        with_region(move |server, mut split_off, shared| {
            let uuid = cow_leaves(server, 930, server.dim);
            server.route_portal_arrivals(Some(&shared));
            split_off.run_region_tasks();
            light_the_exit(&mut split_off);
            split_off.land_portal_arrivals();
            let mut parent = regions_tests::spare_game(server);
            parent.dim = server.dim;
            parent.save = Arc::clone(&server.save);
            parent.world_root = server.world_root.clone();
            parent.regions.tasks = Arc::clone(&server.regions.tasks);
            parent.regions.worker = true;
            resident(server, parent, shared);
            server.save_game_with(false).unwrap();

            let ask = server.save_ask();
            let set = server.regions.resident.get_mut(&server.dim).unwrap();
            let slot = &mut set.games[0];
            let born = Born {
                game: split_off,
                id: REGION + 1,
                conns: Vec::new(),
            };
            if reported {
                slot.born.push(born);
            } else {
                slot.cell.lock().report.born.push(born);
            }
            let parent = slot.game.as_deref_mut().unwrap();
            parent.take_save_ask(ask);
            parent.save_region_if_due();
            assert_eq!(slot.saved_round(), ask.0);
            server.save.flush().unwrap();
            assert!(!server.finish_arrivals_save(), "taken in: {reported}");
            save(server);
            assert_eq!(on_the_disk(server, uuid), 0);
            assert_eq!(on_their_way(server, &[uuid]), [true]);

            // It has a slot, and writes its part.
            let set = server.regions.resident.get_mut(&server.dim).unwrap();
            let slot = &mut set.games[0];
            let mut born = std::mem::take(&mut slot.born);
            born.append(&mut slot.cell.lock().report.born);
            let born = born.pop().unwrap();
            set.games.push(Slot::new(born.game, born.id));
            assert!(!server.finish_arrivals_save(), "it has not saved");
            server.save_game().unwrap();
            assert_eq!(on_the_disk(server, uuid), 1);
            assert_eq!(on_their_way(server, &[uuid]), [false]);
        });
    }
}

/// How a region writes its entities again after it has saved a round.
#[derive(Clone, Copy, Debug, PartialEq)]
enum WritesAgain {
    /// It took a parcel in.
    Extra,
    /// That write failed, and the round is due once more.
    SameRound,
    /// It merges with a region that has not written the round.
    Merged,
    /// The same, and the arrival has walked into another region instead.
    MergedAfterItWalked,
}

/// A region has written its part of a save, then an arrival lands in it, and goes to another region that has the round
/// behind it: the ground splits off, or it walks there. What the first region writes after that is without it.
#[test]
#[ignore = "daily"]
fn an_arrival_that_leaves_its_region_after_the_regions_part_of_a_save_waits_for_the_next() {
    for again in [
        WritesAgain::Extra,
        WritesAgain::SameRound,
        WritesAgain::Merged,
        WritesAgain::MergedAfterItWalked,
    ] {
        with_region(move |server, region, shared| {
            light_the_exit(server);
            resident(server, region, Arc::clone(&shared));
            server.save_game_with(false).unwrap();
            let ask = server.save_ask();
            let set = server.regions.resident.get_mut(&server.dim).unwrap();
            let mut region = set.games[0].game.take().unwrap();
            region.take_save_ask(ask);
            region.save_region_if_due();
            let uuid = cow_leaves(server, 930, server.dim);
            server.route_portal_arrivals(Some(&shared));
            region.run_region_tasks();
            light_the_exit(&mut region);
            region.land_portal_arrivals();
            assert_eq!(cows(&region, uuid), 1);

            // The other region has the round behind it too.
            let mut other = regions_tests::spare_game(server);
            other.dim = server.dim;
            other.save = Arc::clone(&server.save);
            other.world_root = server.world_root.clone();
            other.regions.tasks = Arc::clone(&server.regions.tasks);
            other.regions.worker = true;
            other
                .regions
                .saves
                .inherit_from(&region.regions.saves, true);
            let (mut parent, other) = if again == WritesAgain::MergedAfterItWalked {
                let mut link = region.regions.link.clone().unwrap();
                link.id = REGION + 1;
                for (&section, &kind) in server.regions.area.iter().filter(|(s, _)| s.0 > 40) {
                    assert!(shared.map.hand(REGION, link.id, section, kind));
                }
                other.regions.link = Some(link);
                let ground = Chunk::empty(300, 0);
                other.streaming.insert_remote(&mut other.world, ground);
                region.mobs.iter_mut().for_each(|m| m.position.x += 4800.0);
                region.hand_off_strays(None);
                other.run_region_tasks();
                (region, other)
            } else {
                // The part with the cow is the one split off.
                other.regions.link = region.regions.link.take();
                (other, region)
            };
            assert_eq!(parent.queue_id(), REGION);
            assert_eq!((cows(&parent, uuid), cows(&other, uuid)), (0, 1));
            match again {
                WritesAgain::Extra => {
                    parent.regions.saves.resave = true;
                    parent.write_crossed_entities();
                }
                WritesAgain::SameRound => {
                    parent.regions.saves.due = Some((ask.0, false));
                    parent.save_region_if_due();
                }
                WritesAgain::Merged | WritesAgain::MergedAfterItWalked => {
                    let mut behind = regions_tests::spare_game(server);
                    behind.dim = server.dim;
                    behind.save = Arc::clone(&server.save);
                    behind.world_root = server.world_root.clone();
                    behind.regions.tasks = Arc::clone(&server.regions.tasks);
                    behind.regions.worker = true;
                    parent.absorb_region(&mut behind);
                    assert_eq!(parent.regions.saves.due, Some((ask.0, false)));
                    parent.save_region_if_due();
                }
            }
            let set = server.regions.resident.get_mut(&server.dim).unwrap();
            set.games = vec![Slot::new(parent, REGION), Slot::new(other, REGION + 1)];
            server.save.flush().unwrap();
            let copies = |server: &Game<'_>| -> usize {
                let walked = server.save.try_load_entities(300, 0).unwrap();
                let same = |tag: &&Tag| horizon_client::entity_nbt::uuid(tag) == Some(uuid);
                on_the_disk(server, uuid) + walked.iter().filter(same).count()
            };
            assert!(server.finish_arrivals_save(), "{again:?}: all have saved");
            save(server);
            assert_eq!(copies(server), 0, "{again:?}");
            assert_eq!(on_their_way(server, &[uuid]), [true], "{again:?}");

            server.save_game().unwrap();
            assert_eq!(copies(server), 1, "{again:?}");
            assert_eq!(on_their_way(server, &[uuid]), [false], "{again:?}");
        });
    }
}

/// A cow in chunk (40, 40), which is not loaded.
fn cow_in_the_unreadable_chunk(game: &mut Game<'_>) {
    let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
    let there = Vec3::new(648.5, 64.0, 648.5);
    game.mobs.push(Mob::new(940, cow, there, 0.0));
    game.persist.uuids.insert(940, [25473, 0, 0, 940]);
}

/// The stored entities of a chunk do not read: they stay as they are, and hold up nobody who landed elsewhere.
#[test]
#[ignore = "daily"]
fn an_unreadable_entity_record_keeps_no_arrival_from_another_chunk() {
    let chunk = (40, 40);
    for in_region in [false, true] {
        with_region(move |server, mut region, shared| {
            // A record at sector 2 of a compression type no version has: it may be fine for another program.
            let mut unreadable = vec![0u8; 3 * 4096];
            let entry = ((chunk.1 & 31) * 32 + (chunk.0 & 31)) as usize * 4;
            unreadable[entry..entry + 4].copy_from_slice(&[0, 0, 2, 1]);
            unreadable[2 * 4096..2 * 4096 + 20].fill(0xFF);
            unreadable[2 * 4096..2 * 4096 + 5].copy_from_slice(&[0, 0, 0, 16, 127]);
            let path = server.save.root.join("entities/r.1.1.mca");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &unreadable).unwrap();
            server.save.try_load_entities(chunk.0, chunk.1).unwrap_err();

            // One that is off the list after a save, one that lands before the stop. A third cow stands in the
            // unreadable chunk as the server stops.
            let (first, last) = ([25473, 0, 0, 930], [25473, 0, 0, 931]);
            let lands = |server: &mut Game<'_>, region: &mut Game<'_>, id| {
                cow_leaves(server, id, server.dim);
                if in_region {
                    server.route_portal_arrivals(Some(&shared));
                    region.run_region_tasks();
                    light_the_exit(region);
                    region.land_portal_arrivals();
                } else {
                    light_the_exit(server);
                    server.land_portal_arrivals();
                }
            };
            lands(server, &mut region, 930);
            if in_region {
                resident(server, region, Arc::clone(&shared));
                server.save_game().unwrap();
                let mut set = server.regions.resident.remove(&server.dim).unwrap();
                region = set.games[0].game.take().unwrap();
            } else {
                server.save_game().unwrap();
            }
            assert_eq!(on_their_way(server, &[first]), [false]);

            lands(server, &mut region, 931);
            if in_region {
                cow_in_the_unreadable_chunk(&mut region);
                resident(server, region, shared);
                server.stop_regions();
            } else {
                cow_in_the_unreadable_chunk(server);
            }
            let stopped = server.save_game_for_shutdown_if_storage_healthy();
            assert_eq!(stopped.is_err(), !in_region, "the server's own save tells");
            for uuid in [first, last] {
                assert_eq!(on_the_disk(server, uuid), 1, "region: {in_region}");
            }
            assert_eq!(on_their_way(server, &[first, last]), [false; 2]);
            assert_eq!(std::fs::read(&path).unwrap(), unreadable);
        });
    }
}

/// An autosave only queues its records: the writer refuses one after the save has returned.
#[test]
#[ignore = "daily"]
fn an_arrival_is_kept_until_the_writer_has_taken_the_whole_save() {
    for in_region in [false, true] {
        with_region(move |server, mut region, shared| {
            let uuid = cow_leaves(server, 930, server.dim);
            if in_region {
                server.route_portal_arrivals(Some(&shared));
                region.run_region_tasks();
                light_the_exit(&mut region);
                region.land_portal_arrivals();
                resident(server, region, shared);
            } else {
                light_the_exit(server);
                server.land_portal_arrivals();
            }
            let record = |tag| vec![((40, 40), vec![Tag::compound([("example:tag", tag)])])];
            server.save.save_entities_later(record(Tag::End)).unwrap();
            server.save_game_with(false).unwrap();
            if in_region {
                let ask = server.save_ask();
                let set = server.regions.resident.get_mut(&server.dim).unwrap();
                let region = set.games[0].game.as_deref_mut().unwrap();
                region.take_save_ask(ask);
                region.save_region_if_due();
            }
            server.save.flush().unwrap();
            assert!(!server.finish_arrivals_save(), "region: {in_region}");
            save(server);
            assert_eq!(on_their_way(server, &[uuid]), [true]);

            server
                .save
                .save_entities_later(record(Tag::Int(1)))
                .unwrap();
            server.save.flush().unwrap();
            assert!(server.finish_arrivals_save(), "region: {in_region}");
            save(server);
            assert_eq!(on_their_way(server, &[uuid]), [false]);
            assert_eq!(on_the_disk(server, uuid), 1);
        });
    }
}

/// An item lands while a save runs and joins a stack there before the region writes its part: no UUID tells
/// afterwards that the save has it.
#[test]
#[ignore = "daily"]
fn an_item_that_lands_before_its_regions_part_of_a_save_is_in_that_save_only() {
    use horizon_client::entities::{ItemCells, merge_with_neighbours};
    use horizon_client::items::ItemStack;
    with_region(|server, mut region, shared| {
        light_the_exit(&mut region);
        let arrives = |server: &mut Game<'_>, region: &mut Game<'_>, count| {
            let stack = ItemStack::new("minecraft:stick", count);
            server.spawn_item_own(stack, [40.5, 64.0, -24.5], 0);
            let id = server.dropped.last().unwrap().id;
            let exit = BlockPos::new(8, 70, 8);
            let plan = Plan::end_portal(Dim::End, server.dim, exit, 0.25, 0.25);
            let (tag, state) = server.take_lone_traveller(id).unwrap();
            let state = TransferredArrivalState::Entity(state);
            server.queue_arrival(plan, tag, Some(state), None, false);
            server.route_portal_arrivals(Some(&shared));
            region.run_region_tasks();
        };
        arrives(server, &mut region, 5);
        region.land_portal_arrivals();
        arrives(server, &mut region, 3);
        resident(server, region, Arc::clone(&shared));
        server.save_game_with(false).unwrap();
        let ask = server.save_ask();
        let set = server.regions.resident.get_mut(&server.dim).unwrap();
        let region = set.games[0].game.as_deref_mut().unwrap();
        region.land_portal_arrivals();
        let mut items = region.dropped.lift();
        let (mut removed, mut cells) = ([false; 2], ItemCells::new(&items));
        merge_with_neighbours(&mut items, &mut removed, &mut cells, 1, false, &|_| 64);
        let mut removed = removed.into_iter();
        items.retain(|_| !removed.next().unwrap());
        region.put_back_dropped(items);
        let counts: Vec<_> = region.dropped.iter().map(|d| d.stack.count).collect();
        assert_eq!(counts, [8]);
        region.take_save_ask(ask);
        region.save_region_if_due();
        server.save.flush().unwrap();
        assert!(server.finish_arrivals_save());
        save(server);

        let mut opened = regions_tests::spare_game(server);
        opened.world_root = server.world_root.clone();
        opened.load_portal_arrivals();
        assert!(opened.portals.arrivals.is_empty(), "three of them again");
        let saved = server.save.try_load_entities(0, 0).unwrap();
        let sticks = saved.iter().filter_map(|tag| {
            let item = tag.get("Item")?;
            horizon_client::save::number(item.get("count"))
        });
        assert_eq!(sticks.sum::<i64>(), 8);
    });
}

#[test]
#[ignore = "daily"]
fn a_failed_region_flush_keeps_arrivals_and_does_not_announce_success() {
    with_region(|server, mut region, shared| {
        let home = server.dim;
        server.enter_level(Dim::Nether).unwrap();
        let other = server.save.clone();
        server
            .world
            .chunks
            .insert((4, 5), Arc::new(Chunk::empty(4, 5)));
        server.world.modified.insert((4, 5));
        server.enter_level(home).unwrap();

        // Only the resident region writes this column, after the server's own pass.
        region
            .world
            .chunks
            .insert((40, 40), Arc::new(Chunk::empty(40, 40)));
        region.world.modified.insert((40, 40));
        std::fs::create_dir_all(region.save.root.join("region/r.1.1.mca")).unwrap();
        resident(server, region, shared);
        let id = cow_leaves(server, 930, home);
        server.message = None;
        let result = server.save_game();
        assert!(server.save.flush().is_err());
        let reopened = horizon_client::save::SaveDir::new(other.root.clone(), other.shape);
        assert!(reopened.raw_chunk(4, 5).is_some());
        assert_eq!(on_their_way(server, &[id]), [true]);
        assert!(
            result.is_err(),
            "a failed region flush was reported as success"
        );
        assert!(
            server
                .message
                .as_ref()
                .is_none_or(|(m, _)| m != "Saved the game")
        );
    });
}

/// A mob on its way is not held back by a chunk beside its exit that nobody will ever see, and so
/// neither is the spectator who watches it.
#[test]
#[ignore = "daily"]
fn a_mob_lands_beside_a_failed_chunk() {
    use crate::game::initial_spawn_tests::{generate_floor_but, until};
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    generate_floor_but(&mut game, |x, z| (x, z) == (3, 0));
    game.streaming.extra = vec![((0, 0), 2)];
    let cow = cow_leaves(&mut game, 5, Dim::Overworld);
    until(&mut game, |game| {
        game.land_portal_arrivals();
        (!game.arrival_can_land(cow)).then_some(())
    });
    assert_eq!(cows(&game, cow), 1);
}
