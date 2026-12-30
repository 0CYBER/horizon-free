#[test]
#[ignore = "daily"]
fn terminal_handoff_merges_an_unloaded_column_in_another_workers_section() {
    stop_with_unloaded_column((301, 0), true, false);
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_merges_an_unloaded_column_on_server_ground() {
    stop_with_unloaded_column((2000, 0), false, false);
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_merges_a_lent_column_after_its_section_was_released() {
    stop_with_unloaded_column((2000, 0), false, true);
}

fn stop_with_unloaded_column(key: (i32, i32), worker_owned: bool, lent: bool) {
    crate::game::region_teleport_tests::on_server_stack(move || {
        region_of_two_far_players(|server, spare, shared, spares| {
            spares.give(spare);
            let mut b = server
                .region_topology()
                .born
                .into_iter()
                .next()
                .unwrap()
                .game;
            let mut a = super::regions::tests::spare_game(server);
            a.regions.link = server.regions.link.take();
            server.regions.worker = false;
            for w in [&mut a, &mut b] {
                w.regions.worker = true;
                w.save = server.save.clone();
                w.world_root = server.world_root.clone();
            }
            assert_eq!(b.world.chunks.remove(&key).is_some(), worker_owned);
            assert!(!server.world.chunks.contains_key(&key));
            assert!(!a.world.chunks.contains_key(&key));
            assert_eq!(a.chunk_owned_by_other_region(key), worker_owned);
            assert!(!b.chunk_owned_by_other_region(key));
            let old = [9, 3, 0, 0];
            let tag = horizon_core::nbt::Tag::compound([
                ("id", horizon_core::nbt::Tag::String("minecraft:cow".into())),
                ("UUID", horizon_core::nbt::Tag::IntArray(old.to_vec())),
            ]);
            server.save.save_entities(vec![(key, vec![tag])]).unwrap();
            let pos = Vec3::new(f64::from(key.0 * 16) + 2.5, 64., 4.);
            let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
            a.mobs.push(Mob::new(931, cow.clone(), pos, 0.));
            a.persist.uuids.insert(931, [9, 3, 1, 0]);
            server.mobs.push(Mob::new(932, cow, pos, 0.));
            server.persist.uuids.insert(932, [9, 3, 2, 0]);
            if !worker_owned && !lent {
                let home = (-1, 0);
                a.world
                    .chunks
                    .insert(home, server.world.chunks.remove(&home).unwrap());
                let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
                a.mobs
                    .push(Mob::new(933, cow.clone(), Vec3::new(-4., 64., 4.), 0.));
                a.persist.uuids.insert(933, old);
                b.mobs.push(Mob::new(934, cow, pos, 0.));
                b.persist.uuids.insert(934, [9, 3, 4, 0]);
            }
            let games = [a, b]
                .into_iter()
                .map(|w| {
                    let uid = w.queue_id();
                    super::regions::Slot::new(w, uid)
                })
                .collect();
            let on_server_ground = !worker_owned && !lent;
            let lent = std::sync::Arc::new(lent.then_some(key).into_iter().collect());
            server.streaming.lent = Some(std::sync::Arc::clone(&lent));
            server.regions.resident.insert(
                server.dim,
                super::regions::ResidentSet {
                    games,
                    lent,
                    shared,
                },
            );
            server.stop_regions();
            server.save_entities_with(true, true).unwrap();
            if on_server_ground {
                assert_eq!(saved_copies_in(server, [9, 3, 4, 0], &[key]), 1);
                assert_eq!(saved_copies_in(server, old, &[(-1, 0)]), 1);
                assert_eq!(saved_copies_in(server, old, &[key]), 0);
            } else {
                assert_eq!(saved_copies_in(server, old, &[key]), 1);
            }
            for uuid in [[9, 3, 1, 0], [9, 3, 2, 0]] {
                assert_eq!(saved_copies_in(server, uuid, &[key]), 1, "{uuid:?}");
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn parcel_in_a_server_held_chunk_survives_both_terminal_writes() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, shared, spares| {
            spares.give(spare);
            let mut b = split_worker(a);
            // The server still has this column when B claims its section.
            let key = (301, 0);
            let column = b.world.chunks.remove(&key).unwrap();
            shared.set_server_held([key].into_iter());
            assert!(shared.server_holds(key));
            assert!(!b.chunk_owned_by_other_region(key));
            a.take_save_ask((1, 1));
            a.save_region_if_due();
            b.take_save_ask((1, 1));
            let uuid = [85, 6, 9, 1];
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            a.mobs
                .push(Mob::new(901, cow, Vec3::new(4.5, 64.0, 4.5), 0.0));
            a.persist.uuids.insert(901, uuid);
            cross(a, &mut b, FAR + 16., &[901]);
            assert!(!mob_ids(a).contains(&901));
            // Reuse the sender as the server, with the column it held before the claim.
            a.regions.worker = false;
            a.regions.link = None;
            let uid = b.queue_id();
            a.regions.resident.insert(
                a.dim,
                super::regions::ResidentSet {
                    games: vec![super::regions::Slot::new(b, uid)],
                    lent: Default::default(),
                    shared,
                },
            );
            a.world.chunks.insert(key, column);
            assert!(!a.chunk_owned_by_other_region(key));
            a.stop_regions();
            let slot = &a.regions.resident[&a.dim].games[0];
            assert!(slot.stopped);
            assert!(!mob_ids(slot.game.as_deref().unwrap()).contains(&901));
            assert!(mob_ids(a).contains(&901));
            a.save_entities_with(true, true).unwrap();
            assert_eq!(saved_copies_in(a, uuid, &[key]), 1);
        });
    });
}

#[test]
#[ignore = "daily"]
fn two_parked_regions_save_passengers_with_the_holder_of_the_column() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|server, mut first, _, _| {
            let mut second = super::regions::tests::spare_game(server);
            let mut holder = super::regions::tests::spare_game(server);
            let key = (20, 0);
            let pos = Vec3::new(322.5, 64., 4.);
            let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
            for w in [&mut first, &mut second, &mut holder] {
                w.regions.worker = true;
                w.save = server.save.clone();
                w.world_root = server.world_root.clone();
            }
            holder.world.chunks.insert(
                key,
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(key.0, key.1)),
            );
            holder.mobs.push(Mob::new(920, cow.clone(), pos, 0.));
            holder.persist.uuids.insert(920, [9, 2, 0, 0]);
            first
                .boats
                .push(super::boats::Boat::new(910, "oak".into(), pos, 0.));
            first.persist.uuids.insert(910, [9, 1, 0, 0]);
            let mut rider = Mob::new(911, cow.clone(), pos, 0.);
            rider.extra.mount = Some(910);
            first.mobs.push(rider);
            first.persist.uuids.insert(911, [9, 1, 1, 0]);
            second.mobs.push(Mob::new(921, cow.clone(), pos, 0.));
            second.persist.uuids.insert(921, [9, 2, 1, 0]);
            second.mobs.push(Mob::new(922, cow, pos, 0.));
            second.persist.uuids.insert(922, [9, 2, 0, 0]);
            server.stop_handover(
                &mut [&mut holder, &mut first, &mut second],
                &Default::default(),
            );
            assert!(first.boats.is_empty() && first.mobs.is_empty() && second.mobs.is_empty());
            assert_eq!(mob_ids(&holder), [911, 920, 921]);
            holder.save_entities_with(true, true).unwrap();
            let open = horizon_client::save::SaveDir::new(
                server.save.root.clone(),
                horizon_client::save::LevelShape::OVERWORLD,
            );
            let trees = open.try_load_entities(key.0, key.1).unwrap();
            use horizon_core::nbt::Tag;
            let ids = |t: &Tag| t.get("UUID").cloned();
            assert_eq!(trees.len(), 3);
            let boat = trees
                .iter()
                .find(|t| ids(t) == Some(Tag::IntArray(vec![9, 1, 0, 0])))
                .unwrap();
            let Some(Tag::List(riders)) = boat.get("Passengers") else {
                panic!("missing rider")
            };
            assert_eq!(
                riders.iter().map(ids).collect::<Vec<_>>(),
                [Some(Tag::IntArray(vec![9, 1, 1, 0]))]
            );
            assert_eq!(saved_copies_in(&holder, [9, 2, 0, 0], &[key]), 1);
            assert_eq!(saved_copies_in(&holder, [9, 2, 1, 0], &[key]), 1);
        });
    });
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_uses_the_cows_chunk_not_its_leash_anchor() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|server, mut w, _, _| {
            let at = Vec3::new(15.5, 64., 4.);
            let mut cow = Mob::new(
                931,
                server.res.mob_types().get("minecraft:cow").unwrap().clone(),
                at,
                0.,
            );
            cow.extra.leash = Some(Holder::Knot([16, 64, 4]));
            w.mobs.push(cow);
            w.persist.uuids.insert(931, [9, 3, 1, 0]);
            let column = server.world.chunks.remove(&(1, 0)).unwrap();
            w.world.chunks.insert((1, 0), column);
            server.stop_handover(&mut [&mut w], &Default::default());
            server.save_entities_with(true, true).unwrap();
            assert_eq!(saved_copies_in(server, [9, 3, 1, 0], &[(0, 0)]), 1);
        });
    });
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_unique_riders_and_skips_discarded_boats() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|server, mut w, _, _| {
            let at = Vec3::new(5.5, 64., 4.);
            let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
            let boat = |id| super::boats::Boat::new(id, "oak".into(), at, 0.);
            server.boats.push(boat(940));
            server.persist.uuids.insert(940, [9, 4, 0, 0]);
            server.mobs.push(Mob::new(943, cow.clone(), at, 0.));
            server.persist.uuids.insert(943, [9, 4, 3, 0]);
            w.save = server.save.clone();
            w.world
                .chunks
                .insert((1, 0), server.world.chunks.remove(&(1, 0)).unwrap());
            for (id, root, rider) in [(950, 0, 1), (952, 2, 3)] {
                w.boats.push(boat(id));
                w.persist.uuids.insert(id, [9, 4, root, 0]);
                let mut m = Mob::new(id + 1, cow.clone(), at, 0.);
                m.extra.mount = Some(id);
                if id == 950 {
                    m.position.x = 16.1;
                }
                w.mobs.push(m);
                w.persist.uuids.insert(id + 1, [9, 4, rider, 0]);
            }
            w.boats.push(boat(954));
            w.persist.uuids.insert(954, [9, 4, 4, 0]);
            w.persist.removals.push(super::commands::Target::Boat(954));
            server.stop_handover(&mut [&mut w], &Default::default());
            let unique = w.mobs.iter().find(|m| m.id == 951).unwrap();
            assert_eq!(unique.extra.mount, None);
            assert!(!server.boats.iter().any(|b| b.id == 954));
            server.save_entities_with(true, true).unwrap();
            w.save_entities_with(true, true).unwrap();
            use horizon_core::nbt::Tag;
            for id in 0..5 {
                assert_eq!(
                    saved_copies_in(server, [9, 4, id, 0], &[(0, 0), (1, 0)]),
                    usize::from(id != 4)
                );
            }
            assert_eq!(saved_copies_in(server, [9, 4, 1, 0], &[(1, 0)]), 1);
            let saved = server.save.load_entities(0, 0);
            let boat = saved
                .iter()
                .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 2, 0])))
                .unwrap();
            assert!(
                boat.get("Passengers")
                    .is_none_or(|p| matches!(p, Tag::List(r) if r.is_empty()))
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_leaves_the_ridden_boat_in_the_player_file() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|game, mut holder, _, _| {
            game.world_root = game.save.root.clone();
            holder.save = game.save.clone();
            let key = (1, 0);
            holder
                .world
                .chunks
                .insert(key, game.world.chunks.remove(&key).unwrap());
            let conn = guest_conns(game)[0];
            let hub = &mut game.lan.as_mut().unwrap().hub;
            let player = hub.guest(conn).unwrap().uuid;
            hub.update_guest(conn, |g| g.vehicle = Some(970)).unwrap();
            let uuid = [9, 7, 0, 0];
            game.boats.push(super::boats::Boat::new(
                970,
                "oak".into(),
                Vec3::new(16.1, 64., 4.),
                0.,
            ));
            game.persist.uuids.insert(970, uuid);
            let mut stray = super::regions::tests::spare_game(game);
            stray.boats.push(super::boats::Boat::new(
                971,
                "oak".into(),
                Vec3::new(16.1, 64., 4.),
                0.,
            ));
            stray.persist.uuids.insert(971, uuid);
            game.stop_handover(&mut [&mut holder, &mut stray], &Default::default());
            game.stop_players.get_or_insert_default();
            game.save_leaving_guests();
            holder.save_entities_with(true, true).unwrap();
            let file = horizon_client::lan::playerdata::path(&game.world_root, player);
            let saved = horizon_client::save::read_dat(&file).unwrap();
            assert_eq!(
                saved
                    .get("RootVehicle")
                    .and_then(|v| v.get("Entity"))
                    .and_then(|e| e.get("UUID")),
                Some(&horizon_core::nbt::Tag::IntArray(uuid.to_vec()))
            );
            assert_eq!(saved_copies_in(game, uuid, &[key]), 0);
        });
    });
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_leash_uuids_on_both_sides() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|game, mut holder, _, _| {
            holder.save = game.save.clone();
            holder
                .world
                .chunks
                .insert((1, 0), game.world.chunks.remove(&(1, 0)).unwrap());
            let mut boat = super::boats::Boat::new(980, "oak".into(), Vec3::new(16.1, 64., 4.), 0.);
            boat.leash = Some(Holder::Mob(101));
            game.boats.push(boat);
            game.persist.uuids.insert(980, [9, 8, 0, 0]);
            game.persist.uuids.insert(101, [1, 0, 1, 0]);
            let mut cow = Mob::new(
                981,
                game.res.mob_types().get("minecraft:cow").unwrap().clone(),
                Vec3::new(15.9, 64., 4.),
                0.,
            );
            cow.extra.leash = Some(Holder::Boat(980));
            game.mobs.push(cow);
            game.persist.uuids.insert(981, [9, 8, 1, 0]);
            game.stop_handover(&mut [&mut holder], &Default::default());
            holder.save_entities_with(true, true).unwrap();
            game.save_entities_with(true, true).unwrap();
            for (x, id, lead) in [
                (0, [9, 8, 1, 0], [9, 8, 0, 0]),
                (1, [9, 8, 0, 0], [1, 0, 1, 0]),
            ] {
                use horizon_core::nbt::Tag;
                let tags = game.save.try_load_entities(x, 0).unwrap();
                let tag = tags
                    .iter()
                    .find(|t| t.get("UUID") == Some(&Tag::IntArray(id.to_vec())))
                    .unwrap();
                assert_eq!(
                    tag.get("leash").and_then(|l| l.get("UUID")),
                    Some(&Tag::IntArray(lead.to_vec()))
                );
            }
        });
    });
}
/// Stop a server with one worker holding (301, 0), then read both saves afresh.
fn stop_at_border(
    setup: impl FnOnce(&mut Game<'_>, &mut Game<'_>) + Send + 'static,
) -> (Vec<horizon_core::nbt::Tag>, Vec<horizon_core::nbt::Tag>) {
    let (tx, rx) = std::sync::mpsc::channel();
    crate::game::region_teleport_tests::on_server_stack(move || {
        region_of_two_far_players(|server, spare, shared, spares| {
            spares.give(spare);
            let mut worker = server
                .region_topology()
                .born
                .into_iter()
                .next()
                .unwrap()
                .game;
            worker.regions.worker = true;
            worker.save = server.save.clone();
            worker.world_root = server.world_root.clone();
            server.regions.worker = false;
            shared
                .map
                .release_all(server.regions.link.take().unwrap().id);
            setup(server, &mut worker);
            let uid = worker.queue_id();
            server.regions.resident.insert(
                server.dim,
                super::regions::ResidentSet {
                    games: vec![super::regions::Slot::new(worker, uid)],
                    lent: Default::default(),
                    shared,
                },
            );
            server.stop_regions();
            server.save_entities_with(true, true).unwrap();
            let open = horizon_client::save::SaveDir::new(
                server.save.root.clone(),
                horizon_client::save::LevelShape::OVERWORLD,
            );
            tx.send((open.load_entities(0, 0), open.load_entities(301, 0)))
                .unwrap();
        });
    });
    rx.recv().unwrap()
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_carries_a_retained_passenger() {
    use horizon_core::nbt::Tag;
    let (_, saved) = stop_at_border(|server, _| {
        let pos = Vec3::new(FAR + 18., 64., 4.);
        server
            .boats
            .push(super::boats::Boat::new(941, "oak".into(), pos, 0.));
        server.persist.uuids.insert(941, [9, 4, 1, 0]);
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        let mut rider = Mob::new(942, cow, pos, 0.);
        rider.extra.mount = Some(941);
        server
            .persist
            .off_level
            .insert(942, super::persist::OffLevel::Mob(rider));
        server.persist.uuids.insert(942, [9, 4, 2, 0]);
        server
            .persist
            .raw
            .insert(942, Tag::compound([("Kept", Tag::Int(44))]));
    });
    let boat = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 1, 0])))
        .unwrap();
    let Some(Tag::List(riders)) = boat.get("Passengers") else {
        panic!("missing retained passenger")
    };
    assert_eq!(riders.len(), 1);
    assert_eq!(
        riders[0].get("UUID"),
        Some(&Tag::IntArray(vec![9, 4, 2, 0]))
    );
    assert_eq!(riders[0].get("Kept"), Some(&Tag::Int(44)));
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_preserves_the_crystals_loaded_fields() {
    use horizon_core::nbt::{Tag, parse_snbt};
    let (_, saved) = stop_at_border(|server, worker| {
        let (tag, _) = parse_snbt(
            r#"{id:"minecraft:end_crystal",Pos:[4818d,64d,4d],UUID:[I;9,4,3,0],PortalCooldown:77}"#,
        )
        .unwrap();
        server.spawn_loaded_entity((301, 0), tag, None);
        {
            let at = Vec3::new(4820., 64., 4.);
            let key = super::persist::anon_key("minecraft:end_crystal", at);
            worker
                .persist
                .anon
                .insert(key, (at, Tag::compound([("Kept", Tag::Int(60))])));
        }
        let (tag, _) = parse_snbt(
            r#"{id:"minecraft:end_crystal",Pos:[4820d,64d,4d],UUID:[I;9,4,8,0],PortalCooldown:50,Kept:50}"#,
        )
        .unwrap();
        server.spawn_loaded_entity((301, 0), tag, None);
    });
    let crystal = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 3, 0])))
        .unwrap();
    assert_eq!(crystal.get("PortalCooldown"), Some(&Tag::Int(77)));
    let second = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 8, 0])))
        .unwrap();
    assert_eq!(second.get("PortalCooldown"), Some(&Tag::Int(50)));
    assert_eq!(second.get("Kept"), Some(&Tag::Int(60)));
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_reads_a_repaired_destination_before_saving() {
    use horizon_core::nbt::{Tag, parse_snbt};
    let (_, saved) = stop_at_border(|server, worker| {
        let (tag, _) =
            parse_snbt(r#"{id:"minecraft:cow",Pos:[4818d,64d,4d],UUID:[I;9,4,4,0],Health:20f,Passengers:[{id:"minecraft:cow",Pos:[4818d,64d,4d],UUID:[I;9,4,7,0]}]}"#).unwrap();
        let (other, _) =
            parse_snbt(r#"{id:"minecraft:cow",Pos:[4819d,64d,4d],UUID:[I;9,4,5,0]}"#).unwrap();
        server
            .save
            .save_entities(vec![((301, 0), vec![tag, other])])
            .unwrap();
        std::sync::Arc::make_mut(worker.world.chunks.get_mut(&(301, 0)).unwrap()).entity_read =
            horizon_client::chunk::EntityRead::Unreadable;
        let (tag, _) =
            parse_snbt(r#"{id:"minecraft:cow",Pos:[4818d,64d,4d],UUID:[I;9,4,4,0],Health:4f}"#)
                .unwrap();
        server.spawn_loaded_entity((301, 0), tag, None);
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        server
            .mobs
            .push(Mob::new(946, cow, Vec3::new(FAR + 20., 64., 4.), 0.));
        server.persist.uuids.insert(946, [9, 4, 6, 0]);
    });
    let live = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 4, 0])))
        .unwrap();
    assert_eq!(live.get("Health"), Some(&Tag::Float(4f32.to_bits())));
    for n in 4..=7 {
        assert_eq!(
            saved
                .iter()
                .filter(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, n, 0])))
                .count(),
            1,
            "cow {n}"
        );
    }
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_the_shooter_of_a_projectile_that_stays() {
    use horizon_client::projectiles::{Projectile, ProjectileKind};
    use horizon_core::nbt::Tag;
    let (saved, _) = stop_at_border(|server, _| {
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        server
            .mobs
            .push(Mob::new(947, cow, Vec3::new(FAR + 20., 64., 4.), 0.));
        server.persist.uuids.insert(947, [9, 4, 7, 0]);
        let mut shot = Projectile::new(
            ProjectileKind::Snowball,
            Vec3::new(2., 64., 4.),
            Some(Who::Mob(947)),
        );
        shot.id = 948;
        server.creatures.projectiles.push(shot);
        server.persist.uuids.insert(948, [9, 4, 8, 0]);
    });
    let ball = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 8, 0])))
        .unwrap();
    assert_eq!(ball.get("Owner"), Some(&Tag::IntArray(vec![9, 4, 7, 0])));
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_the_primer_of_tnt_that_stays() {
    use horizon_core::{nbt::Tag, position::BlockPos};
    let (saved, _) = stop_at_border(|server, _| {
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        server
            .mobs
            .push(Mob::new(947, cow, Vec3::new(FAR + 20., 64., 4.), 0.));
        server.persist.uuids.insert(947, [9, 4, 7, 0]);
        server.add_primed_tnt(BlockPos::new(2, 64, 4), 0., 80, Some(Who::Mob(947)), None);
    });
    let tnt = saved
        .iter()
        .find(|t| t.get("id") == Some(&Tag::String("minecraft:tnt".into())))
        .unwrap();
    assert_eq!(tnt.get("owner"), Some(&Tag::IntArray(vec![9, 4, 7, 0])));
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_the_attacker_of_a_mob_that_stays() {
    use horizon_core::nbt::Tag;
    let (saved, _) = stop_at_border(|server, _| {
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        server.mobs.push(Mob::new(
            947,
            cow.clone(),
            Vec3::new(FAR + 20., 64., 4.),
            0.,
        ));
        server.persist.uuids.insert(947, [9, 4, 7, 0]);
        let mut hurt = Mob::new(948, cow, Vec3::new(2., 64., 4.), 0.);
        hurt.ai.last_hurt_by = Some(Who::Mob(947));
        hurt.ai.last_hurt_by_time = hurt.age as i32;
        server.mobs.push(hurt);
        server.persist.uuids.insert(948, [9, 4, 8, 0]);
    });
    let mob = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 8, 0])))
        .unwrap();
    assert_eq!(
        mob.get("last_hurt_by_mob"),
        Some(&Tag::IntArray(vec![9, 4, 7, 0]))
    );
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_anger_at_a_mob_in_another_game() {
    use horizon_core::nbt::Tag;
    let (saved, _) = stop_at_border(|server, _| {
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        server
            .mobs
            .push(Mob::new(947, cow, Vec3::new(FAR + 20., 64., 4.), 0.));
        server.persist.uuids.insert(947, [9, 4, 7, 0]);
        let pos = Vec3::new(2., 64., 4.);
        let wolf = server
            .res
            .mob_types()
            .get("minecraft:wolf")
            .unwrap()
            .clone();
        let mut wolf = Mob::new(948, wolf, pos, 0.);
        wolf.extra.anger = 80;
        wolf.extra.angry_at = Some(Who::Mob(947));
        server.mobs.push(wolf);
        let warden = server
            .res
            .mob_types()
            .get("minecraft:warden")
            .unwrap()
            .clone();
        let mut warden = Mob::new(949, warden, pos, 0.);
        warden
            .extra
            .warden
            .get_or_insert_with(Default::default)
            .anger
            .increase(Who::Mob(947), 70);
        server.mobs.push(warden);
    });
    let entity = |kind: &str| {
        saved
            .iter()
            .find(|t| t.get("id") == Some(&Tag::String(kind.into())))
            .unwrap()
    };
    let target = Tag::IntArray(vec![9, 4, 7, 0]);
    assert_eq!(entity("minecraft:wolf").get("angry_at"), Some(&target));
    let Some(Tag::List(suspects)) = entity("minecraft:warden")
        .get("anger")
        .and_then(|a| a.get("suspects"))
    else {
        panic!("missing suspects")
    };
    assert_eq!(suspects[0].get("uuid"), Some(&target));
}

#[test]
#[ignore = "daily"]
fn a_crossed_crystal_keeps_its_progress_when_its_region_absorbs_the_sender() {
    use horizon_core::nbt::{Tag, parse_snbt};
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.regions.worker = true;
            b.save = a.save.clone();
            let (tag,_) = parse_snbt(r#"{id:"minecraft:end_crystal",Pos:[4818d,64d,4d],UUID:[I;9,4,3,0],PortalCooldown:77}"#).unwrap();
            a.spawn_loaded_entity((301, 0), tag, None);
            a.hand_off_strays(None);
            b.run_region_tasks();
            b.tickets.add_player_spawn((301, 0));
            b.update_chunk_tickets();
            assert!(b.entity_ticking_area()(4818, 4));
            b.tick_crystals();
            b.absorb_region(a);
            b.save_entities(true).unwrap();
            let saved = b.save.load_entities(301, 0);
            let crystal = saved
                .iter()
                .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 3, 0])))
                .unwrap();
            assert_eq!(crystal.get("PortalCooldown"), Some(&Tag::Int(76)));
        });
    });
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_an_unsaved_rider_in_the_vehicle_tree() {
    use horizon_core::nbt::Tag;
    let (_, saved) = stop_at_border(|server, _| {
        let pos = Vec3::new(FAR + 18., 64., 4.);
        server
            .boats
            .push(super::boats::Boat::new(941, "oak".into(), pos, 0.));
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        let mut rider = Mob::new(942, cow, pos, 0.);
        rider.extra.mount = Some(941);
        server.mobs.push(rider);
        server.persist.unsaved.insert(942);
        server.persist.uuids.insert(942, [9, 4, 2, 0]);
    });
    let Some(Tag::List(riders)) = saved.iter().find_map(|tag| tag.get("Passengers")) else {
        panic!("lost rider")
    };
    assert_eq!(
        riders[0].get("UUID"),
        Some(&Tag::IntArray(vec![9, 4, 2, 0]))
    );
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_detaches_a_retained_rider_from_a_rejected_boat() {
    use horizon_core::nbt::Tag;
    let (_, saved) = stop_at_border(|server, worker| {
        let pos = Vec3::new(FAR + 18., 64., 4.);
        let add_boat = |game: &mut Game<'_>, id| {
            game.boats
                .push(super::boats::Boat::new(id, "oak".into(), pos, 0.));
            game.persist.uuids.insert(id, [9, 4, 1, 0]);
        };
        add_boat(server, 941);
        add_boat(worker, 943);
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        let mut rider = Mob::new(942, cow, pos, 0.);
        rider.extra.mount = Some(941);
        server
            .persist
            .off_level
            .insert(942, super::persist::OffLevel::Mob(rider));
        server.persist.uuids.insert(942, [9, 4, 2, 0]);
    });
    assert!(
        saved
            .iter()
            .any(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 4, 2, 0])))
    );
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_keeps_anger_at_a_guest_who_stays() {
    use horizon_core::nbt::Tag;
    let (_, saved) = stop_at_border(|server, _| {
        let wolf = server
            .res
            .mob_types()
            .get("minecraft:wolf")
            .unwrap()
            .clone();
        let mut wolf = Mob::new(948, wolf, Vec3::new(FAR + 18., 64., 4.), 0.);
        wolf.extra.anger = 80;
        wolf.extra.angry_at = Some(Who::Player);
        server.mobs.push(wolf);
        let host = server.lan.as_mut().unwrap();
        assert_eq!(host.hub.guest(12).unwrap().uuid, 12);
        host.mob_players.insert(948, 12);
    });
    assert_eq!(
        saved.iter().find_map(|t| t.get("angry_at")),
        Some(&Tag::IntArray(vec![0, 0, 0, 12]))
    );
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_repairs_a_refused_passengers_uuid_before_transfer() {
    use horizon_core::nbt::{Tag, parse_snbt};
    let (_, saved) = stop_at_border(|server, _| {
        for snbt in [
            r#"{id:"minecraft:cow",Pos:[4818d,64d,4d],UUID:[I;9,5,1,0],Health:8f}"#,
            r#"{id:"minecraft:oak_boat",Pos:[4819d,64d,4d],UUID:[I;9,5,2,0],Passengers:[{id:"minecraft:cow",Pos:[4819d,64d,4d],UUID:[I;9,5,1,0],Health:3f}]}"#,
        ] {
            server.spawn_loaded_entity((301, 0), parse_snbt(snbt).unwrap().0, None);
        }
        assert_eq!(server.persist.off_level.len(), 1);
    });
    let cow = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 5, 1, 0])))
        .unwrap();
    assert_eq!(cow.get("Health"), Some(&Tag::Float(8f32.to_bits())));
    let boat = saved
        .iter()
        .find(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 5, 2, 0])))
        .unwrap();
    let Some(Tag::List(riders)) = boat.get("Passengers") else {
        panic!("missing retained cow")
    };
    assert_eq!(riders.len(), 1);
    assert_eq!(riders[0].get("Health"), Some(&Tag::Float(3f32.to_bits())));
    assert_ne!(riders[0].get("UUID").unwrap(), cow.get("UUID").unwrap());
}

#[test]
#[ignore = "daily"]
fn terminal_handoff_matches_a_repaired_record_with_its_own_column() {
    use horizon_core::nbt::{Tag, parse_snbt};
    let (_, saved) = stop_at_border(|server, worker| {
        let stored =
            parse_snbt(r#"{id:"minecraft:cow",Pos:[4818d,64d,4d],UUID:[I;9,5,3,0],Health:8f}"#)
                .unwrap()
                .0;
        server
            .save
            .save_entities(vec![((301, 0), vec![stored])])
            .unwrap();
        std::sync::Arc::make_mut(worker.world.chunks.get_mut(&(301, 0)).unwrap()).entity_read =
            horizon_client::chunk::EntityRead::Unreadable;
        worker.world.chunks.insert(
            (400, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(400, 0)),
        );
        let cow = server.res.mob_types().get("minecraft:cow").unwrap().clone();
        worker
            .mobs
            .push(Mob::new(953, cow.clone(), Vec3::new(6402., 64., 4.), 0.));
        worker.persist.uuids.insert(953, [9, 5, 3, 0]);
        server
            .mobs
            .push(Mob::new(954, cow, Vec3::new(4819., 64., 4.), 0.));
        server.persist.uuids.insert(954, [9, 5, 4, 0]);
    });
    for n in [4, 3] {
        assert!(
            saved
                .iter()
                .any(|t| t.get("UUID") == Some(&Tag::IntArray(vec![9, 5, n, 0]))),
            "cow {n}"
        );
    }
}

#[test]
#[ignore = "daily"]
fn failed_destination_keeps_the_moved_entity_in_the_unloaded_source() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let source = (0, 0);
        let destination = (32, 0);
        let moved = [9, 7, 0, 1];
        let other = [9, 7, 0, 2];
        game.world.chunks.remove(&source);
        game.world.chunks.insert(
            destination,
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(32, 0)),
        );
        let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        for (id, uuid, x) in [(998, moved, 512.5), (999, other, 0.5)] {
            let at = Vec3::new(x, 64.0, 4.5);
            game.mobs.push(Mob::new(id, cow.clone(), at, 0.0));
            game.persist.uuids.insert(id, uuid);
        }
        let old = horizon_core::nbt::Tag::compound([
            ("id", horizon_core::nbt::Tag::String("minecraft:cow".into())),
            ("UUID", horizon_core::nbt::Tag::IntArray(moved.to_vec())),
        ]);
        game.save.save_entities(vec![(source, vec![old])]).unwrap();
        let blocked = game.save.root.join("entities/r.1.0.mca");
        std::fs::create_dir(&blocked).unwrap();
        assert!(game.save_entities_with(true, true).is_err());
        assert_eq!(saved_copies_in(game, other, &[source]), 1);
        assert_eq!(saved_copies_in(game, moved, &[source]), 1);
        assert!(game.save_entities_with(true, true).is_err());
        assert_eq!(saved_copies_in(game, moved, &[source]), 1);
        game.save.write_refused(true).unwrap();
        assert!(game.save.flush().is_err());
        assert_eq!(saved_copies_in(game, moved, &[source]), 1);
        std::fs::remove_dir(blocked).unwrap();
        game.save.write_refused(true).unwrap();
        // The writer remembers the original I/O error even after a successful retry.
        assert!(game.save.flush().is_err());
        assert_eq!(saved_copies_in(game, moved, &[source]), 0);
        assert_eq!(saved_copies_in(game, moved, &[destination]), 1);
        assert_eq!(saved_copies_in(game, other, &[source]), 1);
    });
}

#[test]
#[ignore = "daily"]
fn a_fallback_item_counts_once_when_a_terminal_save_succeeds_after_reopening() {
    use horizon_client::{chunk::LevelShape, items::ItemStack, save::SaveDir};
    use horizon_core::provenance::{
        Alert, Census, Flush, Pass, Place, Policy, Sink, StackId, Transaction, Verdict,
    };
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Saved(Mutex<Vec<(i32, i32)>>);

    impl Sink for Saved {
        fn policy(&self) -> Policy {
            Policy::default()
        }
        fn reserve(&self, count: u32) -> std::ops::Range<u64> {
            100..100 + u64::from(count)
        }
        fn transaction(&self, _: &Transaction<'_>) -> Verdict {
            Verdict::Allow
        }
        fn census(&self, census: &Census<'_>) {
            if let (Pass::Save, Place::EntityChunk { cx, cz, .. }) = (census.pass, census.place) {
                for stack in census.held {
                    if stack.id.same_id(StackId::from_raw(77)) {
                        self.0.lock().unwrap().push((cx, cz));
                    }
                }
            }
        }
        fn alerts(&self, _: &mut Vec<Alert>) {}
        fn flush(&self, _: Flush) {}
    }

    crate::game::native_guest_turn_tests::with_guests(|game| {
        let saved = Arc::new(Saved::default());
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(saved.clone()));
        game.save.set_provenance(true);
        let source = (0, 0);
        let destination = (32, 0);
        game.world.chunks.remove(&source);
        game.world.chunks.insert(
            destination,
            Arc::new(horizon_client::chunk::Chunk::empty(32, 0)),
        );
        let uuid = [9, 7, 0, 3];
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        sword.stack_id = StackId::from_raw(77);
        let at = Vec3::new(0.5, 64.0, 4.5);
        game.dropped.push(crate::game::ItemEntity::new(
            998,
            sword,
            at,
            Vec3::ZERO,
            0.0,
        ));
        game.persist.uuids.insert(998, uuid);
        let initial = game.entity_chunks(&std::collections::HashSet::from([source]), false);
        game.save.save_entities(initial).unwrap();
        assert_eq!(saved_copies_in(game, uuid, &[source]), 1);
        game.dropped.last_mut().unwrap().position.x = 512.5;
        let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        game.mobs.push(Mob::new(999, cow, at, 0.0));
        let blocked = game.save.root.join("entities/r.1.0.mca");
        std::fs::create_dir(&blocked).unwrap();
        assert!(game.save_entities_with(false, true).is_err());
        assert_eq!(saved_copies_in(game, uuid, &[source]), 1);
        assert!(saved.0.lock().unwrap().is_empty());

        std::fs::remove_dir(blocked).unwrap();
        game.save = Arc::new(SaveDir::new(game.save.root.clone(), LevelShape::OVERWORLD));
        game.save.set_provenance(true);
        game.save_entities_with(false, true).unwrap();
        assert_eq!(*saved.0.lock().unwrap(), [destination]);
        assert_eq!(saved_copies_in(game, uuid, &[source, destination]), 1);
    });
}
