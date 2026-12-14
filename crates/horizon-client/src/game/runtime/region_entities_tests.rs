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
