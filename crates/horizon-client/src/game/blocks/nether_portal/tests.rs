use super::super::server_travel::TravelCause;
use super::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};

#[test]
#[ignore = "daily"]
fn portal_capture_preserves_rejected_objects_and_reverses_admission() {
    with_gate(|game, _, _| {
        game.options.execution_role = super::super::execution_role::ExecutionRole::IntegratedServer;
        game.options.game_dir = Some(
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("portal-tree"),
        );
        game.build_registries();
        game.set_allow_commands(true);
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        assert!(game.run_command(r#"summon minecraft:pig 0 64 0 {UUID:[I;0,0,0,175],Tags:["portal_root"],Passengers:[{id:"minecraft:pig",UUID:[I;0,0,0,175],Passengers:[{id:"minecraft:pig",UUID:[I;0,0,0,176]}]}]}"#));
        let root = game
            .mobs
            .iter()
            .find(|m| {
                game.persist_raw(m.id)
                    .is_some_and(|t| horizon_client::entity_nbt::uuid(t) == Some([0, 0, 0, 175]))
            })
            .unwrap()
            .id;
        let child = game.mob_passenger_ids(root)[0];
        let leaf = game.mob_passenger_ids(child)[0];
        assert!(!game.mobs.iter().any(|m| m.id == child));
        game.tickets.add_portal((0, 0));
        game.update_chunk_tickets();
        assert!(game.entity_ticking_area()(0, 0));
        game.set_portal_cooldown(leaf);
        let cooldown = game.portals.level.entities[&leaf].cooldown;
        game.handle_entity_portals();
        assert_eq!(game.portals.level.entities[&leaf].cooldown, cooldown);
        game.send_through_portal(root, BlockPos::new(0, 64, 0));
        assert!(game.mob_object(root).is_none());
        assert!(game.mob_object(child).is_none());
        assert!(game.mob_object(leaf).is_none());
        // Land the queued payload through the real arrival transform/adoption path.
        game.portals.arrivals[0].plan = Plan::end_portal(
            Dim::Overworld,
            Dim::Overworld,
            BlockPos::new(0, 64, 0),
            0.9,
            0.9,
        );
        assert_eq!(game.dim, Dim::Overworld);
        game.enter_level(Dim::End).unwrap();
        assert_eq!(game.dim, Dim::End);
        let target = game.portals.arrivals[0].plan.approximate;
        for z in (target.z >> 4) - 1..=(target.z >> 4) + 1 {
            for x in (target.x >> 4) - 1..=(target.x >> 4) + 1 {
                game.streaming
                    .insert_remote(&mut game.world, horizon_client::chunk::Chunk::empty(x, z));
            }
        }
        game.resolve_arrivals();
        assert!(game.portals.arrivals.is_empty());
        let new_root = game
            .mob_objects()
            .find(|m| m.extra.mount.is_none())
            .unwrap()
            .id;
        let new_child = game.mob_passenger_ids(new_root)[0];
        let new_leaf = game.mob_passenger_ids(new_child)[0];
        assert!(!game.mobs.iter().any(|m| m.id == new_root));
        assert!(game.mobs.iter().any(|m| m.id == new_child));
        assert!(game.mobs_below_off_level().contains(&new_child));
        assert!(game.mobs_below_off_level().contains(&new_leaf));
        assert_eq!(
            game.portals.level.entities[&new_root].cooldown,
            ENTITY_DELAY
        );
        assert!(
            game.persist_raw(new_root)
                .unwrap()
                .get("horizon:fresh_add")
                .is_none()
        );
    });
}

/// Cancels the travel of the entity whose id `spare` holds, and logs each
/// (entity, dimension, cause) it is asked.
struct Gate {
    spare: Arc<AtomicU32>,
    heard: Arc<Mutex<Vec<(u32, String, String)>>>,
    discard: bool,
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for Gate {
    fn entity_mount(
        &self,
        host: &mut dyn mod_api::ServerHost,
        e: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        if self.spare.load(Ordering::Relaxed) == 1004
            && !e.mounting
            && e.entity == 102
            && let Some(sibling) = host.entity(103)
        {
            assert!(sibling.discard(host));
        }
        mod_api::Flow::Continue
    }

    fn entity_travel_to_dimension(
        &self,
        host: &mut dyn mod_api::ServerHost,
        e: &mut mod_api::EntityTravelToDimensionEvent,
    ) -> mod_api::Flow {
        self.heard.lock().unwrap().push((
            e.entity.id(),
            e.dimension.to_string(),
            e.cause.to_string(),
        ));
        let attack = self.spare.load(Ordering::Relaxed);
        if attack == 1001
            && e.entity.id() == 102
            && self
                .heard
                .lock()
                .unwrap()
                .iter()
                .filter(|e| e.0 == 102)
                .count()
                == 1
        {
            let root = mod_api::EntityRef::new(e.entity.epoch(), 101);
            assert!(root.start_riding(host, e.entity, true));
        }
        if attack == 1002 && e.entity.id() == 102 {
            assert!(mod_api::EntityRef::new(e.entity.epoch(), 103).discard(host));
        }
        if self.discard {
            assert!(e.entity.discard(host));
            return mod_api::Flow::Continue;
        }
        if e.entity.id() == self.spare.load(Ordering::Relaxed) {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }
}

/// Runs `test` with a `Gate` installed, on a server with guests 12 and 13.
fn with_gate(test: impl FnOnce(&mut Game<'_>, &AtomicU32, &Mutex<Vec<(u32, String, String)>>)) {
    with_gate_mode(false, test);
}

fn with_gate_mode(
    discard: bool,
    test: impl FnOnce(&mut Game<'_>, &AtomicU32, &Mutex<Vec<(u32, String, String)>>),
) {
    let spare = Arc::new(AtomicU32::new(0));
    let heard = Arc::default();
    let mods = vec![mod_api::ModEntry::new(
        "gate",
        Box::new(Gate {
            spare: Arc::clone(&spare),
            heard: Arc::clone(&heard),
            discard,
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.options.dedicated = Some(Vec::new());
            test(game, &spare, &heard);
        });
    });
}

/// #11318: a pearl goes through a portal as the other thrown items do, and
/// `ThrownEnderpearl.canTeleport` keeps it in the End until its owner saw the credits.
#[test]
#[ignore = "daily"]
fn a_pearl_leaves_through_portals_but_not_the_end_before_its_owners_credits() {
    use horizon_client::projectiles::{Projectile, ProjectileKind};
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        let entry = BlockPos::new(8, 64, 8);
        let throw = |game: &mut Game<'_>, id| {
            let at = Vec3::new(8.5, 64.5, 8.5);
            let mut pearl = Projectile::new(ProjectileKind::EnderPearl, at, None);
            pearl.id = id;
            pearl.owner_uuid = Some(horizon_client::lan::playerdata::uuid_ints(12));
            game.creatures.projectiles.push(pearl);
            game.send_through_portal(id, entry);
            game.creatures.projectiles.iter().all(|p| p.id != id)
        };
        let chunk = || std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0));
        game.world.chunks.insert((0, 0), chunk());
        assert!(throw(game, 501), "the pearl stays at a Nether portal");
        assert_eq!(game.portals.arrivals[0].plan.dim, Dim::Nether);

        game.enter_level(Dim::End).unwrap();
        game.world.chunks.insert((0, 0), chunk());
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("execute in the_end run setblock 8 64 8 end_portal"));
        for (id, seen_credits) in [(502, false), (503, true)] {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.seen_credits = seen_credits);
            assert_eq!(throw(game, id), seen_credits, "credits {seen_credits}");
        }
        assert_eq!(
            game.portals.arrivals.last().unwrap().plan.dim,
            Dim::Overworld
        );
        // The owner can be playing in another region when the pearl reaches the portal.
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(12, |g| g.seen_credits = false);
        hub.publish_roster();
        let index = hub.guests.iter().position(|g| g.conn == 12).unwrap();
        hub.guests.remove(index);
        assert!(
            !throw(game, 504),
            "the owner in another region has not seen the credits"
        );
    });
}

#[test]
#[ignore = "daily"]
fn portal_cooldown_follows_the_class_then_the_first_passenger() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.boats.push(super::super::boats::Boat::new(
            101,
            Arc::from("oak"),
            Vec3::ZERO,
            0.0,
        ));
        game.carts.push(super::super::minecarts::Minecart::new(
            103,
            super::super::minecarts::CartKind::Rideable,
            Vec3::ZERO,
        ));
        let mob = |name: &str, id| {
            let kind = game.res.mob_types().get(name).unwrap().clone();
            horizon_client::mobs::Mob::new(id, kind, Vec3::ZERO, 0.0)
        };
        let (cow, pig) = (mob("minecraft:cow", 102), mob("minecraft:pig", 104));
        game.mobs.push(cow);
        game.mobs.push(pig);
        assert_eq!(game.dimension_changing_delay(12), 10);
        let mut projectile = horizon_client::projectiles::Projectile::new(
            horizon_client::projectiles::ProjectileKind::Snowball,
            Vec3::ZERO,
            None,
        );
        projectile.id = 106;
        game.creatures.projectiles.push(projectile);
        assert_eq!(game.dimension_changing_delay(106), 2);
        let entry = BlockPos::new(0, 64, 0);
        // Boats and minecarts (`VehicleEntity`) are 10 whoever rides them;
        // a mob vehicle follows its first passenger. Riders: none, mob
        // only, player first, player then mob, then mob first.
        for (vehicle, by_class) in [(101, true), (103, true), (104, false)] {
            for (player, mob_order, by_rider) in [
                (false, None, 300),
                (false, Some(20), 300),
                (true, None, 10),
                (true, Some(20), 10),
                (true, Some(-10), 300),
            ] {
                let expected = if by_class { 10 } else { by_rider };
                game.lan.as_mut().unwrap().hub.update_guest(12, |g| {
                    g.vehicle = player.then_some(vehicle);
                    g.vehicle_order = 0;
                });
                game.mobs[0].extra.mount = mob_order.map(|_| vehicle);
                game.mobs[0].extra.vehicle_order = mob_order.unwrap_or_default();
                assert_eq!(
                    game.dimension_changing_delay(vehicle),
                    expected,
                    "vehicle {vehicle}, player {player}, mob {mob_order:?}"
                );
                portal_cooldown_keeps_the_process(game, vehicle, entry, expected);
            }
        }
    });
}

/// `Entity.setPortalCooldown` sets only the cooldown; the restart and
/// the portal process use the same delay.
fn portal_cooldown_keeps_the_process(game: &mut Game<'_>, id: u32, entry: BlockPos, expected: i32) {
    game.portals.level.entities.insert(
        id,
        PortalState {
            cooldown: 0,
            process: Some(horizon_client::nether_portal::Process {
                entry,
                time: 7,
                inside: true,
            }),
        },
    );
    game.set_portal_cooldown(id);
    let state = game.portals.level.entities.get_mut(&id).unwrap();
    assert_eq!(state.cooldown, expected);
    let process = state.process.unwrap();
    assert_eq!(process.entry, entry);
    assert_eq!(process.time, 7);
    assert!(process.inside);
    state.cooldown = 1;
    assert!(game.restart_portal_cooldown(id));
    assert_eq!(game.portals.level.entities[&id].cooldown, expected);
    let delay = game.dimension_changing_delay(id);
    let state = game.portals.level.entities.get_mut(&id).unwrap();
    assert_eq!(state.handle(true, 0, delay), Some(entry));
    assert_eq!(state.cooldown, expected);
    assert_eq!(state.handle(true, 0, delay), None);
    assert_eq!(state.cooldown, expected - 1);
}

/// Leaving the End turns riders by the spawn's pitch as well as yaw
/// (`Entity.calculatePassengerTransition` through
/// `PositionMoveRotation.calculateAbsolute`, clamped to ±90), like the
/// vehicle; a nether crossing turns neither.
#[test]
fn resolved_arrival_turns_passenger_pitch_with_the_vehicle() {
    let rotation = |yaw: f32, pitch: f32| {
        Tag::List(vec![Tag::Float(yaw.to_bits()), Tag::Float(pitch.to_bits())])
    };
    let rider = Tag::compound([
        ("Pos", doubles([1.0, 2.0, 3.0])),
        ("Rotation", rotation(10.0, 80.0)),
        (
            "Passengers",
            Tag::List(vec![Tag::compound([
                ("Pos", doubles([1.0, 3.0, 3.0])),
                ("Rotation", rotation(-5.0, 5.0)),
            ])]),
        ),
    ]);
    let mut tag = Tag::compound([
        ("Pos", doubles([0.0, 0.0, 0.0])),
        ("Rotation", rotation(0.0, 0.0)),
        ("Passengers", Tag::List(vec![rider])),
    ]);
    // Out of the End at a spawn pitched 20 degrees down: the rider at
    // pitch 80 clamps to 90, the nested one takes the full turn.
    set_arrival_pose(
        &mut tag,
        Vec3::new(64.0, 48.0, 64.0),
        Vec3::ZERO,
        [30.0, 20.0],
        [30.0, 20.0],
    );
    let riders = match tag.get("Passengers") {
        Some(Tag::List(riders)) => riders,
        other => panic!("passengers lost: {other:?}"),
    };
    assert_eq!(
        horizon_client::entity_nbt::rotation(&riders[0]),
        [40.0, 90.0]
    );
    let nested = match riders[0].get("Passengers") {
        Some(Tag::List(nested)) => nested,
        other => panic!("nested passenger lost: {other:?}"),
    };
    assert_eq!(
        horizon_client::entity_nbt::rotation(&nested[0]),
        [25.0, 25.0]
    );
    assert_eq!(
        horizon_client::entity_nbt::position(&riders[0]),
        Some(Vec3::new(65.0, 50.0, 67.0))
    );
}

#[test]
fn resolved_arrival_keeps_source_cooldown() {
    for cooldown in [2, 10, 300] {
        let mut tag = Tag::compound([("PortalCooldown", Tag::Int(cooldown))]);
        set_arrival_pose(&mut tag, Vec3::ZERO, Vec3::ZERO, [90.0, 0.0], [90.0, 0.0]);
        assert_eq!(tag.get("PortalCooldown"), Some(&Tag::Int(cooldown)));
        assert_eq!(horizon_client::entity_nbt::position(&tag), Some(Vec3::ZERO));
    }
}

/// `EntityTravelToDimensionEvent` for server players: both are asked with
/// their own id, the target level and the cause; the spared one stays, the
/// other may go.
#[test]
#[ignore = "daily"]
fn a_mod_cancels_one_players_travel_and_allows_the_other() {
    with_gate(|game, spare, heard| {
        // Guests 12 and 13 are entities 12 and 13.
        spare.store(12, Ordering::Relaxed);
        assert!(!game.server_player_travel_allowed(12, Dim::Nether, TravelCause::NetherPortal));
        assert!(game.server_player_travel_allowed(13, Dim::End, TravelCause::EndPortal));
        assert_eq!(
            *heard.lock().unwrap(),
            [
                (
                    12,
                    "minecraft:the_nether".to_owned(),
                    "nether_portal".to_owned()
                ),
                (13, "minecraft:the_end".to_owned(), "end_portal".to_owned()),
            ]
        );
    });
}

#[test]
#[ignore = "daily"]
fn canceling_a_guest_portal_trip_keeps_cooldowns_separate() {
    with_gate(|game, spare, heard| {
        spare.store(12, Ordering::Relaxed);
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        let entry = BlockPos::new(3, 64, 5);
        let block = game
            .pack
            .assets
            .registry
            .default_state("minecraft:nether_portal")
            .unwrap();
        game.world.set(entry.x, entry.y, entry.z, block).unwrap();
        let delay = game
            .ui
            .rules
            .int_at(horizon_client::gamerules::vanilla::PLAYERS_NETHER_PORTAL_DEFAULT_DELAY);
        game.portals.player.cooldown = 6;
        let host = game.lan.as_mut().unwrap();
        for (conn, x) in [(12, 3.5), (13, 8.5)] {
            host.hub.update_guest(conn, |g| {
                g.loaded = true;
                g.position = [x, 64.0, 5.5];
                g.previous_position = g.position;
                g.motion = Some(Box::new(
                    horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(x, 64.0, 5.5))
                        .unwrap(),
                ));
            });
        }
        host.play.entry(12).or_default().portal.process =
            Some(horizon_client::nether_portal::Process {
                entry,
                time: delay,
                inside: false,
            });
        host.play.entry(13).or_default().portal.cooldown = 4;

        game.tick_server_travel();

        assert_eq!(
            *heard.lock().unwrap(),
            [(
                12,
                "minecraft:the_nether".to_owned(),
                "nether_portal".to_owned()
            )]
        );
        assert!(!game.on_server_trip(12));
        let play = &game.lan.as_ref().unwrap().play;
        assert_eq!(play[&12].portal.cooldown, PLAYER_DELAY);
        assert!(play[&12].portal.process.is_none());
        assert_eq!(play[&13].portal.cooldown, 3);
        assert_eq!(game.portals.player.cooldown, 6);
        assert!(game.portals.player.process.is_none());
    });
}

/// The same for two dropped items at a Nether portal: the spared one is
/// still in the level and waits for no arrival, the other has left it for
/// one.
#[test]
#[ignore = "daily"]
fn a_mod_cancels_one_items_portal_trip_and_allows_the_other() {
    with_gate(|game, spare, heard| {
        let stone = || horizon_client::items::ItemStack::new("minecraft:stone", 1);
        game.spawn_item(stone(), [0.5, 64.0, 0.5], [0.0; 3], 0);
        game.spawn_item(stone(), [2.5, 64.0, 0.5], [0.0; 3], 0);
        let ids: Vec<u32> = game.dropped.iter().map(|d| d.id).collect();
        assert_eq!(ids.len(), 2);
        spare.store(ids[0], Ordering::Relaxed);
        for id in &ids {
            game.send_through_portal(*id, BlockPos::new(0, 64, 0));
        }
        let left: Vec<u32> = game.dropped.iter().map(|d| d.id).collect();
        assert_eq!(left, [ids[0]]);
        assert_eq!(game.portals.arrivals.len(), 1);
        assert_eq!(game.portals.arrivals[0].plan.dim, Dim::Nether);
        assert_eq!(
            game.portals.arrivals[0].tag.get("PortalCooldown"),
            Some(&Tag::Int(300))
        );
        let nether = || "minecraft:the_nether".to_owned();
        let cause = || "nether_portal".to_owned();
        assert_eq!(
            *heard.lock().unwrap(),
            [(ids[0], nether(), cause()), (ids[1], nether(), cause())]
        );
    });
}

/// `AbstractArrow.stepMoveAndHit` and the thrown items' ticks handle the portal before the hit,
/// and hit if the projectile is still there: one a mod keeps ends in the wall behind the portal,
/// in the same tick. The mod hears of each trip once.
#[test]
#[ignore = "daily"]
fn a_projectile_a_mod_keeps_from_a_portal_hits_what_is_behind_it() {
    use horizon_client::projectiles::{Projectile, ProjectileKind};
    with_gate(|game, spare, heard| {
        let empty = horizon_client::chunk::Chunk::empty(0, 0);
        game.world.chunks.insert((0, 0), Arc::new(empty));
        for (x, name) in [(2, "minecraft:nether_portal"), (3, "minecraft:stone")] {
            let state = game.pack.assets.registry.default_state(name).unwrap();
            game.world.set(x, 64, 0, state).unwrap();
        }
        // The forced chunk ticks entities once its ticket is applied.
        game.tickets.update(None);
        let (from, velocity) = (Vec3::new(0.5, 64.5, 0.5), Vec3::new(3.0, 0.0, 0.0));
        for kept in [false, true] {
            for kind in ["arrow", "snowball", "trident"] {
                game.next_entity += 1;
                let id = game.next_entity;
                spare.store(if kept { id } else { 0 }, Ordering::Relaxed);
                heard.lock().unwrap().clear();
                let waiting = game.portals.arrivals.len();
                if kind == "trident" {
                    let mut t = super::super::trident::ThrownTrident::remote(id, from, 0.0, 0.0);
                    t.velocity = velocity;
                    game.tridents.push(t);
                } else {
                    let kind = match kind {
                        "arrow" => ProjectileKind::Arrow {
                            base_damage: 2.0,
                            critical: false,
                            effect: None,
                        },
                        _ => ProjectileKind::Snowball,
                    };
                    let mut p = Projectile::new(kind, from, None);
                    (p.id, p.velocity) = (id, velocity);
                    game.creatures.projectiles.push(p);
                }
                game.tick_tridents();
                game.tick_projectiles_now().unwrap();
                game.find_entity_portals();
                let label = format!("{kind}, kept: {kept}");
                assert_eq!(heard.lock().unwrap().len(), 1, "{label}");
                let left = game.portals.arrivals.len() - waiting;
                assert_eq!(left, usize::from(!kept), "{label}");
                // In the wall: a snowball is gone, the others stick.
                let arrow = game.creatures.projectiles.iter().find(|p| p.id == id);
                let trident = game.tridents.iter().find(|t| t.id == id);
                let stuck = arrow.map(|p| p.stuck).or(trident.map(|t| t.in_ground));
                assert_eq!(
                    stuck,
                    (kept && kind != "snowball").then_some(true),
                    "{label}"
                );
            }
        }
    });
}

#[test]
#[ignore = "daily"]
fn discarded_item_does_not_travel() {
    with_gate_mode(true, |game, _, heard| {
        game.spawn_item(
            horizon_client::items::ItemStack::new("minecraft:stone", 1),
            [0.5, 64.0, 0.5],
            [0.0; 3],
            0,
        );
        let id = game.dropped[0].id;
        game.send_through_portal(id, BlockPos::new(0, 64, 0));
        assert!(game.portals.arrivals.is_empty());
        assert_eq!(heard.lock().unwrap().len(), 1);
        assert!(game.level_entity(id as i32).is_none());
        assert_eq!(game.persist.removals.len(), 1);
        game.native_removals_flush();
        assert!(game.dropped.is_empty());
        assert!(game.persist.removals.is_empty());
        game.native_removals_flush();
        assert!(game.dropped.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn discarded_mob_and_tnt_do_not_travel() {
    with_gate_mode(true, |game, _, heard| {
        let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        game.mobs.push(horizon_client::mobs::Mob::new(
            101,
            kind,
            Vec3::new(0.5, 64.0, 0.5),
            0.0,
        ));
        game.spawn_primed_tnt(BlockPos::new(2, 64, 0), false, None, None);
        let tnt = game.tnts.last().unwrap().id;
        for id in [101, tnt] {
            game.send_through_portal(id, BlockPos::new(0, 64, 0));
            assert!(game.level_entity(id as i32).is_none());
        }
        assert!(game.portals.arrivals.is_empty());
        assert_eq!(heard.lock().unwrap().len(), 2);
    });
}

#[test]
#[ignore = "daily"]
fn refused_mob_passenger_stays_behind() {
    with_gate(|game, spare, heard| {
        let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        for id in [101, 102, 103] {
            let mut mob =
                horizon_client::mobs::Mob::new(id, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
            if id != 101 {
                mob.extra.mount = Some(101);
            }
            game.mobs.push(mob);
        }
        spare.store(102, Ordering::Relaxed);
        game.send_through_portal(101, BlockPos::new(0, 64, 0));
        assert_eq!(game.portals.arrivals.len(), 1);
        assert_eq!(game.mobs.iter().map(|m| m.id).collect::<Vec<_>>(), [102]);
        assert_eq!(game.mobs[0].extra.mount, None);
        assert_eq!(
            heard
                .lock()
                .unwrap()
                .iter()
                .map(|e| e.0)
                .collect::<Vec<_>>(),
            [101, 102, 103]
        );
    });
}

/// A mod hears of each one once, also when a projectile asked in its flight.
#[test]
#[ignore = "daily"]
fn a_ridden_item_or_projectile_travels_without_the_player_a_mod_refuses() {
    use horizon_client::projectiles::{Projectile, ProjectileKind};
    with_gate(|game, spare, heard| {
        let (at, entry) = (Vec3::new(0.5, 64.0, 0.5), BlockPos::new(0, 64, 0));
        for (kind, rider, refused) in [
            ("item", 12, true),
            ("item", 12, false),
            ("snowball", 13, false),
        ] {
            let label = format!("{kind}, refused: {refused}");
            let id = if kind == "item" {
                let stone = horizon_client::items::ItemStack::new("minecraft:stone", 1);
                game.spawn_item(stone, [at.x, at.y, at.z], [0.0; 3], 0);
                game.dropped.iter().last().unwrap().id
            } else {
                game.next_entity += 1;
                let mut ball = Projectile::new(ProjectileKind::Snowball, at, None);
                ball.id = game.next_entity;
                game.creatures.projectiles.push(ball);
                game.next_entity
            };
            (game.lan.as_mut().unwrap().hub).update_guest(rider, |g| g.vehicle = Some(id));
            spare.store(if refused { rider } else { 0 }, Ordering::Relaxed);
            heard.lock().unwrap().clear();
            let waiting = game.portals.arrivals.len();
            if kind == "snowball" {
                let plan = game.entity_plan(entry, at, 0.25, 0.25, false);
                assert!(game.may_leave_by(id, (entry, plan)), "{label}");
            }
            game.leave_through_portal(id, entry);
            game.carry_riders_through_portals();
            let asked: Vec<_> = heard.lock().unwrap().iter().map(|e| e.0).collect();
            assert_eq!(asked, [id, rider], "{label}");
            assert_eq!(game.portals.arrivals.len(), waiting + 1, "{label}");
            assert!(game.level_entity(id as i32).is_none(), "{label}");
            let guest = game.lan.as_ref().unwrap().hub.guest(rider).unwrap();
            assert_eq!(guest.vehicle, None, "{label}");
            assert_eq!(game.on_server_trip(rider), !refused, "{label}");
        }
    });
}

#[test]
#[ignore = "daily"]
fn passenger_callbacks_cannot_revisit_ancestors_or_discarded_siblings() {
    for attack in [1004, 1001, 1002] {
        with_gate(|game, spare, heard| {
            let kind = game.res.mob_types().get("minecraft:camel").unwrap().clone();
            for id in [101, 102, 103] {
                let mut mob = horizon_client::mobs::Mob::new(
                    id,
                    kind.clone(),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                if id != 101 {
                    mob.extra.mount = Some(101);
                }
                game.mobs.push(mob);
            }
            spare.store(attack, Ordering::Relaxed);
            assert!(game.entity_may_travel(101, Dim::Nether, TravelCause::Teleport));
            let ids: Vec<_> = heard.lock().unwrap().iter().map(|e| e.0).collect();
            assert_eq!(
                ids,
                if attack == 1001 {
                    vec![101, 102, 103]
                } else {
                    vec![101, 102]
                }
            );
            assert!(
                !(game.mobs[0].extra.mount == Some(102) && game.mobs[1].extra.mount == Some(101))
            );
        });
    }
}

#[test]
#[ignore = "daily"]
fn mixed_passengers_follow_boarding_not_connection_order() {
    with_gate(|game, _, heard| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:happy_ghast")
            .unwrap()
            .clone();
        for id in [101, 102] {
            let mut mob =
                horizon_client::mobs::Mob::new(id, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
            if id == 102 {
                mob.extra.mount = Some(101);
                mob.extra.vehicle_order = 20;
            }
            game.mobs.push(mob);
        }
        for (conn, order) in [(12, 30), (13, 10)] {
            game.lan.as_mut().unwrap().hub.update_guest(conn, |g| {
                g.vehicle = Some(101);
                g.vehicle_order = order;
            });
        }
        assert!(game.entity_may_travel(101, Dim::Nether, TravelCause::Teleport));
        assert_eq!(
            heard
                .lock()
                .unwrap()
                .iter()
                .map(|e| e.0)
                .collect::<Vec<_>>(),
            [101, 13, 102, 12]
        );
    });
}

#[test]
fn portal_transfer_pending_arrival_does_not_save_transient_tnt_immunity() {
    let arrival = Arrival {
        plan: Plan::end_portal(
            Dim::End,
            Dim::Overworld,
            BlockPos::new(0, 64, 0),
            0.98,
            0.98,
        ),
        tag: Tag::compound([("id", Tag::String("minecraft:tnt".into()))]),
        tnt_used_portal: true,
        retry_ticks: 0,
        transferred: None,
        ticket: Default::default(),
    };
    assert!(
        !arrival_from_tag(&arrival_tag(&arrival))
            .unwrap()
            .tnt_used_portal
    );
}

#[test]
fn end_portals_lead_to_the_end_spawn_and_back_to_the_world_spawn() {
    let spawn = BlockPos::new(-7, 70, 12);
    for from in [Dim::Overworld, Dim::Nether] {
        let plan = Plan::end_portal(from, Dim::Overworld, spawn, 0.9, 1.4);
        assert_eq!(plan.dim, Dim::End);
        assert_eq!(plan.approximate, BlockPos::new(100, 50, 0));
        assert!(plan.end);
        assert!(plan.end_entry);
    }
    let plan = Plan::end_portal(Dim::End, Dim::Overworld, spawn, 0.25, 0.25);
    assert_eq!(plan.dim, Dim::Overworld);
    assert_eq!(plan.approximate, spawn);
    assert!(!plan.end_entry);
    // Out of the End the destination is the shared spawn's own level.
    let plan = Plan::end_portal(Dim::End, Dim::Nether, spawn, 0.25, 0.25);
    assert_eq!(plan.dim, Dim::Nether);
    assert_eq!(plan.approximate, spawn);
    assert!(!plan.end_entry);
    // A shared spawn in the End is still a departure: the destination
    // is that spawn in the End, but entry-only platform/rotation
    // handling must not apply to it.
    let plan = Plan::end_portal(Dim::End, Dim::End, spawn, 0.25, 0.25);
    assert_eq!(plan.dim, Dim::End);
    assert_eq!(plan.approximate, spawn);
    assert!(plan.end);
    assert!(!plan.end_entry);
}

/// `entity_plan` reads the shared spawn's configured level itself:
/// a Nether (or End) shared spawn must reach the plan, and the default
/// (no configured level) stays the Overworld.
#[test]
#[ignore = "daily"]
fn an_end_portal_plan_reads_the_shared_spawns_dimension() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.build_registries();
        let entry = BlockPos::new(0, 64, 0);
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        let portal = game
            .pack
            .assets
            .registry
            .default_state("minecraft:end_portal")
            .unwrap();
        game.world.set(entry.x, entry.y, entry.z, portal).unwrap();
        game.dim = Dim::End;
        game.level.world_spawn = Some([-7, 70, 12]);
        let at = Vec3::new(0.5, 64.5, 0.5);
        for (configured, dim, entry_plan) in [
            (Some("minecraft:the_nether"), Dim::Nether, false),
            (Some("minecraft:the_end"), Dim::End, false),
            (None, Dim::Overworld, false),
        ] {
            game.level.world_spawn_dimension = configured.map(str::to_owned);
            let plan = game.entity_plan(entry, at, 0.25, 0.25, false);
            assert_eq!(plan.dim, dim, "configured spawn {configured:?}");
            assert_eq!(plan.approximate, BlockPos::new(-7, 70, 12));
            assert!(plan.end);
            assert_eq!(plan.end_entry, entry_plan);
        }
        // From outside the End the destination is its spawn, as an entry.
        game.dim = Dim::Overworld;
        let plan = game.entity_plan(entry, at, 0.25, 0.25, false);
        assert_eq!(plan.dim, Dim::End);
        assert_eq!(plan.approximate, BlockPos::new(100, 50, 0));
        assert!(plan.end_entry);
    });
}

#[test]
fn the_end_portal_shape_takes_falling_items_and_standing_mobs() {
    let portal = BlockPos::new(0, 100, 3);
    let at = |y| Vec3::new(0.5, y, 3.5);
    let box_at = |pos: Vec3, width: f32, height: f32| {
        let half = f64::from(width) / 2.0;
        Aabb::new(
            Vec3::new(pos.x - half, pos.y, pos.z - half),
            Vec3::new(pos.x + half, pos.y + f64::from(height), pos.z + half),
        )
    };
    // A dropped item falling through the slab, or in it.
    assert!(touches_end_portal_box(
        at(100.6),
        at(100.56),
        box_at(at(100.6), 0.25, 0.25),
        portal
    ));
    // One tick's fall across the whole slab, in it at neither end.
    assert!(touches_end_portal_box(
        at(101.0),
        at(99.9),
        box_at(at(101.0), 0.25, 0.25),
        portal
    ));
    // Resting below the slab (on the floor) or above it.
    assert!(!touches_end_portal_box(
        at(100.0),
        at(100.0),
        box_at(at(100.0), 0.25, 0.25),
        portal
    ));
    assert!(!touches_end_portal_box(
        at(100.8),
        at(100.8),
        box_at(at(100.8), 0.25, 0.25),
        portal
    ));
    // A cow standing in the portal block.
    assert!(touches_end_portal_box(
        at(100.0),
        at(100.0),
        box_at(at(100.0), 0.9, 1.4),
        portal
    ));
    // Beside it.
    let beside = Vec3::new(2.0, 100.0, 3.5);
    assert!(!touches_end_portal_box(
        beside,
        beside,
        box_at(beside, 0.9, 1.4),
        portal
    ));
}

#[test]
fn end_portals_turn_entities_like_their_teleport_transition() {
    // Into the End: facing west, pitch kept.
    assert_eq!(
        end_portal_rotation(true, [-30.0, 20.0], [45.0, 10.0]),
        [90.0, 20.0]
    );
    // Out of it: turned by the world spawn's yaw and pitch, pitch clamped.
    assert_eq!(
        end_portal_rotation(false, [-30.0, 20.0], [45.0, 10.0]),
        [15.0, 30.0]
    );
    assert_eq!(
        end_portal_rotation(false, [0.0, 80.0], [0.0, 30.0]),
        [0.0, 90.0]
    );
}

#[test]
fn legacy_arrivals_keep_explicit_positive_counters_without_type_migration() {
    for old in [None, Some(0), Some(-1), Some(5)] {
        let mut tag = Tag::compound([("id", Tag::String("minecraft:oak_boat".into()))]);
        if let (Some(old), Tag::Compound(fields)) = (old, &mut tag) {
            fields.insert("PortalCooldown".into(), Tag::Int(old));
        }
        preserve_arrival_cooldown(&mut tag);
        let arrival = Arrival {
            transferred: None,
            plan: Plan::end_portal(
                Dim::Overworld,
                Dim::Overworld,
                BlockPos::new(0, 64, 0),
                1.375,
                0.5625,
            ),
            tag,
            tnt_used_portal: false,
            retry_ticks: 0,
            ticket: Default::default(),
        };
        let restored = arrival_from_tag(&arrival_tag(&arrival)).unwrap();
        let expected = old.filter(|n| *n > 0).unwrap_or(ENTITY_DELAY);
        assert_eq!(
            restored.tag.get("PortalCooldown"),
            Some(&Tag::Int(expected))
        );
    }
}

#[test]
fn waiting_arrivals_keep_their_end_destination_when_saved() {
    let tag = Tag::compound([("id", Tag::String("minecraft:cow".into()))]);
    for (from, dim) in [(Dim::Overworld, Dim::End), (Dim::End, Dim::Overworld)] {
        let arrival = Arrival {
            tnt_used_portal: false,
            retry_ticks: 0,
            transferred: None,
            ticket: Default::default(),
            plan: Plan::end_portal(from, Dim::Overworld, BlockPos::new(3, 64, -5), 0.9, 1.4),
            tag: tag.clone(),
        };
        let back = arrival_from_tag(&arrival_tag(&arrival)).unwrap();
        assert_eq!(back.plan.dim, dim);
        assert_eq!(back.plan.approximate, arrival.plan.approximate);
        assert!(back.plan.end);
        assert_eq!(back.tag, tag);
    }
    // A departure back into the End (shared spawn there) keeps its
    // non-entry destination when saved.
    let arrival = Arrival {
        tnt_used_portal: false,
        retry_ticks: 0,
        transferred: None,
        ticket: Default::default(),
        plan: Plan::end_portal(Dim::End, Dim::End, BlockPos::new(3, 64, -5), 0.9, 1.4),
        tag: tag.clone(),
    };
    let back = arrival_from_tag(&arrival_tag(&arrival)).unwrap();
    assert_eq!(back.plan.dim, Dim::End);
    assert_eq!(back.plan.approximate, arrival.plan.approximate);
    assert!(back.plan.end);
    assert!(!back.plan.end_entry);
    // Arrivals saved before End portals were Nether portal plans.
    let mut old = arrival_tag(&Arrival {
        tnt_used_portal: false,
        retry_ticks: 0,
        transferred: None,
        ticket: Default::default(),
        plan: Plan::end_portal(
            Dim::End,
            Dim::Overworld,
            BlockPos::new(0, 64, 0),
            0.25,
            0.25,
        ),
        tag,
    });
    if let Tag::Compound(c) = &mut old {
        c.remove(&"end".into());
        c.remove(&"end_entry".into());
    }
    assert!(!arrival_from_tag(&old).unwrap().plan.end);
    // An End entry saved before `end_entry` existed defaults back to
    // entry handling at the End's spawn point.
    let mut old_entry = arrival_tag(&Arrival {
        tnt_used_portal: false,
        retry_ticks: 0,
        transferred: None,
        ticket: Default::default(),
        plan: Plan::end_portal(
            Dim::Overworld,
            Dim::Overworld,
            BlockPos::new(0, 64, 0),
            0.25,
            0.25,
        ),
        tag: Tag::compound([("id", Tag::String("minecraft:cow".into()))]),
    });
    if let Tag::Compound(c) = &mut old_entry {
        c.remove(&"end_entry".into());
    }
    let restored = arrival_from_tag(&old_entry).unwrap();
    assert!(restored.plan.end);
    assert!(restored.plan.end_entry);
}

/// `FallingBlockEntity.forceTickAfterTeleportToDuplicate` gated by `[exploits]
/// disable_gravity_block_duplication`: when `true`, falling sand that enters an End portal
/// transfers to the End once and neither drops as an item nor places a block in the source
/// dimension.
#[test]
#[ignore = "daily"]
fn end_portal_falling_block_respects_disable_gravity_block_duplication() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    game.world
        .chunks
        .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
        .unwrap();
    let registry = &game.pack.assets.registry;
    let air = registry.default_state("minecraft:air").unwrap();
    let stone = registry.default_state("minecraft:stone").unwrap();
    let sand = registry.default_state("minecraft:sand").unwrap();
    let end_portal = registry.default_state("minecraft:end_portal").unwrap();

    let drop_sand = |game: &mut Game<'_>, y, start_y, velocity_y| {
        game.portals.level.sections = Default::default();
        game.portals.arrivals.clear();
        game.dropped.clear();
        game.falling.clear();
        let at = Vec3::new(0.5, y, 0.5);
        game.falling.push(Box::new(crate::game::FallingBlock {
            random: crate::game::FallingBlock::initial_random().0,
            on_ground: false,
            attachment_lifetime: Default::default(),
            rotation: [0.0; 2],
            join: Default::default(),
            id: 0,
            state: sand,
            start_pos: BlockPos::new(0, start_y, 0),
            position: at,
            previous: at,
            velocity: Vec3::new(0.0, velocity_y, 0.0),
            age: 0,
            no_gravity: false,
            portal: Default::default(),
            drop_item: true,
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            touched_water: false,
            damage: Default::default(),
            saved: None,
            support: Default::default(),
            size_answer: None,
        }));
        game.tick_one_falling(0, &[]).unwrap();
        assert!(game.falling.is_empty());
        assert_eq!(game.portals.arrivals.len(), 1);
        assert_eq!(game.portals.arrivals[0].plan.dim, Dim::End);
    };

    for disable_dupe in [false, true] {
        game.exploits.disable_gravity_block_duplication = disable_dupe;

        // Case 1: sand hits stone directly under an end_portal block (cannot place into
        // end_portal, so vanilla drops a sand item in Overworld AND sends one to the End).
        game.world.set(0, 60, 0, stone).unwrap();
        game.world.set(0, 61, 0, end_portal).unwrap();
        game.world.set(0, 62, 0, air).unwrap();
        drop_sand(&mut game, 61.6, 62, -0.7);
        if !disable_dupe {
            assert_eq!(
                game.dropped.len(),
                1,
                "vanilla End-portal gravity-block drop duplication stays intact when false"
            );
        } else {
            assert!(
                game.dropped.is_empty(),
                "no duplicate item should drop in source dimension when disable_gravity_block_duplication = true"
            );
        }

        // Case 2: sand sweeps through end_portal at y=62 and lands in air at y=61 on stone
        // at y=60 (vanilla places a sand block in Overworld AND sends one to the End).
        game.world.set(0, 60, 0, stone).unwrap();
        game.world.set(0, 61, 0, air).unwrap();
        game.world.set(0, 62, 0, end_portal).unwrap();
        drop_sand(&mut game, 62.6, 63, -1.7);
        if !disable_dupe {
            assert_eq!(
                game.world.block(0, 61, 0),
                sand,
                "vanilla End-portal gravity-block placement duplication stays intact when false"
            );
        } else {
            assert_eq!(
                game.world.block(0, 61, 0),
                air,
                "no duplicate block should place in source dimension when disable_gravity_block_duplication = true"
            );
            assert!(game.dropped.is_empty());
        }
    }
}

/// `Entity.adjustSpawnLocation`: out of the End an entity lands on the spawn column's
/// MOTION_BLOCKING_NO_LEAVES top, which counts chests, slabs and hoppers but no leaves.
#[test]
#[ignore = "daily"]
fn an_entity_leaving_the_end_lands_on_top_of_the_block_at_spawn() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        let chunk = horizon_client::chunk::Chunk::empty(0, 0);
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        for (x, top, height) in [
            (1, "minecraft:chest", 65),
            (2, "minecraft:hopper", 65),
            (3, "minecraft:smooth_stone_slab", 65),
            (4, "minecraft:water", 65),
            (5, "minecraft:oak_leaves", 64),
            (6, "minecraft:cobweb", 64),
        ] {
            for (y, name) in [(63, "minecraft:stone"), (64, top)] {
                let state = game.pack.assets.registry.default_state(name).unwrap();
                game.world.set(x, y, 8, state).unwrap();
            }
            let spawn = BlockPos::new(x, 64, 8);
            let plan = Plan::end_portal(Dim::End, Dim::Overworld, spawn, 0.25, 0.25);
            let at = game.end_portal_exit(&plan);
            let wanted = Vec3::new(f64::from(x) + 0.5, f64::from(height), 8.5);
            assert_eq!(at, wanted, "{top}");
        }
    });
}
