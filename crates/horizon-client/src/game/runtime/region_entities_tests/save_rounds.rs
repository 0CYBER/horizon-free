/// The saved copies of the entity with `uuid` in `chunks`, read by a save handle opened afresh
/// on the level's folder: what a reopened world finds.
fn saved_copies_in(game: &Game<'_>, uuid: [i32; 4], chunks: &[(i32, i32)]) -> usize {
    let reopened = horizon_client::save::SaveDir::new(
        game.save.root.clone(),
        horizon_client::save::LevelShape::OVERWORLD,
    );
    use horizon_core::nbt::Tag;
    fn count(t: &Tag, wanted: &Tag) -> usize {
        let riders = match t.get("Passengers") {
            Some(Tag::List(riders)) => riders.iter().map(|r| count(r, wanted)).sum(),
            _ => 0,
        };
        usize::from(t.get("UUID") == Some(wanted)) + riders
    }
    let wanted = Tag::IntArray(uuid.to_vec());
    chunks
        .iter()
        .copied()
        .flat_map(|(x, z)| reopened.load_entities(x, z))
        .map(|t| count(&t, &wanted))
        .sum()
}

/// The saved copies of the entity with `uuid` in the chunks around the test's two regions, read by a save handle
/// opened afresh on the level's folder: what a reopened world finds.
fn saved_copies(game: &Game<'_>, uuid: [i32; 4]) -> usize {
    let far_chunk = (FAR as i32) >> 4;
    let chunks: Vec<(i32, i32)> = [0, far_chunk]
        .into_iter()
        .flat_map(|cx| (cx - 1..=cx + 1).flat_map(move |x| (-1..=1).map(move |z| (x, z))))
        .collect();
    saved_copies_in(game, uuid, &chunks)
}

/// An entity that crosses into another region while a save round runs is in exactly one region's save of that
/// round: one that crosses after its region saved and before the new one did (the new region takes it in once its
/// own save has run), and one that crosses before its region saved, into a region that already had (the new one
/// writes its entities again).
#[test]
#[ignore = "daily"]
fn an_entity_crossing_regions_during_a_save_round_is_saved_exactly_once() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = split_worker(a);
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            let (early, late) = ([7, 1, 1, 1], [7, 2, 2, 2]);
            a.mobs
                .push(Mob::new(801, cow.clone(), Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.mobs
                .push(Mob::new(802, cow, Vec3::new(6.5, 64.0, 6.5), 0.0));
            a.persist.uuids.insert(801, early);
            a.persist.uuids.insert(802, late);

            // Round 1: A saves with cow 801, which then crosses; B took the ask and saves at its tick's end.
            a.take_save_ask((1, 1));
            a.save_region_if_due();
            b.take_save_ask((1, 1));
            cross(a, &mut b, FAR, &[801]);
            b.save_region_if_due();
            assert_eq!(
                saved_copies(a, early),
                1,
                "round 1: the cow that crossed after A's save"
            );
            assert!(
                mob_ids(&b).contains(&801),
                "B holds it once its save has run"
            );

            // Round 2: B saves first; cow 802 crosses from A before A has taken the ask.
            b.take_save_ask((2, 2));
            b.save_region_if_due();
            cross(a, &mut b, FAR, &[802]);
            a.take_save_ask((2, 2));
            a.save_region_if_due();
            assert_eq!(
                saved_copies(a, late),
                1,
                "round 2: the cow that crossed before A's save"
            );
            assert_eq!(saved_copies(a, early), 1, "round 2: the first cow");
        });
    });
}

/// A cow that crosses after its sender saved, while the destination still owes that routine round,
/// is held out of both live lists. A crash in that window recovers exactly one copy from the
/// sender's last write. The destination then writes without waiting out the stagger, takes the cow
/// in, and the reopened folder still holds exactly one copy.
#[test]
#[ignore = "daily"]
fn crash_before_destination_staggered_save_recovers_crossing_entity_once() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = split_worker(a);
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            let uuid = [7, 3, 3, 3];
            a.mobs
                .push(Mob::new(803, cow, Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(803, uuid);

            // Round 1: A writes the cow. B takes a staggered routine ask and has not written yet.
            a.take_save_ask((1, 1));
            a.save_region_if_due();
            let deferred_until = std::time::Instant::now() + std::time::Duration::from_secs(2);
            b.take_save_ask_at((1, 0), Some(deferred_until));
            b.save_region_if_due();
            assert_eq!(
                b.regions.saves.saved, 0,
                "precondition: B's routine save is still deferred"
            );

            cross(a, &mut b, FAR, &[803]);
            assert!(
                !mob_ids(a).contains(&803),
                "the cow has left A after A's save"
            );
            assert!(
                !mob_ids(&b).contains(&803),
                "B holds the parcel until it writes round 1"
            );
            // Crash window: destination has not written. Recovery reads the sender's copy once.
            assert_eq!(
                saved_copies(a, uuid),
                1,
                "crash before B's deferred save recovers the cow from A's write"
            );

            // A held parcel must not wait out the stagger: B writes, adopts the cow, still unique.
            b.save_region_if_due();
            assert_eq!(b.regions.saves.saved, 1, "held parcel unblocks B's save");
            assert!(
                mob_ids(&b).contains(&803),
                "B holds the cow once its save has run"
            );
            assert_eq!(
                saved_copies(a, uuid),
                1,
                "after B writes, the cow is still saved exactly once"
            );
        });
    });
}

/// B1 + B5: a new entity (never written by its sender) in a held parcel survives the receiver's
/// `stop_region` write, survives `take_region_back` landing + save, prevents `region_is_spent`
/// from recycling the region prematurely, and `Spares::give` resets both `crossing` and `saves`.
#[test]
#[ignore = "daily"]
fn held_parcel_survives_stop_region_landing_and_spent_reuse() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = split_worker(a);
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();

            // Round 1 on A before cow 901 exists: nothing has ever written it to disk.
            a.take_save_ask((1, 1));
            a.save_region_if_due();
            // B owes round 1 (saved = 0) and has not run it yet.
            b.take_save_ask((1, 1));
            let uuid_stop = [9, 0, 0, 1];
            a.mobs
                .push(Mob::new(901, cow.clone(), Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(901, uuid_stop);
            cross(a, &mut b, FAR, &[901]);
            assert!(
                !mob_ids(&b).contains(&901),
                "precondition: parcel is held before B writes round 1"
            );
            // A region with a held parcel is NOT spent even if empty of players/chunks/entities.
            {
                let saved_chunks = std::mem::take(&mut b.world.chunks);
                let saved_mobs = std::mem::take(&mut b.mobs);
                let saved_lan = b.lan.take();
                assert!(
                    !super::regions::region_is_spent(&b),
                    "region holding a held parcel must not be considered spent"
                );
                b.world.chunks = saved_chunks;
                b.mobs = saved_mobs;
                b.lan = saved_lan;
            }
            // Terminal stop write on B adopts the held parcel and writes cow 901 to disk.
            b.stop_region().unwrap();
            assert!(mob_ids(&b).contains(&901), "stop_region adopted cow 901");
            assert_eq!(
                saved_copies(&b, uuid_stop),
                1,
                "held parcel entity reaches disk on stop_region"
            );

            // Landing path (`take_region_back` onto server game) + save + `resave` preservation:
            let uuid_land = [9, 0, 0, 2];
            a.regions.worker = false;
            a.take_save_ask((2, 2));
            // Simulate A having completed round 1 while B is still at saved=0, so the parcel is
            // stamped with round 1 and held in B; then A completes round 2 without it.
            let round = a.ask_regions_to_save(true);
            assert!(round >= 1);
            b.regions.saves.saved = 0;
            // B's stop above left round 1 asked for, and a landing writes what is asked for first.
            b.regions.saves.due = None;
            a.mobs
                .push(Mob::new(902, cow, Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(902, uuid_land);
            cross(a, &mut b, FAR, &[902]);
            assert!(
                !mob_ids(&b).contains(&902),
                "precondition: cow 902 is held in B"
            );
            let round2 = a.ask_regions_to_save(true);
            assert!(round2 > round);
            a.regions.saves.resave = false;
            let b_chunks: Vec<_> = b
                .world
                .chunks
                .keys()
                .map(|&(x, z)| horizon_core::position::ChunkPos::new(x, z))
                .collect();
            a.take_region_back(&mut b, &b_chunks);
            assert!(
                mob_ids(a).contains(&902),
                "landing take_region_back force-adopts held parcels into server game"
            );
            assert!(
                a.regions.saves.resave,
                "landing a held parcel with parcel.saved < written must set resave = true"
            );
            a.save_entities(true).unwrap();
            assert_eq!(
                saved_copies(a, uuid_land),
                1,
                "landed held parcel entity reaches disk on save"
            );

            // Spares::give clears crossing and saves so a reused spare starts fresh.
            b.regions.saves.saved = 42;
            b.regions.saves.due = Some((43, true));
            b.regions.saves.resave = true;
            spares.give(b);
            let reused = spares.take().expect("reused spare");
            assert!(!reused.regions.crossing.has_parcels());
            assert_eq!(reused.regions.saves.saved, 0);
            assert_eq!(reused.regions.saves.due, None);
            assert!(!reused.regions.saves.resave);
        });
    });
}

/// B3: a limbo entity standing in an owned-but-unloaded chunk survives a terminal stop save
/// (merged with any existing on-disk entities in that chunk) without clobbering a live chunk
/// owned by another region.
#[test]
#[ignore = "daily"]
fn limbo_entity_in_unheld_chunk_survives_terminal_save_without_clobbering_live_lent_chunk() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = split_worker(a);
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();

            let far_chunk = (FAR as i32) >> 4;
            let b_chunk = (far_chunk, 0);
            let a_chunk = (0, 0);

            // Seed A's live chunk with cow 912 and save A.
            let uuid_a_live = [9, 1, 0, 2];
            a.mobs
                .push(Mob::new(912, cow.clone(), Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(912, uuid_a_live);
            a.save_entities(true).unwrap();
            assert_eq!(saved_copies(a, uuid_a_live), 1);

            // Seed B's chunk on disk with an existing cow 911, then unload `b_chunk` from B's
            // `world.chunks` while B still owns it in SectionMap.
            let uuid_existing = [9, 1, 0, 1];
            b.mobs.push(Mob::new(
                911,
                cow.clone(),
                Vec3::new(FAR + 2.5, 64.0, 2.5),
                0.0,
            ));
            b.persist.uuids.insert(911, uuid_existing);
            b.save_entities(true).unwrap();
            assert_eq!(saved_copies(&b, uuid_existing), 1);
            b.mobs.retain(|m| m.id != 911);
            b.world.chunks.remove(&b_chunk);
            assert!(!b.world.chunks.contains_key(&b_chunk));

            // Add limbo cow 910 in B's unloaded-but-owned chunk, AND a stray cow 913 standing in
            // A's live chunk (which B does not own).
            let uuid_limbo = [9, 1, 0, 0];
            b.mobs.push(Mob::new(
                910,
                cow.clone(),
                Vec3::new(FAR + 4.5, 64.0, 4.5),
                0.0,
            ));
            b.persist.uuids.insert(910, uuid_limbo);
            let uuid_stray_in_a = [9, 1, 0, 3];
            b.mobs
                .push(Mob::new(913, cow, Vec3::new(6.5, 64.0, 6.5), 0.0));
            b.persist.uuids.insert(913, uuid_stray_in_a);

            // Terminal stop save on B:
            b.stop_region().unwrap();

            assert_eq!(
                saved_copies(&b, uuid_limbo),
                1,
                "limbo entity in B's unloaded-but-owned chunk must reach disk on stop"
            );
            assert_eq!(
                saved_copies(&b, uuid_existing),
                1,
                "existing on-disk entity in B's unloaded chunk must not be clobbered"
            );
            assert_eq!(
                saved_copies(a, uuid_a_live),
                1,
                "A's live lent chunk must not be clobbered by B's stop write"
            );
            assert_eq!(
                saved_copies(a, uuid_stray_in_a),
                0,
                "B must not write into chunk owned by live region A"
            );
            let _ = a_chunk;
        });
    });
}

/// #27355: an entity teleported from a loaded chunk into an unloaded one survives a terminal
/// save even when no region worker is active; a live save still leaves unloaded chunks alone.
#[test]
#[ignore = "daily"]
fn terminal_save_writes_teleported_entity_in_unloaded_chunk_with_no_active_regions() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        assert!(
            !game.regions_active(),
            "precondition: the single-region path is active"
        );
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        let uuid = [9, 7, 0, 0];
        let at = Vec3::new(100000.5, 64.0, 4.5);
        let far_chunk = ((at.x.floor() as i32) >> 4, 0);
        let mut mob = Mob::new(999, cow, at, 0.0);
        mob.previous = at;
        game.mobs.push(mob);
        game.persist.uuids.insert(999, uuid);

        game.save_entities(true).unwrap();
        assert_eq!(
            saved_copies_in(game, uuid, &[far_chunk]),
            0,
            "a live save must not write an entity in an unloaded chunk"
        );
        game.save_entities_with(true, true).unwrap();
        assert_eq!(
            saved_copies_in(game, uuid, &[far_chunk]),
            1,
            "a terminal save must write the entity into its unloaded chunk"
        );
        assert_eq!(
            saved_copies_in(game, uuid, &[(0, 0)]),
            0,
            "the old loaded chunk must not keep the teleported entity"
        );
    });
}

/// B2: server game with 0 local entities + 2 lent entities does NOT trigger false-positive
/// `save lost entities`, while a genuine partial loss IS flagged with per-entity diagnostics.
#[test]
#[ignore = "daily"]
fn entity_save_reconciliation_ignores_lent_regions_and_flags_partial_loss() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, shared, spares| {
            spares.give(spare);
            let born = a.region_topology().born.into_iter().next().unwrap();
            let mut b = born.game;
            b.regions.worker = true;
            // Make `a` act as the server game holding 0 local entities while region `b` holds 2
            // lent entities in `b`'s sections.
            a.regions.worker = false;
            a.regions.link = None;
            a.mobs.clear();
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            b.mobs.push(Mob::new(
                920,
                cow.clone(),
                Vec3::new(FAR + 2.5, 64.0, 2.5),
                0.0,
            ));
            b.mobs.push(Mob::new(
                921,
                cow.clone(),
                Vec3::new(FAR + 4.5, 64.0, 4.5),
                0.0,
            ));
            let mut slot = super::regions::Slot::new(b, born.id);
            slot.entities = 2;
            let lent: std::sync::Arc<horizon_client::fast_hash::FxHashSet<(i32, i32)>> =
                std::sync::Arc::new(
                    slot.game
                        .as_ref()
                        .unwrap()
                        .world
                        .chunks
                        .keys()
                        .copied()
                        .collect(),
                );
            a.streaming.lent = Some(std::sync::Arc::clone(&lent));
            a.regions.resident.insert(
                a.dim,
                super::regions::ResidentSet {
                    games: vec![slot],
                    lent,
                    shared: std::sync::Arc::clone(&shared),
                },
            );
            assert_eq!(
                a.expected_saveable_entity_count(false),
                0,
                "server game with 0 local entities + 2 lent entities expects 0 of its own"
            );
            let held_keys: std::collections::HashSet<_> = a.world.chunks.keys().copied().collect();
            let inv = a.collect_save_entity_inventory();
            let empty_written = horizon_client::fast_hash::FxHashMap::default();
            let audit = a.reconcile_entity_save(&inv, &held_keys, &empty_written, false);
            assert_eq!(audit.expected, 0);
            assert_eq!(audit.missing, 0);
            assert!(
                !audit.has_loss(false),
                "0 local + 2 lent must not trigger false-positive loss"
            );

            // Genuine partial loss: 2 local saveable entities (one listed mob + one off-walk
            // end crystal) in a held, server-owned chunk; only 1 appears in `written_ids`.
            a.regions.resident.clear();
            a.streaming.lent = None;
            a.mobs
                .push(Mob::new(922, cow, Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.crystals.push(super::dragon::Crystal {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id: 923,
                position: Vec3::new(6.5, 64.0, 6.5),
                show_bottom: true,
                time: 0,
                beam: None,
                invulnerable: false,
                fire_ticks: 0,
                fall: (false, 0.0),
                motion: Vec3::ZERO,
                rotation: [0.0; 2],
            });
            let held_keys: std::collections::HashSet<_> = a.world.chunks.keys().copied().collect();
            let inv = a.collect_save_entity_inventory();
            let mut partial_written = horizon_client::fast_hash::FxHashMap::default();
            partial_written.insert(922, (0, 0));
            let partial = a.reconcile_entity_save(&inv, &held_keys, &partial_written, false);
            assert_eq!(partial.expected, 2);
            assert_eq!(partial.written, 1);
            assert_eq!(partial.missing, 1);
            assert!(
                partial.has_loss(false),
                "partial loss (1 of 2 missing) must be flagged"
            );
            assert!(
                partial
                    .sample
                    .iter()
                    .any(|s| s.contains("missing-from-held-chunk") && s.contains("#923")),
                "diagnostic sample must name missing off-walk entity with reason: {:?}",
                partial.sample
            );
        });
    });
}

/// B6: `let_region_go` rescues a dead region's held parcels back to the server game so never-
/// written entities aren't lost, and an abandoned region's write fence prevents stale commits from
/// overwriting a replacement region's newer files.
#[test]
#[ignore = "daily"]
fn let_region_go_rescues_held_parcels_and_fence_blocks_abandoned_writes() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, shared, spares| {
            spares.give(spare);
            let born = a.region_topology().born.into_iter().next().unwrap();
            let mut b = born.game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
            b.world_root = a.world_root.clone();
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();

            // Part 1: B holds a never-written cow 930 in a held parcel, then watchdog lets B go.
            a.take_save_ask((1, 1));
            a.save_region_if_due();
            b.take_save_ask((1, 1));
            let uuid_rescued = [9, 3, 0, 0];
            a.mobs
                .push(Mob::new(930, cow.clone(), Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(930, uuid_rescued);
            cross(a, &mut b, FAR, &[930]);
            assert!(!mob_ids(&b).contains(&930), "cow 930 is held in B");

            // Check abandoned write fence BEFORE forgetting B: write a replacement entity to
            // disk, mark B abandoned, and verify B's save_level_pass and save_entities_with are
            // rejected without touching disk.
            let abandoned = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            b.regions.abandoned = Some(std::sync::Arc::clone(&abandoned));
            let far_chunk = (FAR as i32) >> 4;
            let uuid_replacement = [9, 3, 0, 9];
            let replacement_tag = horizon_core::nbt::Tag::compound([
                ("id", horizon_core::nbt::Tag::String("minecraft:cow".into())),
                (
                    "UUID",
                    horizon_core::nbt::Tag::IntArray(uuid_replacement.to_vec()),
                ),
            ]);
            b.save
                .save_entities(vec![((far_chunk, 0), vec![replacement_tag])])
                .unwrap();
            abandoned.store(true, std::sync::atomic::Ordering::Release);
            assert!(
                b.save_level_pass(true, true, true).is_err(),
                "abandoned region save_level_pass must be fenced"
            );
            assert!(
                b.save_entities_with(true, true).is_err(),
                "abandoned region save_entities_with must be fenced"
            );
            assert_eq!(
                saved_copies(&b, uuid_replacement),
                1,
                "replacement region's file must remain intact after fenced abandoned write"
            );

            // Reset `abandoned` and hand B to `let_region_go` (failed-tick path with `Some(b)`).
            abandoned.store(false, std::sync::atomic::Ordering::Release);
            a.regions.worker = false;
            a.regions.link = None;
            let slot = super::regions::Slot::new(b, born.id);
            let mut set = super::regions::ResidentSet {
                games: vec![slot],
                lent: std::sync::Arc::default(),
                shared: std::sync::Arc::clone(&shared),
            };
            a.let_region_go(&mut set, 0, None, "test failed tick");
            assert_eq!(
                a.regions.crossing.waiting_entities_in_dim(a.dim),
                1,
                "let_region_go rescued B's held parcel into server game's waiting queue"
            );
            // Terminal write on server game adopts the rescued parcel and writes cow 930 to disk.
            a.adopt_parcels_for_terminal_write();
            assert!(mob_ids(a).contains(&930), "server adopted rescued cow 930");
            a.save_entities_with(true, true).unwrap();
            assert_eq!(
                saved_copies(a, uuid_rescued),
                1,
                "rescued held parcel entity reached disk"
            );
        });
    });
}

/// What a region hands over and writes at the end of a tick, first by one that is alive (`let_go` false: all of it
/// arrives), then by one the watchdog let go before (true: none of it does): an entity in another region's ground, a
/// player teleported there, the entities of a chunk it unloads, and the file of a player who leaves.
fn hands_over_and_writes(let_go: bool) {
    use super::region_tasks::Arrival;
    use horizon_client::lan::playerdata;
    use std::sync::{Arc, atomic::AtomicBool};
    crate::game::region_teleport_tests::on_server_stack(move || {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let b = a.region_topology().born.into_iter().next().unwrap();
            let conn = guest_conns(a)[0];
            let uuid = a.lan.as_ref().unwrap().hub.guest(conn).unwrap().uuid;
            // Saved before the hang: a cow in the chunk that is unloaded later, and the player's file.
            let (old, new) = ([9, 4, 0, 1], [9, 4, 0, 2]);
            let tag = horizon_core::nbt::Tag::compound([
                ("id", horizon_core::nbt::Tag::String("minecraft:cow".into())),
                ("UUID", horizon_core::nbt::Tag::IntArray(old.to_vec())),
            ]);
            a.save.save_entities(vec![((0, 0), vec![tag])]).unwrap();
            a.world_root = a.save.root.clone();
            let file = playerdata::path(&a.world_root, uuid);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, b"as the last save left it").unwrap();

            a.regions.abandoned = Some(Arc::new(AtomicBool::new(let_go)));
            a.player_autosaves.abandoned = a.regions.abandoned.clone();

            let mut guest = a.lan.as_mut().unwrap().hub.guests.take_for_save(0);
            a.save_guest(&mut guest);
            a.lan.as_mut().unwrap().hub.guests.insert(0, guest);
            let kept = std::fs::read(&file).unwrap() == b"as the last save left it";
            assert_eq!(kept, let_go, "the leaving player's file");

            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            a.mobs.clear();
            a.mobs
                .push(Mob::new(940, cow.clone(), Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(940, new);
            let chunk = Arc::clone(&a.world.chunks[&(0, 0)]);
            a.unload_entities(&[chunk]);
            a.save.flush().unwrap();
            assert_eq!(
                [saved_copies(a, old), saved_copies(a, new)],
                if let_go { [1, 0] } else { [0, 1] },
                "the unloaded chunk's entities"
            );

            a.mobs
                .push(Mob::new(941, cow, Vec3::new(4.5, 64.0, 4.5), 0.0));
            shift(a, FAR, &[941]);
            a.hand_off_strays(None);
            assert_eq!(a.regions.tasks.has_parcels(b.id), !let_go, "the entity");

            a.teleport_player_task(
                uuid,
                Arrival {
                    dim: a.dim,
                    position: [FAR + 3.5, 64.0, 5.5],
                    rotation: None,
                    keep_motion: false,
                },
            );
            assert_eq!(a.regions.tasks.has_transfers(b.id), !let_go, "the player");
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_region_hands_over_and_writes_what_it_holds_until_it_is_let_go() {
    hands_over_and_writes(false);
    hands_over_and_writes(true);
}

/// Regression for terminal vs non-shutdown saves: a live `save-all flush` (`drain = true`,
/// `terminal_shutdown = false`) must NOT write a live limbo entity to an unheld chunk on disk or
/// force-adopt round-gated held parcels, while a real `stop_region` shutdown MUST do both.
#[test]
#[ignore = "daily"]
fn non_shutdown_save_all_does_not_write_limbo_entity_while_stop_region_does() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = split_worker(a);
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();

            // Put B at saved=0 while A has saved round 1, then send a held parcel (cow 941) to B.
            a.take_save_ask((1, 1));
            a.save_region_if_due();
            b.take_save_ask((1, 1));
            let uuid_held = [9, 4, 0, 1];
            a.mobs
                .push(Mob::new(941, cow.clone(), Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(941, uuid_held);
            cross(a, &mut b, FAR, &[941]);
            assert!(!mob_ids(&b).contains(&941), "precondition: cow 941 is held");

            // Unload B's far chunk from `world.chunks` while B still owns it in SectionMap, and
            // place live limbo cow 940 inside that unheld chunk.
            let far_chunk = (FAR as i32) >> 4;
            let b_chunk = (far_chunk, 0);
            b.world.chunks.remove(&b_chunk);
            assert!(!b.world.chunks.contains_key(&b_chunk));
            let uuid_limbo = [9, 4, 0, 0];
            b.mobs
                .push(Mob::new(940, cow, Vec3::new(FAR + 4.5, 64.0, 4.5), 0.0));
            b.persist.uuids.insert(940, uuid_limbo);

            // Non-shutdown `drain = true, durable = true` save (`save_level(true)` / `save-all flush`):
            // must NOT write limbo cow 940 to the unheld chunk on disk and must NOT force-adopt
            // round-gated held parcel cow 941.
            b.save_level(true).unwrap();
            assert_eq!(
                saved_copies(&b, uuid_limbo),
                0,
                "non-shutdown save-all flush must not write a live limbo entity to an unheld chunk"
            );
            assert!(
                !mob_ids(&b).contains(&941),
                "non-shutdown save-all flush must not bypass round gating for held parcels"
            );
            assert_eq!(
                saved_copies(&b, uuid_held),
                0,
                "round-gated held parcel must stay off disk during non-shutdown save"
            );

            // Real shutdown (`stop_region`): DOES force-adopt held parcels and write limbo entities.
            b.stop_region().unwrap();
            assert_eq!(
                saved_copies(&b, uuid_limbo),
                1,
                "real stop_region shutdown must write limbo entity to disk"
            );
            assert!(
                mob_ids(&b).contains(&941),
                "real stop_region shutdown must adopt held parcel"
            );
            assert_eq!(
                saved_copies(&b, uuid_held),
                1,
                "real stop_region shutdown must write adopted held parcel to disk"
            );
        });
    });
}

/// Regression for B4 wait-loop hardening: a failed parked region save breaks cleanly out of
/// `wait_for_region_saves` without retrying until `hang_limit()`, and a panicking parked inbox
/// task is caught by `try_parked_save` without crashing the server thread.
#[test]
#[ignore = "daily"]
fn save_all_flush_handles_parked_panic_and_save_failure_without_spinning() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, shared, spares| {
            spares.give(spare);
            let born = a.region_topology().born.into_iter().next().unwrap();
            let mut b = born.game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
            a.regions.worker = false;
            a.regions.link = None;

            // Sub-case 1: a parked region whose save fails (lifted entity pass on its PassOwner)
            // breaks cleanly out of `wait_for_region_saves` instead of spinning for `hang_limit()`.
            let slot = super::regions::Slot::new(b, born.id);
            a.regions.resident.insert(
                a.dim,
                super::regions::ResidentSet {
                    games: vec![slot],
                    lent: std::sync::Arc::default(),
                    shared: std::sync::Arc::clone(&shared),
                },
            );
            let round = a.ask_regions_to_save(true);
            let began = std::time::Instant::now();
            super::region_cell::HANG_LIMIT.with(|limit| {
                limit.set(Some(std::time::Duration::from_secs(10)));
            });
            {
                let _scope = a.regions.resident.get(&a.dim).unwrap().games[0]
                    .game
                    .as_deref()
                    .unwrap()
                    .regions
                    .pass_owner
                    .scope();
                let _lease = horizon_client::join_seq::visibility::PassLease::enter();
                assert!(a.wait_for_region_saves(round, None).is_err());
            }
            super::region_cell::HANG_LIMIT.with(|limit| limit.set(None));
            assert!(
                began.elapsed() < std::time::Duration::from_secs(2),
                "failed parked save must break out immediately without spinning to hang_limit: took {:?}",
                began.elapsed()
            );

            // Sub-case 2: a panicking inbox task on a parked RegionCell is caught by
            // `try_parked_save` without unwinding onto the server thread.
            let mut set = a.regions.resident.remove(&a.dim).unwrap();
            let mut slot = set.games.remove(0);
            let b_game = slot.game.take().unwrap();
            slot.cell.park_for_test(b_game);
            slot.cell.post(|_| panic!("simulated region inbox panic"));
            let wait = slot.cell.try_parked_save((round + 1, round + 1), round + 1);
            assert!(
                matches!(wait, super::region_cell::SaveWait::Gone),
                "panicking parked inbox task must report SaveWait::Gone"
            );
            assert!(
                matches!(
                    slot.cell.watch(),
                    super::region_cell::Watch::Failed(_, Some(_))
                ),
                "panicking parked inbox task must mark cell failed and retain game for watchdog rescue"
            );
        });
    });
}

/// Regression for #24805 follow-up (2A): once a region is abandoned by the watchdog and the server
/// recovers its raids / End dragon fight and saves newer state, a resuming abandoned thread calling
/// `write_shared_raids`, `save_raids`, or `save_fight` must not overwrite the recovered files.
#[test]
#[ignore = "daily"]
fn abandoned_region_cannot_overwrite_recovered_raids_or_dragon_fight() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let born = a.region_topology().born.into_iter().next().unwrap();
            let mut b = born.game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
            b.world_root = a.world_root.clone();

            let abandoned = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            b.regions.abandoned = Some(std::sync::Arc::clone(&abandoned));

            // 1. Raids: B holds a stale raid (center x=100), server recovers and writes newer
            // state for it (center x=999). Abandoned B must not overwrite `raids.dat`.
            let raids_path = a.raids_path(a.dim);
            b.load_raids();
            let (id, _) = b.raiding.raids.create_or_extend([100, 64, 0], 2, None, 1);
            b.post_raids_copy();

            abandoned.store(true, std::sync::atomic::Ordering::Release);
            a.recover_level_owned(born.id);
            a.load_raids();
            assert_eq!(
                a.raiding.raids.map.get(&id).map(|r| r.center),
                Some([100, 64, 0]),
                "the server takes the abandoned region's raid back"
            );
            let mut newer_raid = horizon_client::raid::Raid::new([999, 64, 0], 2, 2);
            newer_raid.groups_spawned = 3;
            a.raiding.raids.map.insert(id, newer_raid);
            a.raiding.raids.dirty = true;
            assert!(a.write_shared_raids(&raids_path));

            // Resuming abandoned B tries to commit stale raids directly.
            assert!(
                !b.write_shared_raids(&raids_path),
                "abandoned region write_shared_raids must refuse commit"
            );
            b.save_raids();
            let disk_raids = horizon_client::save::read_saved_dat(&raids_path)
                .and_then(|t| t.get("data").cloned())
                .map(|d| horizon_client::raid::Raids::from_nbt(&d, 0))
                .expect("raids.dat must exist");
            assert_eq!(
                disk_raids
                    .map
                    .get(&id)
                    .map(|r| (r.center, r.groups_spawned)),
                Some(([999, 64, 0], 3)),
                "abandoned region must not overwrite newer recovered raids.dat"
            );

            // 2. Dragon fight: server writes newer `killed = true`; abandoned B holding stale
            // `killed = false` must not overwrite `ender_dragon_fight.dat`.
            let fight_path = a.fight_path();
            a.fight = super::dragon::Fight::default();
            a.fight.loaded = true;
            a.fight.killed = true;
            a.fight.previously_killed = true;
            a.fight.dirty = true;
            a.save_fight();

            b.fight = super::dragon::Fight::default();
            b.fight.loaded = true;
            b.fight.killed = false;
            b.fight.previously_killed = false;
            b.fight.dirty = true;
            b.save_fight();
            assert!(
                b.fight.dirty,
                "abandoned region save_fight must not mark fight clean or write file"
            );
            let disk_fight = horizon_client::save::read_saved_dat(&fight_path)
                .and_then(|t| t.get("data").cloned())
                .expect("ender_dragon_fight.dat must exist");
            assert_eq!(
                disk_fight.get("dragon_killed"),
                Some(&horizon_core::nbt::Tag::Byte(1)),
                "abandoned region must not overwrite newer recovered dragon fight file"
            );
        });
    });
}

/// Regression for #24805 follow-up (2B): a fresh XP orb without a pre-existing UUID in
/// `persist.uuids` must remember the UUID generated on its first save, so repeated terminal saves
/// into an unheld limbo chunk update one record instead of duplicating XP on disk.
#[test]
#[ignore = "daily"]
fn fresh_xp_orb_persists_uuid_without_duplicating_across_terminal_limbo_saves() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);

            let far_chunk = (FAR as i32) >> 4;
            b.world.chunks.remove(&(far_chunk, 0));
            let orb_id = 955;
            b.orbs.push(horizon_client::entities::ExperienceOrb::new(
                orb_id,
                Vec3::new(FAR + 2.5, 64.0, 2.5),
                Vec3::ZERO,
                17,
            ));
            assert!(!b.persist.uuids.contains_key(&orb_id));

            b.save_entities_with(true, true).unwrap();
            let assigned = *b
                .persist
                .uuids
                .get(&orb_id)
                .expect("first save_orb must record the generated UUID in persist.uuids");
            b.save_entities_with(true, true).unwrap();
            assert_eq!(
                b.persist.uuids.get(&orb_id).copied(),
                Some(assigned),
                "second save must reuse the same UUID"
            );

            let on_disk = b.save.load_entities(far_chunk, 0);
            let orbs: Vec<_> = on_disk
                .iter()
                .filter(|t| {
                    t.get("id")
                        == Some(&horizon_core::nbt::Tag::String(
                            "minecraft:experience_orb".into(),
                        ))
                })
                .collect();
            assert_eq!(
                orbs.len(),
                1,
                "repeated terminal limbo saves must not duplicate a fresh XP orb on disk"
            );
        });
    });
}

/// Regression for #24805 follow-up (2C): a terminal limbo merge that hits an on-disk entity record of
/// an unknown compression type must return an error, preserve the file on disk, still save healthy held chunks,
/// and succeed once the chunk becomes readable again.
#[test]
#[ignore = "daily"]
fn terminal_limbo_merge_surfaces_read_failure_without_clobbering_disk() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = split_worker(a);
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();

            let far_chunk = (FAR as i32) >> 4;
            // Put one live cow in held chunk `(far_chunk, 0)` and one limbo cow in unheld,
            // unowned chunk `(limbo_chunk, 0)` in a distinct region file so corrupting the
            // limbo chunk's region file cannot overlap the held chunk's region file.
            let limbo_chunk = far_chunk + 32;
            let uuid_held = [9, 6, 0, 1];
            let uuid_limbo = [9, 6, 0, 2];
            b.mobs.push(Mob::new(
                961,
                cow.clone(),
                Vec3::new(FAR + 2.5, 64.0, 2.5),
                0.0,
            ));
            b.persist.uuids.insert(961, uuid_held);
            b.mobs.push(Mob::new(
                962,
                cow,
                Vec3::new(f64::from(limbo_chunk * 16) + 2.5, 64.0, 2.5),
                0.0,
            ));
            b.persist.uuids.insert(962, uuid_limbo);

            // The record of `(limbo_chunk, 0)` on disk has a compression type nobody knows.
            let rx = limbo_chunk.div_euclid(32);
            let lx = limbo_chunk.rem_euclid(32) as usize;
            let entities_dir = b.save.root.join("entities");
            std::fs::create_dir_all(&entities_dir).unwrap();
            let region_path = entities_dir.join(format!("r.{rx}.0.mca"));
            let mut corrupt = vec![0u8; 3 * 4096];
            corrupt[lx * 4..lx * 4 + 4].copy_from_slice(&((2u32 << 8) | 1u32).to_be_bytes());
            let s2 = 2 * 4096;
            corrupt[s2..s2 + 4].copy_from_slice(&16u32.to_be_bytes());
            corrupt[s2 + 4] = 127;
            corrupt[s2 + 5..s2 + 20].fill(0xFF);
            std::fs::write(&region_path, &corrupt).unwrap();

            assert!(
                b.save_entities_with(true, true).is_err(),
                "terminal limbo merge with unreadable chunk must return Err"
            );
            assert_eq!(
                std::fs::read(&region_path).unwrap(),
                corrupt,
                "corrupt entity file must remain protected on disk"
            );
            assert_eq!(
                saved_copies(&b, uuid_held),
                1,
                "healthy held chunk in the same terminal save must still persist"
            );
            // A terminal shutdown save (`save_game_for_shutdown_if_storage_healthy`) must still
            // write `level.dat` even when a corrupt limbo entity chunk causes an error to be
            // returned at the end.
            let level_dat = b.world_root.join("level.dat");
            let _ = std::fs::remove_file(&level_dat);
            assert!(
                b.save_game_for_shutdown_if_storage_healthy().is_err(),
                "shutdown save must still surface the unreadable limbo chunk error"
            );
            assert!(
                level_dat.exists(),
                "shutdown save must still write level.dat despite a corrupt limbo entity chunk"
            );

            // Once the corrupt file is cleared and the level reopens its save handle, a retry
            // succeeds and writes the limbo cow.
            std::fs::remove_file(&region_path).unwrap();
            b.save = std::sync::Arc::new(horizon_client::save::SaveDir::new(
                b.save.root.clone(),
                horizon_client::chunk::LevelShape::OVERWORLD,
            ));
            b.save_entities_with(true, true).unwrap();
            assert_eq!(
                saved_copies_in(&b, uuid_limbo, &[(limbo_chunk, 0)]),
                1,
                "limbo cow must persist once the entity chunk becomes readable again"
            );
        });
    });
}

/// Regression for `/list` with regions enabled: console `/list` on the global server game lists
/// players held by worker regions even when the global hub holds 0 local players, while a
/// non-privileged player's `/list` excludes cross-region vanished players.
#[test]
#[ignore = "daily"]
fn list_command_includes_worker_region_players_and_respects_cross_region_vanish() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;

            // Make a the global command host. Otherwise it forwards /list to an absent server.
            a.regions.worker = false;
            a.regions.link = None;
            // This fixture skips the ticks that publish the guests to other hubs.
            a.lan.as_ref().unwrap().hub.publish_roster();
            b.lan.as_ref().unwrap().hub.publish_roster();
            let list_ctx = a.ui.dispatcher.0.parse("list", &a.ui.registries).context;

            // Server console `/list` on `a`: `a` holds guest 12 locally, `b` holds guest 13 in a
            // worker region. Both must appear in console `/list`.
            let console_count = a.cmd_list(&list_ctx).unwrap();
            assert_eq!(
                console_count, 2,
                "console /list must count both local and worker-region players"
            );

            // Vanish guest 13 in worker region `b` behind a permission node that guest 12 lacks.
            let node =
                mod_api::PermissionNode::new("staff.see", mod_api::PermissionValueType::Boolean);
            let staff = b.player(13).unwrap();
            assert!(b.player_hide_node(staff, Some(&node)));

            // Console still sees both players.
            assert_eq!(
                a.cmd_list(&list_ctx).unwrap(),
                2,
                "privileged console /list must still see vanished players across regions"
            );

            // Non-privileged guest 12 running `/list` sees only themselves (1), not vanished 13.
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.permission = 0)
                .unwrap();
            let guest_count = a.as_guest(12, |g| g.cmd_list(&list_ctx).unwrap()).unwrap();
            assert_eq!(
                guest_count, 1,
                "non-privileged guest /list must exclude cross-region vanished players"
            );

            // A console command invoked while a guest turn is active (`lan_acting = Some(12)`)
            // must select the console viewer from `command_source` instead of filtering by guest 12.
            let (console_ran, console_lines) = a
                .as_guest(12, |g| g.run_console_command("list", true))
                .unwrap();
            assert!(console_ran);
            assert!(
                console_lines.iter().any(|line| line.plain().contains("2")),
                "console /list during a guest turn must list both players, got: {:?}",
                console_lines.iter().map(|l| l.plain()).collect::<Vec<_>>()
            );

            // Far player 13 (in worker region `b`) must be classified as online by SERVER's
            // permission host so online-only permission handlers evaluate consistently.
            assert!(
                super::native_permissions::PermissionHost::online_level(&*a, staff.uuid())
                    .is_some(),
                "far worker-region player must be online in SERVER's PermissionHost"
            );

            // A non-console acting guest whose connection is absent must fail closed (0),
            // never falling back to the privileged console view.
            let prev_acting = a.lan_acting.replace(999);
            let missing_count = a.cmd_list(&list_ctx).unwrap();
            a.lan_acting = prev_acting;
            assert_eq!(
                missing_count, 0,
                "missing acting guest must fail closed instead of leaking hidden players"
            );
        });
    });
}

/// An ender pearl player 12 threw, hanging in the air at `x` in `game`.
fn hanging_pearl(game: &mut Game<'_>, x: f64) {
    let (tag, _) = horizon_core::nbt::parse_snbt(&format!(
        "{{id:\"minecraft:ender_pearl\",Pos:[{x}d,101.0d,5.5d],Motion:[0d,0d,0d],NoGravity:1b,\
         UUID:[I;7,7,7,1],Owner:[I;0,0,0,12]}}"
    ))
    .unwrap();
    game.load_throwable(tag, Some([7, 7, 7, 1]), None);
}

/// The chunk and remaining ticks of each `ENDER_PEARL` ticket `game` holds.
fn pearl_tickets(game: &Game<'_>) -> Vec<((i32, i32), i64)> {
    game.tickets
        .ender_pearl_tickets()
        .iter()
        .map(|t| (t.chunk, t.ticks_left))
        .collect()
}

/// A tick of `game` as far as its tickets and projectiles go.
fn tick_pearls(game: &mut Game<'_>) {
    game.update_chunk_tickets();
    game.tickets.tick_portal(|_| true);
    game.tick_projectiles_now().unwrap();
}

/// A region that splits: the pearl's ticket goes with the pearl, survives the server's settings the new
/// region gets before its first tick, and stays behind neither in the region it left nor, from the server's
/// own tickets, in the new one.
#[test]
#[ignore = "daily"]
fn a_split_takes_an_ender_pearls_ticket_along_and_leaves_no_copy() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            let mut server = super::regions::tests::spare_game(a);
            hanging_pearl(a, FAR + 5.5);
            a.tickets.add_ender_pearl((300, 0));
            // The first tick renews: 40, then nine ticks run down.
            for _ in 0..10 {
                tick_pearls(a);
            }
            assert_eq!(pearl_tickets(a), [((300, 0), 31)]);

            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            server.tickets.add_ender_pearl((0, 0));
            b.copy_tick_settings_from(&server);
            assert_eq!(pearl_tickets(&b), [((300, 0), 31)]);

            a.hand_off_strays(None);
            assert_eq!(pearl_tickets(a), [], "a stale copy stayed behind");
        });
    });
}

/// A pearl that flies over a border into ground no player is near goes on ticking there and renews its
/// ticket, and its sender keeps none.
#[test]
#[ignore = "daily"]
fn an_ender_pearl_goes_on_ticking_past_a_region_border_with_nobody_near() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            a.lan.as_ref().unwrap().hub.publish_roster();
            b.lan.as_mut().unwrap().hub.guests.remove(0);
            b.update_chunk_tickets();
            assert!(!b.tickets.levels().entity_ticking(300, 0));

            hanging_pearl(a, FAR - 0.3);
            a.creatures.projectiles.for_each_mut(|p| p.velocity.x = 0.5);
            a.tickets.add_ender_pearl((299, 0));
            tick_pearls(a);
            a.hand_off_strays(None);
            assert_eq!(a.creatures.projectiles.iter().count(), 0);
            assert_eq!(pearl_tickets(a), [], "the sender kept a ticket");

            b.run_region_tasks();
            assert_eq!(pearl_tickets(&b), [((300, 0), 40)]);
            b.creatures.projectiles.for_each_mut(|p| p.velocity.x = 0.0);
            // Longer than one ticket lasts.
            for tick in 0..60 {
                tick_pearls(&mut b);
                b.update_chunk_tickets();
                assert!(
                    b.tickets.levels().entity_ticking(300, 0),
                    "the pearl froze after {tick} ticks"
                );
            }
            assert_eq!(b.creatures.projectiles.iter().count(), 1);
        });
    });
}
