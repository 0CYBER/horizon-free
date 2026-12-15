//! What a region used to come home for and now does itself: each test runs it in a region and checks that the
//! players' state, passengers and places survive.
use super::Game;
use super::regions::tests::{guest_conns, region_of_two_far_players};

/// Player `conn`'s experience level in `game`.
fn level_of(game: &Game<'_>, conn: u32) -> i32 {
    game.lan
        .as_ref()
        .and_then(|h| h.hub.guest(conn))
        .map_or(-1, |g| g.xp_level)
}

/// The packet step of a region's own tick (`tick_region_phases`), where its players' queued work runs.
fn region_packet_step(game: &mut Game<'_>) {
    game.level_pass = super::levels::Pass {
        first: false,
        last: false,
        running: Some(true),
        packets_drained: false,
    };
    game.tick_lan_packets();
}

/// Quiet command lines past a tick's budget and a command left queued at the end of a region's tick are its own
/// next ticks' work: the region does not come home for them.
#[test]
#[ignore = "daily"]
fn commands_and_quiet_lines_left_at_a_regions_tick_end_run_in_its_next_ticks_with_no_landing() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.permission = 4)
                .unwrap();
            let place = a.lan.as_ref().unwrap().hub.guest(12).unwrap().position;
            let before = level_of(a, 12);
            // 100 lines: more than one tick's 64.
            let lines: Vec<String> = (0..100).map(|_| "xp add @s 1 levels".to_owned()).collect();
            for payload in horizon_protocol::quiet::encode("test", &lines) {
                a.guest_quiet_commands(12, &payload);
            }
            region_packet_step(a);
            assert_eq!(level_of(a, 12), before + 64, "one tick's lines ran");
            // A command still queued at the end of the tick.
            a.lan
                .as_mut()
                .unwrap()
                .commands
                .push(super::lan_actions::GuestCommand {
                    conn: 12,
                    command: "xp add @s 5 levels".to_owned(),
                    permission: 4,
                    integrated: true,
                    quiet: false,
                });
            // The rest is the region's next tick's.
            region_packet_step(a);
            assert_eq!(level_of(a, 12), before + 105);
            assert!(a.lan.as_ref().unwrap().commands.is_empty());
            region_packet_step(a);
            assert!(a.lan.as_ref().unwrap().quiet.is_empty());
            assert_eq!(guest_conns(a), [12, 13]);
            assert_eq!(
                a.lan.as_ref().unwrap().hub.guest(12).unwrap().position,
                place
            );
        });
    });
}

/// A player a region holds sent into another level (a native mod's teleport, a respawn whose block is gone) is
/// handed to the server thread with all they carry, as a command's teleport is: the region does not open the
/// other level, nor come home for it.
#[test]
#[ignore = "daily"]
fn a_level_teleport_of_a_regions_player_hands_them_off_with_no_landing() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.xp_level = 17)
                .unwrap();
            let dim = a.dim;
            a.level_teleports.push(super::server_travel::LevelTeleport {
                conn: 12,
                dim: super::Dim::Nether,
                from: None,
                at: [40.5, 70.0, -8.5],
                rotation: Some([45.0, 5.0]),
                vehicle: None,
                hurt: None,
            });
            a.run_level_teleports();
            assert_eq!(a.dim, dim, "the region still holds its own level alone");
            assert_eq!(guest_conns(a), [13]);
            let handed = a.regions.tasks.take_handoffs(|_| true);
            assert_eq!(handed.len(), 1);
            let h = &handed[0];
            assert_eq!(h.kit.guest.conn, 12);
            assert_eq!(h.kit.guest.xp_level, 17, "what they carry goes with them");
            assert_eq!(h.from, dim);
            assert_eq!(
                h.arrival,
                super::region_tasks::Arrival {
                    dim: super::Dim::Nether,
                    position: [40.5, 70.0, -8.5],
                    rotation: Some([45.0, 5.0]),
                    keep_motion: false,
                }
            );
        });
    });
}

/// An arrival whose exit search reaches ground its region does not hold waits for it, and after
/// `ARRIVAL_STUCK_TICKS` lands at the centre of its approximate exit in the region's own ground: the region does
/// not come home for it, and the mob keeps what it had.
#[test]
#[ignore = "daily"]
fn an_arrival_stuck_past_its_time_lands_in_its_region_with_no_landing() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            // The region's own chunks around its first player are lit; the exit search reaches past them.
            for x in -1..=1 {
                for z in -1..=1 {
                    let chunk = horizon_client::chunk::Chunk::empty(x, z);
                    a.streaming.insert_remote(&mut a.world, chunk);
                }
            }
            // A portal block at the east edge of its ground: the exit's rectangle may reach the next chunk,
            // which the region does not hold.
            let portal = a
                .pack
                .assets
                .registry
                .default_state("minecraft:nether_portal")
                .unwrap();
            a.world.set(31, 70, 8, portal).unwrap();
            let health = a.mobs.iter().find(|m| m.id == 101).unwrap().health;
            let others = a.mobs.len() - 1;
            a.send_mob_to_exit(101, horizon_core::position::BlockPos::new(8, 70, 8));
            assert_eq!(a.mobs.len(), others, "on its way");
            a.land_portal_arrivals();
            assert_eq!(
                a.arrivals_waiting_here(),
                1,
                "its exit search waits for ground"
            );
            a.regions.crossing.arrivals_stuck = super::region_entities::ARRIVAL_STUCK_TICKS + 1;
            a.land_portal_arrivals();
            a.spawn_loaded_entities();
            assert_eq!(a.arrivals_waiting_here(), 0);
            assert_eq!(a.mobs.len(), others + 1, "the mob landed in the region");
            let cow = a
                .mobs
                .iter()
                .find(|m| m.health == health)
                .expect("the cow, with its health");
            assert_eq!(
                (cow.position.x, cow.position.z),
                (31.5, 8.5),
                "at the portal found"
            );
            assert_eq!(guest_conns(a), [12, 13]);
        });
    });
}

/// An End gateway's jump whose exit is outside the region's ground hands the player off to where it lands, with a
/// note of the jump, as a level teleport does; the game that holds them at the exit makes the trip that finds it.
#[test]
#[ignore = "daily"]
fn an_end_gateway_jump_out_of_a_regions_ground_hands_the_player_off_with_no_landing() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            a.build_registries();
            a.world.block_entities.insert(
                (3, 64, 5),
                crate::game::BlockEntity::EndGateway(
                    horizon_client::chunk::block_entity::EndGateway {
                        age: 0,
                        exit_portal: Some([-4000, 64, 0]),
                        exact_teleport: false,
                    },
                ),
            );
            let dim = a.dim;
            a.start_gateway_trip(12, [3, 64, 5]);
            assert_eq!(guest_conns(a), [13], "the player left with their kit");
            let handed = a.regions.tasks.take_handoffs(|_| true);
            assert_eq!(handed.len(), 1);
            assert_eq!(handed[0].kit.guest.conn, 12);
            // The jump's hold travels in the kit: wherever this game (or the
            // server game, while the player is a stray) next places them at
            // the tentative spot, none of their moves is heard there until
            // the adopted trip lands them at the found exit.
            assert!(
                handed[0].kit.guest.landing && handed[0].kit.guest.tp_held,
                "the handed-off player carries the jump's hold"
            );
            assert_eq!(handed[0].arrival.dim, dim);
            assert_eq!(handed[0].arrival.position, [-3999.5, 64.0, 0.5]);
            // Where they arrive, the game holding them finishes the jump: a trip that waits for the exit's chunks.
            let kit = handed.into_iter().next().unwrap().kit;
            a.lan.as_mut().unwrap().give_player_kit(kit, dim);
            // Until a region owns the tentative spot the player waits as a
            // stray: held by a game, not placed in its level, so their jump's
            // note is not adopted yet. The carried hold must survive that
            // game's travel ticks, and end when the note expires.
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.placed = false)
                .unwrap();
            let hold = |a: &Game<'_>| {
                let g = a.lan.as_ref().unwrap().hub.guest(12).unwrap();
                (g.landing, g.tp_held)
            };
            a.tick_server_travel();
            assert_eq!(
                hold(a),
                (true, true),
                "the carried hold survives a travel tick while the jump's note is pending"
            );
            assert!(
                a.regions.tasks.has_gateway(12, dim),
                "the pending note holds in its own dimension"
            );
            assert!(
                !a.regions.tasks.has_gateway(12, crate::game::Dim::Nether),
                "the note does not hold in another dimension: an operator teleport there releases the player"
            );
            for _ in 0..1201 {
                a.regions.tasks.tick();
            }
            a.tick_server_travel();
            assert_eq!(
                hold(a),
                (false, false),
                "an expired note releases the carried hold"
            );
            // Placed in the level again with the jump noted anew, the game
            // holding them makes the trip that waits for the exit's chunks.
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.placed = true)
                .unwrap();
            a.regions
                .tasks
                .note_gateway(super::region_tasks::GatewayHandoff {
                    conn: 12,
                    dim,
                    job: super::end::GatewayJob::Known {
                        exit: [-4000, 64, 0],
                        exact: false,
                    },
                    destination: [-3999.5, 64.0, 0.5],
                    origin: [3.5, 64.0, 5.5],
                    since: a.regions.tasks.now(),
                });
            a.bind_lan_residents();
            assert!(!a.on_server_trip(12));
            a.adopt_gateway_trips();
            assert!(a.on_server_trip(12), "the jump's trip waits for its exit");
        });
    });
}

/// What the hub and the body of player 12 hold after an exact End gateway's jump to `exit`, for a player moving
/// at (0.3, -0.2, 0.1): their place, whether their client is told to keep its motion, and the motion the game keeps.
type Jumped = ([f64; 3], bool, [f64; 3]);

fn moving_and_jumped(game: &mut Game<'_>, jump: impl FnOnce(&mut Game<'_>)) -> Jumped {
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::Vec3;
    game.build_registries();
    game.world.block_entities.insert(
        (3, 64, 5),
        crate::game::BlockEntity::EndGateway(horizon_client::chunk::block_entity::EndGateway {
            age: 0,
            exit_portal: Some([-4000, 64, 0]),
            exact_teleport: true,
        }),
    );
    let mut body = PlayerMotion::new(game.motion, Vec3::new(3.5, 64.0, 5.5)).unwrap();
    body.velocity = Vec3::new(0.3, -0.2, 0.1);
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(12, |g| g.motion = Some(Box::new(body)))
        .unwrap();
    jump(game);
    let g = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
    let v = g.motion.as_ref().unwrap().velocity;
    (g.position, g.awaiting_keeps_motion, [v.x, v.y, v.z])
}

/// An End gateway's jump keeps the player's motion (`Relative.DELTA`), also when its exit is another region's
/// ground and the player is handed off: they arrive as a player of a game with no regions does.
#[test]
#[ignore = "daily"]
fn a_player_keeps_their_motion_through_an_end_gateway_to_another_region() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let mut whole = None;
        crate::game::native_guest_turn_tests::with_guests(|game| {
            whole = Some(moving_and_jumped(game, |g| {
                g.start_gateway_trip(12, [3, 64, 5])
            }));
        });
        let whole = whole.unwrap();
        // The expected values, from the game that holds the whole level.
        assert_eq!(whole, ([-3999.5, 64.0, 0.5], true, [0.3, -0.2, 0.1]));
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let dim = a.dim;
            let split = moving_and_jumped(a, |a| {
                a.start_gateway_trip(12, [3, 64, 5]);
                let handed = a.regions.tasks.take_handoffs(|_| true);
                assert_eq!(handed.len(), 1, "the player is handed off");
                let h = handed.into_iter().next().unwrap();
                assert_eq!(h.arrival.dim, dim);
                a.adopt_player(h.kit, h.arrival);
            });
            assert_eq!(split, whole);
        });
    });
}

/// A region split off from a spare game, which had no host of its own, gets its host shell with its players before
/// its first tick: no region game that ticks lacks one.
#[test]
#[ignore = "daily"]
fn a_region_born_of_a_spare_game_has_a_host_shell() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            assert!(spare.lan.is_none(), "a spare game has no host yet");
            spares.give(spare);
            let report = a.region_topology();
            let born = report.born.into_iter().next().expect("a new region");
            assert!(born.game.lan.is_some());
        });
    });
}

/// In-flight `server_trips` follow their players across a region split (`carve_into`) and come back on merge
/// (`absorb_region`), so neither side drops the other's pending trip on its next travel pass.
#[test]
#[ignore = "daily"]
fn server_trips_survive_region_split_and_merge() {
    use horizon_core::geometry::Vec3;
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let p12 = a.lan.as_ref().unwrap().hub.guest(12).unwrap().position;
            let p13 = a.lan.as_ref().unwrap().hub.guest(13).unwrap().position;
            a.hold_for_chunks(12, Vec3::new(p12[0], p12[1], p12[2]));
            a.hold_for_chunks(13, Vec3::new(p13[0], p13[1], p13[2]));
            assert!(a.on_server_trip(12));
            assert!(a.on_server_trip(13));
            let report = a.region_topology();
            let mut born = report.born.into_iter().next().expect("a split region");
            let stayed = guest_conns(a);
            let moved = guest_conns(&born.game);
            assert_eq!(stayed.len(), 1);
            assert_eq!(moved.len(), 1);
            let kept_conn = stayed[0];
            let moved_conn = moved[0];
            assert!(
                a.on_server_trip(kept_conn) && !a.on_server_trip(moved_conn),
                "parent region keeps only its own player's trip"
            );
            assert!(
                born.game.on_server_trip(moved_conn) && !born.game.on_server_trip(kept_conn),
                "carved region receives its player's trip"
            );
            a.tick_server_travel();
            born.game.tick_server_travel();
            assert!(a.on_server_trip(kept_conn), "parent trip survives travel tick");
            assert!(
                born.game.on_server_trip(moved_conn),
                "carved trip survives travel tick"
            );
            a.absorb_region(&mut born.game);
            assert!(
                a.on_server_trip(12) && a.on_server_trip(13),
                "both trips survive merge"
            );
        });
    });
}

/// A region holding pending entity portal arrivals or player trips is not considered spent, so it is never
/// recycled into the spare pool while entities or players are still waiting to land.
#[test]
#[ignore = "daily"]
fn a_region_with_pending_portal_arrivals_or_trips_is_not_spent() {
    use horizon_core::geometry::Vec3;
    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            // Clear players, chunks and entities so only arrivals or trips distinguish spent state.
            let p12 = a.lan.as_ref().unwrap().hub.guest(12).unwrap().position;
            a.send_mob_to_exit(101, horizon_core::position::BlockPos::new(8, 70, 8));
            a.lan = None;
            a.world.chunks.clear();
            a.mobs.clear();
            a.dropped.clear();
            a.boats.clear();
            a.carts.clear();
            assert!(
                !super::regions::region_is_spent(a),
                "pending portal arrivals keep region alive"
            );
            let _ = a.take_arrivals_by(|_, _| Some(()));
            assert!(
                super::regions::region_is_spent(a),
                "empty region without arrivals or trips is spent"
            );
            a.hold_for_chunks(12, Vec3::new(p12[0], p12[1], p12[2]));
            assert!(
                !super::regions::region_is_spent(a),
                "pending server trips keep region alive"
            );
        });
    });
}
