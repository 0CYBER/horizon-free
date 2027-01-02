//! Integration and parity tests for multi-threaded region ticking.

use super::*;
use horizon_core::geometry::Vec3;

thread_local! {
    /// A test that ticks a whole server by regions turns them on for its own thread: the environment
    /// variable is read once for the process.
    pub(in crate::game) static REGIONS_FORCED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[test]
fn thousands_of_lends_across_seventy_regions_take_ids_only_as_they_are_used() {
    let pool = AtomicU32::new(1);
    // Every region game's (next id, end of its block).
    let mut games = vec![(0u32, 0u32); 70];
    let mut blocks: Vec<(u32, u32)> = Vec::new();
    let mut used = 0u64;
    for cycle in 0..5000usize {
        for (k, (next, end)) in games.iter_mut().enumerate() {
            // A lend: the game tops up its block when it runs low.
            let before = *end;
            refill_id_block(&pool, next, end);
            if *end != before {
                blocks.push((*next, *end));
            }
            // Its tick spawns a few entities; the landing gives nothing back.
            for _ in 0..1 + (cycle * 7 + k * 13) % 40 {
                *next += 1;
                assert!(*next < *end, "a tick ran past its block");
                used += 1;
            }
        }
    }
    let handed = u64::from(pool.load(Ordering::Relaxed));
    assert!(
        handed < u64::from(u32::MAX) / 100,
        "{handed} ids handed out for {used} used"
    );
    // Whatever a game leaves of its blocks is lost, never reused: no two blocks share an id.
    blocks.sort_unstable();
    assert!(blocks.windows(2).all(|w| w[0].1 <= w[1].0));
    assert!(blocks.len() > 70, "the games took more than one block each");
}

#[test]
#[ignore = "daily"]
fn tps_and_mspt_are_answered_by_the_region_of_the_player_who_typed_them() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        use horizon_protocol::packets::play::{ChatCommand, Serverbound};
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let hub = &game.lan.as_ref().unwrap().hub;
            let typed = |line: &str| {
                Serverbound::ChatCommand(ChatCommand {
                    command: line.to_owned(),
                })
            };
            assert!(hub.region_handles(&typed("tps")));
            assert!(hub.region_handles(&typed("mspt")));
            // Every command is the region's: what it works on elsewhere is sent to the game that holds it.
            assert!(hub.region_handles(&typed("fill 0 0 0 1 1 1 stone")));
            assert!(hub.region_handles(&typed("scoreboard players add @a points 1")));
            assert!(hub.region_handles(&typed("kill @a")));
            // Chat, respawning and settings are the region's own.
            assert!(hub.region_handles(&Serverbound::ClientCommand(
                horizon_protocol::packets::play::ClientCommand { action: 0 }
            )));
        });
    });
}

#[test]
fn a_landed_regions_sleepers_leave_the_away_count() {
    let mut total = (5, 3, 2);
    take_sleep(&mut total, (2, 1, 1));
    assert_eq!(total, (3, 2, 1));
    take_sleep(&mut total, (9, 9, 9));
    assert_eq!(total, (0, 0, 0));
}

#[test]
fn players_far_apart_are_separate_regions() {
    let players = [(0, 0), (400, 0)];
    let r = Regions::new(players, &players, 0);
    assert_eq!(r.count, 2);
    assert_ne!(r.of_chunk((0, 0)), r.of_chunk((400, 0)));
    assert_eq!(r.of_chunk((200, 0)), None);
}

#[test]
fn a_regions_chunk_keys_are_the_chunks_of_the_sections_it_owns() {
    let players = [(0, 0), (400, 0)];
    let r = Regions::new(players, &players, 0);
    for k in 0..r.count {
        let keys = r.chunk_keys(k);
        // A ticking section and the ring around it: 9 sections of 4 x 4 chunks.
        assert_eq!(keys.len(), 9 * 16);
        assert!(keys.iter().all(|&key| r.of_chunk(key) == Some(k)));
    }
}

#[test]
fn ticking_sections_two_apart_merge_three_apart_do_not() {
    // Sections are 4 chunks wide: chunk 0 is section 0, chunk 8 is section 2, chunk 12 is section 3.
    let two = Regions::new([(0, 0), (8, 0)], &[(0, 0), (8, 0)], 0);
    assert_eq!(two.count, 1);
    let three = Regions::new([(0, 0), (12, 0)], &[(0, 0), (12, 0)], 0);
    assert_eq!(three.count, 2);
}

#[test]
fn a_ticking_section_owns_the_ring_around_it() {
    let r = Regions::new([(0, 0)], &[(0, 0)], 0);
    // Section 0 and its eight neighbours: chunks -4..=7 on each side.
    assert_eq!(r.of_chunk((-4, 7)), Some(0));
    assert_eq!(r.of_chunk((7, -4)), Some(0));
    assert_eq!(r.of_chunk((8, 0)), None);
    assert_eq!(r.of_chunk((-5, 0)), None);
}

#[test]
fn a_region_without_a_player_is_dropped() {
    let r = Regions::new([(0, 0), (400, 0)], &[(0, 0)], 0);
    assert_eq!(r.count, 1);
    assert_eq!(r.of_chunk((400, 0)), None);
}

#[test]
fn views_that_touch_merge_and_numbering_is_stable() {
    // Two players 20 chunks apart with a view of 8 chunks: their views reach 4 sections each way and touch.
    let players = [(0, 0), (20, 0)];
    let r = Regions::new([], &players, 8);
    assert_eq!(r.count, 1);
    let again = Regions::new([], &players, 8);
    assert_eq!(again.count, 1);
    assert_eq!(again.of_chunk((-1, 0)), r.of_chunk((-1, 0)));
    assert_eq!(r.of_chunk((-1, 0)), r.of_chunk((0, 0)));
}

#[test]
fn splitting_a_list_keeps_what_no_region_owns() {
    // One region around chunk 0 (blocks -64..128); the entity at x = 1000 stands in no region's chunks.
    let regions = Regions::new([(0, 0)], &[(0, 0)], 0);
    struct TestEntity {
        id: u32,
        x: f64,
        join: horizon_client::join_seq::JoinSeq,
    }
    horizon_client::impl_joined!(TestEntity);
    let mut mobs: JoinList<_> = [(1, 5.0), (2, 1000.0), (3, 20.0)]
        .into_iter()
        .map(|(id, x)| TestEntity {
            id,
            x,
            join: Default::default(),
        })
        .collect();
    let lending = Lending {
        layout: &regions,
        held: &Default::default(),
    };
    let parts = split_list(&mut mobs, &lending, |m| (m.x, 0.0));
    assert_eq!(parts.len(), 1);
    let lent: Vec<u32> = parts[0].iter().map(|m| m.id).collect();
    assert_eq!(lent, [1, 3]);
    // The level keeps the far entity: a save of its chunk still writes it.
    let kept: Vec<u32> = mobs.iter().map(|m| m.id).collect();
    assert_eq!(kept, [2]);
    // A chunk the streaming has not finished (chunk 1, x = 16..32) stays with the level, and so does what
    // stands in it.
    let mut mobs: JoinList<_> = parts.into_iter().flatten().collect();
    let held = [(1, 0)].into_iter().collect();
    let lending = Lending {
        layout: &regions,
        held: &held,
    };
    let parts = split_list(&mut mobs, &lending, |m| (m.x, 0.0));
    let lent: Vec<u32> = parts[0].iter().map(|m| m.id).collect();
    assert_eq!(lent, [1]);
    let kept: Vec<u32> = mobs.iter().map(|m| m.id).collect();
    assert_eq!(kept, [3]);
}

#[test]
fn a_regions_area_says_which_sections_tick_which_are_view_and_which_are_ring() {
    // One player with a view of 8 chunks: the ticking section under them and the view sections around it.
    let r = Regions::new([(0, 0)], &[(0, 0)], 8);
    let area = r.area_of(0);
    assert_eq!(area.get(&(0, 0)), Some(&Kind::Ticking));
    assert_eq!(area.get(&(2, 2)), Some(&Kind::View));
    assert_eq!(area.get(&(1, 0)), Some(&Kind::View));
    // With no view of their own, the ticking section is owned with the ring of one section around it.
    let r = Regions::new([(0, 0)], &[(0, 0)], 0);
    let area = r.area_of(0);
    assert_eq!(area.len(), 9);
    assert_eq!(area.values().filter(|&&k| k == Kind::Ticking).count(), 1);
    assert_eq!(area.values().filter(|&&k| k == Kind::Ring).count(), 8);
}

#[test]
fn players_who_walk_apart_are_separate_groups_and_the_region_keeps_the_one_it_chooses() {
    // The same ticking chunks and two players: together while they stand 6 chunks apart, two groups at 40.
    let together = Regions::new([(0, 0), (6, 0)], &[(0, 0), (6, 0)], 3);
    assert_eq!(together.count, 1);
    let apart = Regions::new([(0, 0), (40, 0)], &[(0, 0), (40, 0)], 3);
    assert_eq!(apart.count, 2);
    // Each group's area is disjoint from the other's: what a split hands over is exactly one group's.
    let (a, b) = (apart.area_of(0), apart.area_of(1));
    assert!(a.keys().all(|s| !b.contains_key(s)));
    // A region carved out of another owns exactly the area it was given, as one region.
    let carved = Regions::for_area(&b, 9 << 20);
    assert_eq!(carved.parts(), 1);
    assert_eq!(carved.of_chunk((40, 0)), Some(0));
    assert_eq!(carved.of_chunk((0, 0)), None);
    assert_eq!(carved.chunk_keys(0).len(), b.len() * 16);
}

/// A region game holding two players far apart, each with chunks around them, a cow and an item, claiming
/// the union of their areas as one region: what a region looks like when its players have walked apart.
/// `test` gets that game and a spare game to split into.
pub(in crate::game) fn region_of_two_far_players(
    test: impl FnOnce(&mut Game<'_>, Box<Game<'static>>, Arc<SetShared>, Arc<Spares>),
) {
    region_of_two_players(300, test);
}

/// [`region_of_two_far_players`] with the second player in chunk `(far_chunk, 0)`.
pub(in crate::game) fn region_of_two_players(
    far_chunk: i32,
    test: impl FnOnce(&mut Game<'_>, Box<Game<'static>>, Arc<SetShared>, Arc<Spares>),
) {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let far = f64::from(far_chunk * 16);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |g| {
                g.position = [far, 64.0, 5.0];
                g.health = 7.5;
            })
            .unwrap();
        for (cx, cz) in [(0, 0), (far_chunk, 0)] {
            for dx in -1..=1 {
                for dz in -1..=1 {
                    game.world.chunks.insert(
                        (cx + dx, cz + dz),
                        Arc::new(horizon_client::chunk::Chunk::empty(cx + dx, cz + dz)),
                    );
                }
            }
        }
        let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        let mut near = Mob::new(101, cow.clone(), Vec3::new(3.5, 64.0, 5.5), 0.0);
        near.health = 4.0;
        let mut away = Mob::new(202, cow, Vec3::new(far + 0.5, 64.0, 5.5), 0.0);
        away.health = 3.0;
        game.mobs.push(near);
        game.mobs.push(away);
        game.persist.uuids.insert(202, [1, 2, 3, 4]);
        // The spare a region splits into: made as the server's thread makes them.
        let res = game.static_resources();
        let spare = Box::new(
            super::super::integrated::server_game(
                res,
                game.pack.clone(),
                game.options.clone(),
                game.settings.clone(),
            )
            .unwrap(),
        );
        // The players' areas as one region claimed them.
        let ticking: Vec<(i32, i32)> = game.world.chunks.keys().copied().collect();
        let cut = Regions::new(
            ticking,
            &[(0, 0), (far_chunk, 0)],
            game.lan.as_ref().unwrap().hub.config.view_distance + 1,
        );
        assert_eq!(cut.count, 2);
        let shared = Arc::new(SetShared::default());
        let spares = Arc::<Spares>::default();
        let mut area = cut.area_of(0);
        area.extend(cut.area_of(1));
        for (&section, &kind) in &area {
            assert_eq!(shared.map.claim(7, section, kind), Claim::Held);
        }
        game.regions.area = area;
        game.regions.worker = true;
        game.regions.link = Some(RegionLink {
            shared: Arc::clone(&shared),
            id: 7,
            spares: Arc::clone(&spares),
            ids: Arc::new(AtomicU64::new(7)),
            pool: Arc::new(AtomicU32::new(1_000_000)),
        });
        test(game, spare, shared, spares);
    });
}

#[test]
#[ignore = "daily"]
fn a_region_loads_only_the_ticket_areas_on_its_own_ground() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|game, spare, shared, spares| {
            // The level's tickets, of which every region holds a copy: one by each player.
            game.tickets.add_player_spawn((2, 0));
            game.tickets.add_player_spawn((302, 0));
            game.update_chunk_tickets();
            spares.give(spare);
            let mut other = game.region_topology().born.into_iter().next().unwrap().game;
            assert_ne!(
                shared.map.owner_of_chunk((2, 0)).unwrap().id,
                shared.map.owner_of_chunk((302, 0)).unwrap().id
            );
            other.tick_lan(false);
            let loads = |chunk| {
                other
                    .streaming
                    .extra
                    .iter()
                    .any(|&(center, _)| center == chunk)
            };
            assert!(loads((302, 0)), "its own player's ticket");
            assert!(!loads((2, 0)), "the other region's");
        });
    });
}

#[test]
#[ignore = "daily"]
fn vanished_staff_keep_a_view_across_a_region_split() {
    use horizon_client::lan::guest::SPECTATOR;
    use mod_api::{PermissionNode, PermissionValueType};

    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|game, spare, shared, spares| {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(13, |g| g.game_mode = 0).unwrap();
            let node = PermissionNode::new("staff-tools.vanish.see", PermissionValueType::Boolean);
            hub.set_node_hidden(13, Some(node));
            game.update_chunk_tickets();
            spares.give(spare);
            let mut observer = game.region_topology().born.into_iter().next().unwrap().game;
            assert_eq!(
                shared.map.owner_of_chunk((300, 0)).unwrap().kind,
                Kind::View
            );
            assert_eq!(
                shared.map.owner_of_chunk((0, 0)).unwrap().kind,
                Kind::Ticking
            );
            observer.update_chunk_tickets();
            assert!(!observer.tickets.levels().entity_ticking(300, 0));
            observer
                .world
                .chunks
                .mutate_chunk((300, 0), |chunk| {
                    Arc::make_mut(chunk).lit = true;
                })
                .unwrap();
            observer.lan.as_mut().unwrap().hub.ticks = 3;
            observer.tick_lan(false);
            let guest = observer.lan.as_ref().unwrap().hub.guest(13).unwrap();
            assert!(guest.sent_chunks.contains(&(300, 0)));
            assert!(observer.streaming.extra.contains(&((300, 0), 3)));

            observer
                .lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |g| g.game_mode = SPECTATOR)
                .unwrap();
            observer.update_chunk_tickets();
            assert!(!observer.tickets.levels().entity_ticking(300, 0));

            // The original hub changes the hide before the next network pass.
            game.lan.as_mut().unwrap().hub.set_node_hidden(13, None);
            observer.update_chunk_tickets();
            assert!(observer.tickets.levels().entity_ticking(300, 0));
            observer.region_topology();
            assert_eq!(
                shared.map.owner_of_chunk((300, 0)).unwrap().kind,
                Kind::Ticking
            );
        });
    });
}

/// A spare region game made as the server's thread makes them, for the abandonment tests below.
pub(in crate::game) fn spare_game(game: &mut Game<'_>) -> Box<Game<'static>> {
    let res = game.static_resources();
    Box::new(
        super::super::integrated::server_game(
            res,
            game.pack.clone(),
            game.options.clone(),
            game.settings.clone(),
        )
        .unwrap(),
    )
}

/// A map made in a region the watchdog lets go (its failed tick's game handed over, `hung`
/// false; or its thread still holding it, `hung` true) is still there afterwards: in the
/// server's shared table, usable, and its id spent in the server's saved counter, so the
/// next map made does not reuse it. A normal landing (`take_region_back`) is not involved.
fn a_map_survives_the_watchdog_letting_go(hung: bool) {
    crate::game::region_teleport_tests::on_server_stack(move || {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let mut spent = spare_game(game);
            game.lend_maps(&mut spent);
            let id = spent.new_map_id(crate::game::maps::MapData::fresh(
                8.0,
                8.0,
                0,
                "minecraft:overworld",
            ));
            let mut slot = Slot::new(spent, 9);
            if hung {
                // As when its tick hangs: the thread still holds the game, the slot none.
                std::mem::forget(slot.game.take());
            }
            let mut set = ResidentSet {
                games: vec![slot],
                lent: Arc::default(),
                shared: Arc::new(SetShared::default()),
            };
            game.let_region_go(&mut set, 0, None, "its tick failed (test)");
            assert!(set.games.is_empty(), "the region was not let go");
            assert_eq!(
                game.with_map(id, |m| m.dimension.clone()),
                Some("minecraft:overworld".to_owned()),
                "the watchdog region's map did not survive in the server's table"
            );
            assert!(
                game.known_last_map_id() >= id,
                "the server's saved last map id {} is behind the abandoned region's map {id}",
                game.known_last_map_id()
            );
            let next = game.new_map_id(crate::game::maps::MapData::fresh(
                0.0,
                0.0,
                0,
                "minecraft:overworld",
            ));
            assert_ne!(next, id, "the next map reuses the abandoned region's id");
            assert!(next > id, "the next map id {next} is not past {id}");
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_map_made_in_a_region_whose_tick_failed_survives_the_watchdog() {
    a_map_survives_the_watchdog_letting_go(false);
}

#[test]
#[ignore = "daily"]
fn a_map_made_in_a_hung_region_survives_the_watchdog() {
    a_map_survives_the_watchdog_letting_go(true);
}

/// A region that is let go loses the players it holds then, whatever its last report said: who came in since
/// can log in again, and who went on to another region plays on there.
#[test]
#[ignore = "daily"]
fn a_region_that_is_let_go_loses_the_players_it_holds_and_no_others() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let dim = game.dim;
            let shared = {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.publish_roster();
                hub.away.extend([12, 13]);
                Arc::clone(&hub.lan.shared)
            };
            let mut slots = Vec::new();
            for uid in [9, 10] {
                let mut w = spare_game(game);
                w.lan = Some(game.lan.as_ref().unwrap().region_shell());
                slots.push(Slot::new(w, uid));
            }
            let mut second = slots.pop().unwrap();
            let mut first = slots.pop().unwrap();
            for conn in [12, 13] {
                let kit = game.take_player_kit(conn, dim).unwrap();
                let w = first.game.as_mut().unwrap();
                w.give_player_kit(kit, dim);
            }
            // Its last report: before 12 came and before 13 went on.
            let of = |g: &horizon_client::lan::guest::Guest| AwayPlayer {
                conn: g.conn,
                uuid: g.uuid,
                sender: g.sender.clone(),
            };
            let mut w = first.game.take().unwrap();
            first.players = vec![of(w.lan.as_ref().unwrap().hub.guest(13).unwrap())];
            first.conns = vec![13];
            let kit = w.take_player_kit(13, dim).unwrap();
            (second.game.as_mut().unwrap()).give_player_kit(kit, dim);
            std::mem::forget(w);
            let mut set = ResidentSet {
                games: vec![first, second],
                lent: Arc::default(),
                shared: Arc::new(SetShared::default()),
            };

            game.let_region_go(&mut set, 0, None, "its tick hangs (test)");
            let held = |game: &Game<'_>, conn| {
                let away = game.lan.as_ref().unwrap().hub.away.contains(&conn);
                (shared.roster_has(conn), away)
            };
            assert_eq!(held(game, 12), (false, false), "in the region");
            assert_eq!(held(game, 13), (true, true), "in the other region");
            let local = "127.0.0.1:1".parse().unwrap();
            assert_eq!(shared.try_admit(local, 12, "guest12"), None);

            // A tick that failed so badly that its host is gone.
            let mut w = set.games[0].game.take().unwrap();
            std::mem::forget(w.lan.take());
            game.let_region_go(&mut set, 0, Some(w), "its tick failed (test)");
            assert!(!shared.roster_has(13), "the other region's player");
        });
    });
}

/// The server kicks players 12 and 13 in their region, 12 also for a second login. Before the region's next tick
/// 12 has left and logged in again.
#[test]
#[ignore = "daily"]
fn a_kick_in_another_region_does_not_reach_the_next_login() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|region, mut server, _, _| {
            let host = region.lan.as_ref().unwrap();
            host.hub.publish_roster();
            server.lan = Some(host.region_shell());
            server.regions.worker = false;
            server.regions.tasks = Arc::clone(&region.regions.tasks);
            for uuid in [12, 13] {
                server.kick_away(uuid, horizon_protocol::text::literal("kicked"));
            }
            (server.lan.as_mut().unwrap().hub.away_duplicates).push((12, 12));
            let dim = region.dim;
            region.take_player_kit(12, dim).unwrap();
            let hub = &mut region.lan.as_mut().unwrap().hub;
            hub.drop_on_the_way(12, &horizon_protocol::text::literal("left"));
            let mut again = crate::game::native_guest_turn_tests::guest(14, 12);
            again.placed = true;
            hub.guests.push(again);
            hub.publish_roster();
            server.kick_away_duplicates();
            region.run_region_tasks();
            let hub = &region.lan.as_ref().unwrap().hub;
            let kicked = [13, 14].map(|conn| hub.guest(conn).is_none_or(|g| g.disconnect_pending));
            assert_eq!(kicked, [true, false]);
        });
    });
}

/// A region that is let go while it takes in a player who waited in its queue does not keep them: they are
/// disconnected and can log in again.
#[test]
#[ignore = "daily"]
fn a_player_taken_in_by_a_region_that_was_let_go_is_disconnected() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let shared = {
                let hub = &game.lan.as_ref().unwrap().hub;
                hub.publish_roster();
                Arc::clone(&hub.lan.shared)
            };
            let mut hung = spare_game(game);
            hung.lan = Some(game.lan.as_ref().unwrap().region_shell());
            let mut slot = Slot::new(hung, 9);
            let mut hung = slot.game.take().unwrap();
            let kit = game.take_player_kit(12, game.dim).unwrap();
            let arrival = crate::game::region_tasks::Arrival {
                dim: game.dim,
                position: [4.5, 64.0, 4.5],
                rotation: None,
                keep_motion: false,
            };
            let mut set = ResidentSet {
                games: vec![slot],
                lent: Arc::default(),
                shared: Arc::new(SetShared::default()),
            };
            game.let_region_go(&mut set, 0, None, "its tick hangs (test)");
            assert!(shared.roster_has(12), "on the way, in no region");
            hung.adopt_player(kit, arrival);
            assert!(!shared.roster_has(12), "the region that woke up");
            std::mem::forget(hung);
        });
    });
}

/// A spent region's waiting pearl goes back to the server's game (its chunk's owner here)
/// instead of riding its shell into the spares: the server holds it waiting, ticketed.
#[test]
#[ignore = "daily"]
fn a_spent_regions_waiting_pearl_goes_back_to_the_server() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let mut spent = spare_game(game);
            spent.world.chunks.clear();
            let shell = game.lan.as_ref().unwrap().region_shell();
            spent.lan = Some(shell);
            let tag = horizon_core::nbt::parse_snbt(
                "{id:\"minecraft:ender_pearl\",Pos:[1000.5d,101.0d,2000.5d],Motion:[0d,0d,0d],\
             UUID:[I;7,7,7,3],Owner:[I;0,0,0,1]}",
            )
            .unwrap()
            .0;
            spent.lan.as_mut().unwrap().ender_pearls.push(
                crate::game::lan_ender_pearls::WaitingPearl {
                    owner: [0, 0, 0, 1],
                    conn: 0,
                    dim: Dim::Overworld,
                    chunk: (62, 125),
                    tag,
                },
            );
            let mut set = ResidentSet {
                games: vec![Slot::new(spent, 9)],
                lent: Arc::default(),
                shared: Arc::new(SetShared::default()),
            };
            assert!(
                game.end_spent_region(&mut set, 0),
                "the spent region did not end"
            );
            let host = game.lan.as_ref().unwrap();
            assert_eq!(
                host.ender_pearls.len(),
                1,
                "the pearl did not come back to the server's host"
            );
            assert_eq!(host.ender_pearls[0].chunk, (62, 125));
            assert!(
                host.ender_pearls[0].dim == Dim::Overworld
                    && game
                        .tickets
                        .ender_pearl_tickets()
                        .iter()
                        .any(|t| t.chunk == (62, 125)),
                "the pearl back home lost its ticket or level"
            );
        });
    });
}

pub(in crate::game) fn mob_ids(game: &Game<'_>) -> Vec<u32> {
    let mut ids: Vec<u32> = game.mobs.iter().map(|m| m.id).collect();
    ids.sort_unstable();
    ids
}

pub(in crate::game) fn guest_conns(game: &Game<'_>) -> Vec<u32> {
    let mut conns: Vec<u32> = game.lan.as_ref().map_or(Vec::new(), |h| {
        h.hub.guests.iter().map(|g| g.conn).collect()
    });
    conns.sort_unstable();
    conns
}

#[test]
#[ignore = "daily"]
fn performance_capture_keeps_the_far_players_chunks_and_cow_after_a_split() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let drone = mod_api::__private::GeneralEntityTypeDeclaration {
            mod_id: "regiontest".into(),
            id: "regiontest:drone".into(),
            ..Default::default()
        };
        crate::game::general::with_test_general_catalog(&[drone], || {
            region_of_two_far_players(|home, spare, shared, spares| {
                home.spawn_fresh_general_row(0, [4800.5, 64.0, 5.5], [0.0; 3], [0.0; 2])
                    .unwrap();
                spares.give(spare);
                let worker = home.region_topology().born.pop().unwrap().game;
                assert_eq!(worker.entity_count(), 2);
                let slot = Slot::new(worker, 8);
                home.regions.resident.insert(
                    Dim::Overworld,
                    ResidentSet {
                        shared,
                        games: vec![slot],
                        lent: Arc::default(),
                    },
                );

                let counts = home.perf_world_counts();
                assert_eq!((counts.players, counts.chunks, counts.entities), (2, 18, 3));
                let levels = home.level_counts();
                let level = levels
                    .iter()
                    .find(|l| l.dimension == Dim::Overworld.id())
                    .unwrap();
                assert_eq!(level.chunks, 18);
                assert_eq!(
                    level.entities,
                    [("minecraft:cow".into(), 2), ("regiontest:drone".into(), 1)]
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_region_whose_players_walked_apart_splits_itself_and_each_part_keeps_its_state() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, shared, spares| {
            spares.give(spare);
            let report = a.region_topology();
            assert_eq!(report.born.len(), 1, "one new region for the far player");
            let mut born = report.born.into_iter().next().unwrap();
            // The player with more... both have one: the first group keeps, the far one is carved out.
            assert_eq!(born.conns, [13]);
            assert_eq!(report.conns, Some(vec![12]));
            let b = &mut born.game;
            // Entities and players: each in the region that owns their place, with what they held.
            assert_eq!(mob_ids(a), [101]);
            assert_eq!(mob_ids(b), [202]);
            assert_eq!(b.mobs[0].health, 3.0);
            assert_eq!(b.persist.uuids.get(&202), Some(&[1, 2, 3, 4]));
            assert_eq!(guest_conns(a), [12]);
            assert_eq!(guest_conns(b), [13]);
            let moved = b.lan.as_ref().unwrap().hub.guest(13).unwrap();
            assert_eq!((moved.health, moved.position[0]), (7.5, 4800.0));
            // Chunks: the 3 x 3 around each player, none shared.
            assert_eq!(a.world.chunks.len(), 9);
            assert_eq!(b.world.chunks.len(), 9);
            assert!(b.world.chunks.contains_key(&(300, 0)));
            // The sections: the far ones are the new region's in the map, and the region's own area lost them.
            let link = a.regions.link.clone().unwrap();
            assert_eq!(
                shared.map.owner_of_chunk((300, 0)).map(|o| o.id),
                Some(born.id)
            );
            assert_eq!(
                shared.map.owner_of_chunk((0, 0)).map(|o| o.id),
                Some(link.id)
            );
            assert!(
                a.regions
                    .area
                    .keys()
                    .all(|s| shared.map.owner(*s).map(|o| o.id) == Some(link.id))
            );
            assert!(
                b.regions
                    .area
                    .keys()
                    .all(|s| shared.map.owner(*s).map(|o| o.id) == Some(born.id))
            );
            // Both are regions that stand on their own: nobody asks for anything more.
            assert!(report.wants.is_none());
            assert_eq!(*shared.merges.lock().unwrap(), Default::default());
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_region_that_finds_no_spare_game_keeps_everything_and_asks_for_one() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, _spare, _shared, spares| {
            let report = a.region_topology();
            assert!(report.born.is_empty());
            assert_eq!(spares.wanted.load(Ordering::Relaxed), 1);
            // Nothing moved, and the next tick works it out again.
            assert_eq!(mob_ids(a), [101, 202]);
            assert_eq!(guest_conns(a), [12, 13]);
            assert_eq!(a.regions.topology_seen, None);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_region_that_split_is_not_drawn_back_by_the_ground_it_no_longer_needs() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, shared, spares| {
            // Ground the far player walked away from: sections the region still holds as it held them (ticking),
            // next to the far player's area, with nobody in them and nothing ticking now.
            let link = a.regions.link.clone().unwrap();
            let edge = a
                .regions
                .area
                .keys()
                .filter(|s| s.0 > 50)
                .map(|s| s.0)
                .min()
                .unwrap();
            for sz in -1..=1 {
                for sx in [edge - 2, edge - 1] {
                    assert_eq!(
                        shared.map.claim(link.id, (sx, sz), Kind::Ticking),
                        Claim::Held
                    );
                    a.regions.area.insert((sx, sz), Kind::Ticking);
                }
            }
            spares.give(spare);
            let report = a.region_topology();
            assert_eq!(report.born.len(), 1, "the far player's region splits off");
            // The two stand apart: neither asks to merge with the other, so the split is not undone at the next
            // tick boundary (it was, about five times a second, on a world with 20 roaming players).
            assert_eq!(*shared.merges.lock().unwrap(), Default::default());
            let born = &report.born[0];
            assert!(shared.map.neighbours(link.id, &a.regions.area).is_empty());
            assert!(
                shared
                    .map
                    .neighbours(born.id, &born.game.regions.area)
                    .is_empty()
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_region_whose_players_stand_just_past_the_merge_distance_does_not_split() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        // The chunks round each player tick: the first player's in section 0, the second's (chunks 12 to 14) in
        // section 3, one section past the merge radius. Two regions if they had come from two places; one that
        // does not split if they walked apart from one. A player walking to and fro across the merge distance
        // would otherwise split and merge their region at every step.
        region_of_two_players(13, |a, spare, shared, spares| {
            assert_eq!(MERGE_RADIUS, 2);
            assert_eq!(a.lan.as_ref().unwrap().hub.config.view_distance, 2);
            spares.give(spare);
            let report = a.region_topology();
            assert!(report.born.is_empty(), "nothing splits off");
            assert_eq!(spares.wanted.load(Ordering::Relaxed), 0);
            assert_eq!(guest_conns(a), [12, 13]);
            assert_eq!(*shared.merges.lock().unwrap(), Default::default());
            // The second player walks on, far away: now it splits.
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |g| g.position[0] += 1600.0)
                .unwrap();
            let report = a.region_topology();
            assert_eq!(report.born.len(), 1);
            assert_eq!(report.born[0].conns, [13]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_cartographers_roll_survives_region_merges_and_a_save_while_away() {
    use horizon_core::random::RandomSource;
    const ID: &str = "minecraft:trade_set/cartographer/level_2";
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|home, spare, shared, spares| {
            // Generate the same two villagers without a split for comparison.
            let mut serial = spare_game(home);
            serial.level = home.level.clone();
            let roll = |game: &mut Game<'_>| {
                game.open_merchant("cartographer", "plains", 2);
                let merchant = game.station.take().unwrap().merchant.unwrap();
                // Without terrain the explorer maps are discarded. Panes still roll.
                assert!(
                    merchant
                        .session
                        .offers
                        .iter()
                        .any(|o| &*o.base_cost_a.stack.item == "minecraft:glass_pane")
                );
                merchant
                    .session
                    .offers
                    .into_iter()
                    .map(|o| o.base_cost_a.stack.item)
                    .collect::<Vec<_>>()
            };
            let expected = [roll(&mut serial), roll(&mut serial)];
            let root = tempfile::tempdir().unwrap();
            spares.give(spare);
            let mut actual = Vec::new();
            for _ in 0..2 {
                let mut born = home.region_topology().born.into_iter().next().unwrap();
                actual.push(roll(&mut born.game));
                super::super::trading::write_random_sequences(
                    root.path(),
                    &mut home.rand_sequences,
                )
                .unwrap();
                shared
                    .map
                    .reassign(born.id, home.regions.link.as_ref().unwrap().id);
                home.absorb_region(&mut born.game);
                spares.give(born.game);
            }
            let mut saved = super::super::trading::read_random_sequences(root.path());
            let seed = home.level.seed;
            let next = serial.rand_sequences.get(ID, seed).next_long();
            assert_eq!(actual, expected);
            assert_eq!(home.rand_sequences.get(ID, seed).next_long(), next);
            assert_eq!(saved.get(ID, seed).next_long(), next);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_region_absorbed_by_another_hands_over_its_entities_players_chunks_and_sections() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, shared, spares| {
            spares.give(spare);
            let mut born = a.region_topology().born.into_iter().next().unwrap();
            let link = a.regions.link.clone().unwrap();
            let whole = a.regions.area.len() + born.game.regions.area.len();
            // The region that split off is within the merge radius of the first again: the one asks the other,
            // and the server's thread merges at the tick boundary (`merge_regions`).
            shared.map.reassign(born.id, link.id);
            a.absorb_region(&mut born.game);
            assert_eq!(mob_ids(a), [101, 202]);
            assert_eq!(a.mobs.iter().find(|m| m.id == 202).unwrap().health, 3.0);
            assert_eq!(a.persist.uuids.get(&202), Some(&[1, 2, 3, 4]));
            assert_eq!(guest_conns(a), [12, 13]);
            let moved = a.lan.as_ref().unwrap().hub.guest(13).unwrap();
            assert_eq!((moved.health, moved.position[0]), (7.5, 4800.0));
            assert_eq!(a.world.chunks.len(), 18);
            assert_eq!(a.regions.area.len(), whole);
            // What was absorbed holds nothing any more.
            assert!(born.game.mobs.is_empty());
            assert!(born.game.world.chunks.is_empty());
            assert!(guest_conns(&born.game).is_empty());
            assert!(born.game.persist.uuids.is_empty());
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_player_teleported_onto_another_regions_ground_is_handed_to_that_region_by_a_task() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        use super::super::region_tasks::Arrival;
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let born = a.region_topology().born.into_iter().next().unwrap();
            let mut b = born.game;
            assert!(
                Arc::ptr_eq(&a.regions.tasks, &b.regions.tasks),
                "one set of queues for the server"
            );
            let arrival = Arrival {
                dim: a.dim,
                position: [4800.5, 70.0, 5.5],
                rotation: Some([90.0, 10.0]),
                keep_motion: false,
            };
            // Load a custom icon before the handoff; the new owner must keep its
            // style when the player edits just the colour in their own turn.
            use horizon_client::lan::playerdata;
            use horizon_core::nbt::Tag;
            let level = horizon_client::save::Level {
                dimension: a.dim.id().into(),
                player_extra: Some(Tag::compound([(
                    "locator_bar_icon",
                    Tag::compound([("style", Tag::String("example:flag".into()))]),
                )])),
                ..Default::default()
            };
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| {
                    playerdata::apply(g, &level, &Default::default());
                    g.permission = 4;
                })
                .unwrap();
            // The command that teleports player 12 queues a task for them; their region runs it at its tick.
            a.regions.tasks.entity(
                12,
                move |owner| owner.teleport_player_task(12, arrival),
                None,
                None,
            );
            assert_eq!(a.regions.tasks.entity_len(12), 1);
            b.run_region_tasks();
            assert_eq!(
                a.regions.tasks.entity_len(12),
                1,
                "the region that does not hold them leaves it"
            );
            a.run_region_tasks();
            // They left A's game with what is kept for them and wait in the queue of the region that owns the
            // place; B takes them in at its own next tick.
            assert_eq!(guest_conns(a), Vec::<u32>::new());
            assert!(a.regions.conns_dirty);
            assert!(a.regions.tasks.has_transfers(born.id));
            // A task for the player queued meanwhile follows them: B runs it, not A.
            let ran = Arc::new(AtomicU32::new(0));
            let seen = Arc::clone(&ran);
            a.regions.tasks.entity(
                12,
                move |_| {
                    seen.fetch_add(1, Ordering::Relaxed);
                },
                None,
                None,
            );
            a.run_region_tasks();
            assert_eq!(ran.load(Ordering::Relaxed), 0);
            b.run_region_tasks();
            assert_eq!(guest_conns(&b), [12, 13]);
            assert_eq!(
                ran.load(Ordering::Relaxed),
                1,
                "their new region ran the task queued for them"
            );
            let g = b.lan.as_ref().unwrap().hub.guest(12).unwrap();
            assert_eq!(g.position, [4800.5, 70.0, 5.5]);
            assert_eq!((g.yaw, g.pitch), (90.0, 10.0));
            assert!(b.regions.conns_dirty);
            b.as_guest(12, |game| {
                assert!(game.run_command("waypoint modify @s color red"));
            })
            .unwrap();
            let guest = b.command_guest(12).unwrap();
            let saved = playerdata::player_tag(guest);
            let icon = Game::waypoint_icon_from_saved(Some(&saved)).unwrap();
            assert_eq!(icon.style.to_string(), "example:flag");
            assert_eq!(icon.color, Some(0xFF5555));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_region_asks_the_region_of_a_player_for_their_place_and_gets_it_a_tick_later() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        use super::super::region_tasks::Answer;
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let born = a.region_topology().born.into_iter().next().unwrap();
            let mut b = born.game;
            assert!(matches!(a.place_of_remote(13), Answer::Asked));
            assert!(
                matches!(a.place_of_remote(13), Answer::Asked),
                "asked once, still waiting"
            );
            assert_eq!(a.regions.tasks.entity_len(13), 1);
            // The player's own region answers at the start of its tick.
            b.run_region_tasks();
            let Answer::Ready(place) = a.place_of_remote(13) else {
                panic!("answered");
            };
            assert_eq!(place.name, "guest13");
            assert_eq!(place.position, [4800.0, 64.0, 5.0]);
            assert_eq!(place.dim, a.dim);
            // The answer is used up: a later question is a new one.
            assert!(matches!(a.place_of_remote(13), Answer::Asked));
        });
    });
}
#[test]
#[ignore = "daily"]
fn time_weather_and_gamerule_run_in_the_region_of_the_player_who_typed_them() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        use horizon_protocol::packets::play::{ChatCommand, Serverbound};
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let hub = &game.lan.as_ref().unwrap().hub;
            let typed = |line: &str| {
                Serverbound::ChatCommand(ChatCommand {
                    command: line.to_owned(),
                })
            };
            for line in [
                "time set day",
                "/time add 100",
                "weather rain 600",
                "gamerule keep_inventory true",
                "time query daytime",
            ] {
                assert!(
                    hub.region_handles(&typed(line)),
                    "{line} stays in its region"
                );
            }
            // Every other typed command stays in its region too: one that names a block or an area is sent from
            // there to the game that owns it (game/administration/commands/region_scatter.rs).
            for line in [
                "execute as @a run time set day",
                "setblock 1 2 3 stone",
                "fill 0 0 0 1 1 1 stone",
            ] {
                assert!(
                    hub.region_handles(&typed(line)),
                    "{line} stays in its region"
                );
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_resident_region_refreshes_template_hits_and_misses_after_reload() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|region, mut home, _, _| {
            let root = tempfile::tempdir().unwrap();
            home.world_root = root.path().to_owned();
            home.reload_datapacks(false, &[]).unwrap();
            region.copy_world_settings_from(&home);
            let house = "minecraft:village/plains/houses/plains_small_house_7";
            assert!(region.template_entry(house).is_some());
            assert!(region.template_entry("example:probe").is_none());

            // Keep this same region out through both publications. A new
            // file on disk alone must not undo the cached miss.
            let pack = root.path().join("datapacks/templates");
            let dir = pack.join("data/example/structure");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"Templates"},
                    "filter":{"block":[{"path":"^structure/.*[.]nbt$"}]}}"#,
            )
            .unwrap();
            home.reload_datapacks(true, &[]).unwrap();
            assert!(region.template_entry(house).is_none());
            assert!(region.template_entry("example:probe").is_none());
            std::fs::copy(
                home.options.resources.join(
                    "data/minecraft/structure/village/plains/houses/plains_small_house_7.nbt",
                ),
                dir.join("probe.nbt"),
            )
            .unwrap();
            assert!(region.template_entry("example:probe").is_none());
            home.reload_datapacks(true, &[]).unwrap();
            assert!(region.template_entry("example:probe").is_some());
            assert!(region.template_entry(house).is_none());
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_regions_time_weather_and_rules_are_the_global_ticks_and_its_changes_reach_every_region() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        use super::super::global_tick::Change;
        region_of_two_far_players(|a, mut home, _shared, _spares| {
            home.regions.worker = false;
            home.regions.global = Arc::clone(&a.regions.global);
            home.regions.tasks = Arc::clone(&a.regions.tasks);
            home.dim = a.dim;
            // The global tick publishes the level: the region reads it at the start of its tick.
            home.world.day_time = 1000;
            home.world.game_time = 5000;
            home.publish_global();
            a.read_global();
            assert_eq!((a.world.day_time, a.world.game_time), (1000, 5000));
            // The region's /weather and /gamerule change its own copy at once and tell the global tick.
            let rain = Change::Weather {
                clear: 0,
                time: 600,
                raining: true,
                thundering: false,
            };
            rain.apply(a);
            a.global_change(rain);
            let rule = Change::Rule {
                name: "minecraft:keep_inventory".to_owned(),
                value: horizon_client::gamerules::Value::Bool(true),
            };
            rule.apply(a);
            a.global_change(rule);
            assert!(a.world.weather.raining);
            assert!(
                !home.world.weather.raining,
                "the level has not heard of it yet"
            );
            // The global tick takes the messages in, applies them and publishes: the change is acknowledged.
            home.tick_global();
            home.publish_global();
            assert!(home.world.weather.raining);
            assert_eq!(home.world.weather.rain_time, 600);
            assert!(
                home.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::KEEP_INVENTORY)
            );
            // The region read what it sent back, and has nothing left to apply again.
            a.read_global();
            assert!(a.regions.unacked.is_empty());
            assert!(a.world.weather.raining);
            // Another region that never sent anything reads the same level at its next tick.
            let view = home.regions.global.snapshot(home.dim).unwrap();
            assert!(view.weather.raining);
            assert!(
                view.rules
                    .bool_at(horizon_client::gamerules::vanilla::KEEP_INVENTORY)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_level_wide_spawn_is_granted_to_one_region_and_run_there_once() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        use super::super::global_tick::{Census, SpawnerKind};
        region_of_two_far_players(|a, mut home, _shared, _spares| {
            home.regions.worker = false;
            home.regions.global = Arc::clone(&a.regions.global);
            home.regions.tasks = Arc::clone(&a.regions.tasks);
            home.dim = a.dim;
            // The global tick knows the region (7) holds the only living players.
            home.regions.gstate.record(
                home.dim,
                7,
                Census {
                    alive: 2,
                    ..Census::default()
                },
                0,
            );
            assert_eq!(
                home.grant_spawn(SpawnerKind::Cat),
                None,
                "sent, not run here"
            );
            assert_eq!(a.regions.tasks.region_len(7), 1);
            assert_eq!(a.regions.global.open_grants(), 1);
            // The region claims it at the start of its next tick, and it is used up.
            a.run_region_tasks();
            assert_eq!(a.regions.global.open_grants(), 0);
            assert_eq!(a.regions.tasks.region_len(7), 0);
        });
    });
}

/// A raid's area keeps whole in one region: two players whose areas are apart are two regions, and one region
/// when a raid's area lies between them and touches both. An area no player is near makes no region.
#[test]
fn a_raids_area_joins_the_regions_whose_areas_reach_it() {
    let players = [(4, 0), (32, 0)];
    let none: [(i32, i32); 0] = [];
    assert_eq!(Regions::new(none, &players, 3).count, 2);
    let raid = [((18, 0), super::super::region_level_data::RAID_ANCHOR)];
    let joined = Regions::with_anchors(none, &players, 3, &raid);
    assert_eq!(joined.count, 1);
    assert_eq!(
        joined.of_chunk((18, 0)),
        Some(0),
        "the raid's centre is the region's"
    );
    assert_eq!(joined.of_chunk((26, 0)), Some(0), "and its whole area");
    let far = [((400, 0), super::super::region_level_data::RAID_ANCHOR)];
    let apart = Regions::with_anchors(none, &players, 3, &far);
    assert_eq!(apart.count, 2);
    assert_eq!(apart.of_chunk((400, 0)), None);
}

/// A forced chunk at `(963, 1015)` (section `(240, 253)`) whose 3×3/5×5 ticking footprint crosses into
/// section `(241, 254)` stays whole and unpaused when a player's view reaches `(241, 254)` without
/// `(240, 253)`, merges two workers approaching from opposite sides, and stays on the root level when no
/// player is near.
#[test]
fn forced_chunk_footprint_stays_unsplit_and_unpaused_across_section_boundaries() {
    let center = (963, 1015);
    let border_ticking = (964, 1016);
    assert_eq!(
        (center.0 >> SECTION_SHIFT, center.1 >> SECTION_SHIFT),
        (240, 253)
    );
    assert_eq!(
        (
            border_ticking.0 >> SECTION_SHIFT,
            border_ticking.1 >> SECTION_SHIFT
        ),
        (241, 254)
    );
    // Player at (975, 1027) with view = view_distance + 1 = 11 claims sections 241..=246 x 254..=259:
    // it reaches (241, 254) without reaching (240, 253). A second player at (0, 0) keeps two regions.
    let view = 11;
    let players = [(0, 0), (975, 1027)];
    let none: [(i32, i32); 0] = [];

    // Baseline without forced anchors: the footprint splits across the section boundary and (241, 254)
    // is paused as a border section.
    let unanchored = Regions::new(none, &players, view);
    let near_r = unanchored
        .of_chunk(border_ticking)
        .expect("player view claims (241, 254)");
    assert_eq!(
        unanchored.of_chunk(center),
        None,
        "without forced anchors the forced centre stays on the root level"
    );
    assert!(
        paused_border_sections(&unanchored.area_of(near_r)).contains(&(241, 254)),
        "without forced anchors (241, 254) is paused on the region border"
    );

    // Publish the forced chunk through `SetShared` (as `resident_turn` / initial split does for worker
    // regions whose own `streaming.forced` is still empty).
    let shared = SetShared::default();
    let server_forced: std::collections::HashSet<(i32, i32)> = [center].into_iter().collect();
    shared.set_forced(&server_forced);
    let mut anchors = Vec::new();
    shared.extend_forced_anchors(&std::collections::HashSet::new(), &mut anchors);
    assert_eq!(
        anchors,
        vec![(center, super::super::region_level_data::FORCED_ANCHOR)]
    );

    // With forced anchors, the player's region claims the entire 5x5 FULL footprint (including the
    // forced centre in (240, 253)) and its surrounding border sections, while the far player stays
    // in a separate region.
    let anchored = Regions::with_anchors(none, &players, view, &anchors);
    assert_eq!(anchored.count, 2);
    let owner = anchored
        .of_chunk(center)
        .expect("forced centre joins the approaching player's region");
    assert_ne!(owner, anchored.of_chunk((0, 0)).unwrap());
    for dx in -2..=2 {
        for dz in -2..=2 {
            assert_eq!(
                anchored.of_chunk((center.0 + dx, center.1 + dz)),
                Some(owner),
                "5x5 FULL footprint chunk ({}, {}) must stay in the same region",
                center.0 + dx,
                center.1 + dz
            );
        }
    }

    // `pause_border_sections` must leave every section of the 3x3 block-ticking (and 1x1
    // entity-ticking) footprint unpaused so the forced ticket ticks all of it.
    let area = anchored.area_of(owner);
    let paused = paused_border_sections(&area);
    for sx in 240..=241 {
        for sz in 253..=254 {
            assert!(
                !paused.contains(&(sx, sz)),
                "forced ticking section ({sx}, {sz}) must not be paused"
            );
        }
    }
    let mut tickets = horizon_client::ticket_levels::ChunkTickets::default();
    tickets.set_paused(Some(horizon_client::ticket_levels::Paused {
        shift: SECTION_SHIFT,
        sections: paused,
    }));
    tickets.update(Some(horizon_client::ticket_levels::Sources {
        players: vec![(975, 1027)],
        forced: vec![center],
        view_distance: 10,
        simulation_distance: 4,
        ..Default::default()
    }));
    let levels = tickets.levels();
    assert!(
        levels.entity_ticking(center.0, center.1),
        "forced centre must stay entity-ticking"
    );
    for dx in -1..=1 {
        for dz in -1..=1 {
            assert!(
                levels.block_ticking(center.0 + dx, center.1 + dz),
                "forced 3x3 chunk ({}, {}) must stay block-ticking",
                center.0 + dx,
                center.1 + dz
            );
        }
    }

    // Two players approaching the forced chunk from opposite sides merge into one region instead of
    // splitting the forced footprint between two workers.
    let flanking = Regions::with_anchors(none, &[(950, 1002), (975, 1027)], view, &anchors);
    assert_eq!(flanking.count, 1);
    assert_eq!(flanking.of_chunk(center), flanking.of_chunk(border_ticking));

    // When no player is near the forced chunk, no worker region claims any part of its footprint.
    let far_only = Regions::with_anchors(none, &[(0, 0), (400, 0)], view, &anchors);
    assert_eq!(far_only.count, 2);
    for dx in -2..=2 {
        for dz in -2..=2 {
            assert_eq!(far_only.of_chunk((center.0 + dx, center.1 + dz)), None);
        }
    }

    // Dropping the forced area after the player walks away flags immediate release so the forced
    // sections do not linger paused as `Kind::Ring` waiting for `SHRINK_SLACK`.
    let walked_away = Regions::with_anchors(none, &[(1200, 1200)], view, &anchors).area_of(0);
    assert!(forced_footprint_dropped(
        &shared,
        &std::collections::HashSet::new(),
        &area,
        &walked_away
    ));
    assert!(!forced_footprint_dropped(
        &shared,
        &std::collections::HashSet::new(),
        &area,
        &area
    ));
}

/// What vanilla looks up near a ticking chunk within one section (64 blocks: a villager's job site and
/// meeting point, a bed, `isVillage`, a golem's or a cat's village check) is in the chunk's own region: every
/// section next to a ticking one belongs to its region, however the ticking chunks lie.
#[test]
fn searches_stay_in_the_region() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % 400) as i32 - 200
    };
    for _ in 0..50 {
        let ticking: Vec<(i32, i32)> = (0..40).map(|_| (next(), next())).collect();
        let cut = Regions::new(ticking.iter().copied(), &[], 2);
        for &(x, z) in &ticking {
            let own = cut.of_chunk((x, z)).expect("a ticking chunk has a region");
            for dx in -16..=16 {
                for dz in -16..=16 {
                    let (sx, sz) = ((x >> SECTION_SHIFT), (z >> SECTION_SHIFT));
                    let (nx, nz) = ((x + dx) >> SECTION_SHIFT, (z + dz) >> SECTION_SHIFT);
                    if (nx - sx).abs() > 1 || (nz - sz).abs() > 1 {
                        continue;
                    }
                    assert_eq!(cut.of_chunk((x + dx, z + dz)), Some(own));
                }
            }
        }
    }
}

fn place_test_bed(game: &mut Game<'_>, head: [i32; 3]) -> [i32; 3] {
    let registry = &game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    for dx in -1..=1 {
        for dz in -1..=2 {
            game.world
                .set(head[0] + dx, head[1] - 1, head[2] + dz, stone)
                .unwrap();
        }
    }
    let make = |part: &str| {
        let mut state = registry
            .state(registry.default_state("minecraft:red_bed").unwrap())
            .unwrap()
            .clone();
        state.properties.insert("facing".into(), "north".into());
        state.properties.insert("part".into(), part.into());
        state.properties.insert("occupied".into(), "false".into());
        registry.id(&state).unwrap()
    };
    let foot = [head[0], head[1], head[2] + 1];
    game.world
        .set(foot[0], foot[1], foot[2], make("foot"))
        .unwrap();
    game.world
        .set(head[0], head[1], head[2], make("head"))
        .unwrap();
    foot
}

fn bed_occupied<'a>(game: &'a Game<'_>, pos: [i32; 3]) -> Option<&'a str> {
    game.pack
        .assets
        .registry
        .state(game.world.block(pos[0], pos[1], pos[2]))
        .and_then(|s| s.properties.get("occupied"))
        .map(String::as_str)
}

#[test]
#[ignore = "daily"]
fn a_worker_region_frees_beds_after_leave_and_morning_wake() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        use horizon_protocol::packets::play::{PlayerCommand, Serverbound, UseItemOn};
        region_of_two_far_players(|a, _spare, _shared, _spares| {
            let head = [5, 64, 5];
            let foot = place_test_bed(a, head);
            a.world.day_time = 18000;
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| {
                    g.position = [5.5, 64.0, 6.5];
                    g.previous_position = [5.5, 64.0, 6.5];
                })
                .unwrap();

            let use_bed = |game: &mut Game<'_>, sequence: i32| {
                // Simulate the client accepting any wake-up teleport before right-clicking again.
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| g.awaiting_teleport = None)
                    .unwrap();
                game.lan_guest_packet(
                    12,
                    Serverbound::UseItemOn(UseItemOn {
                        hand: 0,
                        pos: head,
                        face: 1,
                        cursor: [0.5, 0.5625, 0.5],
                        inside: false,
                        world_border: false,
                        sequence,
                    }),
                );
            };

            // First sleep succeeds and marks head and foot occupied.
            use_bed(a, 1);
            assert_eq!(a.command_guest(12).unwrap().bed, Some(head));
            assert_eq!(bed_occupied(a, head), Some("true"));
            assert_eq!(bed_occupied(a, foot), Some("true"));
            assert!(a.player_beds.contains(&(Dim::Overworld, head)));

            // Leave Bed packet followed by a region tick clears occupied=false.
            let id = a.command_guest(12).unwrap().entity_id;
            a.lan_guest_packet(
                12,
                Serverbound::PlayerCommand(PlayerCommand {
                    id,
                    action: 0,
                    data: 0,
                }),
            );
            a.tick_region_phases().unwrap();
            assert_eq!(a.command_guest(12).unwrap().bed, None);
            assert_eq!(bed_occupied(a, head), Some("false"));
            assert_eq!(bed_occupied(a, foot), Some("false"));
            assert!(a.player_beds.is_empty());

            // Second sleep attempt succeeds because occupied was cleared.
            use_bed(a, 2);
            assert_eq!(a.command_guest(12).unwrap().bed, Some(head));
            assert_eq!(bed_occupied(a, head), Some("true"));

            // Morning wake via wake_request also clears occupied=false in the same tick.
            let dim_id = a.dim.id();
            a.lan.as_mut().unwrap().hub.request_wake(dim_id);
            a.tick_region_phases().unwrap();
            assert_eq!(a.command_guest(12).unwrap().bed, None);
            assert_eq!(bed_occupied(a, head), Some("false"));
            assert_eq!(bed_occupied(a, foot), Some("false"));
            assert!(a.player_beds.is_empty());

            // A third sleep attempt succeeds as well.
            use_bed(a, 3);
            assert_eq!(a.command_guest(12).unwrap().bed, Some(head));
            assert_eq!(bed_occupied(a, head), Some("true"));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_disconnected_last_sleeper_and_stop_region_free_occupied_beds_before_saving() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut born = a.region_topology().born.into_iter().next().unwrap();
            let b = &mut born.game;
            b.regions.worker = true;
            b.save = Arc::clone(&a.save);

            // Part 1: last sleeper disconnects; region tick frees the bed before chunks unload,
            // and a region with a pending player_bed is not considered spent until freed.
            let head_a = [5, 64, 5];
            let foot_a = place_test_bed(a, head_a);
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| {
                    g.bed = Some(head_a);
                    g.sleeping = true;
                })
                .unwrap();
            a.occupy_bed(head_a);
            assert_eq!(bed_occupied(a, head_a), Some("true"));
            assert_eq!(bed_occupied(a, foot_a), Some("true"));

            // Remove the last guest (disconnect) and tick the region once.
            a.lan.as_mut().unwrap().hub.guests.clear();
            a.tick_region_phases().unwrap();
            assert_eq!(bed_occupied(a, head_a), Some("false"));
            assert_eq!(bed_occupied(a, foot_a), Some("false"));
            assert!(a.player_beds.is_empty());

            // Even with no players, chunks, or entities left, a region still tracking a bed
            // for its level is not spent until a tick frees it.
            a.world.chunks.clear();
            a.mobs.clear();
            a.player_beds.push((a.dim, head_a));
            assert!(
                !region_is_spent(a),
                "region with pending player_beds must not end as spent"
            );
            a.tick_region_phases().unwrap();
            assert!(a.player_beds.is_empty());
            assert!(region_is_spent(a));

            // Part 2: stop_region frees occupied beds before writing chunks to disk.
            let head_b = [4805, 64, 5];
            let foot_b = place_test_bed(b, head_b);
            b.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |g| {
                    g.bed = Some(head_b);
                    g.sleeping = true;
                })
                .unwrap();
            b.occupy_bed(head_b);
            assert_eq!(bed_occupied(b, head_b), Some("true"));
            assert_eq!(bed_occupied(b, foot_b), Some("true"));

            b.stop_region().unwrap();
            assert!(b.player_beds.is_empty());
            assert_eq!(bed_occupied(b, head_b), Some("false"));
            assert_eq!(bed_occupied(b, foot_b), Some("false"));

            let saved = b
                .save
                .load(300, 0, &b.pack.assets.registry, b.res.biomes())
                .expect("stop_region saved chunk (300, 0)");
            let saved_occupied = |local_x: i32, y: i32, local_z: i32| {
                b.pack
                    .assets
                    .registry
                    .state(saved.block(local_x, y, local_z))
                    .and_then(|s| s.properties.get("occupied"))
                    .map(String::as_str)
            };
            assert_eq!(
                saved_occupied(5, 64, 5),
                Some("false"),
                "saved bed head must have occupied=false on disk"
            );
            assert_eq!(
                saved_occupied(5, 64, 6),
                Some("false"),
                "saved bed foot must have occupied=false on disk"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn region_split_merge_and_take_back_preserve_player_beds_with_their_chunk() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, mut spare, shared, spares| {
            // Spares::give clears stale player_beds so a recycled shell cannot inherit them.
            spare.player_beds.push((Dim::Overworld, [99, 64, 99]));
            spares.give(spare);

            let head_near = [5, 64, 5];
            let head_far = [4805, 64, 5];
            place_test_bed(a, head_near);
            place_test_bed(a, head_far);
            a.occupy_bed(head_near);
            a.occupy_bed(head_far);

            // Split (`carve_into` -> `lend_region`): each bed stays with the region owning its chunk.
            let mut born = a.region_topology().born.into_iter().next().unwrap();
            assert_eq!(a.player_beds, vec![(Dim::Overworld, head_near)]);
            assert_eq!(born.game.player_beds, vec![(Dim::Overworld, head_far)]);

            // Merge (`absorb_region`): absorbed region's beds merge back without duplicates.
            let link = a.regions.link.clone().unwrap();
            shared.map.reassign(born.id, link.id);
            a.absorb_region(&mut born.game);
            assert!(born.game.player_beds.is_empty());
            assert_eq!(
                a.player_beds,
                vec![(Dim::Overworld, head_near), (Dim::Overworld, head_far)]
            );

            // Take-back (`take_region_back`): server game receives all beds without duplicates.
            let mut home = spare_game(a);
            home.dim = a.dim;
            home.player_beds.push((Dim::Overworld, head_near));
            let chunks = chunks_of(a);
            home.take_region_back(a, &chunks);
            assert!(a.player_beds.is_empty());
            assert_eq!(
                home.player_beds,
                vec![(Dim::Overworld, head_near), (Dim::Overworld, head_far)]
            );
        });
    });
}

/// The watchdog lets a region go while it runs the first of three tasks, of its own or of a cow it holds: the game
/// that goes on in its place runs the other two, once and in order. The first is not run again.
#[test]
#[ignore = "daily"]
fn tasks_after_the_one_a_region_hung_in_are_run_by_the_game_that_takes_its_place() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, _spare, _shared, _spares| {
            let id = a.regions.link.as_ref().unwrap().id;
            let mut server = spare_game(a);
            server.dim = Dim::Overworld;
            server.regions.tasks = Arc::clone(&a.regions.tasks);
            server.regions.global = Arc::clone(&a.regions.global);
            server.lan = a.lan.as_ref().map(|h| h.region_shell());
            // The cow is in both: the server's game has read it again from the disk.
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            for game in [&mut *a, &mut *server] {
                let at = horizon_core::geometry::Vec3::new(4.5, 64.0, 4.5);
                game.mobs
                    .push(crate::game::Mob::new(77_003, cow.clone(), at, 0.0));
                game.persist.uuids.insert(77_003, [0, 0, 0, 0xC03]);
            }
            let tasks = Arc::clone(&a.regions.tasks);
            for of_the_cow in [false, true] {
                let mark = Arc::new(std::sync::atomic::AtomicBool::new(false));
                a.regions.abandoned = Some(Arc::clone(&mark));
                let ran = Arc::new(std::sync::Mutex::new(Vec::new()));
                for n in 1..=3 {
                    let (ran, mark, queues) =
                        (Arc::clone(&ran), Arc::clone(&mark), Arc::clone(&tasks));
                    let run = move |w: &mut Game<'_>| {
                        ran.lock().unwrap().push((w.regions.abandoned.is_some(), n));
                        if n == 1 {
                            mark.store(true, std::sync::atomic::Ordering::Release);
                            queues.merge_region(id, crate::game::region_tasks::SERVER);
                        }
                    };
                    if of_the_cow {
                        tasks.entity(0xC03, run, None, None);
                    } else {
                        tasks.region(id, run, None);
                    }
                }
                a.run_region_tasks();
                assert_eq!(*ran.lock().unwrap(), [(true, 1)], "the region that hung");
                server.run_region_tasks();
                a.run_region_tasks();
                server.run_region_tasks();
                let all = [(true, 1), (false, 2), (false, 3)];
                assert_eq!(*ran.lock().unwrap(), all, "of the cow: {of_the_cow}");
            }
        });
    });
}

/// The watchdog has marked a region but not moved its queues on yet, and the region wakes up: a player and a cow on
/// their way to it are left to the server's game, which has both once the queues are its own.
#[test]
#[ignore = "daily"]
fn a_region_that_wakes_before_its_queues_are_moved_on_takes_in_nobody() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, _spare, _shared, _spares| {
            let id = a.regions.link.as_ref().unwrap().id;
            let mut server = spare_game(a);
            server.dim = Dim::Overworld;
            server.regions.tasks = Arc::clone(&a.regions.tasks);
            server.regions.global = Arc::clone(&a.regions.global);
            server.lan = a.lan.as_ref().map(|h| h.region_shell());
            let kit = (a.lan.as_mut().unwrap())
                .take_player_kit(12, Dim::Overworld)
                .expect("guest 12 kit");
            let player = kit.guest.uuid;
            let arrival = crate::game::region_tasks::Arrival {
                dim: Dim::Overworld,
                position: [4.5, 64.0, 4.5],
                rotation: None,
                keep_motion: false,
            };
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            let mut parcel = crate::game::region_entities::Parcel::default();
            parcel.mobs.push(crate::game::Mob::new(
                77_002,
                cow,
                horizon_core::geometry::Vec3::new(4.5, 64.0, 4.5),
                0.0,
            ));
            let tasks = Arc::clone(&a.regions.tasks);
            tasks.transfer_player(id, kit, arrival, None);
            tasks.parcel(id, parcel, None);
            let holds = |g: &Game<'_>| {
                let hub = &g.lan.as_ref().unwrap().hub;
                (
                    hub.guests.iter().any(|p| p.uuid == player),
                    g.mobs.iter().any(|m| m.id == 77_002),
                )
            };

            a.regions.abandoned = Some(Arc::new(std::sync::atomic::AtomicBool::new(true)));
            a.run_region_tasks();
            assert_eq!(holds(a), (false, false), "the region that woke up");
            tasks.merge_region(id, crate::game::region_tasks::SERVER);
            server.run_region_tasks();
            assert_eq!(
                holds(&server),
                (true, true),
                "the game that goes on with it"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn stop_regions_adopts_born_drains_transfers_and_takes_returned_raids() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, mut spare, shared, _spares| {
            // Prepare a server game with a resident set containing region `a` (id 1) and a
            // child region born during `a`'s final tick in `slot.born`.
            let mut server = spare_game(a);
            server.dim = Dim::Overworld;
            server.regions.tasks = Arc::clone(&a.regions.tasks);
            server.regions.global = Arc::clone(&a.regions.global);
            server.lan = a.lan.as_ref().map(|h| h.region_shell());
            let born_chunk = (300, 0);
            spare.dim = Dim::Overworld;
            spare.world.chunks.insert(
                born_chunk,
                Arc::new(horizon_client::chunk::Chunk::empty(
                    born_chunk.0,
                    born_chunk.1,
                )),
            );
            spare.world.modified.insert(born_chunk);
            spare.save = a.save.clone();
            spare.world_root = a.world_root.clone();

            // Take a live player kit out of `a` and queue it as an in-flight direct transfer
            // to region 2 (which will never tick again because shutdown starts now).
            let kit = a
                .lan
                .as_mut()
                .unwrap()
                .take_player_kit(12, Dim::Overworld)
                .expect("guest 12 kit");
            let transfer_uuid = kit.guest.uuid;
            server.regions.tasks.transfer_player(
                2,
                kit,
                crate::game::region_tasks::Arrival {
                    dim: Dim::Overworld,
                    position: [4805.0, 64.0, 5.0],
                    rotation: None,
                    keep_motion: false,
                },
                None,
            );

            // Simulate a raid handed back to `global.data.home` on the final worker tick.
            let mut returned = horizon_client::raid::Raids::default();
            // Use the normal insertion path so the raid participates in save order.
            returned.next_id = 5;
            returned.create_or_extend([16, 64, 16], 2, None, 100);
            server.push_returned_raids_for_test(Dim::Overworld, returned);

            // Put `a` into a ResidentSet with `spare` queued in `slot.born`.
            let mut a_game = spare_game(a);
            a_game.dim = Dim::Overworld;
            a_game.save = a.save.clone();
            a_game.world_root = a.world_root.clone();
            let mut slot = Slot::new(a_game, 1);
            slot.born.push(Born {
                id: 2,
                game: spare,
                conns: Vec::new(),
            });
            let set = ResidentSet {
                games: vec![slot],
                lent: Default::default(),
                shared,
            };
            server.regions.resident.insert(Dim::Overworld, set);

            server.stop_regions();

            // 1. Final-tick born child region was adopted, stopped, and saved.
            let set = server.regions.resident.get(&Dim::Overworld).unwrap();
            assert_eq!(set.games.len(), 2, "born child region must be adopted");
            assert!(
                set.games.iter().all(|s| s.stopped),
                "both parent and born child must be stopped"
            );
            assert!(
                a.save
                    .load(
                        born_chunk.0,
                        born_chunk.1,
                        &a.pack.assets.registry,
                        a.res.biomes()
                    )
                    .is_some(),
                "born child region's modified chunk must be saved on stop_regions"
            );

            // 2. In-flight player transfer kit was drained back into the server game.
            let server_guests = &server.lan.as_ref().unwrap().hub.guests;
            assert!(
                server_guests.iter().any(|g| g.uuid == transfer_uuid),
                "in-flight player kit must be restored to server game on stop_regions"
            );

            // 3. Raid returned to `global.data.home` on final tick was taken in for saving.
            assert!(
                server.raiding.raids.map.contains_key(&6),
                "final-tick returned raid must be absorbed into server raids on stop_regions"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_farm_bot_activates_spawners_only_on_the_region_that_owns_its_chunk() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|worker, mut home, _, _| {
            home.regions.worker = false;
            home.regions.global = Arc::clone(&worker.regions.global);
            home.regions.tasks = Arc::clone(&worker.regions.tasks);
            home.dim = worker.dim;
            let mut root = worker.lan.as_ref().unwrap().region_shell();
            let pos = Vec3::new(0.5, 64.0, 12.5);
            let motion = horizon_client::motion::PlayerMotion::new(worker.motion, pos).unwrap();
            let mut bot = horizon_client::lan::guest::Guest::connectionless(
                900,
                900,
                "farm".into(),
                900,
                pos.components(),
                motion,
            );
            bot.dimension = worker.dim.id().into();
            bot.fake_presence.spawners = true;
            bot.fake_presence.natural_spawning = true;
            root.hub.guests.push(bot);
            home.lan = Some(root);
            let near = |game: &Game<'_>, x| game.alive_player_near(x, 64.0, 12.5, 1.0);
            assert!(!near(worker, 0.5));
            // The region keeps ticking without ever handing its game back to the server.
            home.publish_global();
            worker.read_global();
            assert!(near(worker, 0.5));
            assert!(worker.spawning_players().iter().any(|p| p.uuid == 900));
            assert!(worker.level_players().iter().all(|p| p.uuid != 900));
            let guests = &mut home.lan.as_mut().unwrap().hub.guests;
            guests.update(0, |g| g.position[0] = 2048.5);
            home.publish_global();
            worker.read_global();
            assert!(!near(worker, 0.5));
            assert!(!near(worker, 2048.5));
            assert!(worker.spawning_players().iter().all(|p| p.uuid != 900));
            let guests = &mut home.lan.as_mut().unwrap().hub.guests;
            guests.update(0, |g| g.position[0] = 0.5);
            home.publish_global();
            worker.read_global();
            assert!(near(worker, 0.5));
            home.lan.as_mut().unwrap().hub.guests.remove(0);
            home.publish_global();
            worker.read_global();
            assert!(!near(worker, 0.5));
        });
    });
}

/// Sets up a single worker region over a 3x3 lit chunk grid around `(0, 0)` with guests resident,
/// pausing chunk streaming so synthetic test chunks stay loaded while `tick_region_phases()` runs.
pub(in crate::game) fn with_worker_region(
    dim: Dim,
    test: impl FnOnce(&mut Game<'_>, Arc<Spares>) + Send + 'static,
) {
    with_worker_region_view(dim, 2, test);
}

/// [`with_worker_region`] with a view distance in chunks around the player's chunk.
pub(super) fn with_worker_region_view(
    dim: Dim,
    view: i32,
    test: impl FnOnce(&mut Game<'_>, Arc<Spares>) + Send + 'static,
) {
    crate::game::region_teleport_tests::on_server_stack(move || {
        on_worker_region_view(dim, view, test)
    });
}

/// [`with_worker_region`] on the thread it is called on, for a test that installs mods there first.
pub(super) fn on_worker_region(dim: Dim, test: impl FnOnce(&mut Game<'_>, Arc<Spares>)) {
    on_worker_region_view(dim, 2, test);
}

pub(super) fn on_worker_region_view(
    dim: Dim,
    view: i32,
    test: impl FnOnce(&mut Game<'_>, Arc<Spares>),
) {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        if game.dim != dim {
            game.dim = dim;
            let journal = game.resident_entities.table.borrow().producer();
            game.bind_resident_owners(&journal, dim.key(), true);
        }
        if let Some(host) = game.lan.as_mut() {
            let dim_id = dim.id();
            let conns: Vec<u32> = host.hub.guests.iter().map(|g| g.conn).collect();
            for conn in conns {
                host.hub
                    .update_guest(conn, |g| {
                        g.dimension = dim_id.into();
                        g.position = [8.5, 64.0, 8.5];
                        g.loaded = true;
                    })
                    .unwrap();
            }
            host.hub.config.dimension = dim_id.to_owned();
        }
        game.world.chunks.clear();
        for dx in -1..=1 {
            for dz in -1..=1 {
                let mut chunk = horizon_client::chunk::Chunk::empty(dx, dz);
                chunk.lit = true;
                game.world.chunks.insert((dx, dz), Arc::new(chunk));
            }
        }
        game.streaming.paused = true;
        let cut = Regions::new([(0, 0)], &[(0, 0)], view);
        let shared = Arc::new(SetShared::default());
        let spares = Arc::<Spares>::default();
        let area = cut.area_of(0);
        for (&section, &kind) in &area {
            assert_eq!(shared.map.claim(7, section, kind), Claim::Held);
        }
        game.regions.area = area;
        game.regions.worker = true;
        game.regions.link = Some(RegionLink {
            shared: Arc::clone(&shared),
            id: 7,
            spares: Arc::clone(&spares),
            ids: Arc::new(AtomicU64::new(7)),
            pool: Arc::new(AtomicU32::new(1_000_000)),
        });
        game.bind_lan_residents();
        test(game, spares);
    });
}

#[test]
#[ignore = "daily"]
fn custom_entity_data_moves_with_lent_parceled_and_returned_actors() {
    use horizon_core::nbt::{Limits, NamedTag, Tag};
    fn check(game: &mut Game<'_>, chunk: (i32, i32)) {
        let trees = game.entity_trees_standing_in(&[chunk].into_iter().collect());
        let record = NamedTag {
            name: "".into(),
            tag: Tag::compound([(
                "Entities",
                Tag::List(trees.into_iter().flat_map(|(_, tags)| tags).collect()),
            )]),
        };
        let mut raw = Vec::new();
        horizon_client::entity_nbt::write_entity_chunk_with_data(
            &record,
            &game.persist.custom_snapshot(),
            Limits::default(),
            &mut raw,
        )
        .unwrap();
        // The equal-bucket pair saved in its original insertion order.
        let expected = b"\x0a\0\x04data\x03\0\x01q\0\0\0\x05\x03\0\x01a\0\0\0\x04\0";
        assert!(raw.windows(expected.len()).any(|bytes| bytes == expected));
    }

    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            a.summon_with_nbt(
                "minecraft:armor_stand",
                [4805.5, 65.0, 4.5],
                "{UUID:[I;352,0,0,1],NoGravity:1b,data:{q:3,a:4,q:5}}",
            )
            .unwrap();
            check(a, (300, 0));
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            check(&mut b, (300, 0));

            b.armor_stands[0].position.x = 4.5;
            b.hand_off_strays(None);
            a.run_region_tasks();
            check(a, (0, 0));
            a.armor_stands[0].position.x = 4805.5;
            a.hand_off_strays(None);
            b.run_region_tasks();
            check(&mut b, (300, 0));

            let chunks = chunks_of(&b);
            a.take_region_back(&mut b, &chunks);
            check(a, (300, 0));
        });
    });
}

#[test]
#[ignore = "daily"]
fn persist_unknown_unsaved_and_spent_entity_families() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, mut spare, _shared, spares| {
            // Seed `persist.unknown`, `persist.unsaved`, `persist.no_physics`,
            // `persist.forced_meta`, `persist.restored`, and `persist.anon` on `a`.
            let chunk_far = (300, 0);
            let unknown_tag = horizon_core::nbt::Tag::compound([(
                "id",
                horizon_core::nbt::Tag::String("minecraft:custom_unsimulated".into()),
            )]);
            a.persist
                .unknown
                .entry(chunk_far)
                .or_default()
                .push(unknown_tag.clone());
            let mob_id = 77_001;
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            a.mobs.push(crate::game::Mob::new(
                mob_id,
                cow,
                horizon_core::geometry::Vec3::new(4805.0, 64.0, 5.0),
                0.0,
            ));
            a.persist.unsaved.insert(mob_id);
            a.persist.no_physics.insert(mob_id, true);
            a.persist.forced_meta.insert(mob_id, [1, 2, 3, 4]);
            let restored_uuid = [11, 22, 33, 44];
            a.persist.restored.insert(restored_uuid);
            let anon_pos = horizon_core::geometry::Vec3::new(4805.0, 64.0, 5.0);
            let anon_key = (
                "minecraft:end_crystal".to_owned(),
                [
                    anon_pos.x.to_bits(),
                    anon_pos.y.to_bits(),
                    anon_pos.z.to_bits(),
                ],
            );
            a.persist
                .anon
                .insert(anon_key.clone(), (anon_pos, unknown_tag.clone()));

            // Spares::give must clear stale persist entries.
            spare
                .persist
                .unknown
                .insert((99, 99), vec![unknown_tag.clone()]);
            spare.persist.unsaved.insert(999);
            spare.end.pending_gateways.push([1, 2, 3]);
            spares.give(spare);
            let recycled = spares.take().unwrap();
            assert!(recycled.persist.unknown.is_empty());
            assert!(recycled.persist.unsaved.is_empty());
            assert!(recycled.end.pending_gateways.is_empty());
            spares.give(recycled);

            // Split (`carve_into` -> `lend_region`): far chunk's unknown/anon and mob's
            // persist flags move into the born child region.
            let mut born = a.region_topology().born.into_iter().next().unwrap();
            assert!(!a.persist.unknown.contains_key(&chunk_far));
            assert_eq!(
                born.game.persist.unknown.get(&chunk_far).map(Vec::len),
                Some(1)
            );
            assert!(born.game.persist.unsaved.contains(&mob_id));
            assert_eq!(born.game.persist.no_physics.get(&mob_id), Some(&true));
            assert_eq!(
                born.game.persist.forced_meta.get(&mob_id),
                Some(&[1, 2, 3, 4])
            );
            assert!(born.game.persist.restored.contains(&restored_uuid));
            assert!(born.game.persist.anon.contains_key(&anon_key));

            // Take-back (`take_region_back`): everything returns without data loss.
            let mut home = spare_game(a);
            home.dim = a.dim;
            let chunks = chunks_of(&born.game);
            home.take_region_back(&mut born.game, &chunks);
            assert_eq!(home.persist.unknown.get(&chunk_far).map(Vec::len), Some(1));
            assert!(home.persist.unsaved.contains(&mob_id));
            assert_eq!(home.persist.no_physics.get(&mob_id), Some(&true));
            assert_eq!(home.persist.forced_meta.get(&mob_id), Some(&[1, 2, 3, 4]));
            assert!(home.persist.restored.contains(&restored_uuid));
            assert!(home.persist.anon.contains_key(&anon_key));

            // `region_is_spent` stays false while any previously uncounted entity family is non-empty.
            let mut g = spare_game(a);
            g.dim = Dim::Overworld;
            g.lan = None;
            g.world.chunks.clear();
            assert!(region_is_spent(&g), "empty region starts spent");
            assert_eq!(g.entity_count(), 0, "empty region has 0 entities");

            g.crystals.push(crate::game::dragon::Crystal::new(
                1,
                horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
                true,
                0,
            ));
            assert!(!region_is_spent(&g), "crystals prevent spent");
            assert_eq!(g.entity_count(), 1, "crystals counted in entity_count");
            g.crystals.clear();

            g.others.push(crate::game::commands::OtherEntity {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id: 2,
                kind: "minecraft:marker".into(),
                position: horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
                yaw: 0.0,
                pitch: 0.0,
                item_transformation: None,
                interaction: None,
                knot_check: None,
                eye: None,
            });
            assert!(!region_is_spent(&g), "others prevent spent");
            assert_eq!(g.entity_count(), 1, "others counted in entity_count");
            g.others.clear();

            g.dragon.replace(crate::game::dragon::Dragon::new(
                horizon_core::geometry::Vec3::ZERO,
                0.0,
                3,
            ));
            assert!(!region_is_spent(&g), "dragon prevents spent");
            assert_eq!(g.entity_count(), 1, "dragon counted in entity_count");
            let _ = g.dragon.extract();

            g.resident_entities.knots.push(crate::game::leads::Knot {
                attachment_lifetime: Default::default(),
                id: 4,
                join: Default::default(),
                fence: [0, 70, 0],
                base: Default::default(),
            });
            assert!(!region_is_spent(&g), "knots prevent spent");
            assert_eq!(g.entity_count(), 1, "knots counted in entity_count");
            g.resident_entities.knots.clear();

            g.world.loaded_entities.push(((0, 0), Vec::new()));
            assert!(!region_is_spent(&g), "world.loaded_entities prevent spent");
            g.world.loaded_entities.clear();

            g.persist.unknown.insert((0, 0), vec![unknown_tag]);
            assert!(!region_is_spent(&g), "persist.unknown prevents spent");
            g.persist.unknown.clear();

            assert!(
                region_is_spent(&g),
                "region is spent once all families are empty"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn worker_region_packs_out_of_simulation_range_terrain() {
    with_worker_region_view(Dim::Overworld, 4, |game, _| {
        game.settings.simulation_distance = 2;
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let mut far = horizon_client::chunk::Chunk::empty(8, 0);
        far.lit = true;
        game.world.chunks.insert((8, 0), Arc::new(far));
        game.world.set(128, 64, 0, stone).unwrap();
        let packed = |game: &Game<'_>| {
            game.world
                .chunks
                .get(&(8, 0))
                .is_some_and(|chunk| chunk.sections.iter().any(|s| s.blocks.is_compressed()))
        };
        assert!(!packed(game), "precondition: the far chunk starts unpacked");
        game.ticks = 0;
        game.tick_region_phases().unwrap();
        game.ticks = 250;
        game.tick_region_phases().unwrap();
        assert!(
            packed(game),
            "a worker region tick must pack terrain out of simulation range"
        );
    });
}

#[test]
#[ignore = "daily"]
fn worker_region_does_not_emit_dedicated_tick_sample() {
    use horizon_protocol::packets::play::debug_subscription::DEDICATED_SERVER_TICK_TIME;
    with_worker_region(Dim::Overworld, |game, _| {
        game.options.execution_role = crate::game::execution_role::ExecutionRole::DedicatedServer;
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(12, |g| g.permission = 4).unwrap();
        hub.request_debug_subscriptions(12, &[DEDICATED_SERVER_TICK_TIME]);
        game.tick_region_phases().unwrap();
        assert_eq!(
            game.debug_charts.tick_times.len(),
            0,
            "a worker region tick must not log a region-scoped tick-time sample"
        );
    });
}

#[test]
#[ignore = "daily"]
fn worker_region_publishes_server_debug_values() {
    with_worker_region(Dim::Overworld, |game, _| {
        game.share_debug_request_for_test([8, 64, 8], false);
        assert!(!game.shared_debug_has_heights_for_test());
        game.tick_region_phases().unwrap();
        assert!(
            game.shared_debug_has_heights_for_test(),
            "a worker region must publish its F3 server values to the shared flags"
        );
    });
}

#[test]
#[ignore = "daily"]
fn worker_region_invalidates_and_clears_unloaded_server_debug_values() {
    with_worker_region(Dim::Overworld, |game, _| {
        game.share_debug_request_for_test([8, 64, 8], false);
        game.tick_region_phases().unwrap();
        assert!(game.shared_debug_has_heights_for_test());

        // Moving F3 to another chunk drops the old response before the next tick.
        game.change_shared_debug_request_for_test(Some([648, 64, 8]), false);
        assert!(
            !game.shared_debug_has_heights_for_test(),
            "a changed request must not show the previous chunk's values"
        );
        game.tick_region_phases().unwrap();
        assert!(
            !game.shared_debug_has_heights_for_test(),
            "a worker that owns no requested chunk must not publish stale values"
        );

        // A non-owning worker sharing the flags must not clear another worker's valid response.
        game.change_shared_debug_request_for_test(Some([8, 64, 8]), false);
        game.tick_region_phases().unwrap();
        assert!(game.shared_debug_has_heights_for_test());
        let mut other = spare_game(game);
        other.dim = game.dim;
        other.regions.worker = true;
        other.world.chunks.clear();
        let mut link = game.regions.link.as_ref().unwrap().clone();
        link.id = 8;
        other.regions.link = Some(link);
        other.copy_shared_debug_flags_for_test(game);
        other.publish_server_debug_for_test();
        assert!(
            game.shared_debug_has_heights_for_test(),
            "a non-owning worker must not clear another worker's response"
        );

        // The owning worker clears old values when its requested chunk unloads.
        game.world.chunks.remove(&(0, 0));
        game.tick_region_phases().unwrap();
        assert!(
            !game.shared_debug_has_heights_for_test(),
            "an owning worker publishes the unloaded fallback for its own unloaded chunk"
        );
    });
}

#[test]
#[ignore = "daily"]
fn worker_region_ticks_game_tests() {
    with_worker_region(Dim::Overworld, |game, _| {
        game.install_region_game_test();
        assert!(!game.region_game_test_passed());
        game.tick_region_phases().unwrap();
        assert!(
            game.region_game_test_passed(),
            "a worker region tick must progress its game tests"
        );
    });
}

#[test]
#[ignore = "daily"]
fn guest_started_game_test_defers_region_split_until_it_finishes() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, shared, spares| {
            let world = tempfile::tempdir().unwrap();
            a.world_root = world.path().to_path_buf();
            let generated = world.path().join("generated/minecraft/structures");
            std::fs::create_dir_all(&generated).unwrap();
            std::fs::copy(
                a.options
                    .resources
                    .join("data/minecraft/structure/empty.nbt"),
                generated.join("empty.nbt"),
            )
            .unwrap();
            spares.give(spare);
            a.streaming.paused = true;
            a.ensure_datapacks();
            a.snapshot_test_defs().unwrap();
            let hub = &mut a.lan.as_mut().unwrap().hub;
            hub.config.guest_commands = true;
            hub.update_guest(12, |g| {
                g.permission = 2;
                g.placed = true;
                g.loaded = true;
            })
            .unwrap();
            assert!(
                a.run_guest_command(crate::game::lan_actions::GuestCommand {
                    conn: 12,
                    command: "test run minecraft:always_pass".into(),
                    permission: 2,
                    integrated: false,
                    quiet: false,
                }),
                "the guest starts a game test in its region"
            );
            assert!(a.region_has_active_game_tests_for_test());

            let id = a.regions.link.as_ref().unwrap().id;
            let report = a.region_topology();
            assert!(
                report.born.is_empty(),
                "an active game test must keep its region whole"
            );
            assert_eq!(
                shared.map.owner_of_chunk((300, 0)).unwrap().id,
                id,
                "the far chunks stay in the test's region"
            );

            let mut result_lines = Vec::new();
            let mut passed = false;
            for _ in 0..20 {
                a.tick_region_phases().unwrap();
                result_lines.extend(a.region_game_test_result_lines_for_test());
                if a.region_game_test_passed() {
                    passed = true;
                    break;
                }
            }
            assert!(passed, "the test finishes in its region");
            for _ in 0..3 {
                a.tick_region_phases().unwrap();
                result_lines.extend(a.region_game_test_result_lines_for_test());
            }
            assert_eq!(
                result_lines
                    .iter()
                    .filter(|line| line.contains("passed!"))
                    .count(),
                1,
                "the test result is reported exactly once: {result_lines:?}"
            );

            let report = a.region_topology();
            assert_eq!(
                report.born.len(),
                1,
                "the region splits normally after the test finishes"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn guest_started_game_test_survives_region_merge_and_reports_once() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, shared, spares| {
            let world = tempfile::tempdir().unwrap();
            a.world_root = world.path().to_path_buf();
            let generated = world.path().join("generated/minecraft/structures");
            std::fs::create_dir_all(&generated).unwrap();
            std::fs::copy(
                a.options
                    .resources
                    .join("data/minecraft/structure/empty.nbt"),
                generated.join("empty.nbt"),
            )
            .unwrap();
            spares.give(spare);
            a.streaming.paused = true;
            let mut born = a.region_topology().born.into_iter().next().unwrap();
            born.game.streaming.paused = true;
            born.game.build_registries();
            born.game.ensure_datapacks();
            born.game.snapshot_test_defs().unwrap();
            let hub = &mut born.game.lan.as_mut().unwrap().hub;
            hub.config.guest_commands = true;
            hub.update_guest(13, |g| {
                g.permission = 2;
                g.placed = true;
                g.loaded = true;
            })
            .unwrap();
            assert!(
                born.game
                    .run_guest_command(crate::game::lan_actions::GuestCommand {
                        conn: 13,
                        command: "test run minecraft:always_pass".into(),
                        permission: 2,
                        integrated: false,
                        quiet: false,
                    }),
                "the guest starts a game test in its region"
            );
            assert!(born.game.region_has_active_game_tests_for_test());
            assert!(!a.region_has_active_game_tests_for_test());

            let id = a.regions.link.as_ref().unwrap().id;
            shared.map.reassign(born.id, id);
            a.absorb_region(&mut born.game);
            assert!(
                born.game.region_game_tests_empty_for_test(),
                "the absorbed shell keeps no test runner"
            );
            assert!(
                a.region_has_active_game_tests_for_test(),
                "the active runner moves to the absorbing region with its test block"
            );

            let mut result_lines = Vec::new();
            let mut passed = false;
            for _ in 0..20 {
                a.tick_region_phases().unwrap();
                result_lines.extend(a.region_game_test_result_lines_for_test());
                if a.region_game_test_passed() {
                    passed = true;
                    break;
                }
            }
            assert!(passed, "the merged region finishes the guest's test");
            for _ in 0..3 {
                a.tick_region_phases().unwrap();
                result_lines.extend(a.region_game_test_result_lines_for_test());
            }
            assert_eq!(
                result_lines
                    .iter()
                    .filter(|line| line.contains("passed!"))
                    .count(),
                1,
                "the test result is reported exactly once: {result_lines:?}"
            );

            // Spares::give also clears a stale runner and the tick-chart clock.
            let mut dirty = spare_game(a);
            dirty.install_region_game_test();
            dirty.debug_charts.log_tick(
                std::time::Instant::now(),
                std::time::Duration::from_millis(1),
            );
            assert_eq!(dirty.debug_charts.tick_times.len(), 1);
            spares.give(dirty);
            let recycled = spares.take().unwrap();
            assert!(recycled.region_game_tests_empty_for_test());
            assert_eq!(recycled.debug_charts.tick_times.len(), 0);
            spares.give(recycled);
        });
    });
}

#[test]
#[ignore = "daily"]
fn worker_region_ticks_bell_and_conduit_block_entity_servers() {
    with_worker_region(Dim::Overworld, |game, _| {
        let reg = &game.pack.assets.registry;
        let bell = reg.default_state("minecraft:bell").unwrap();
        let water = reg.default_state("minecraft:water").unwrap();
        let prismarine = reg.default_state("minecraft:prismarine").unwrap();
        let conduit = reg.default_state("minecraft:conduit").unwrap();

        // Place a ringing bell at [2, 64, 2].
        game.world.set(2, 64, 2, bell).unwrap();
        game.be_anims.bells.insert(
            [2, 64, 2],
            horizon_client::block_entity_anim::Bell {
                shaking: true,
                ticks: 0,
                ..Default::default()
            },
        );

        // Place a conduit at [6, 64, 6] inside a 3x3x3 water cube and a 16-block prismarine ring.
        for ox in -1..=1 {
            for oy in -1..=1 {
                for oz in -1..=1 {
                    game.world.set(6 + ox, 64 + oy, 6 + oz, water).unwrap();
                }
            }
        }
        for ox in -2i32..=2 {
            for oz in -2i32..=2 {
                if ox.abs() == 2 || oz.abs() == 2 {
                    game.world.set(6 + ox, 64, 6 + oz, prismarine).unwrap();
                }
            }
        }
        game.world.set(6, 64, 6, conduit).unwrap();
        game.world
            .block_entities
            .get_or_insert_with((6, 64, 6), || {
                horizon_client::containers::BlockEntity::Conduit(None)
            });
        // Stand guest 12 inside the conduit's water volume so it receives conduit_power.
        let mut motion = horizon_client::motion::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::new(6.5, 64.0, 7.5),
        )
        .unwrap();
        motion.fluids.was_touching_water = true;
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |g| {
                g.position = [6.5, 64.0, 7.5];
                g.motion = Some(Box::new(motion));
            })
            .unwrap();
        game.world.game_time = 40;

        game.tick_region_phases().unwrap();

        assert_eq!(
            game.be_anims.bells.get(&[2, 64, 2]).map(|b| b.ticks),
            Some(1),
            "bell server ticker must advance in a worker region"
        );
        assert!(
            game.be_anims.conduit_servers.contains_key(&[6, 64, 6]),
            "conduit server ticker must discover and tick conduits in a worker region"
        );
        let has_conduit_power = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guest(12)
            .is_some_and(|g| g.effects.get("conduit_power").is_some());
        assert!(
            has_conduit_power,
            "active conduit in a worker region must grant conduit_power to a guest in water"
        );
    });
}

#[test]
#[ignore = "daily"]
fn worker_region_postprocesses_newly_lit_chunk_marks() {
    with_worker_region(Dim::Overworld, |game, _| {
        let water = game
            .pack
            .assets
            .registry
            .default_state("minecraft:water")
            .unwrap();
        game.world.set(4, 65, 4, water).unwrap();
        game.world.chunks.mutate_chunk((0, 0), |chunk| {
            Arc::make_mut(chunk).postprocess.push([4, 65, 4]);
        });

        game.tick_region_phases().unwrap();

        let remaining = game
            .world
            .chunks
            .get(&(0, 0))
            .map_or(usize::MAX, |c| c.postprocess.len());
        assert_eq!(
            remaining, 0,
            "postprocess_chunks must drain postprocess marks on lit chunks in a worker region"
        );
        for _ in 0..6 {
            game.world.game_time += 1;
            game.tick_region_phases().unwrap();
        }
        assert_eq!(
            game.res.facts().get(game.world.block(4, 64, 4)).fluid,
            horizon_client::blocks::Fluid::Water,
            "postprocessed water mark must schedule fluid ticks and flow downward"
        );
    });
}

#[test]
#[ignore = "daily"]
fn worker_region_resolves_end_gateway_travel_and_arrivals() {
    with_worker_region(Dim::End, |game, _| {
        let gateway = game
            .pack
            .assets
            .registry
            .default_state("minecraft:end_gateway")
            .unwrap();
        game.world.set(4, 70, 4, gateway).unwrap();
        game.world
            .block_entities
            .get_or_insert_with((4, 70, 4), || {
                horizon_client::containers::BlockEntity::EndGateway(
                    horizon_client::containers::EndGateway {
                        age: 200,
                        exact_teleport: true,
                        exit_portal: Some([10, 72, 10]),
                    },
                )
            });
        let item = horizon_client::entities::ItemEntity {
            attachment_lifetime: Default::default(),
            fall_distance: 0.0,
            random: horizon_core::random::EntityRandom::own(
                horizon_core::random::LegacyRandom::new(0),
            ),
            rotation: [0.0, 0.0],
            join: Default::default(),
            section_order: 0,
            no_gravity: true,
            id: 501,
            thrower: None,
            target: None,
            stack: horizon_client::items::ItemStack::new("minecraft:diamond", 1),
            health: 5,
            destroyed: false,
            fire_ticks: 0,
            position: Vec3::new(4.5, 70.2, 4.5),
            previous: Vec3::new(4.5, 70.2, 4.5),
            velocity: Vec3::ZERO,
            on_ground: false,
            vertical_collision: false,
            horizontal_collision: false,
            age: 0,
            pickup_delay: 40,
            bob_offset: 0.0,
            ticks: 0,
            needs_sync: false,
            stuck: Vec3::ZERO,
            was_touching_water: false,
            support: Default::default(),
            size_answer: None,
            last_move: None,
        };
        game.dropped.push(item);

        // Tick 1: find_end_gateway_portals detects the item inside the gateway.
        game.tick_region_phases().unwrap();
        assert!(
            game.end.travel.travellers.contains_key(&501),
            "worker region must detect entities entering an End gateway"
        );
        // Tick 2: handle_end_gateway_portals + resolve_end_gateway_arrivals teleports it to the exit.
        game.tick_region_phases().unwrap();
        let landed = game
            .dropped
            .iter()
            .find(|d| d.id == 501)
            .expect("item remains live after same-level End gateway teleport")
            .position;
        assert!(
            (landed.x - 10.5).abs() < 0.01
                && (landed.y - 72.0).abs() < 0.01
                && (landed.z - 10.5).abs() < 0.01,
            "expected item to arrive at End gateway exit (10.5, 72.0, 10.5), got {landed:?}"
        );
    });
}

#[test]
#[ignore = "daily"]
fn worker_region_ticks_knots_eyes_general_and_spares_give_clears_state() {
    struct RegionTestMod(Arc<AtomicU32>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for RegionTestMod {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            r.declare_general_entity(
                "drone",
                mod_api::GeneralEntityCategory::Misc,
                0.6,
                0.6,
                mod_api::GeneralSavePolicy::NoSave,
                true,
                8,
                3,
                1,
                &[],
            )
            .unwrap();
        }
        fn entity_join_level(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::EntityJoinLevelEvent<'_>,
        ) -> mod_api::Flow {
            self.0.fetch_add(1, Ordering::Relaxed);
            mod_api::Flow::Continue
        }
    }
    crate::game::region_teleport_tests::on_server_stack(|| {
        let joins = Arc::new(AtomicU32::new(0));
        mod_platform::__private::initialize()
            .expect("test registration requires the mod API runtime");
        let _reg =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "regiontest",
            Box::new(RegionTestMod(Arc::clone(&joins))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                game.build_registries();
                let _world =
                    mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
                game.world.chunks.clear();
                for dx in -1..=1 {
                    for dz in -1..=1 {
                        let mut chunk = horizon_client::chunk::Chunk::empty(dx, dz);
                        chunk.lit = true;
                        game.world.chunks.insert((dx, dz), Arc::new(chunk));
                    }
                }
                game.streaming.paused = true;
                let cut = Regions::new([(0, 0)], &[(0, 0)], 2);
                let shared = Arc::new(SetShared::default());
                let spares = Arc::<Spares>::default();
                let area = cut.area_of(0);
                for (&section, &kind) in &area {
                    assert_eq!(shared.map.claim(7, section, kind), Claim::Held);
                }
                game.regions.area = area;
                game.regions.worker = true;
                game.regions.link = Some(RegionLink {
                    shared: Arc::clone(&shared),
                    id: 7,
                    spares: Arc::clone(&spares),
                    ids: Arc::new(AtomicU64::new(7)),
                    pool: Arc::new(AtomicU32::new(1_000_000)),
                });
                game.bind_lan_residents();

                // 1. Explicit leash knot on air with check counter at 100 -> untied on tick.
                game.others.push(crate::game::commands::OtherEntity {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: 601,
                    kind: "minecraft:leash_knot".into(),
                    position: Vec3::new(3.5, 65.0, 3.5),
                    yaw: 0.0,
                    pitch: 0.0,
                    item_transformation: None,
                    interaction: None,
                    knot_check: Some(100),
                    eye: None,
                });
                // 2. Summoned eye of ender moving +0.5 on X per tick.
                let mut eye_tag = horizon_core::nbt::parse_snbt("{Motion:[0.5d,0.0d,0.0d]}")
                    .unwrap()
                    .0;
                game.others.push(crate::game::commands::OtherEntity {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: 602,
                    kind: "minecraft:eye_of_ender".into(),
                    position: Vec3::new(5.5, 65.0, 5.5),
                    yaw: 0.0,
                    pitch: 0.0,
                    item_transformation: None,
                    interaction: None,
                    knot_check: None,
                    eye: Some(crate::game::end::SummonedEye::load(&mut eye_tag)),
                });
                // 3. General entity row in the ticking chunk -> age advances by 1 and native_joins_flush announces it.
                let slot = crate::game::general::general_type_catalog()
                    .slot("regiontest:drone")
                    .expect("registered general entity slot");
                game.resident_entities
                    .general
                    .rows
                    .push(crate::game::general::GeneralRow {
                        id: 603,
                        uuid: [9, 8, 7, 6],
                        join: horizon_client::join_seq::JoinSeq::UNJOINED,
                        type_slot: slot,
                        position: Vec3::new(2.5, 65.0, 2.5),
                        previous: Vec3::new(2.5, 65.0, 2.5),
                        velocity: Vec3::ZERO,
                        rotation: [0.0, 0.0],
                        previous_rotation: [0.0, 0.0],
                        on_ground: false,
                        age: 0,
                        dimensions_override: None,
                        render_bounds_override: None,
                        pickable_override: None,
                        fall_distance: 0.0,
                        payload_version: 1,
                        payload_bytes: Vec::new(),
                        custom_name: None,
                        custom_name_visible: false,
                        mount: None,
                        vehicle_order: 0,
                        boarding_cooldown: 0,
                        attachment_lifetime: Default::default(),
                        base: Default::default(),
                    });

                game.tick_region_phases().unwrap();

                assert!(
                    !game.others.iter().any(|o| o.id == 601),
                    "explicit leash knot without a fence must be removed in a worker region"
                );
                let eye_x = game
                    .others
                    .iter()
                    .find(|o| o.id == 602)
                    .expect("summoned eye remains alive on tick 1")
                    .position
                    .x;
                assert!(
                    (eye_x - 6.0).abs() < 1e-6,
                    "summoned eye must advance by its motion in a worker region (got x={eye_x})"
                );
                let general_age = game
                    .resident_entities
                    .general
                    .rows
                    .iter()
                    .find(|r| r.id == 603)
                    .expect("general row stays live")
                    .age;
                assert_eq!(
                    general_age, 1,
                    "general entity row must tick in a worker region"
                );
                assert!(
                    joins.load(Ordering::Relaxed) >= 1,
                    "native_joins_flush must announce new entities in a worker region"
                );
                assert!(
                    game.lan.as_ref().unwrap().states_next_entity.is_none(),
                    "lan_note_joined must flush and clear states_next_entity at tick end"
                );

                // 4. Verify Spares::give clears transient worker state so nothing leaks to the next region.
                let mut spare = spare_game(game);
                spare
                    .end
                    .travel
                    .travellers
                    .insert(700, horizon_client::end_gateway::Traveller::default());
                spare.streaming.extra.push(((1, 2), 1));
                spare
                    .mod_container_viewers
                    .insert(("minecraft:overworld", (1, 2, 3)), (1, 5));
                spare.persist.live.push((701, "minecraft:pig".into(), true));
                spare.persist.score_destroyed.insert(702);
                spare.be_anims.bells.insert(
                    [1, 2, 3],
                    horizon_client::block_entity_anim::Bell::default(),
                );
                spare.be_anims.conduit_servers.insert(
                    [1, 2, 3],
                    horizon_client::block_entity_anim::ConduitServer::default(),
                );
                spare
                    .watched_vehicles
                    .push(crate::game::lan_vehicles::WatchedVehicle::stub(
                        703,
                        Dim::Overworld,
                    ));
                spares.give(spare);
                let clean = spares.take().expect("spare returned from pool");
                assert!(clean.end.travel.travellers.is_empty());
                assert!(clean.streaming.extra.is_empty());
                assert!(clean.mod_container_viewers.is_empty());
                assert!(clean.persist.live.is_empty());
                assert!(clean.persist.score_destroyed.is_empty());
                assert!(clean.be_anims.bells.is_empty());
                assert!(clean.be_anims.conduit_servers.is_empty());
                assert!(clean.watched_vehicles.is_empty());
                assert!(clean.resident_entities.general.rows.is_empty());
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_overworld_region_return_cannot_reopen_a_won_dragon_fight() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        crate::game::native_guest_turn_tests::with_guests(|server| {
            let mut island = spare_game(server);
            let mut overworld = spare_game(server);
            server.dim = Dim::End;
            island.dim = Dim::End;
            server.lend_level_owned(&mut island, &|_| true);
            assert!(!server.holds_fight());

            // While the island is ticking, an unrelated Overworld worker comes home.
            server.dim = Dim::Overworld;
            server.lend_level_owned(&mut overworld, &|_| true);
            server.take_level_owned_back(&mut overworld);
            server.dim = Dim::End;

            // The next split loads the fight if the server thinks it owns it.
            if server.holds_fight() {
                server.load_fight();
            }
            island.fight.killed = true;
            island.fight.previously_killed = true;
            server.take_level_owned_back(&mut island);
            assert!(server.holds_fight());
            assert!(server.fight.killed);
            assert_eq!(server.dragon_boss_progress([0.0, 80.0, 0.0], true), None);
        });
    });
}

#[test]
#[ignore = "daily"]
fn fight_move_preserves_pending_gateways() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, mut spare, _shared, _spares| {
            let gateways = vec![[96, 75, 0], [-96, 75, 0]];
            a.end.pending_gateways = gateways.clone();
            let moving = a.take_fight_out();
            assert!(
                a.end.pending_gateways.is_empty(),
                "take_fight_out drains pending_gateways from source"
            );
            spare.put_fight_in(moving);
            assert_eq!(
                spare.end.pending_gateways, gateways,
                "put_fight_in restores pending_gateways on destination"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn spares_give_caps_pool_and_clears_recycled_state() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let spares = Spares::default();
            let mut spare = spare_game(game);

            // Populate world, LAN encoder cache & tracking maps, entity maps, and residency journal.
            let chunk = Arc::new(horizon_client::chunk::Chunk::empty(3, 4));
            spare.world.chunks.insert((3, 4), Arc::clone(&chunk));
            let mut shell = game.lan.as_ref().unwrap().region_shell();
            let pocket = horizon_client::chunk::ExtraLevel {
                id: "test:pocket",
                dimension_type: "minecraft:overworld",
                shape: horizon_client::chunk::LevelShape::OVERWORLD,
            };
            spare.level_shapes.set_extra(&[pocket]);
            shell.hub.config.levels.clone_from(&spare.level_shapes);
            shell.hub.set_dimension(pocket.id);
            shell.hub.encoder.set_zones(vec![(-128, -128, 128, 128)]);
            let _ = shell.hub.encoder.body_in(&chunk, &spare.world);
            assert!(
                shell.hub.encoder.cache_census()[0].0 > 0
                    || shell.hub.encoder.cache_census()[1].0 > 0,
                "encoding a chunk should populate encoder cache"
            );
            shell
                .mob_state
                .entry(spare.dim)
                .or_default()
                .insert(501, (1, false, None));
            shell.mob_players.insert(501, 1);
            shell.silent_mob_revisions.insert(spare.dim, vec![1]);
            spare.lan = Some(shell);

            spare.persist.uuids.insert(501, [1, 2, 3, 4]);
            spare.bosses.set_test_transient_state();
            assert!(spare.bosses.has_transient_state());
            spare
                .persist
                .raw
                .insert(501, horizon_core::nbt::Tag::Compound(Default::default()));
            spare.persist.passenger_slots.insert(501, Vec::new());
            spare.died.insert(501);
            spare.love_cause.insert(501, None);
            spare.lead_killers.insert(501, (42, spare.dim));
            spare.portals.level.entities.insert(501, Default::default());
            let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            spare.mobs.push(Mob::new(501, cow.clone(), Vec3::ZERO, 0.0));
            spare.mobs.clear();

            spares.give(spare);
            assert_eq!(spares.len(), 1);

            let mut reused = spares.take().expect("recycled spare");
            assert!(reused.world.chunks.is_empty(), "world chunks cleared");
            assert!(reused.streaming.paused, "dormant streamer is paused");
            assert!(reused.streaming.own.is_none());
            let reused_lan = reused.lan.as_ref().expect("region shell retained");
            assert!(reused.level_shapes.extra().is_empty());
            assert!(reused_lan.hub.config.levels.extra().is_empty());
            assert_eq!(
                reused_lan.hub.encoder.cache_census(),
                [(0, 0), (0, 0)],
                "encoder cache forgotten"
            );
            assert!(reused_lan.mob_state.is_empty());
            assert!(reused_lan.mob_players.is_empty());
            assert!(reused_lan.silent_mob_revisions.is_empty());
            assert!(reused.persist.uuids.is_empty());
            assert!(reused.persist.raw.is_empty());
            assert!(reused.persist.passenger_slots.is_empty());
            assert!(reused.died.is_empty());
            assert!(reused.love_cause.is_empty());
            assert!(reused.last_hurt_by_player.is_empty());
            assert!(reused.lead_killers.is_empty());
            assert!(reused.portals.level.entities.is_empty());
            assert!(reused.stand_states.is_empty());
            assert!(
                !reused.bosses.has_transient_state(),
                "Spares::give must clear transient boss-bar state"
            );

            // Reset cleared pending journal events and rebound owners to the fresh epoch.
            let producer = reused.resident_entities.table.borrow().producer();
            let mut drained = Vec::new();
            producer.drain_into(&mut drained);
            assert!(drained.is_empty(), "residency journal reset");
            reused.mobs.push(Mob::new(502, cow, Vec3::ZERO, 0.0));
            producer.drain_into(&mut drained);
            assert!(
                !drained.is_empty(),
                "rebound owners still emit residency events after reset"
            );

            // Reopen the same id with a different shape. The recycled encoder must now
            // send the new number of sections, even though the dimension name matches.
            game.level_shapes
                .set_extra(&[horizon_client::chunk::ExtraLevel {
                    dimension_type: "minecraft:the_nether",
                    shape: horizon_client::chunk::LevelShape::NETHER,
                    ..pocket
                }]);
            reused.copy_world_settings_from(game);
            let host = game.lan.as_mut().unwrap();
            host.hub.config.levels.clone_from(&game.level_shapes);
            host.hub.set_dimension(pocket.id);
            let shell = reused.lan.as_mut().unwrap();
            host.lend_region(shell, &[], &[], game.dim, Vec::new());
            assert_eq!(shell.hub.config.levels, reused.level_shapes);
            assert_eq!(
                shell.hub.encoder.body_alone(&chunk),
                host.hub.encoder.body_alone(&chunk)
            );

            // Giving more than MAX_SPARES caps retained shells at MAX_SPARES when idle,
            // while an initial split demand above MAX_SPARES can stage the extra games.
            spares.give(reused);
            for _ in 0..(MAX_SPARES + 2) {
                spares.give(spare_game(game));
            }
            assert_eq!(spares.len(), MAX_SPARES);
            spares.set_initial_demand(MAX_SPARES + 2);
            for _ in 0..3 {
                spares.give(spare_game(game));
            }
            assert_eq!(spares.len(), MAX_SPARES + 2);
            spares.set_initial_demand(0);
        });
    });
}

#[test]
#[ignore = "daily"]
fn worker_region_tick_drains_residency_journal_and_maintains_encoder_cache() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, _spare, _shared, _spares| {
            let cow = a.res.mob_types().get("minecraft:cow").unwrap().clone();
            let producer = a.resident_entities.table.borrow().producer();
            for id in 900..910 {
                a.mobs
                    .push(Mob::new(id, cow.clone(), Vec3::new(3.5, 64.0, 5.5), 0.0));
            }
            a.mobs.retain(|m| m.id < 900);

            // Encode a temporary chunk with a unique non-empty section through the region hub's
            // encoder, then drop the chunk so its weak section reference becomes dead and is
            // evicted by `encoder.maintain()` during `tick_region_phases()`.
            let stone = a.world.air.0.wrapping_add(1);
            let before_census = {
                let mut transient = horizon_client::chunk::Chunk::empty(99, 99);
                transient.set(0, 64, 0, stone);
                let encoder = &a.lan.as_ref().unwrap().hub.encoder;
                encoder.set_zones(vec![(-128, -128, 128, 128)]);
                let _ = encoder.body_in(&transient, &a.world);
                let census = encoder.cache_census();
                assert!(
                    census[0].0 >= 2 && census[1].0 == 1,
                    "expected unique section and heightmap in encoder cache, got {census:?}"
                );
                census
            };
            // Ensure `ChunkEncoder::maintain()`'s 2-second cadence is due.
            std::thread::sleep(std::time::Duration::from_millis(2_100));

            a.with_residency_tick(|w| w.tick_region_phases()).unwrap();

            let mut remaining = Vec::new();
            producer.drain_into(&mut remaining);
            assert!(
                remaining.is_empty(),
                "worker region tick must drain residency journal events"
            );
            let after_census = a.lan.as_ref().unwrap().hub.encoder.cache_census();
            assert!(
                after_census[0].0 < before_census[0].0 && after_census[1].0 == 0,
                "worker region tick must maintain encoder cache and evict dead weak sections (before={before_census:?}, after={after_census:?})"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn nether_worker_respawn_without_bed_hands_off_to_overworld_and_routes_trip() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, mut spare, _shared, _spares| {
            // Put worker region `a` in the Nether with guest 12 dead and no bed/anchor.
            a.dim = Dim::Nether;
            a.lan.as_mut().unwrap().hub.config.dimension = Dim::Nether.id().to_owned();
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| {
                    g.dimension = Dim::Nether.id().into();
                    g.dead = true;
                    g.health = 0.0;
                    g.respawn_elsewhere = None;
                    g.spawn = None;
                })
                .unwrap();

            a.guest_respawn(12);

            // Worker must never open Overworld locally; it hands the dead player off to the server.
            assert_eq!(a.dim, Dim::Nether);
            assert!(a.lan.as_ref().unwrap().hub.guest(12).is_none());

            // Server thread receives the respawn handoff in the Nether pass and respawns in Overworld.
            let mut home = spare_game(a);
            home.regions.worker = false;
            home.regions.link = None;
            home.regions.tasks = Arc::clone(&a.regions.tasks);
            home.level.world_spawn = Some([0, 64, 0]);
            let mut home_host = a.lan.as_ref().unwrap().region_shell();
            home_host.hub.region_shell = false;
            home.lan = Some(home_host);
            home.enter_level(Dim::Nether).unwrap();
            home.lan.as_mut().unwrap().hub.config.dimension = Dim::Nether.id().to_owned();

            home.deliver_respawn_handoffs();

            let g = home
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .expect("server thread holds respawned guest");
            assert!(!g.dead);
            assert_eq!(g.dimension, Dim::Overworld.id());
            assert!(
                home.on_server_trip(12),
                "server thread queued Overworld world-spawn trip"
            );

            // On Overworld's pass, route_strays moves both the player and their server_trip into
            // the owning Overworld worker region so it resolves with loaded chunks.
            home.enter_level(Dim::Overworld).unwrap();
            home.lan.as_mut().unwrap().hub.config.dimension = Dim::Overworld.id().to_owned();
            let ow_shared = Arc::new(SetShared::default());
            let section = (0, 0);
            assert_eq!(ow_shared.map.claim(42, section, Kind::Ticking), Claim::Held);
            spare.dim = Dim::Overworld;
            spare.regions.worker = true;
            let mut ow_shell = home.lan.as_ref().unwrap().region_shell();
            ow_shell.hub.config.dimension = Dim::Overworld.id().to_owned();
            spare.lan = Some(ow_shell);
            let mut set = ResidentSet {
                shared: ow_shared,
                games: vec![Slot::new(spare, 42)],
                lent: Arc::default(),
            };

            home.route_strays(&mut set);

            assert!(home.lan.as_ref().unwrap().hub.guest(12).is_none());
            assert!(home.server_trips.is_empty());
            let ow = set.games[0].game.as_deref().unwrap();
            assert!(ow.lan.as_ref().unwrap().hub.guest(12).is_some());
            assert!(
                ow.on_server_trip(12),
                "owning Overworld worker region received the respawn trip"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn route_strays_keeps_virtual_operator_pinned_to_server_hub() {
    use horizon_client::lan::{guest::Guest, virtual_op::CaptureSink};
    crate::game::native_guest_turn_tests::with_guests(|home| {
        let vop_conn = 9060;
        let sink = Arc::new(CaptureSink::new(16, None));
        {
            let host = home.lan.as_mut().unwrap();
            host.hub.guests.push(Guest::virtual_operator(
                vop_conn,
                0xDEAD_BEEF_CAFE_0060u128,
                "VirtualOp".into(),
                9061,
                (Dim::Overworld.id().to_owned(), [0.5, 64.0, 0.5]),
                None,
                sink,
            ));
            host.play
                .insert(vop_conn, crate::game::lan_actions::GuestPlay::default());
        }
        let ow_shared = Arc::new(SetShared::default());
        assert_eq!(ow_shared.map.claim(42, (0, 0), Kind::Ticking), Claim::Held);
        let mut spare = spare_game(home);
        spare.dim = Dim::Overworld;
        spare.regions.worker = true;
        let mut ow_shell = home.lan.as_ref().unwrap().region_shell();
        ow_shell.hub.config.dimension = Dim::Overworld.id().to_owned();
        spare.lan = Some(ow_shell);
        let mut set = ResidentSet {
            shared: ow_shared,
            games: vec![Slot::new(spare, 42)],
            lent: Arc::default(),
        };

        home.route_strays(&mut set);

        let host = home.lan.as_ref().unwrap();
        assert_eq!(
            host.hub.virtual_operator().map(|g| g.conn),
            Some(vop_conn),
            "virtual operator must remain on the server hub after route_strays"
        );
        assert!(
            !host.hub.away.contains(&vop_conn),
            "virtual operator must never be marked away"
        );
        assert!(
            host.play.contains_key(&vop_conn),
            "virtual operator GuestPlay must stay on the server hub"
        );
        assert!(
            !set.games[0].conns.contains(&vop_conn),
            "worker region slot must not claim virtual operator conn"
        );
        assert_eq!(set.games.len(), 1);
    });
}

#[test]
#[ignore = "daily"]
fn night_skip_across_worker_regions_advances_one_morning_and_reaches_overworld_only() {
    use crate::game::native_sound_refs::tests::packets;
    use horizon_client::lan::PlayerSender;
    use horizon_protocol::packets::play::Clientbound;
    use std::sync::mpsc;

    fn overlays(rx: &mpsc::Receiver<horizon_client::lan::Out>) -> usize {
        packets(rx)
            .into_iter()
            .filter(|p| matches!(p, Clientbound::SystemChat(chat) if chat.overlay))
            .count()
    }

    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, mut spare, _shared, _spares| {
            let (tx_ow, rx_ow) = mpsc::channel();
            let (tx_nether, rx_nether) = mpsc::channel();
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| {
                    g.sender = PlayerSender::new(tx_ow, Arc::new(AtomicUsize::new(0)));
                    g.dimension = Dim::Overworld.id().into();
                })
                .unwrap();
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |g| {
                    g.sender = PlayerSender::new(tx_nether, Arc::new(AtomicUsize::new(0)));
                    g.dimension = Dim::Nether.id().into();
                })
                .unwrap();
            a.lan.as_ref().unwrap().hub.publish_roster();
            a.lan.as_ref().unwrap().hub.publish_places();

            let mut home = spare_game(a);
            home.regions.worker = false;
            home.regions.link = None;
            let mut home_host = a.lan.as_ref().unwrap().region_shell();
            home_host.hub.region_shell = false;
            home_host.hub.config.dimension = Dim::Overworld.id().to_owned();
            home_host.hub.set_away_sleep(Dim::Overworld.id(), (1, 1, 1));
            home_host.hub.set_away_sleep(Dim::Nether.id(), (1, 0, 0));
            home.lan = Some(home_host);
            home.dim = Dim::Overworld;
            home.set_command_clock_time(Dim::Overworld.id(), 13_000);

            // Away sleep is keyed per dimension and actionbars reach Overworld workers only.
            assert_eq!(home.sleep_counts(), (1, 1, 1));
            home.announce_sleep_status();
            assert_eq!(
                overlays(&rx_ow),
                1,
                "Overworld worker player receives sleep status actionbar"
            );
            assert_eq!(
                overlays(&rx_nether),
                0,
                "Nether worker player does not receive Overworld sleep actionbar"
            );

            home.dim = Dim::Nether;
            assert_eq!(
                home.sleep_counts(),
                (1, 0, 0),
                "Overworld away_sleep must not bleed into Nether"
            );
            home.dim = Dim::Overworld;

            // Night skip advances exactly one morning and queues Overworld wake_request.
            home.tick_sleep();
            assert_eq!(home.command_clock_time(Dim::Overworld.id()), 24_000);
            assert!(
                home.lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .has_wake_request(Dim::Overworld.id())
            );

            // Nether resident_turn must NOT consume Overworld's wake_request.
            let mut nether_game = spare_game(a);
            nether_game.dim = Dim::Nether;
            nether_game.regions.worker = true;
            let mut nether_shell = home.lan.as_ref().unwrap().region_shell();
            nether_shell.hub.config.dimension = Dim::Nether.id().to_owned();
            nether_game.lan = Some(nether_shell);
            let mut nether_slot = Slot::new(nether_game, 51);
            nether_slot.sleep = (1, 0, 0);
            nether_slot.keep = true;
            let nether_set = ResidentSet {
                shared: Arc::new(SetShared::default()),
                games: vec![nether_slot],
                lent: Arc::default(),
            };
            home.dim = Dim::Nether;
            let _ = home.resident_turn(nether_set, false);
            assert!(
                home.lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .has_wake_request(Dim::Overworld.id()),
                "Nether resident_turn must not steal Overworld wake_request"
            );

            // Overworld resident_turn posts wake, clears stale sleeping/deep counts, and
            // ignores any pre-wake in-flight report so a second morning never triggers.
            spare.dim = Dim::Overworld;
            spare.regions.worker = true;
            let mut ow_shell = home.lan.as_ref().unwrap().region_shell();
            ow_shell.hub.config.dimension = Dim::Overworld.id().to_owned();
            spare.lan = Some(ow_shell);
            let mut ow_slot = Slot::new(spare, 52);
            ow_slot.sleep = (1, 1, 1);
            ow_slot.keep = true;
            let ow_set = ResidentSet {
                shared: Arc::new(SetShared::default()),
                games: vec![ow_slot],
                lent: Arc::default(),
            };
            home.dim = Dim::Overworld;
            let mut ow_set = home.resident_turn(ow_set, false).unwrap();
            assert!(
                !home
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .has_wake_request(Dim::Overworld.id())
            );
            assert_eq!(ow_set.games[0].sleep, (1, 0, 0));
            assert_eq!(
                home.lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .away_sleep_for(Dim::Overworld.id()),
                (1, 0, 0)
            );

            // Even if an in-flight worker report from before the wake arrives, stale
            // sleeping/deep counts are suppressed by wake_epoch < wake_sent.
            ow_set.games[0].take_in(Report {
                seen: Some(Seen {
                    chunks: 1,
                    entities: 0,
                    entity_types: Vec::new(),
                    places: vec![(0, 0)],
                    sleep: (1, 1, 1),
                    wake_epoch: 0,
                    players: Vec::new(),
                    status: Vec::new(),
                    portal: Vec::new(),
                }),
                ..Default::default()
            });
            assert_eq!(ow_set.games[0].sleep, (1, 0, 0));
            home.record_region_health(&ow_set);
            home.tick_sleep();
            assert_eq!(
                home.command_clock_time(Dim::Overworld.id()),
                24_000,
                "night skip must not advance a second day from stale slot.sleep"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn cross_region_teleport_dismounts_vehicle_discards_hook_and_closes_menu() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut born = a.region_topology().born.into_iter().next().unwrap();
            let b = &mut born.game;
            b.regions.worker = true;

            let chest_pos = [5, 64, 5];
            let chest = a
                .pack
                .assets
                .registry
                .default_state("minecraft:chest")
                .unwrap();
            let air = a
                .pack
                .assets
                .registry
                .default_state("minecraft:air")
                .unwrap();
            a.world
                .set(chest_pos[0], chest_pos[1], chest_pos[2], chest)
                .unwrap();
            a.world
                .set(chest_pos[0], chest_pos[1] + 1, chest_pos[2], air)
                .unwrap();
            a.world.block_entities.insert(
                chest_pos.into(),
                crate::game::BlockEntity::Chest(vec![None; 27]),
            );
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| {
                    g.position = [5.5, 64.0, 6.5];
                    g.previous_position = [5.5, 64.0, 6.5];
                })
                .unwrap();
            let uuid12 = a.lan.as_ref().unwrap().hub.guest(12).unwrap().uuid;

            // 1. Mount guest 12 on a boat in source region `a`.
            let boat_id = 9001;
            a.boats.push(crate::game::boats::Boat::new(
                boat_id,
                "oak".into(),
                horizon_core::geometry::Vec3::new(5.5, 64.0, 6.5),
                0.0,
            ));
            a.as_guest(12, |g| {
                g.ride_mount(
                    crate::game::commands::Target::Player,
                    crate::game::commands::Target::Boat(boat_id),
                )
            })
            .unwrap()
            .unwrap();
            assert_eq!(a.boat_passengers(boat_id), 1);
            assert_eq!(
                a.lan.as_ref().unwrap().hub.guest(12).unwrap().vehicle,
                Some(boat_id)
            );

            // 2. Cast a fishing rod for guest 12 in source region `a`.
            let rod = crate::game::ItemStack::new("minecraft:fishing_rod", 1);
            a.as_guest(12, |g| g.use_fishing_rod(&rod));
            assert!(
                a.lan
                    .as_ref()
                    .unwrap()
                    .play
                    .get(&12)
                    .unwrap()
                    .hook
                    .is_some()
            );

            // 3. Open the chest in source region `a`.
            assert_eq!(
                a.open_block_menu(12, chest_pos.into()),
                crate::game::lan_actions::MenuOpen::Opened
            );
            assert_eq!(a.block_activity.lid_openers.get(&(5, 64, 5)), Some(&1));

            // Cross-region teleport guest 12 into region `b`.
            a.teleport_player_task(
                uuid12,
                crate::game::region_tasks::Arrival {
                    dim: Dim::Overworld,
                    position: [4805.5, 64.0, 5.5],
                    rotation: None,
                    keep_motion: false,
                },
            );

            // Source region `a` cleaned up boat rider and chest opener count.
            assert_eq!(a.boat_passengers(boat_id), 0);
            assert_eq!(a.block_activity.lid_openers.get(&(5, 64, 5)), None);

            // Destination region `b` adopts guest 12 with no vehicle, hook, or menu.
            b.run_region_tasks();
            let g12 = b
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .expect("guest 12 adopted by region b");
            assert_eq!(g12.vehicle, None);
            assert!(g12.menu.is_none());
            assert!(
                b.lan
                    .as_ref()
                    .unwrap()
                    .play
                    .get(&12)
                    .is_none_or(|p| p.hook.is_none()),
                "fishing hook must be discarded before cross-region handoff"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn carve_into_skips_sections_taken_by_another_region_and_requests_merge() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, shared, _spares| {
            let link = a.regions.link.clone().unwrap();
            let ticking: Vec<(i32, i32)> = a.world.chunks.keys().copied().collect();
            let cut = Regions::new(
                ticking,
                &[(0, 0), (300, 0)],
                a.lan.as_ref().unwrap().hub.config.view_distance + 1,
            );
            let mut area = cut.area_of(1);
            let taken_section = (50, 50);
            let other_id = 999;
            assert_eq!(
                shared.map.claim(other_id, taken_section, Kind::Ticking),
                Claim::Held
            );
            area.insert(taken_section, Kind::View);

            let born = a
                .carve_into(spare, area, &link)
                .ok()
                .expect("carve_into succeeds with remaining owned sections");
            assert!(
                !born.game.regions.area.contains_key(&taken_section),
                "carved child must not record a section owned by another region"
            );
            assert_eq!(
                shared.map.owner(taken_section).map(|o| o.id),
                Some(other_id)
            );
            let merges = shared.merges.lock().unwrap();
            assert!(
                merges.contains(&(born.id.min(other_id), born.id.max(other_id))),
                "carve_into must request a merge with the region owning the taken section"
            );
            drop(merges);

            // If every section in the requested area is already taken, carve_into aborts cleanly.
            let mut taken_only = Area::default();
            taken_only.insert(taken_section, Kind::Ticking);
            let spare2 = spare_game(a);
            assert!(a.carve_into(spare2, taken_only, &link).is_err());
        });
    });
}

fn dropped_item(id: u32, pos: horizon_core::geometry::Vec3, item: &str) -> crate::game::ItemEntity {
    crate::game::ItemEntity {
        attachment_lifetime: Default::default(),
        fall_distance: 0.0,
        random: horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(0)),
        rotation: [0.0, 0.0],
        join: horizon_client::join_seq::JoinSeq::UNJOINED,
        section_order: 0,
        no_gravity: true,
        id,
        thrower: None,
        target: None,
        stack: horizon_client::items::ItemStack::new(item, 1),
        health: 5,
        destroyed: false,
        fire_ticks: 0,
        position: pos,
        previous: pos,
        velocity: horizon_core::geometry::Vec3::ZERO,
        on_ground: false,
        vertical_collision: false,
        horizontal_collision: false,
        age: 0,
        pickup_delay: 40,
        bob_offset: 0.0,
        ticks: 0,
        needs_sync: false,
        stuck: horizon_core::geometry::Vec3::ZERO,
        was_touching_water: false,
        support: Default::default(),
        size_answer: None,
        last_move: None,
    }
}

#[test]
#[ignore = "daily"]
fn region_handoff_preserves_join_lifecycle_dragon_live_and_gateway_arrivals() {
    use std::sync::Mutex;

    struct LifecycleMod {
        joins: Arc<Mutex<Vec<u32>>>,
        leaves: Arc<Mutex<Vec<u32>>>,
    }
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for LifecycleMod {
        fn entity_join_level(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityJoinLevelEvent<'_>,
        ) -> mod_api::Flow {
            self.joins.lock().unwrap().push(event.entity);
            mod_api::Flow::Continue
        }
        fn entity_leave_level(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityLeaveLevelEvent<'_>,
        ) {
            self.leaves.lock().unwrap().push(event.entity);
        }
    }

    crate::game::region_teleport_tests::on_server_stack(|| {
        let joins = Arc::new(Mutex::new(Vec::new()));
        let leaves = Arc::new(Mutex::new(Vec::new()));
        mod_platform::__private::initialize()
            .expect("test registration requires the mod API runtime");
        let _reg =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "handofftest",
            Box::new(LifecycleMod {
                joins: Arc::clone(&joins),
                leaves: Arc::clone(&leaves),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            region_of_two_far_players(|a, spare, _shared, spares| {
                let _world =
                    mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
                spares.give(spare);
                let mut b = a.region_topology().born.into_iter().next().unwrap().game;

                // 1. Spawn item 801 in `a` and announce it via `native_joins_flush`.
                a.dropped.push(dropped_item(
                    801,
                    Vec3::new(4.5, 65.0, 4.5),
                    "minecraft:diamond",
                ));
                a.native_joins_flush(false, 0);
                assert_eq!(
                    joins
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|&&id| id == 801)
                        .count(),
                    1,
                    "801 must be announced once in source region"
                );

                // 2. Spawn item 802 in `a` (unannounced), then flush `b` so `b.persist.joined_seq`
                // advances past 802's `join_seq` via the process-global `JoinSeq::latest()`.
                a.dropped.push(dropped_item(
                    802,
                    Vec3::new(4.5, 65.0, 4.5),
                    "minecraft:diamond",
                ));
                let seq_802 = a
                    .dropped
                    .iter()
                    .find(|d| d.id == 802)
                    .expect("802 in a")
                    .join;
                b.native_joins_flush(false, 0);
                assert!(
                    b.persist.joined_seq >= seq_802,
                    "destination joined_seq must have overtaken unannounced 802"
                );

                // 3. Also attach a pending `Arriving::Live(801)` gateway arrival to 801,
                // then cross both 801 and 802 from `a` into `b` via a Parcel.
                a.end
                    .travel
                    .arrivals
                    .push(crate::game::end::GatewayArrival::live_for_test(
                        801,
                        [4805, 70, 5],
                    ));
                for d in a.dropped.iter_mut().filter(|d| d.id == 801 || d.id == 802) {
                    d.position.x = 4805.5;
                    d.previous.x = 4805.5;
                }
                a.hand_off_strays(None);
                b.run_region_tasks();

                // Gateway arrival must move with 801 across the Parcel.
                assert!(
                    !a.end
                        .travel
                        .arrivals
                        .iter()
                        .any(|arr| arr.live_id() == Some(801)),
                    "source region must not retain crossed Arriving::Live(801)"
                );
                assert!(
                    b.end
                        .travel
                        .arrivals
                        .iter()
                        .any(|arr| arr.live_id() == Some(801)),
                    "destination region must receive crossed Arriving::Live(801)"
                );

                // Flush `b` on the indexed fast path: 801 (already live) must NOT re-fire
                // `entity_join_level`, while unannounced 802 MUST fire `entity_join_level`.
                b.native_joins_flush(false, 0);
                assert_eq!(
                    joins
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|&&id| id == 801)
                        .count(),
                    1,
                    "already-live 801 must not emit duplicate entity_join_level on indexed fast path"
                );
                assert_eq!(
                    joins
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|&&id| id == 802)
                        .count(),
                    1,
                    "unannounced 802 arriving with join_seq <= dest.joined_seq must still emit entity_join_level"
                );

                // 4. Dragon fight handoff preserves `persist.live` membership for `dragon.id`:
                // no spurious `entity_leave_level` on sender, no duplicate `entity_join_level` on receiver.
                let mut dragon =
                    crate::game::dragon::Dragon::new(Vec3::new(0.0, 90.0, 0.0), 0.0, 1);
                dragon.id = 810;
                a.dragon.replace(dragon);
                a.fight.dragon_uuid = Some(a.uuid_for(810));
                a.native_joins_flush(false, 0);
                assert_eq!(
                    joins
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|&&id| id == 810)
                        .count(),
                    1
                );
                assert!(a.persist.live.binary_search_by_key(&810, |e| e.0).is_ok());

                let moving = a.take_fight_out();
                assert!(
                    a.persist.live.binary_search_by_key(&810, |e| e.0).is_err(),
                    "take_fight_out must remove dragon id from sender persist.live"
                );
                a.native_leaves_flush();
                assert_eq!(
                    leaves
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|&&id| id == 810)
                        .count(),
                    0,
                    "sender must not emit spurious entity_leave_level after fight handoff"
                );

                b.put_fight_in(moving);
                assert!(
                    b.persist.live.binary_search_by_key(&810, |e| e.0).is_ok(),
                    "put_fight_in must preserve dragon id in receiver persist.live"
                );
                b.native_joins_flush(false, 0);
                assert_eq!(
                    joins
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|&&id| id == 810)
                        .count(),
                    1,
                    "receiver must not emit duplicate entity_join_level for handed-off dragon"
                );
            });
        });
    });
}

/// A dragon that is not the End fight's own goes with the ground it stands in, as any entity
/// does; the fight takes its own dragon and leaves the others where they are.
#[test]
#[ignore = "daily"]
fn dragons_cross_regions_by_where_they_stand() {
    use crate::game::dragon::Dragon;

    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            let add = |game: &mut Game<'_>, id: u32, x: f64| {
                let mut dragon = Dragon::new(Vec3::new(x, 90.0, 5.0), 0.0, 1);
                dragon.id = id;
                game.dragon.push(dragon);
                game.persist.uuids.insert(id, [id as i32, 0, 0, 0]);
            };
            let held = |game: &Game<'_>| {
                game.dragon
                    .iter()
                    .map(|d| (d.id, game.persist.uuids.get(&d.id).copied()))
                    .collect::<Vec<_>>()
            };
            let of = |id: u32| (id, Some([id as i32, 0, 0, 0]));
            add(a, 810, 4805.5);
            add(a, 820, 5.5);
            spares.give(spare);
            // The split: 810 stands in the far player's ground.
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            assert_eq!((held(a), held(&b)), (vec![of(820)], vec![of(810)]));

            // 820 flies over there: handed off at the end of the tick.
            a.dragon.get_mut(820).unwrap().position.x = 4805.5;
            a.hand_off_strays(None);
            b.run_region_tasks();
            assert_eq!((held(a), held(&b)), (vec![], vec![of(810), of(820)]));

            // The fight leaves with its own dragon alone.
            b.fight.dragon_uuid = of(820).1;
            let moving = b.take_fight_out();
            assert_eq!(held(&b), [of(810)]);
            a.put_fight_in(moving);
            assert_eq!(held(a), [of(820)]);

            // And the region comes home with the rest.
            a.absorb_region(&mut b);
            assert_eq!(held(a), [of(820), of(810)]);
        });
    });
}

/// Regression for PR #24849 CodeRabbit Major (4936678224):
/// Items and projectiles transferred from another region with a higher ID block
/// (`id > local next_entity`) must still tick in a worker region, while entities
/// allocated mid-pass on this worker stay deferred until the next tick and
/// `next_entity` never advances into another region's block.
#[test]
#[ignore = "daily"]
fn worker_region_ticks_higher_block_entities_and_defers_mid_pass_spawns() {
    use horizon_client::projectiles::{Projectile, ProjectileKind};

    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let pool = AtomicU32::new(ID_BLOCK);
            a.next_entity = 0;
            a.regions.entity_id_end = 0;
            a.refill_entity_ids(&pool);
            let block_start = a.next_entity;
            let block_end = a.regions.entity_id_end;
            assert!(block_end > block_start);

            // Higher-block transferred item & projectile already present before the pass.
            let higher_item_id = block_end + 10_001;
            let higher_proj_id = block_end + 10_002;
            a.dropped.push(dropped_item(
                higher_item_id,
                Vec3::new(4.5, 65.0, 4.5),
                "minecraft:diamond",
            ));
            let mut higher_proj =
                Projectile::new(ProjectileKind::Snowball, Vec3::new(6.5, 68.0, 4.5), None);
            higher_proj.id = higher_proj_id;
            higher_proj.velocity = Vec3::new(0.25, 0.0, 0.0);
            a.creatures.projectiles.push(higher_proj);

            // Begin the entity pass at `next_entity`, then spawn a mid-pass item & projectile
            // from this worker's own block.
            a.ticked_entities_through = a.next_entity;
            let mid_item_id = a.take_entity_id();
            let mid_proj_id = a.take_entity_id();
            a.dropped.push(dropped_item(
                mid_item_id,
                Vec3::new(8.5, 65.0, 4.5),
                "minecraft:diamond",
            ));
            let mut mid_proj =
                Projectile::new(ProjectileKind::Snowball, Vec3::new(10.5, 68.0, 4.5), None);
            mid_proj.id = mid_proj_id;
            mid_proj.velocity = Vec3::new(0.25, 0.0, 0.0);
            a.creatures.projectiles.push(mid_proj);

            assert!(
                !a.entity_joined_this_pass(higher_item_id),
                "higher-block transferred item must not be treated as joined mid-pass"
            );
            assert!(
                !a.entity_joined_this_pass(higher_proj_id),
                "higher-block transferred projectile must not be treated as joined mid-pass"
            );
            assert!(
                a.entity_joined_this_pass(mid_item_id),
                "locally spawned mid-pass item must be deferred"
            );
            assert!(
                a.entity_joined_this_pass(mid_proj_id),
                "locally spawned mid-pass projectile must be deferred"
            );

            a.tick_items();
            a.tick_projectiles().unwrap();

            let higher_item = a.dropped.iter().find(|d| d.id == higher_item_id).unwrap();
            let mid_item = a.dropped.iter().find(|d| d.id == mid_item_id).unwrap();
            assert_eq!(higher_item.age, 1, "higher-block item must tick");
            assert_eq!(mid_item.age, 0, "mid-pass item must stay deferred");

            let higher_proj = a
                .creatures
                .projectiles
                .iter()
                .find(|p| p.id == higher_proj_id)
                .unwrap();
            let mid_proj = a
                .creatures
                .projectiles
                .iter()
                .find(|p| p.id == mid_proj_id)
                .unwrap();
            assert!(
                higher_proj.position.x > 6.5,
                "higher-block projectile must advance during tick"
            );
            assert_eq!(
                mid_proj.position.x, 10.5,
                "mid-pass projectile must stay deferred"
            );
            assert!(
                a.next_entity < block_end,
                "local allocator must remain within its own ID block"
            );
        });
    });
}

/// Regression for PR #24849 CodeRabbit Major (4936678206):
/// Indexed attachments on `GeneralRow` must rebind to the recipient's attachment index
/// (retiring the sender's registration and preserving values) across `Parcel` adoption,
/// `take_region_back`, and `lend_region`.
#[test]
#[ignore = "daily"]
fn general_row_indexed_attachments_rebind_across_lend_parcel_and_return() {
    use mod_api::{AttachmentQueries, AttachmentType, Holder};

    static TAG: AttachmentType<i32> = AttachmentType {
        namespace: "rebindtest",
        name: "general_tag",
        default: || 0,
        codec: None,
        copy_on_death: false,
        sync: false,
    };

    struct GeneralMod;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for GeneralMod {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            r.declare_general_entity(
                "rebind_drone",
                mod_api::GeneralEntityCategory::Misc,
                0.5,
                0.5,
                mod_api::GeneralSavePolicy::NoSave,
                true,
                8,
                3,
                1,
                &[],
            )
            .unwrap();
        }
    }

    crate::game::region_teleport_tests::on_server_stack(|| {
        mod_platform::__private::initialize()
            .expect("test registration requires the mod API runtime");
        let _reg =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
        let mods: mod_api::Mods =
            vec![mod_api::ModEntry::new("rebindtest", Box::new(GeneralMod))].into();
        mod_platform::testing::with_mods(mods, || {
            region_of_two_far_players(|a, spare, _shared, spares| {
                let _world =
                    mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
                spares.give(spare);
                a.native_level_opened(Dim::Overworld);

                let slot = crate::game::general::general_type_catalog()
                    .slot("rebindtest:rebind_drone")
                    .expect("registered general entity slot");
                let id = 950u32;
                a.resident_entities
                    .general
                    .rows
                    .push(crate::game::general::GeneralRow {
                        id,
                        uuid: [11, 12, 13, 14],
                        join: horizon_client::join_seq::JoinSeq::UNJOINED,
                        type_slot: slot,
                        position: Vec3::new(4805.5, 65.0, 4.5),
                        previous: Vec3::new(4805.5, 65.0, 4.5),
                        velocity: Vec3::ZERO,
                        rotation: [0.0, 0.0],
                        previous_rotation: [0.0, 0.0],
                        on_ground: false,
                        age: 0,
                        dimensions_override: None,
                        render_bounds_override: None,
                        pickable_override: None,
                        fall_distance: 0.0,
                        payload_version: 1,
                        payload_bytes: Vec::new(),
                        custom_name: None,
                        custom_name_visible: false,
                        mount: None,
                        vehicle_order: 0,
                        boarding_cooldown: 0,
                        attachment_lifetime: Default::default(),
                        base: Default::default(),
                    });
                TAG.set(a, Holder::Entity(id), 42).unwrap();
                a.bind_resident_entity_attachments(id).unwrap();

                let query_val = |g: &Game<'_>| -> Vec<i32> {
                    g.query(&TAG)
                        .unwrap()
                        .iter()
                        .map(|r| *r.unwrap().value)
                        .collect()
                };
                assert_eq!(query_val(a), vec![42]);

                // 1. Lend (`region_topology` -> `carve_into` -> `lend_region`: `a` -> `b`).
                let mut b = a.region_topology().born.into_iter().next().unwrap().game;
                assert!(
                    query_val(a).is_empty(),
                    "lender index must retire GeneralRow registration on lend_region"
                );
                assert_eq!(
                    query_val(&b),
                    vec![42],
                    "worker attachment_query must find GeneralRow after lend_region"
                );

                // 2. Parcel adoption (`b` -> `a`).
                for row in b.resident_entities.general.rows.iter_mut() {
                    if row.id == id {
                        row.position.x = 4.5;
                        row.previous.x = 4.5;
                    }
                }
                b.hand_off_strays(None);
                a.run_region_tasks();
                assert!(
                    query_val(&b).is_empty(),
                    "sender index must retire GeneralRow registration after Parcel handoff"
                );
                assert_eq!(
                    query_val(a),
                    vec![42],
                    "recipient attachment_query must find transferred GeneralRow after Parcel adoption"
                );

                // 3. Move back to `b` via Parcel, then return (`take_region_back`: `b` -> `a`).
                for row in a.resident_entities.general.rows.iter_mut() {
                    if row.id == id {
                        row.position.x = 4805.5;
                        row.previous.x = 4805.5;
                    }
                }
                a.hand_off_strays(None);
                b.run_region_tasks();
                assert_eq!(query_val(&b), vec![42]);

                let b_chunks: Vec<ChunkPos> = b
                    .world
                    .chunks
                    .keys()
                    .map(|&(x, z)| ChunkPos { x, z })
                    .collect();
                a.take_region_back(&mut b, &b_chunks);
                assert!(
                    query_val(&b).is_empty(),
                    "worker index must retire GeneralRow registration on take_region_back"
                );
                assert_eq!(
                    query_val(a),
                    vec![42],
                    "server attachment_query must find GeneralRow after take_region_back"
                );
            });
        });
    });
}

/// Regression for PR #24849 CodeRabbit Major (4936678240):
/// An End gateway arrival targeting an unloaded distant exit outside the worker's
/// owned area must route to `SERVER` (when unowned) or to the destination region
/// (when owned by another region) rather than stalling in the source worker.
#[test]
#[ignore = "daily"]
fn worker_region_routes_foreign_end_gateway_arrival_to_server_or_owner() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            a.build_registries();
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            b.build_registries();

            // 1. Unowned distant exit [10000, 70, 0] (chunk (625, 0)): routes to SERVER.
            let gateway = a
                .pack
                .assets
                .registry
                .default_state("minecraft:end_gateway")
                .unwrap();
            a.world.set(4, 70, 4, gateway).unwrap();
            a.world.block_entities.insert(
                (4, 70, 4),
                horizon_client::containers::BlockEntity::EndGateway(
                    horizon_client::containers::EndGateway {
                        age: 0,
                        exit_portal: Some([10000, 70, 0]),
                        exact_teleport: true,
                    },
                ),
            );
            a.dropped.push(dropped_item(
                901,
                Vec3::new(4.5, 70.5, 4.5),
                "minecraft:ender_pearl",
            ));
            a.find_end_gateway_portals();
            a.handle_item_gateway_portals();
            a.resolve_end_gateway_arrivals().unwrap();
            a.route_end_gateway_arrivals(None);
            a.keep_gateway_destinations();

            assert!(
                !a.end
                    .travel
                    .arrivals
                    .iter()
                    .any(|arr| arr.live_id() == Some(901)),
                "worker must not retain foreign End gateway arrival for unowned exit"
            );
            assert!(
                !a.dropped.iter().any(|d| d.id == 901),
                "worker must hand off the travelling item with its foreign gateway arrival"
            );
            assert!(
                !a.streaming.extra.iter().any(|&(c, _)| c == (625, 0)),
                "worker must not queue unowned distant gateway chunk in its own streaming.extra"
            );
            let server_parcels = a
                .regions
                .tasks
                .take_parcels(crate::game::region_tasks::SERVER, None)
                .collect::<Vec<_>>();
            assert!(
                server_parcels
                    .iter()
                    .any(|p| p.memory_has_gateway_arrival_for_test(901)
                        && p.has_dropped_for_test(901)),
                "foreign unowned End gateway arrival must be routed to SERVER"
            );

            // 2. Exit owned by Region `b` at [4805, 70, 5] (chunk (300, 0)): routes to `b`,
            // does not ping-pong back on `b.hand_off_strays`, and resolves in `b`.
            // Use a distinct gateway block `(6, 70, 4)` so the 40-tick cooldown on `(4, 70, 4)` does not block entry.
            a.world.set(6, 70, 4, gateway).unwrap();
            a.world.block_entities.insert(
                (6, 70, 4),
                horizon_client::containers::BlockEntity::EndGateway(
                    horizon_client::containers::EndGateway {
                        age: 0,
                        exit_portal: Some([4805, 70, 5]),
                        exact_teleport: true,
                    },
                ),
            );
            a.dropped.push(dropped_item(
                902,
                Vec3::new(6.5, 70.5, 4.5),
                "minecraft:ender_pearl",
            ));
            a.find_end_gateway_portals();
            a.handle_item_gateway_portals();
            a.resolve_end_gateway_arrivals().unwrap();
            a.route_end_gateway_arrivals(None);
            b.run_region_tasks();

            assert!(
                b.end
                    .travel
                    .arrivals
                    .iter()
                    .any(|arr| arr.live_id() == Some(902)),
                "destination region must receive End gateway arrival for its owned exit"
            );
            // Must not bounce back to `a` before resolving!
            b.hand_off_strays(None);
            assert!(
                b.dropped.iter().any(|d| d.id == 902),
                "destination region must keep waiting gateway traveller instead of straying it back"
            );
            b.resolve_end_gateway_arrivals().unwrap();
            let landed = b
                .dropped
                .iter()
                .find(|d| d.id == 902)
                .expect("item 902 remains live in destination region");
            assert!(
                (landed.position.x - 4805.5).abs() < 1e-6
                    && (landed.position.y - 70.0).abs() < 1e-6
                    && (landed.position.z - 5.5).abs() < 1e-6,
                "destination region must teleport item 902 to gateway exit, got {:?}",
                landed.position
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn unsaved_distant_end_gateway_find_resolves_across_owner_and_updates_source() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, _spare, shared, _spares| {
            a.dim = Dim::End;
            let a_journal = a.resident_entities.table.borrow().producer();
            a.bind_resident_owners(&a_journal, Dim::End.key(), true);
            a.build_registries();
            if let Some(host) = a.lan.as_mut() {
                let dim_id = Dim::End.id();
                let conns: Vec<u32> = host.hub.guests.iter().map(|g| g.conn).collect();
                for conn in conns {
                    host.hub
                        .update_guest(conn, |g| {
                            g.dimension = dim_id.into();
                        })
                        .unwrap();
                }
                host.hub.config.dimension = dim_id.to_owned();
            }
            a.regions
                .tasks
                .set_level_map(Dim::End, Some(Arc::clone(&shared)));

            // Place an unsaved End gateway at [4, 70, 0] in worker `a`'s chunk (0, 0).
            // Its GatewayJob::Find target is ~[1024, 75, 0] (chunk (64, 0)), unowned -> SERVER.
            let gateway_state = a
                .pack
                .assets
                .registry
                .default_state("minecraft:end_gateway")
                .unwrap();
            let end_stone = a
                .pack
                .assets
                .registry
                .default_state("minecraft:end_stone")
                .unwrap();
            a.world.set(4, 70, 0, gateway_state).unwrap();
            a.world.block_entities.insert(
                (4, 70, 0),
                horizon_client::containers::BlockEntity::EndGateway(
                    horizon_client::containers::EndGateway {
                        age: 0,
                        exit_portal: None,
                        exact_teleport: true,
                    },
                ),
            );
            a.dropped.push(dropped_item(
                905,
                Vec3::new(4.5, 70.5, 0.5),
                "minecraft:ender_pearl",
            ));

            a.find_end_gateway_portals();
            a.handle_item_gateway_portals();
            a.resolve_end_gateway_arrivals().unwrap();
            a.route_end_gateway_arrivals(None);
            assert!(
                a.end.travel.arrivals.is_empty() && !a.dropped.iter().any(|d| d.id == 905),
                "worker must route unsaved distant GatewayJob::Find arrival to SERVER"
            );

            // Prepare SERVER without source chunk (0, 0), with destination/search chunks around (64, 0).
            let mut server = spare_game(a);
            server.dim = Dim::End;
            let s_journal = server.resident_entities.table.borrow().producer();
            server.bind_resident_owners(&s_journal, Dim::End.key(), true);
            server.build_registries();
            server.regions.tasks = Arc::clone(&a.regions.tasks);
            server.regions.global = Arc::clone(&a.regions.global);
            server.world.chunks.clear();
            for cx in 62..=66 {
                for cz in -2..=2 {
                    let mut chunk = horizon_client::chunk::Chunk::empty(cx, cz);
                    chunk.lit = true;
                    server.world.chunks.insert((cx, cz), Arc::new(chunk));
                }
            }
            server.world.set(1024, 60, 0, end_stone).unwrap();

            server.run_region_tasks();
            assert!(
                server
                    .end
                    .travel
                    .arrivals
                    .iter()
                    .any(|arr| arr.live_id() == Some(905)),
                "SERVER must adopt routed GatewayJob::Find arrival"
            );
            server.keep_gateway_destinations();
            assert!(
                !server.streaming.extra.iter().any(|&(c, _)| c == (0, 0)),
                "SERVER must not queue worker-owned source chunk (0, 0) in streaming.extra"
            );

            // Resolve without source chunk (0, 0) loaded on SERVER: must not stall.
            server.resolve_end_gateway_arrivals().unwrap();
            assert!(
                server.end.travel.arrivals.is_empty(),
                "GatewayJob::Find must resolve without stalling on foreign source chunk"
            );
            let landed = server
                .dropped
                .iter()
                .find(|d| d.id == 905)
                .expect("item 905 remains live on SERVER");
            assert!(
                (landed.position.x - 1024.5).abs() < 1e-6
                    && (landed.position.y - 70.0).abs() < 1e-6
                    && (landed.position.z - 0.5).abs() < 1e-6,
                "item 905 must land at newly created exit [1024, 70, 0], got {:?}",
                landed.position
            );
            assert!(
                matches!(
                    server.world.block_entities.get(&(1024, 70, 0)),
                    Some(horizon_client::containers::BlockEntity::EndGateway(g))
                        if g.exit_portal == Some([4, 70, 0])
                ),
                "exit gateway must point back to source [4, 70, 0]"
            );

            // Worker `a` receives the propagated exit update on its next task pass.
            a.world.modified.clear();
            a.run_region_tasks();
            assert!(
                matches!(
                    a.world.block_entities.get(&(4, 70, 0)),
                    Some(horizon_client::containers::BlockEntity::EndGateway(g))
                        if g.exit_portal == Some([1024, 70, 0]) && g.exact_teleport
                ),
                "source gateway on worker `a` must record discovered exit [1024, 70, 0]"
            );
            assert!(
                a.world.modified.contains(&(0, 0)),
                "source chunk (0, 0) must be marked dirty after exit update"
            );

            // Cached foreign resolved exit expires after RESOLVED_EXIT_TTL ticks.
            assert_eq!(
                server.end.resolved_exit_for_test([4, 70, 0]),
                Some([1024, 70, 0])
            );
            for _ in 0..crate::game::end::RESOLVED_EXIT_TTL {
                server.keep_gateway_destinations();
            }
            assert_eq!(
                server.end.resolved_exit_for_test([4, 70, 0]),
                None,
                "resolved_exits entry must expire after RESOLVED_EXIT_TTL ticks"
            );
        });
    });
}

/// A `RegionCell` worker thread binds `api_values::block_state::INDEX` and syncs
/// `change_cause::active()`, so `block_state::current()`, `BreakBlockEvent` cancellation, and
/// `BlockChangedByEvent` all execute on the worker thread.
#[test]
#[ignore = "daily"]
fn region_worker_thread_installs_block_state_tls_and_fires_block_hooks() {
    use std::time::{Duration, Instant};

    const PROTECTED: [i32; 3] = [2, 64, 2];
    const ALLOWED: [i32; 3] = [4, 64, 2];

    struct ClaimAndLog;
    static BREAK_HEARD: AtomicUsize = AtomicUsize::new(0);
    static CHANGED_HEARD: AtomicUsize = AtomicUsize::new(0);

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ClaimAndLog {
        fn break_block(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::BreakBlockEvent<'_>,
        ) -> mod_api::Flow {
            BREAK_HEARD.fetch_add(1, Ordering::Relaxed);
            if event.pos == PROTECTED {
                mod_api::Flow::Cancel
            } else {
                mod_api::Flow::Continue
            }
        }

        fn block_changed_by(
            &self,
            _: &dyn mod_api::LevelHost,
            event: &mut mod_api::BlockChangedByEvent<'_>,
        ) {
            if [event.pos.x, event.pos.y, event.pos.z] == ALLOWED {
                CHANGED_HEARD.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    BREAK_HEARD.store(0, Ordering::Relaxed);
    CHANGED_HEARD.store(0, Ordering::Relaxed);

    with_worker_region(Dim::Overworld, |a, _| {
        crate::game::api_values::resolve_block_definitions(&a.pack.assets.registry).unwrap();
        let stone = a
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let air = a
            .pack
            .assets
            .registry
            .default_state("minecraft:air")
            .unwrap();

        let mut worker = spare_game(a);
        worker.dim = Dim::Overworld;
        worker.streaming.paused = true;
        worker.regions.worker = true;
        for dx in -1..=1 {
            for dz in -1..=1 {
                let mut chunk = horizon_client::chunk::Chunk::empty(dx, dz);
                chunk.lit = true;
                worker.world.chunks.insert((dx, dz), Arc::new(chunk));
            }
        }
        worker
            .world
            .set(PROTECTED[0], PROTECTED[1], PROTECTED[2], stone)
            .unwrap();
        worker
            .world
            .set(ALLOWED[0], ALLOWED[1], ALLOWED[2], stone)
            .unwrap();
        let mut shell = a.lan.as_ref().unwrap().region_shell();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut guest = horizon_client::lan::guest::Guest::new(
            horizon_client::lan::Joined {
                conn: 77,
                uuid: 77,
                name: "WorkerGuest".into(),
                properties: Vec::new(),
                info: horizon_protocol::packets::configuration::ClientInformation::new(8),
                brand: String::new(),
                sender: horizon_client::lan::PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                latency: Arc::new(std::sync::atomic::AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            7700,
            [3.5, 64.0, 2.5],
            0,
        );
        guest.placed = true;
        guest.loaded = true;
        guest.game_mode = 1; // creative instant break
        shell.hub.guests.push(guest);
        worker.lan = Some(shell);
        worker.bind_lan_residents();

        let main_thread = std::thread::current().id();
        let ran_on_worker = Arc::new(AtomicBool::new(false));
        let tls_ok = Arc::new(AtomicBool::new(false));
        let cause_ok = Arc::new(AtomicBool::new(false));
        let protected_broken = Arc::new(AtomicBool::new(true));
        let allowed_broken = Arc::new(AtomicBool::new(false));

        let mut slot = Slot::new(worker, 91);
        // Run on the real `Region worker` thread (`RegionCell::run`). `testing::with_mods`
        // installs test mods into a thread-local (`TEST_MODS`), so bind it on the worker
        // thread while leaving `block_state::INDEX` bound solely by `RegionCell::run`.
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let r_worker = Arc::clone(&ran_on_worker);
        let r_tls = Arc::clone(&tls_ok);
        let r_cause = Arc::clone(&cause_ok);
        let r_prot = Arc::clone(&protected_broken);
        let r_allow = Arc::clone(&allowed_broken);
        slot.cell.post(move |w| {
            r_worker.store(
                std::thread::current().id() != main_thread,
                Ordering::Relaxed,
            );
            r_tls.store(
                crate::game::api_values::block_state::current().is_ok(),
                Ordering::Relaxed,
            );
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "claim-and-log",
                Box::new(ClaimAndLog),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                w.tick_region_phases().unwrap();
                r_cause.store(
                    horizon_world::level::change_cause::active(),
                    Ordering::Relaxed,
                );
                let p_res = w.as_guest(77, |g| g.player_break_block(PROTECTED));
                r_prot.store(matches!(p_res, Some(Ok(true))), Ordering::Relaxed);
                let a_res = w.as_guest(77, |g| g.player_break_block(ALLOWED));
                r_allow.store(matches!(a_res, Some(Ok(true))), Ordering::Relaxed);
            });
            let _ = done_tx.send(());
        });
        slot.release().unwrap();
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("worker thread must run job");
        let deadline = Instant::now() + Duration::from_secs(5);
        assert!(
            slot.home(Some(deadline)).unwrap(),
            "worker region must finish tick"
        );

        let w = slot.game.as_ref().expect("worker returned home");
        assert!(
            ran_on_worker.load(Ordering::Relaxed),
            "job must execute on a Region worker thread, not the test thread"
        );
        assert!(
            tls_ok.load(Ordering::Relaxed),
            "block_state::current() must succeed on the Region worker thread"
        );
        assert!(
            cause_ok.load(Ordering::Relaxed),
            "change_cause::active() must be synced on the Region worker thread"
        );
        assert!(
            !protected_broken.load(Ordering::Relaxed),
            "protected block break must be canceled by BreakBlockEvent on worker thread"
        );
        assert!(
            allowed_broken.load(Ordering::Relaxed),
            "allowed block break must succeed on worker thread"
        );
        assert_eq!(
            w.world.block(PROTECTED[0], PROTECTED[1], PROTECTED[2]),
            stone
        );
        assert_eq!(w.world.block(ALLOWED[0], ALLOWED[1], ALLOWED[2]), air);
        assert!(
            BREAK_HEARD.load(Ordering::Relaxed) >= 2,
            "BreakBlockEvent must fire on worker thread"
        );
        assert!(
            CHANGED_HEARD.load(Ordering::Relaxed) >= 1,
            "BlockChangedByEvent must fire on worker thread"
        );
    });
}

#[test]
#[ignore = "daily"]
fn console_ban_ip_reaches_away_worker_players() {
    use horizon_client::server::user_lists::{BanList, IpBanList, OpList, WhiteList};
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, mut worker, _shared, _spares| {
            let dir = std::env::temp_dir().join(format!(
                "horizon-console-ban-ip-worker-{}",
                std::process::id()
            ));
            let _ = std::fs::create_dir_all(&dir);
            let lists = Arc::new(std::sync::Mutex::new(crate::game::dedicated::Lists {
                ops: OpList::new(dir.join("ops.json")),
                white: WhiteList::new(dir.join("whitelist.json")),
                bans: BanList::new(dir.join("banned-players.json")),
                ip_bans: IpBanList::new(dir.join("banned-ips.json")),
                use_whitelist: false,
                enforce_whitelist: false,
                op_level: 4,
                player_idle_timeout: 0,
                stop: false,
                autosave: true,
                whitelist_bypass: Vec::new(),
            }));

            // Place player 12 ("Bob") at 198.51.100.42 in `worker`, while `home` is the server thread
            // with `worker` registered as a resident region reporting `AwayStatus`.
            let mut home = spare_game(a);
            home.regions.worker = false;
            home.regions.link = None;
            home.regions.global = Arc::clone(&a.regions.global);
            home.regions.tasks = Arc::clone(&a.regions.tasks);
            home.server_lists = Some(Arc::clone(&lists));
            let mut home_host = a.lan.as_ref().unwrap().region_shell();
            home_host.hub.region_shell = false;
            home.lan = Some(home_host);

            let bob_addr: std::net::SocketAddr = "198.51.100.42:25565".parse().unwrap();
            let mut worker_shell = a.lan.as_ref().unwrap().region_shell();
            let mut kit = a.take_player_kit(12, Dim::Overworld).unwrap();
            kit.guest.name = "Bob".into();
            kit.guest.address = bob_addr;
            let bob_uuid = kit.guest.uuid;
            worker_shell.give_player_kit(kit, Dim::Overworld);
            worker.lan = Some(worker_shell);
            worker.regions.worker = true;
            worker.regions.global = Arc::clone(&home.regions.global);
            worker.regions.tasks = Arc::clone(&home.regions.tasks);
            worker.server_lists = Some(Arc::clone(&lists));

            let mut slot = Slot::new(worker, 7);
            slot.status.push(AwayStatus {
                name: "Bob".into(),
                uuid: bob_uuid,
                address: bob_addr,
                latency: Arc::new(std::sync::atomic::AtomicI32::new(0)),
                dimension: Dim::Overworld.id().into(),
                position: [0.0, 64.0, 0.0],
            });
            home.regions.resident.insert(
                Dim::Overworld,
                ResidentSet {
                    shared: Arc::new(SetShared::default()),
                    games: vec![slot],
                    lent: Arc::default(),
                },
            );

            // Console `/ban-ip Bob` resolves Bob's IP from the away worker region, bans it,
            // bumps `regions.global.lists`, and triggers worker reconciliation to kick Bob.
            assert_eq!(home.ban_ip_target("Bob").as_deref(), Some("198.51.100.42"));
            assert_eq!(home.ip_ban_players("198.51.100.42"), vec![bob_uuid]);
            let rev_before = home.regions.global.lists.load(Ordering::Relaxed);
            home.console_ban_ip(&lists, &["Bob", "griefing"]);
            assert!(
                lists
                    .lock()
                    .unwrap()
                    .ip_bans
                    .contains(&"198.51.100.42".to_owned())
            );
            assert!(
                home.regions.global.lists.load(Ordering::Relaxed) > rev_before,
                "console /ban-ip must notify worker regions via server_lists_changed"
            );

            let set = home.regions.resident.get_mut(&Dim::Overworld).unwrap();
            let w = set.games[0].game.as_deref_mut().unwrap();
            assert!(
                w.lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .is_some_and(|g| !g.disconnect_pending && !g.leaving)
            );
            w.reconcile_server_lists();
            assert!(
                w.lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .is_none_or(|g| g.disconnect_pending || g.leaving),
                "worker region must kick IP-banned player on list reconciliation"
            );
            let _ = std::fs::remove_dir_all(&dir);
        });
    });
}

#[test]
#[ignore = "daily"]
fn guest_combat_survives_region_handoff_split_merge_and_clears_on_spare_give() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, mut spare, _shared, spares| {
            // 1. Spares::give clears stale `guest_combat` entries.
            spare
                .guest_combat
                .entry(99)
                .or_default()
                .arm_death_leave_for_test(10);
            spares.give(spare);
            let recycled = spares.take().unwrap();
            assert!(
                recycled.guest_combat.is_empty(),
                "Spares::give must clear guest_combat"
            );
            spares.give(recycled);

            // 2. Split (`carve_into`) and take-back (`take_region_back`) transfer `guest_combat`.
            a.guest_combat
                .entry(13)
                .or_default()
                .arm_death_leave_for_test(77);
            let mut born = a.region_topology().born.into_iter().next().unwrap();
            assert!(!a.guest_combat.contains_key(&13));
            assert!(born.game.guest_combat.contains_key(&13));

            let chunks = chunks_of(&born.game);
            a.take_region_back(&mut born.game, &chunks);
            assert!(!born.game.guest_combat.contains_key(&13));
            assert_eq!(
                a.guest_combat
                    .get_mut(&13)
                    .and_then(|c| c.take_death_leave()),
                Some(77),
                "take_region_back must restore guest_combat with its pending death leave"
            );

            // 3. Cross-dim respawn handoff preserves `guest_combat` (`death_leave_pending`)
            //    so `deliver_respawn_handoffs` -> `guest_respawn` consumes it and sends `PlayerCombatEnd`.
            a.guest_combat
                .entry(12)
                .or_default()
                .arm_death_leave_for_test(45);
            a.dim = Dim::Nether;
            a.lan.as_mut().unwrap().hub.config.dimension = Dim::Nether.id().to_owned();
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| {
                    g.dimension = Dim::Nether.id().into();
                    g.dead = true;
                    g.health = 0.0;
                    g.respawn_elsewhere = None;
                    g.spawn = None;
                })
                .unwrap();

            a.guest_respawn(12);
            assert!(
                !a.guest_combat.contains_key(&12),
                "worker must move guest_combat into PlayerKit on respawn handoff"
            );

            let mut home = spare_game(a);
            home.regions.worker = false;
            home.regions.link = None;
            home.regions.tasks = Arc::clone(&a.regions.tasks);
            home.level.world_spawn = Some([0, 64, 0]);
            let mut home_host = a.lan.as_ref().unwrap().region_shell();
            home_host.hub.region_shell = false;
            home.lan = Some(home_host);
            home.enter_level(Dim::Nether).unwrap();
            home.lan.as_mut().unwrap().hub.config.dimension = Dim::Nether.id().to_owned();

            home.deliver_respawn_handoffs();
            assert!(
                home.guest_combat.contains_key(&12),
                "server must receive guest_combat from respawn handoff"
            );
            assert_eq!(
                home.guest_combat
                    .get_mut(&12)
                    .and_then(|c| c.take_death_leave()),
                None,
                "guest_respawn must have consumed death_leave_pending and sent PlayerCombatEnd"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn take_region_back_reregisters_tick_and_sculk_while_preserving_live_state() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            a.sync_tick_chunks();
            a.sculk_sync_index();

            let mut born = a.region_topology().born.into_iter().next().unwrap();
            let chunks = chunks_of(&born.game);
            let target_chunk = chunks[0];
            let key = (target_chunk.x, target_chunk.z);

            // Server observes departure before landing.
            a.sync_tick_chunks();
            a.sculk_sync_index();
            assert!(!a.sculk.known.contains(&key));
            assert!(a.block_ticks.blocks.chunk(target_chunk).is_none());

            let base_x = target_chunk.x * 16;
            let base_z = target_chunk.z * 16;
            let hopper_pos = (base_x + 2, 64, base_z + 2);
            let comp_pos = horizon_core::position::BlockPos::new(base_x + 4, 64, base_z + 4);
            let sculk_pos = (base_x + 6, 64, base_z + 6);

            let hopper_id = born
                .game
                .pack
                .assets
                .registry
                .default_state("minecraft:hopper")
                .unwrap()
                .0;
            let comp_id = born
                .game
                .pack
                .assets
                .registry
                .default_state("minecraft:comparator")
                .unwrap()
                .0;
            let sculk_id = born
                .game
                .pack
                .assets
                .registry
                .default_state("minecraft:sculk_sensor")
                .unwrap()
                .0;

            // Stale saved NBT on the returned chunk (InhabitedTime=100, hopper cooldown=3,
            // comparator OutputSignal=4) must NOT overwrite the region's live values.
            let mut extras = horizon_client::chunk::ChunkExtras::default();
            extras
                .root
                .insert("InhabitedTime".into(), horizon_core::nbt::Tag::Long(100));
            extras.block_entity_sources.push((
                hopper_pos,
                horizon_core::nbt::Tag::compound([
                    (
                        "id",
                        horizon_core::nbt::Tag::String("minecraft:hopper".into()),
                    ),
                    ("x", horizon_core::nbt::Tag::Int(hopper_pos.0)),
                    ("y", horizon_core::nbt::Tag::Int(hopper_pos.1)),
                    ("z", horizon_core::nbt::Tag::Int(hopper_pos.2)),
                    ("TransferCooldown", horizon_core::nbt::Tag::Int(3)),
                ]),
            ));
            extras
                .block_entities
                .push(horizon_core::nbt::Tag::compound([
                    (
                        "id",
                        horizon_core::nbt::Tag::String("minecraft:comparator".into()),
                    ),
                    ("x", horizon_core::nbt::Tag::Int(comp_pos.x)),
                    ("y", horizon_core::nbt::Tag::Int(comp_pos.y)),
                    ("z", horizon_core::nbt::Tag::Int(comp_pos.z)),
                    ("OutputSignal", horizon_core::nbt::Tag::Int(4)),
                ]));
            born.game.world.chunks.mutate_chunk(key, |c| {
                let c = Arc::make_mut(c);
                c.set(
                    hopper_pos.0 & 15,
                    hopper_pos.1,
                    hopper_pos.2 & 15,
                    hopper_id,
                );
                c.set(comp_pos.x & 15, comp_pos.y, comp_pos.z & 15, comp_id);
                c.set(sculk_pos.0 & 15, sculk_pos.1, sculk_pos.2 & 15, sculk_id);
                c.saved = Some(Arc::new(extras));
            });

            // Live region state advanced beyond the stale saved NBT.
            born.game.world.inhabited.insert(key, 500);
            born.game.block_activity.hoppers.insert(
                hopper_pos,
                crate::game::machines::HopperState::with_cooldown(7),
            );
            born.game
                .block_ticks
                .comparator_outputs
                .insert(comp_pos, 12);

            let rev_before = a.world.chunks.membership_revision();
            a.take_region_back(&mut born.game, &chunks);
            assert_ne!(
                a.world.chunks.membership_revision(),
                rev_before,
                "take_region_back must bump membership_revision"
            );

            // Post-landing sync re-registers ticking & sculk without clobbering live state.
            a.sync_tick_chunks();
            a.sculk_sync_index();

            assert!(
                a.block_ticks.blocks.chunk(target_chunk).is_some(),
                "returned chunk must be registered in block_ticks"
            );
            assert!(
                a.sculk.known.contains(&key),
                "sculk index must track returned chunk"
            );
            assert_eq!(
                a.sculk.known_revision,
                Some(a.world.chunks.membership_revision()),
                "sculk revision must advance to post-landing membership_revision"
            );
            assert_eq!(
                a.world.inhabited.get(&key),
                Some(&500),
                "live InhabitedTime must not be overwritten by stale saved NBT"
            );
            assert_eq!(
                a.block_activity
                    .hoppers
                    .get(&hopper_pos)
                    .map(|h| h.cooldown),
                Some(7),
                "live hopper cooldown must not be overwritten by stale saved NBT"
            );
            assert_eq!(
                a.block_ticks.comparator_outputs.get(&comp_pos),
                Some(&12),
                "live comparator output must not be overwritten by stale saved NBT"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn pending_chunk_ticks_unpack_after_region_lend_and_take_back() {
    use horizon_core::position::BlockPos;
    use horizon_core::ticks::{SavedTick, ScheduleResult, TickPriority, TickTypeId};
    use horizon_world::level::BlockId;

    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);

            // Ensure both (300, 0) and (301, 0) are surrounded (3x3 neighbours loaded) inside
            // the far player's region, while starting unlit (FULL, not yet ticking).
            for dz in -1..=1 {
                let key = (302, dz);
                a.world
                    .chunks
                    .insert(key, Arc::new(horizon_client::chunk::Chunk::empty(302, dz)));
            }

            let lend_key = (300, 0);
            let return_key = (301, 0);
            let lend_chunk = ChunkPos::new(lend_key.0, lend_key.1);
            let return_chunk = ChunkPos::new(return_key.0, return_key.1);
            let lend_block = BlockPos::new(lend_key.0 * 16 + 3, 64, 5);
            let return_block = BlockPos::new(return_key.0 * 16 + 4, 64, 6);
            let tick_block_id = BlockId(1);
            let saved_lend = SavedTick {
                kind: TickTypeId(u32::from(tick_block_id.0)),
                pos: lend_block,
                delay: 1,
                priority: TickPriority::Normal,
            };
            let saved_return = SavedTick {
                kind: TickTypeId(u32::from(tick_block_id.0)),
                pos: return_block,
                delay: 1,
                priority: TickPriority::Normal,
            };

            for (key, saved) in [(lend_key, saved_lend), (return_key, saved_return)] {
                a.world.chunks.mutate_chunk(key, |c| {
                    let c = Arc::make_mut(c);
                    c.lit = false;
                    c.saved = Some(Arc::new(horizon_client::chunk::ChunkExtras {
                        block_ticks: vec![saved],
                        ..Default::default()
                    }));
                });
            }

            // Register at FULL (not yet ticking): saved ticks move into ChunkTicks.pending and
            // saved.block_ticks is consumed.
            a.sync_tick_chunks();
            a.start_ticking_chunks();
            assert!(a.block_ticks.has_pending(lend_chunk));
            assert!(a.block_ticks.has_pending(return_chunk));
            assert!(
                a.world.chunks[&lend_key]
                    .saved
                    .as_ref()
                    .unwrap()
                    .block_ticks
                    .is_empty()
            );
            assert_eq!(
                a.block_ticks.schedule_block(
                    10,
                    lend_block,
                    tick_block_id,
                    2,
                    TickPriority::Normal,
                ),
                ScheduleResult::Duplicate,
                "unpacked pending tick must still block duplicate schedules before unpack"
            );

            // Transfer the far region into a worker via region_topology (carve_into -> lend_region).
            let mut born = a.region_topology().born.into_iter().next().unwrap();
            let chunks = chunks_of(&born.game);
            assert!(chunks.contains(&lend_chunk));
            assert!(chunks.contains(&return_chunk));

            // Server observes departure before landing.
            a.sync_tick_chunks();
            assert!(a.block_ticks.blocks.chunk(lend_chunk).is_none());
            assert!(a.block_ticks.blocks.chunk(return_chunk).is_none());

            // On the worker while both chunks remain FULL (unlit), pending ticks stay unpacked.
            born.game.world.game_time = 100;
            born.game.update_chunk_tickets();
            born.game.sync_tick_chunks();
            born.game.start_ticking_chunks();
            assert!(born.game.block_ticks.has_pending(lend_chunk));
            assert!(born.game.block_ticks.has_pending(return_chunk));

            // Promote only lend_key to ticking on the worker: its pending tick must unpack,
            // run, and free the position for future schedules.
            born.game.world.chunks.mutate_chunk(lend_key, |c| {
                Arc::make_mut(c).lit = true;
            });
            assert!(crate::game::ticking_chunk(
                &born.game.world,
                lend_key.0,
                lend_key.1
            ));
            assert!(
                born.game
                    .tickets
                    .levels()
                    .loaded_ticking(lend_key.0, lend_key.1)
            );
            born.game.sync_tick_chunks();
            born.game.start_ticking_chunks();
            assert!(
                !born.game.block_ticks.has_pending(lend_chunk),
                "lend_region must preserve waiting registration so pending ticks unpack"
            );
            assert!(
                born.game.block_ticks.has_pending(return_chunk),
                "non-ticking chunk must stay unpacked until it becomes ticking"
            );

            let mut ran = Vec::new();
            born.game
                .block_ticks
                .blocks
                .tick(100, 100, |_| true, |_, t| ran.push((t.pos, t.trigger_tick)))
                .unwrap();
            assert_eq!(ran, vec![(lend_block, 100)]);
            assert_eq!(
                born.game.block_ticks.schedule_block(
                    101,
                    lend_block,
                    tick_block_id,
                    2,
                    TickPriority::Normal,
                ),
                ScheduleResult::Added,
                "scheduling at the unpacked position must succeed instead of returning Duplicate"
            );
            let mut ran_rescheduled = Vec::new();
            born.game
                .block_ticks
                .blocks
                .tick(
                    103,
                    100,
                    |_| true,
                    |_, t| {
                        ran_rescheduled.push((t.pos, t.trigger_tick));
                    },
                )
                .unwrap();
            assert_eq!(ran_rescheduled, vec![(lend_block, 103)]);

            // Return the worker's chunks back via take_region_back with return_chunk still
            // holding unpacked pending ticks.
            a.take_region_back(&mut born.game, &chunks);
            assert!(a.block_ticks.has_pending(return_chunk));

            // Still unlit on the server: must remain unpacked across sync + start_ticking.
            a.world.game_time = 200;
            a.sync_tick_chunks();
            a.start_ticking_chunks();
            assert!(a.block_ticks.has_pending(return_chunk));

            // Now promote return_key to ticking on the server: its pending tick must unpack,
            // run, and allow subsequent schedules at the same position.
            a.world.chunks.mutate_chunk(return_key, |c| {
                Arc::make_mut(c).lit = true;
            });
            assert!(a.streaming.set_forced(return_key.0, return_key.1, true));
            a.update_chunk_tickets();
            assert!(crate::game::ticking_chunk(
                &a.world,
                return_key.0,
                return_key.1
            ));
            assert!(
                a.tickets
                    .levels()
                    .loaded_ticking(return_key.0, return_key.1)
            );
            a.sync_tick_chunks();
            a.start_ticking_chunks();
            assert!(
                !a.block_ticks.has_pending(return_chunk),
                "take_region_back must preserve waiting registration so pending ticks unpack"
            );

            let mut ran_back = Vec::new();
            a.block_ticks
                .blocks
                .tick(
                    200,
                    100,
                    |_| true,
                    |_, t| {
                        ran_back.push((t.pos, t.trigger_tick));
                    },
                )
                .unwrap();
            assert_eq!(ran_back, vec![(return_block, 200)]);
            assert_eq!(
                a.block_ticks.schedule_block(
                    201,
                    return_block,
                    tick_block_id,
                    2,
                    TickPriority::Normal,
                ),
                ScheduleResult::Added,
                "scheduling after take_region_back unpack must succeed instead of returning Duplicate"
            );
        });
    });
}

#[test]
fn drain_reaper_waits_for_queued_off_thread_drops() {
    struct DropSignal(Arc<AtomicBool>);
    impl Drop for DropSignal {
        fn drop(&mut self) {
            std::thread::sleep(std::time::Duration::from_millis(15));
            self.0.store(true, Ordering::Release);
        }
    }
    let dropped = Arc::new(AtomicBool::new(false));
    drop_off_thread(DropSignal(Arc::clone(&dropped)));
    drain_reaper();
    assert!(dropped.load(Ordering::Acquire));
}
