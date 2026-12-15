//! Entities crossing between regions (region_entities.rs): the hand-off, far references and pearls.
use super::Game;
use super::regions::tests::{guest_conns, mob_ids, region_of_two_far_players};
use horizon_client::mobs::leash::{Holder, Pending};
use horizon_client::mobs::{Mob, Who};
use horizon_core::geometry::Vec3;

/// How far apart the test's two regions stand (`region_of_two_far_players`).
const FAR: f64 = 4800.0;

/// Every entity of the kinds the test makes, by kind: ids sorted.
fn census(game: &Game<'_>) -> [Vec<u32>; 6] {
    let sorted = |mut v: Vec<u32>| {
        v.sort_unstable();
        v
    };
    [
        mob_ids(game),
        sorted(game.dropped.iter().map(|d| d.id).collect()),
        sorted(game.orbs.iter().map(|o| o.id).collect()),
        sorted(game.creatures.projectiles.iter().map(|p| p.id).collect()),
        sorted(game.boats.iter().map(|b| b.id).collect()),
        sorted(game.armor_stands.iter().map(|s| s.id).collect()),
    ]
}

/// Moves the entities `ids` of `game` by `dx` blocks along x.
fn shift(game: &mut Game<'_>, dx: f64, ids: &[u32]) {
    let moved = |id: u32| ids.contains(&id);
    for m in game.mobs.iter_mut().filter(|m| moved(m.id)) {
        m.position.x += dx;
    }
    for d in game.dropped.iter_mut().filter(|d| moved(d.id)) {
        d.position.x += dx;
    }
    for o in game.orbs.iter_mut().filter(|o| moved(o.id)) {
        o.position.x += dx;
    }
    game.creatures.projectiles.for_each_mut(|p| {
        if moved(p.id) {
            p.position.x += dx;
            p.previous.x += dx;
        }
    });
    game.boats.for_each_mut(|b| {
        if moved(b.id) {
            b.position.x += dx;
        }
    });
    for s in game.armor_stands.iter_mut().filter(|s| moved(s.id)) {
        s.position.x += dx;
    }
}

/// The entities `ids` of `from` move `dx` along x into the other region's ground: `from` hands them over at
/// the end of its tick, `to` takes them in at the start of its next.
fn cross(from: &mut Game<'_>, to: &mut Game<'_>, dx: f64, ids: &[u32]) {
    shift(from, dx, ids);
    from.hand_off_strays(None);
    to.run_region_tasks();
}

#[test]
#[ignore = "daily"]
fn entities_crossing_between_regions_a_thousand_times_are_neither_lost_nor_doubled() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            // A cow in a boat, and a cow on a lead another cow holds: each pair goes together.
            let boat = 610;
            a.boats.push(super::boats::Boat::new(
                boat,
                "oak".into(),
                Vec3::new(6.5, 64.0, 6.5),
                0.0,
            ));
            let mut rider = Mob::new(611, cow.clone(), Vec3::new(6.5, 64.4, 6.5), 0.0);
            rider.extra.mount = Some(boat);
            a.mobs.push(rider);
            let mut led = Mob::new(612, cow.clone(), Vec3::new(9.5, 64.0, 5.5), 0.0);
            led.extra.leash = Some(Holder::Mob(101));
            a.mobs.push(led);
            a.spawn_item_own(
                horizon_client::items::ItemStack::new("minecraft:stone", 3),
                [4.5, 64.0, 4.5],
                10,
            );
            a.orbs.push(horizon_client::entities::ExperienceOrb::new(
                613,
                Vec3::new(5.5, 64.0, 7.5),
                Vec3::default(),
                7,
            ));
            let mut pearl = horizon_client::projectiles::Projectile::new(
                horizon_client::projectiles::ProjectileKind::EnderPearl,
                Vec3::new(7.5, 70.0, 7.5),
                None,
            );
            pearl.id = 614;
            a.creatures.projectiles.push(pearl);
            a.armor_stands
                .push(horizon_client::entities::ArmorStand::new(
                    615,
                    Vec3::new(8.5, 64.0, 3.5),
                    0.0,
                ));
            a.persist.uuids.insert(611, [6, 1, 1, 1]);
            let whole = |a: &Game<'_>, b: &Game<'_>| {
                let (x, y) = (census(a), census(b));
                let mut all: [Vec<u32>; 6] = Default::default();
                for k in 0..6 {
                    all[k] = x[k].iter().chain(&y[k]).copied().collect();
                    all[k].sort_unstable();
                }
                all
            };
            let before = whole(a, &b);
            let on_a = census(a);
            let travellers: Vec<u32> = on_a.iter().flatten().copied().collect();
            for crossing in 0..1000 {
                // Everything A holds goes to B's ground, and back on the next crossing.
                if crossing % 2 == 0 {
                    cross(a, &mut b, FAR, &travellers);
                } else {
                    cross(&mut b, a, -FAR, &travellers);
                }
                assert_eq!(
                    whole(a, &b),
                    before,
                    "crossing {crossing}: nothing lost or doubled"
                );
            }
            // After an even number of crossings A holds what it held, with what is kept for it.
            assert_eq!(census(a), on_a);
            let rider = a.mobs.iter().find(|m| m.id == 611).unwrap();
            assert_eq!(rider.extra.mount, Some(boat));
            assert_eq!(a.persist.uuids.get(&611), Some(&[6, 1, 1, 1]));
            let led = a.mobs.iter().find(|m| m.id == 612).unwrap();
            assert_eq!(led.extra.leash, Some(Holder::Mob(101)));
            assert_eq!(mob_ids(&b), [202]);
            assert_eq!(
                a.regions
                    .crossing
                    .handed
                    .load(std::sync::atomic::Ordering::Relaxed),
                500 * on_a.iter().map(Vec::len).sum::<usize>() as u64
            );
            // The players stayed where they were: a tree with no player in it is all that moves.
            assert_eq!(guest_conns(a), [12]);
            assert_eq!(guest_conns(&b), [13]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_mob_handed_away_from_its_target_and_lead_holder_asks_for_them_and_lets_go_out_of_reach() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        use horizon_client::lan::playerdata::uuid_ints;
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            // A cow in a boat that drifted into B's ground: the boat takes it, away from the cow it targets and
            // from player 12, who holds its lead, both in A.
            let boat = 710;
            a.boats.push(super::boats::Boat::new(
                boat,
                "oak".into(),
                Vec3::new(FAR + 2.5, 64.0, 5.5),
                0.0,
            ));
            let mut m = Mob::new(701, cow, Vec3::new(FAR + 2.5, 64.4, 5.5), 0.0);
            m.extra.mount = Some(boat);
            m.ai.target = Some(Who::Mob(101));
            m.extra.leash = Some(Holder::Player);
            m.extra.leash_player = Some(uuid_ints(12));
            a.mobs.push(m);
            a.hand_off_strays(None);
            b.run_region_tasks();
            let m = b
                .mobs
                .iter()
                .find(|m| m.id == 701)
                .expect("handed to B with its boat");
            assert_eq!(m.extra.mount, Some(boat));
            // What stayed in A is a UUID now: its region is asked where it is.
            assert_eq!(m.ai.target, None);
            assert_eq!(m.extra.leash, None);
            assert_eq!(m.extra.leash_pending, Some(Pending::Uuid(uuid_ints(12))));
            assert!(
                b.far_leash_waits(701),
                "the lead is not dropped while A answers"
            );
            // A answers at its next tick; B reads the answer at its own: 4800 blocks is past the lead's reach and
            // the cow's follow range.
            a.run_region_tasks();
            b.resolve_far_refs();
            let m = b.mobs.iter().find(|m| m.id == 701).unwrap();
            assert_eq!(m.extra.leash_pending, None, "the lead broke");
            assert_eq!(m.ai.target, None);
            assert!(!b.far_leash_waits(701));
            assert!(
                b.dropped.iter().any(|d| &*d.stack.item == "minecraft:lead"),
                "a broken lead drops as an item"
            );
            assert!(b.regions.crossing.leashes_and_targets_are_empty());
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_pearl_that_lands_in_another_region_takes_its_thrower_there() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let born = a.region_topology().born.into_iter().next().unwrap();
            let mut b = born.game;
            // Player 12, in A, threw a pearl that landed in B's ground.
            let to = Vec3::new(FAR + 3.5, 66.0, 4.5);
            b.send_far_pearl(12, to);
            a.run_region_tasks();
            // A handed the player to B, which owns the place (the fixture's players take no damage).
            assert_eq!(guest_conns(a), Vec::<u32>::new());
            b.run_region_tasks();
            assert_eq!(guest_conns(&b), [12, 13]);
            let g = b.lan.as_ref().unwrap().hub.guest(12).unwrap();
            assert_eq!(g.position, [to.x, to.y, to.z]);
        });
    });
}

/// The saved copies of the entity with `uuid` in the chunks around the test's two regions, read by a save handle
/// opened afresh on the level's folder: what a reopened world finds.
fn saved_copies(game: &Game<'_>, uuid: [i32; 4]) -> usize {
    let reopened = horizon_client::save::SaveDir::new(
        game.save.root.clone(),
        horizon_client::save::LevelShape::OVERWORLD,
    );
    let wanted = horizon_core::nbt::Tag::IntArray(uuid.to_vec());
    let far_chunk = (FAR as i32) >> 4;
    [0, far_chunk]
        .into_iter()
        .flat_map(|cx| (cx - 1..=cx + 1).flat_map(move |x| (-1..=1).map(move |z| (x, z))))
        .flat_map(|(x, z)| reopened.load_entities(x, z))
        .filter(|t| t.get("UUID") == Some(&wanted))
        .count()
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
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            // As the server makes its spares (`collect_region_games`): a region game on the level's folder.
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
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

/// B1 + B5: a new entity (never written by its sender) in a held parcel survives the receiver's
/// `stop_region` write, survives `take_region_back` landing + save, prevents `region_is_spent`
/// from recycling the region prematurely, and `Spares::give` resets both `crossing` and `saves`.
#[test]
#[ignore = "daily"]
fn held_parcel_survives_stop_region_landing_and_spent_reuse() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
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
            b.stop_region();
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
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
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
            b.stop_region();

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
            let empty_written = horizon_client::fast_hash::FxHashSet::default();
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
            let mut partial_written = horizon_client::fast_hash::FxHashSet::default();
            partial_written.insert(922);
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

/// Regression for terminal vs non-shutdown saves: a live `save-all flush` (`drain = true`,
/// `terminal_shutdown = false`) must NOT write a live limbo entity to an unheld chunk on disk or
/// force-adopt round-gated held parcels, while a real `stop_region` shutdown MUST do both.
#[test]
#[ignore = "daily"]
fn non_shutdown_save_all_does_not_write_limbo_entity_while_stop_region_does() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;
            b.save = std::sync::Arc::clone(&a.save);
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
            b.stop_region();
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
                let _scope = a
                    .regions
                    .resident
                    .get(&a.dim)
                    .unwrap()
                    .games[0]
                    .game
                    .as_deref()
                    .unwrap()
                    .regions
                    .pass_owner
                    .scope();
                let _lease = horizon_client::join_seq::visibility::PassLease::enter();
                a.wait_for_region_saves(round);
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
                matches!(slot.cell.watch(), super::region_cell::Watch::Failed(_, Some(_))),
                "panicking parked inbox task must mark cell failed and retain game for watchdog rescue"
            );
        });
    });
}
