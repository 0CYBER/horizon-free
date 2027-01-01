use super::*;
use horizon_client::mobs::Mob;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

struct DiscardVehicleOnDismount(Arc<AtomicUsize>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for DiscardVehicleOnDismount {
    fn entity_mount(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        assert!(!event.mounting);
        assert_eq!(event.entity, 72);
        self.0.fetch_add(1, Ordering::Relaxed);
        // The nested notification sees the root already logically removed.
        // Do not recurse deliberately or hold a lock across a host call.
        if let Some(vehicle) = host.entity(event.vehicle) {
            assert!(vehicle.discard(host));
        }
        mod_api::Flow::Cancel
    }
}
fn discard_during_dismount(cart: bool) {
    let count = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "discard_vehicle_on_dismount",
        Box::new(DiscardVehicleOnDismount(count.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let at = Vec3::new(10.0, 200.0, 20.0);
            if cart {
                game.carts.push(super::super::minecarts::Minecart::new(
                    71,
                    super::super::minecarts::CartKind::Rideable,
                    at,
                ));
            } else {
                game.boats
                    .push(super::super::boats::Boat::new(71, "oak".into(), at, 0.0));
            }
            let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mut rider = Mob::new(72, kind.clone(), Vec3::new(2.0, 190.0, 3.0), 0.0);
            rider.extra.mount = Some(71);
            game.mobs.push(rider);
            let mut child = Mob::new(73, kind, Vec3::ZERO, 0.0);
            child.extra.mount = Some(72);
            child.age = 19;
            game.persist
                .off_level
                .insert(73, super::super::persist::OffLevel::Mob(child));
            let rider = game.entity(72).unwrap();
            game.entity_stop_riding(rider);
            assert_eq!(
                count.load(Ordering::Relaxed),
                1,
                "nested removal must not dispatch the same in-flight dismount twice"
            );
            assert_eq!(game.mob_object(72).unwrap().extra.mount, Some(71));
            assert_eq!(
                game.mob_object(72).unwrap().position,
                Vec3::new(2.0, 190.0, 3.0)
            );
            let child = game.mob_object(73).unwrap();
            assert_eq!(child.extra.mount, Some(72));
            assert_eq!(child.position, Vec3::ZERO);
            assert_eq!(child.age, 19);
            assert!(game.entity(73).is_none());
            game.native_removals_flush();
            assert_eq!(
                count.load(Ordering::Relaxed),
                1,
                "deferred sweep must not notify again"
            );
            assert!(game.entity(71).is_none());
            assert_eq!(game.mob_object(72).unwrap().extra.mount, Some(71));
            assert!(game.persist.removed_vehicles.contains_key(&71));
        });
    });
}
#[test]
#[ignore = "daily"]
fn nested_vehicle_discard_notifies_a_boat_dismount_once() {
    discard_during_dismount(false);
}
#[test]
#[ignore = "daily"]
fn nested_vehicle_discard_notifies_a_cart_dismount_once() {
    discard_during_dismount(true);
}
fn with_vehicle_tree(cart: bool, rejected: bool, test: impl FnOnce(&mut Game<'_>)) {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.options.game_dir = Some(
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
                .join(format!("guard-{:?}", std::thread::current().id())),
        );
        game.world_root = game.options.game_dir.as_ref().unwrap().join("world");
        let at = Vec3::new(10.0, 200.0, 20.0);
        if cart {
            game.carts.push(super::super::minecarts::Minecart::new(
                71,
                super::super::minecarts::CartKind::Rideable,
                at,
            ));
        } else {
            game.boats
                .push(super::super::boats::Boat::new(71, "oak".into(), at, 0.0));
        }
        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        let mut rider = Mob::new(72, kind.clone(), Vec3::new(2.0, 190.0, 3.0), 0.0);
        rider.extra.mount = Some(71);
        if rejected {
            game.persist
                .off_level
                .insert(72, super::super::persist::OffLevel::Mob(rider));
        } else {
            game.mobs.push(rider);
        }
        let mut child = Mob::new(73, kind, Vec3::ZERO, 0.0);
        child.extra.mount = Some(72);
        child.age = 19;
        game.mobs.push(child);
        // These manually installed owners bypass the normal allocator.
        // Destruction drops must not reuse the removed vehicle's ID.
        game.next_entity = game.next_entity.max(73);
        test(game);
    });
}
struct CancelUntilAllowed {
    cancel: Arc<AtomicBool>,
    calls: Arc<AtomicUsize>,
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for CancelUntilAllowed {
    fn entity_mount(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        if !event.mounting && event.entity == 72 {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.cancel.load(Ordering::Relaxed) {
                return mod_api::Flow::Cancel;
            }
        }
        mod_api::Flow::Continue
    }
}

struct CancelPassengerTick(Arc<AtomicBool>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for CancelPassengerTick {
    fn entity_tick_listened(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityTickListenedEvent,
    ) {
        event.listened = true;
    }
    fn entity_tick_pre(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityTickPreEvent<'_>,
    ) -> mod_api::Flow {
        if event.entity == 72 && self.0.load(Ordering::Relaxed) {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }
}

#[test]
#[ignore = "daily"]
fn removed_vehicle_resident_retry_requires_an_eligible_uncanceled_entity_tick() {
    for cart in [false, true] {
        let cancel_mount = Arc::new(AtomicBool::new(true));
        let cancel_tick = Arc::new(AtomicBool::new(true));
        let calls = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![
            mod_api::ModEntry::new(
                "cancel_mount",
                Box::new(CancelUntilAllowed {
                    cancel: cancel_mount.clone(),
                    calls: calls.clone(),
                }),
            ),
            mod_api::ModEntry::new(
                "cancel_tick",
                Box::new(CancelPassengerTick(cancel_tick.clone())),
            ),
        ]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_vehicle_tree(cart, false, |game| {
                game.settings.simulation_distance = 4;
                game.settings.render_distance = 12;
                game.player = Some(
                    horizon_client::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(8.5, 200.0, 8.5),
                    )
                    .unwrap(),
                );
                super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                    game,
                    horizon_core::position::ChunkPos::new(0, 0),
                );
                game.world
                    .chunks
                    .insert((8, 0), Arc::new(horizon_client::chunk::Chunk::empty(8, 0)));
                game.update_chunk_tickets();
                assert!(game.entity_ticking_area()(2, 3));
                assert!(!game.entity_ticking_area()(136, 3));
                if cart {
                    game.hurt_cart(
                        0,
                        5.0,
                        false,
                        false,
                        crate::game::minecarts::CartHit::default(),
                    );
                } else {
                    assert!(game.hurt_boat(0, 5.0, false));
                }
                assert_eq!(calls.load(Ordering::Relaxed), 1);
                cancel_mount.store(false, Ordering::Relaxed);
                game.mob_object_mut(72).unwrap().position = Vec3::new(136.0, 190.0, 3.0);
                game.tick_creature_entities().unwrap();
                assert_eq!(
                    calls.load(Ordering::Relaxed),
                    1,
                    "non-ticking resident must not retry"
                );
                assert_eq!(game.mob_object(72).unwrap().extra.mount, Some(71));
                game.mob_object_mut(72).unwrap().position = Vec3::new(2.0, 190.0, 3.0);
                game.tick_creature_entities().unwrap();
                assert_eq!(
                    calls.load(Ordering::Relaxed),
                    1,
                    "canceled Pre must suppress retry"
                );
                assert_eq!(game.mob_object(72).unwrap().extra.mount, Some(71));
                assert!(game.persist.removed_vehicles.contains_key(&71));
                cancel_tick.store(false, Ordering::Relaxed);
                game.tick_creature_entities().unwrap();
                assert_eq!(calls.load(Ordering::Relaxed), 2);
                assert_eq!(game.mob_object(72).unwrap().extra.mount, None);
                assert!(!game.persist.removed_vehicles.contains_key(&71));
                game.tick_creature_entities().unwrap();
                assert_eq!(
                    calls.load(Ordering::Relaxed),
                    2,
                    "completed dismount must not replay"
                );
            });
        });
    }
}

struct CancelPlayerDismount {
    cancel: Arc<AtomicBool>,
    calls: Arc<AtomicUsize>,
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for CancelPlayerDismount {
    fn entity_mount(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        if !event.mounting && event.vehicle == 71 {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.cancel.load(Ordering::Relaxed) {
                return mod_api::Flow::Cancel;
            }
        }
        mod_api::Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn removed_vehicle_is_owned_by_canceled_player_until_player_leaves() {
    for cart in [false, true] {
        let cancel = Arc::new(AtomicBool::new(true));
        let calls = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "cancel_player_dismount",
            Box::new(CancelPlayerDismount {
                cancel: cancel.clone(),
                calls: calls.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_vehicle_tree(cart, false, |game| {
                game.mobs.clear();
                game.player = Some(
                    horizon_client::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(2.0, 190.0, 3.0),
                    )
                    .unwrap(),
                );
                super::super::native_entity_refs::tests::bind_local_player(game, 70, 70);
                game.riding = Some(71);
                let vehicle = game.entity(71).unwrap();
                if cart {
                    game.hurt_cart(
                        0,
                        5.0,
                        false,
                        false,
                        crate::game::minecarts::CartHit::default(),
                    );
                } else {
                    assert!(game.hurt_boat(0, 5.0, false));
                }
                assert_eq!(calls.load(Ordering::Relaxed), 1);
                assert_eq!(game.riding, Some(71));
                assert!(game.persist.removed_vehicles.contains_key(&71));
                assert!(game.native_entity_target(vehicle).is_none());
                assert!(game.entity_passengers(vehicle).is_none());
                game.stop_riding();
                assert_eq!(calls.load(Ordering::Relaxed), 2);
                assert_eq!(game.riding, Some(71));
                assert!(game.persist.removed_vehicles.contains_key(&71));
                cancel.store(false, Ordering::Relaxed);
                game.stop_riding();
                assert_eq!(calls.load(Ordering::Relaxed), 3);
                assert_eq!(game.riding, None);
                assert!(!game.persist.removed_vehicles.contains_key(&71));
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn guest_vehicle_tick_retries_canceled_removed_vehicle_without_losing_edge() {
    for cart in [false, true] {
        let cancel = Arc::new(AtomicBool::new(true));
        let calls = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "cancel_guest_dismount",
            Box::new(CancelPlayerDismount {
                cancel: cancel.clone(),
                calls: calls.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_vehicle_tree(cart, false, |game| {
                game.mobs.clear();
                super::super::native_player_death::tests::add_guest(game);
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update(0, |guest| guest.vehicle = Some(71));
                if cart {
                    game.hurt_cart(
                        0,
                        5.0,
                        false,
                        false,
                        crate::game::minecarts::CartHit::default(),
                    );
                } else {
                    assert!(game.hurt_boat(0, 5.0, false));
                }
                assert_eq!(calls.load(Ordering::Relaxed), 1);
                game.guest_vehicle_tick(1);
                assert_eq!(calls.load(Ordering::Relaxed), 2);
                assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].vehicle, Some(71));
                assert!(game.persist.removed_vehicles.contains_key(&71));
                cancel.store(false, Ordering::Relaxed);
                game.guest_vehicle_tick(1);
                assert_eq!(calls.load(Ordering::Relaxed), 3);
                assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].vehicle, None);
                assert!(!game.persist.removed_vehicles.contains_key(&71));
            });
        });
    }
}

struct RepositionCanceledPassenger(Arc<AtomicUsize>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for RepositionCanceledPassenger {
    fn entity_mount(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        if !event.mounting
            && event.entity == 72
            && event.vehicle == 71
            && self.0.fetch_add(1, Ordering::Relaxed) == 0
        {
            assert!(
                host.commands()
                    .run_command("tp 000000a0-0000-0000-0000-000000000048 30.5 180 40.5")
            );
            return mod_api::Flow::Cancel;
        }
        mod_api::Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn canceled_dismount_keeps_callback_reposition_for_later_removed_vehicle_dismount() {
    for cart in [false, true] {
        let calls = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "reposition_passenger",
            Box::new(RepositionCanceledPassenger(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_vehicle_tree(cart, false, |game| {
                super::super::native_player_death::tests::add_guest(game);
                game.build_registries();
                game.set_allow_commands(true);
                game.persist.uuids.insert(72, [160, 0, 0, 72]);
                if cart {
                    game.hurt_cart(
                        0,
                        5.0,
                        false,
                        false,
                        crate::game::minecarts::CartHit::default(),
                    );
                } else {
                    assert!(game.hurt_boat(0, 5.0, false));
                }
                assert_eq!(calls.load(Ordering::Relaxed), 1);
                assert_eq!(game.mob_object(72).unwrap().extra.mount, Some(71));
                assert_eq!(
                    game.mob_object(72).unwrap().position,
                    Vec3::new(30.5, 180.0, 40.5)
                );
                game.dismount_mob(72);
                assert_eq!(calls.load(Ordering::Relaxed), 2);
                assert_eq!(game.mob_object(72).unwrap().extra.mount, None);
                assert_eq!(
                    game.mob_object(72).unwrap().position,
                    Vec3::new(30.5, 200.0, 40.5)
                );
                assert!(!game.persist.removed_vehicles.contains_key(&71));
            });
        });
    }
}

static VEHICLE_VALUE: mod_api::AttachmentType<i32> = mod_api::AttachmentType {
    namespace: "vehicle_boundary",
    name: "value",
    default: || 0,
    codec: None,
    copy_on_death: false,
    sync: false,
};

fn bind_vehicle_test_attachment(game: &mut Game<'_>, cart: bool) {
    VEHICLE_VALUE
        .set(game, mod_api::Holder::Entity(71), 37)
        .unwrap();
    let entity = game.entity(71).unwrap();
    let index = game.attachment_indexes[&game.dim].clone();
    let holder = mod_api::AttachmentHolder::Entity(entity);
    let values = game.entity_attachments.get_mut(&71).unwrap();
    if cart {
        game.carts.update(0, |owner| {
            owner.attachment_lifetime.bind(values, &index, holder)
        });
    } else {
        game.boats.update(0, |owner| {
            owner.attachment_lifetime.bind(values, &index, holder)
        });
    }
}

fn assert_vehicle_queries_hidden(host: &mut dyn mod_api::ServerHost, kind: &str) {
    assert!(host.entity(71).is_none());
    assert!(
        host.entity(73).is_some(),
        "removal must not hide unrelated live handles"
    );
    let level = host.level("minecraft:overworld").unwrap();
    for entities in [
        level
            .all_entities(host)
            .expect("the level remains queryable"),
        level
            .entities_in(host, [-1000.0; 3], [1000.0; 3])
            .expect("spatial queries remain available"),
    ] {
        assert!(!entities.iter().any(|entity| entity.id() == 71));
        assert!(entities.iter().any(|entity| entity.id() == 73));
    }
    assert!(
        !host
            .commands()
            .run_command(&format!("execute if entity @e[type=minecraft:{kind}]"))
    );
    assert!(
        !host
            .commands()
            .run_command("execute if entity 000000a0-0000-0000-0000-000000000047")
    );
    assert_eq!(
        host.attachment_query("vehicle_boundary", "value")
            .query(&VEHICLE_VALUE)
            .unwrap()
            .iter()
            .count(),
        0
    );
}

struct RemovalBoundaryObserver {
    kind: &'static str,
    cancel: Arc<AtomicBool>,
    mounts: Arc<AtomicUsize>,
    leaves: Arc<AtomicUsize>,
    destroys: Arc<AtomicUsize>,
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for RemovalBoundaryObserver {
    fn entity_mount(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        if !event.mounting && event.entity == 72 {
            self.mounts.fetch_add(1, Ordering::Relaxed);
            assert_vehicle_queries_hidden(host, self.kind);
            // A stale vehicle must not become a new parent while removal
            // is notifying the old canceled edge.
            let level = host.level("minecraft:overworld").unwrap();
            let removed = mod_api::EntityRef::new(level.epoch(), 71);
            assert!(removed.position(host).is_none());
            assert!(!host.entity(73).unwrap().start_riding(host, removed, true));
            if self.cancel.load(Ordering::Relaxed) {
                return mod_api::Flow::Cancel;
            }
        }
        mod_api::Flow::Continue
    }
    fn entity_leave_level(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityLeaveLevelEvent<'_>,
    ) {
        if event.entity == 71 {
            self.leaves.fetch_add(1, Ordering::Relaxed);
            assert_vehicle_queries_hidden(host, self.kind);
        }
    }
    fn vehicle_destroy(
        &self,
        _: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::VehicleDestroyEvent<'_>,
    ) {
        self.destroys.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
#[ignore = "daily"]
fn every_vehicle_removal_boundary_hides_queries_and_retires_once() {
    // Damage, burning TNT, command kill, and deferred native removal
    // share the same visibility/retention contract for both vehicle lists.
    for mode in 0..9 {
        let cart = matches!(mode, 1 | 2 | 4 | 6 | 8);
        let kind = if mode == 2 {
            "tnt_minecart"
        } else if cart {
            "minecart"
        } else {
            "oak_boat"
        };
        let cancel = Arc::new(AtomicBool::new(true));
        let mounts = Arc::new(AtomicUsize::new(0));
        let leaves = Arc::new(AtomicUsize::new(0));
        let destroys = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "removal_boundary",
            Box::new(RemovalBoundaryObserver {
                kind,
                cancel: cancel.clone(),
                mounts: mounts.clone(),
                leaves: leaves.clone(),
                destroys: destroys.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_vehicle_tree(cart, true, |game| {
                super::super::native_player_death::tests::add_guest(game);
                game.native_level_opened(super::super::Dim::Overworld);
                game.build_registries();
                game.set_allow_commands(true);
                if mode == 2 {
                    game.carts
                        .update(0, |cart| cart.kind = super::super::minecarts::CartKind::Tnt);
                }
                bind_vehicle_test_attachment(game, cart);
                let vehicle = game.entity(71).unwrap();
                let uuid = [160, 0, 0, 71];
                let holder = horizon_client::save::uuid_text(uuid);
                game.persist.uuids.insert(71, uuid);
                game.score.board.set(&holder, "boundary", 7);
                assert!(game.native_joins_flush(false, 0));
                match mode {
                    0 => {
                        assert!(game.hurt_boat(0, 5.0, false));
                    }
                    1 => game.hurt_cart(
                        0,
                        5.0,
                        false,
                        false,
                        crate::game::minecarts::CartHit::default(),
                    ),
                    2 => {
                        game.arrow_hits_cart(0, 1.0, Vec3::ZERO, true, false, None, None, 951);
                    }
                    3 | 4 => {
                        assert!(game.run_command(&format!("kill @e[type=minecraft:{kind}]")));
                    }
                    5 | 6 => {
                        assert!(vehicle.discard(game));
                    }
                    _ => {
                        assert!(game.entity_remove(vehicle, mod_api::RemovalReason::Killed));
                    }
                }
                assert_vehicle_queries_hidden(game, kind);
                assert!(game.entity_position(vehicle).is_none());
                assert!(game.entity_passengers(vehicle).is_none());
                assert!(game.vehicle_by_uuid(uuid).is_none());
                if !cart {
                    assert!(game.boat_by_uuid(uuid).is_none());
                }
                assert!(!vehicle.discard(game));
                assert!(game.score.board.score(&holder, "boundary").is_none());
                game.score.board.set(&holder, "boundary", 11);
                for _ in 0..3 {
                    game.native_removals_flush();
                    game.native_leaves_flush();
                    assert_vehicle_queries_hidden(game, kind);
                    assert_eq!(mounts.load(Ordering::Relaxed), 1);
                    assert_eq!(leaves.load(Ordering::Relaxed), 1);
                    assert_eq!(destroys.load(Ordering::Relaxed), usize::from(mode < 2));
                    assert!(game.persist.removed_vehicles.contains_key(&71));
                    assert_eq!(game.mob_object(72).unwrap().extra.mount, Some(71));
                    assert!(game.persist.mount_notifications.is_empty());
                    game.prune_entity_memory();
                    assert_eq!(
                        game.score
                            .board
                            .score(&holder, "boundary")
                            .map(|score| score.value),
                        Some(11)
                    );
                }
                assert_eq!(
                    game.score
                        .board
                        .score(&holder, "boundary")
                        .map(|score| score.value),
                    Some(11)
                );
                game.score_destroyed_entities();
                assert_eq!(
                    game.score
                        .board
                        .score(&holder, "boundary")
                        .map(|score| score.value),
                    Some(11)
                );
                cancel.store(false, Ordering::Relaxed);
                game.dismount_mob(72);
                assert_eq!(mounts.load(Ordering::Relaxed), 2);
                assert_eq!(game.mob_object(72).unwrap().extra.mount, None);
                assert!(!game.persist.removed_vehicles.contains_key(&71));
                assert!(!game.persist.uuids.contains_key(&71));
                assert!(!game.entity_attachments.contains_key(&71));
                game.native_removals_flush();
                game.dismount_mob(72);
                assert_vehicle_queries_hidden(game, kind);
                assert_eq!(mounts.load(Ordering::Relaxed), 2);
                assert_eq!(leaves.load(Ordering::Relaxed), 1);
                assert_eq!(destroys.load(Ordering::Relaxed), usize::from(mode < 2));
                assert_eq!(
                    game.score
                        .board
                        .score(&holder, "boundary")
                        .map(|score| score.value),
                    Some(11)
                );
            });
        });
    }
}

struct ObserveSpillItem(Arc<AtomicUsize>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for ObserveSpillItem {
    fn entity_join_level(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityJoinLevelEvent<'_>,
    ) -> mod_api::Flow {
        assert_ne!(
            event.entity, 71,
            "a removed vehicle must not join during its sweep"
        );
        if event.kind == "minecraft:item" {
            assert!(
                host.entity(71).is_none(),
                "spill callbacks cannot resolve the removed owner"
            );
            self.0.fetch_add(1, Ordering::Relaxed);
        }
        mod_api::Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn retained_destroyed_vehicle_spills_contents_exactly_once() {
    for cart in [false, true] {
        for mode in 0..3 {
            let cancel = Arc::new(AtomicBool::new(true));
            let calls = Arc::new(AtomicUsize::new(0));
            let item_joins = Arc::new(AtomicUsize::new(0));
            let mods: mod_api::Mods = vec![
                mod_api::ModEntry::new(
                    "cancel_spilling_vehicle",
                    Box::new(CancelUntilAllowed {
                        cancel: cancel.clone(),
                        calls: calls.clone(),
                    }),
                ),
                mod_api::ModEntry::new(
                    "observe_spill",
                    Box::new(ObserveSpillItem(item_joins.clone())),
                ),
            ]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_vehicle_tree(cart, true, |game| {
                    game.next_entity = game.next_entity.max(100);
                    let items = vec![Some(horizon_client::items::ItemStack::new(
                        "minecraft:diamond",
                        5,
                    ))];
                    if cart {
                        game.carts.update(0, |vehicle| {
                            vehicle.kind = super::super::minecarts::CartKind::Chest;
                            vehicle.items = items;
                        });
                    } else {
                        game.boats.update(0, |vehicle| {
                            vehicle.chest = true;
                            vehicle.items = items;
                        });
                    }
                    match mode {
                        0 if cart => game.hurt_cart(
                            0,
                            5.0,
                            false,
                            false,
                            crate::game::minecarts::CartHit::default(),
                        ),
                        0 => {
                            assert!(game.hurt_boat(0, 5.0, false));
                        }
                        1 => game.kill_target_in_level(if cart {
                            super::super::commands::Target::Cart(71)
                        } else {
                            super::super::commands::Target::Boat(71)
                        }),
                        _ => {
                            assert!(game.entity(71).unwrap().discard(game));
                        }
                    }
                    game.native_removals_flush();
                    let diamonds = |game: &Game<'_>| -> u32 {
                        game.dropped
                            .iter()
                            .filter(|item| item.stack.item.as_ref() == "minecraft:diamond")
                            .map(|item| item.stack.count)
                            .sum()
                    };
                    assert_eq!(diamonds(game), 5);
                    assert!(item_joins.load(Ordering::Relaxed) > 0);
                    assert_eq!(calls.load(Ordering::Relaxed), 1);
                    assert!(game.persist.removed_vehicles.contains_key(&71));
                    for _ in 0..2 {
                        game.native_removals_flush();
                        game.prune_entity_memory();
                        assert_eq!(diamonds(game), 5);
                    }
                    cancel.store(false, Ordering::Relaxed);
                    game.dismount_mob(72);
                    assert!(!game.persist.removed_vehicles.contains_key(&71));
                    game.native_removals_flush();
                    assert_eq!(diamonds(game), 5);
                    assert_eq!(calls.load(Ordering::Relaxed), 2);
                });
            });
        }
    }
}

struct ObserveDestroyedVehicle {
    kind: &'static str,
    calls: Arc<AtomicUsize>,
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for ObserveDestroyedVehicle {
    fn entity_mount(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        if !event.mounting && event.entity == 72 {
            self.calls.fetch_add(1, Ordering::Relaxed);
            assert!(host.entity(event.vehicle).is_none());
            assert!(!host.commands().run_command(&format!(
                "execute if entity @e[type=minecraft:{}]",
                self.kind
            )));
            let batch = host.attachment_query("vehicle_boundary", "value");
            assert_eq!(batch.query(&VEHICLE_VALUE).unwrap().iter().count(), 0);
            return mod_api::Flow::Cancel;
        }
        mod_api::Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn destroyed_vehicle_is_already_invisible_inside_dismount_callback() {
    for cart in [false, true] {
        let calls = Arc::new(AtomicUsize::new(0));
        let kind = if cart { "minecart" } else { "oak_boat" };
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "observe_destroyed_vehicle",
            Box::new(ObserveDestroyedVehicle {
                kind,
                calls: calls.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_vehicle_tree(cart, false, |game| {
                super::super::native_player_death::tests::add_guest(game);
                game.native_level_opened(super::super::Dim::Overworld);
                game.build_registries();
                game.set_allow_commands(true);
                bind_vehicle_test_attachment(game, cart);
                assert_eq!(
                    game.attachment_query("vehicle_boundary", "value")
                        .query(&VEHICLE_VALUE)
                        .unwrap()
                        .iter()
                        .count(),
                    1
                );
                if cart {
                    game.hurt_cart(
                        0,
                        5.0,
                        false,
                        false,
                        crate::game::minecarts::CartHit::default(),
                    );
                } else {
                    assert!(game.hurt_boat(0, 5.0, false));
                }
                assert_eq!(calls.load(Ordering::Relaxed), 1);
                assert_eq!(game.mob_object(72).unwrap().extra.mount, Some(71));
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn retained_vehicle_is_not_visible_to_selectors_or_attachment_queries() {
    for cart in [false, true] {
        let cancel = Arc::new(AtomicBool::new(true));
        let calls = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "cancel_visibility",
            Box::new(CancelUntilAllowed { cancel, calls }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_vehicle_tree(cart, false, |game| {
                game.native_level_opened(super::super::Dim::Overworld);
                game.build_registries();
                game.set_allow_commands(true);
                super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                    game,
                    horizon_core::position::ChunkPos::new(0, 0),
                );
                let kind = if cart { "minecart" } else { "oak_boat" };
                let command = format!("execute if entity @e[type=minecraft:{kind}]");
                assert!(game.run_command(&command));
                bind_vehicle_test_attachment(game, cart);
                let batch = game.attachment_query("vehicle_boundary", "value");
                assert_eq!(batch.query(&VEHICLE_VALUE).unwrap().iter().count(), 1);
                let vehicle = game.entity(71).unwrap();
                if cart {
                    game.hurt_cart(
                        0,
                        5.0,
                        false,
                        false,
                        crate::game::minecarts::CartHit::default(),
                    );
                } else {
                    assert!(game.hurt_boat(0, 5.0, false));
                }
                assert!(game.persist.removed_vehicles.contains_key(&71));
                assert!(game.entity(71).is_none());
                assert!(game.native_entity_target(vehicle).is_none());
                assert!(game.entity_passengers(vehicle).is_none());
                assert!(!game.run_command(&command));
                let batch = game.attachment_query("vehicle_boundary", "value");
                assert_eq!(batch.query(&VEHICLE_VALUE).unwrap().iter().count(), 0);
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn destroyed_vehicles_preserve_canceled_rejected_edges_until_explicit_dismount() {
    for mode in 0..3 {
        let cancel = Arc::new(AtomicBool::new(true));
        let calls = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "cancel_destroyed_vehicle",
            Box::new(CancelUntilAllowed {
                cancel: cancel.clone(),
                calls: calls.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_vehicle_tree(mode != 0, true, |game| {
                let uuid = [160, 0, 0, 71];
                let holder = horizon_client::save::uuid_text(uuid);
                game.persist.uuids.insert(71, uuid);
                game.score.board.set(&holder, "retained", 7);
                if mode == 0 {
                    assert!(game.hurt_boat(0, 5.0, false));
                } else if mode == 1 {
                    game.hurt_cart(
                        0,
                        5.0,
                        false,
                        false,
                        crate::game::minecarts::CartHit::default(),
                    );
                } else {
                    game.carts
                        .update(0, |cart| cart.kind = super::super::minecarts::CartKind::Tnt);
                    game.arrow_hits_cart(0, 1.0, Vec3::ZERO, true, false, None, None, 951);
                }
                assert_eq!(calls.load(Ordering::Relaxed), 1);
                assert!(game.entity(71).is_none());
                assert!(game.entity(72).is_none());
                assert!(game.entity(73).is_some());
                assert!(game.persist.removed_vehicles.contains_key(&71));
                assert!(game.score.board.score(&holder, "retained").is_none());
                game.score.board.set(&holder, "retained", 11);
                game.score_destroyed_entities();
                assert_eq!(
                    game.score.board.score(&holder, "retained").map(|s| s.value),
                    Some(11)
                );
                assert_eq!(game.mob_object(72).unwrap().extra.mount, Some(71));
                assert_eq!(game.mob_object(73).unwrap().position, Vec3::ZERO);
                game.sync_riders();
                assert_eq!(
                    calls.load(Ordering::Relaxed),
                    1,
                    "rejected riders do not tick"
                );
                assert_eq!(game.mob_object(73).unwrap().age, 19);
                cancel.store(false, Ordering::Relaxed);
                game.dismount_mob(72);
                assert_eq!(calls.load(Ordering::Relaxed), 2);
                assert_eq!(game.mob_object(72).unwrap().extra.mount, None);
                assert_eq!(
                    game.mob_object(72).unwrap().position,
                    Vec3::new(2.0, 200.0, 3.0)
                );
                let child = game.mob_object(73).unwrap();
                assert_eq!(child.extra.mount, Some(72));
                assert_eq!(child.position.x, 2.0);
                assert_eq!(child.position.z, 3.0);
                assert!((child.position.y - 200.86875).abs() < 1e-6);
                assert!(!game.persist.removed_vehicles.contains_key(&71));
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn removed_vehicle_dismount_snaps_each_recursive_multiseat_passenger() {
    for cart in [false, true] {
        let cancel = Arc::new(AtomicBool::new(true));
        let calls = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "cancel_multiseat",
            Box::new(CancelUntilAllowed {
                cancel: cancel.clone(),
                calls,
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_vehicle_tree(cart, true, |game| {
                let camel = game.res.mob_types().get("minecraft:camel").unwrap().clone();
                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let mut parent = Mob::new(72, camel, Vec3::new(2.0, 190.0, 3.0), 0.0);
                parent.extra.mount = Some(71);
                game.persist
                    .off_level
                    .insert(72, super::super::persist::OffLevel::Mob(parent));
                game.mob_object_mut(73).unwrap().extra.vehicle_order = 1;
                let mut front = Mob::new(74, pig.clone(), Vec3::ZERO, 0.0);
                front.extra.mount = Some(72);
                front.extra.vehicle_order = 0;
                game.mobs.push(front);
                let mut grandchild = Mob::new(75, pig, Vec3::ZERO, 0.0);
                grandchild.extra.mount = Some(73);
                game.mobs.push(grandchild);
                // As in `with_vehicle_tree`: the drops must not take these ids.
                game.next_entity = game.next_entity.max(75);
                if cart {
                    game.hurt_cart(
                        0,
                        5.0,
                        false,
                        false,
                        crate::game::minecarts::CartHit::default(),
                    );
                } else {
                    assert!(game.hurt_boat(0, 5.0, false));
                }
                cancel.store(false, Ordering::Relaxed);
                game.dismount_mob(72);
                let parent = game.mob_object(72).unwrap();
                let front = game.mob_object(74).unwrap();
                let back = game.mob_object(73).unwrap();
                let grandchild = game.mob_object(75).unwrap();
                assert!((front.position.z - parent.position.z - 0.7).abs() < 1e-6);
                assert!((back.position.z - parent.position.z + 0.5).abs() < 1e-6);
                assert_eq!(grandchild.position.x, back.position.x);
                assert_eq!(grandchild.position.z, back.position.z);
                assert!((grandchild.position.y - back.position.y - 0.86875).abs() < 1e-6);
                assert!(!game.persist.removed_vehicles.contains_key(&71));
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn resident_passenger_can_later_leave_removed_vehicle_via_native_handle() {
    for cart in [false, true] {
        let cancel = Arc::new(AtomicBool::new(true));
        let calls = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "cancel_resident",
            Box::new(CancelUntilAllowed {
                cancel: cancel.clone(),
                calls: calls.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_vehicle_tree(cart, false, |game| {
                let vehicle = game.entity(71).unwrap();
                let rider = game.entity(72).unwrap();
                if cart {
                    game.hurt_cart(
                        0,
                        5.0,
                        false,
                        false,
                        crate::game::minecarts::CartHit::default(),
                    );
                } else {
                    assert!(game.hurt_boat(0, 5.0, false));
                }
                assert!(game.native_entity_target(vehicle).is_none());
                assert_eq!(game.entity_is_passenger(rider), Some(true));
                assert_eq!(game.entity_vehicle(rider), None);
                cancel.store(false, Ordering::Relaxed);
                assert!(game.entity_stop_riding(rider));
                assert_eq!(calls.load(Ordering::Relaxed), 2);
                assert_eq!(
                    game.mob_object(72).unwrap().position,
                    Vec3::new(2.0, 200.0, 3.0)
                );
                assert!(!game.persist.removed_vehicles.contains_key(&71));
            });
        });
    }
}
struct CancelLive {
    count: Arc<AtomicUsize>,
    cross_level: bool,
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for CancelLive {
    fn entity_mount(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        assert!(!event.mounting);
        assert_eq!(event.entity, 72);
        let n = self.count.fetch_add(1, Ordering::Relaxed);
        if self.cross_level {
            assert!(host.commands().run_command(&format!(
                "execute in minecraft:the_nether run worldborder set {}",
                37 + n
            )));
            assert!(
                host.entity(72).is_some(),
                "the source level is restored inside the callback"
            );
        }
        mod_api::Flow::Cancel
    }
}
#[test]
#[ignore = "daily"]
fn kill_and_discard_notify_rejected_edges_once_without_changing_membership() {
    for cart in [false, true] {
        for discard in [false, true] {
            let count = Arc::new(AtomicUsize::new(0));
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "cancel_cleanup",
                Box::new(CancelLive {
                    count: count.clone(),
                    cross_level: false,
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_vehicle_tree(cart, true, |game| {
                    if discard {
                        assert!(game.entity(71).unwrap().discard(game));
                    } else {
                        game.kill_target_in_level(if cart {
                            super::super::commands::Target::Cart(71)
                        } else {
                            super::super::commands::Target::Boat(71)
                        });
                    }
                    game.native_removals_flush();
                    assert_eq!(count.load(Ordering::Relaxed), 1);
                    assert!(game.entity(71).is_none());
                    assert_eq!(game.mob_object(72).unwrap().extra.mount, Some(71));
                    assert_eq!(
                        game.mob_object(72).unwrap().position,
                        Vec3::new(2.0, 190.0, 3.0)
                    );
                    assert!(game.persist.removed_vehicles.contains_key(&71));
                    assert!(game.entity(72).is_none());
                    assert!(game.persist.off_level.contains_key(&72));
                    let child = game.mob_object(73).unwrap();
                    assert_eq!(child.extra.mount, Some(72));
                    assert_eq!(child.position, Vec3::ZERO);
                    assert_eq!(child.age, 19);
                    assert!(game.entity(73).is_some());
                    assert!(game.persist.mount_notifications.is_empty());
                    game.native_removals_flush();
                    assert_eq!(count.load(Ordering::Relaxed), 1);
                });
            });
        }
    }
}
struct ReparentLater(Arc<AtomicUsize>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for ReparentLater {
    fn entity_mount(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        if !event.mounting && event.entity == 73 {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
        if !event.mounting && event.entity == 72 {
            let later = host.entity(73).unwrap();
            let replacement = host.entity(74).unwrap();
            assert!(later.start_riding(host, replacement, true));
            return mod_api::Flow::Cancel;
        }
        mod_api::Flow::Continue
    }
}
#[test]
#[ignore = "daily"]
fn destruction_preserves_later_rider_reparenting_without_an_extra_notification() {
    for mode in 0..5 {
        let cart = mode >= 2;
        let count = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "reparent_cleanup",
            Box::new(ReparentLater(count.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_vehicle_tree(cart, false, |game| {
                game.mob_object_mut(72).unwrap().extra.vehicle_order = 1;
                let later = game.mob_object_mut(73).unwrap();
                later.extra.mount = Some(71);
                later.extra.vehicle_order = 2;
                let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                game.mobs.push(Mob::new(74, kind, Vec3::ZERO, 0.0));
                // A broken boat/cart spawns an item after the replacement.
                game.next_entity = game.next_entity.max(74);
                match mode {
                    0 => game.kill_target_in_level(super::super::commands::Target::Boat(71)),
                    1 => {
                        assert!(game.hurt_boat(0, 5.0, false));
                    }
                    2 => game.kill_target_in_level(super::super::commands::Target::Cart(71)),
                    3 => game.hurt_cart(
                        0,
                        5.0,
                        false,
                        false,
                        crate::game::minecarts::CartHit::default(),
                    ),
                    _ => {
                        game.carts
                            .update(0, |cart| cart.kind = super::super::minecarts::CartKind::Tnt);
                        game.arrow_hits_cart(0, 1.0, Vec3::ZERO, true, false, None, None, 951);
                    }
                }
                assert_eq!(game.mob_object(72).unwrap().extra.mount, Some(71));
                assert_eq!(game.mob_object(73).unwrap().extra.mount, Some(74));
                assert_eq!(
                    count.load(Ordering::Relaxed),
                    1,
                    "only deliberate reparenting dismounts the later rider"
                );
                game.native_removals_flush();
                assert_eq!(game.mob_object(73).unwrap().extra.mount, Some(74));
                assert_eq!(count.load(Ordering::Relaxed), 1);
                assert!(game.persist.mount_notifications.is_empty());
            });
        });
    }
}
fn live_cancels(cross_level: bool) {
    let count = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "live_cancel",
        Box::new(CancelLive {
            count: count.clone(),
            cross_level,
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_vehicle_tree(false, false, |game| {
            if cross_level {
                // The console service requires an active server hub.
                super::super::native_player_death::tests::add_guest(game);
                game.build_registries();
                game.set_allow_commands(true);
                assert!(game.run_command("worldborder set 1000"));
            }
            let rider = game.entity(72).unwrap();
            for n in 1..=2 {
                assert!(!game.entity_stop_riding(rider));
                assert_eq!(count.load(Ordering::Relaxed), n);
                assert_eq!(game.mob_object(72).unwrap().extra.mount, Some(71));
                assert_eq!(
                    game.mob_object(72).unwrap().position,
                    Vec3::new(2.0, 190.0, 3.0)
                );
                assert!(game.persist.mount_notifications.is_empty());
                assert_eq!(game.dim, super::super::Dim::Overworld);
            }
            if cross_level {
                assert_eq!(game.border.size(), 1000.0);
                assert_eq!(
                    game.levels
                        .parked_border(super::super::Dim::Nether)
                        .unwrap()
                        .size(),
                    38.0
                );
                game.enter_level(super::super::Dim::Nether).unwrap();
                assert!(game.persist.mount_notifications.is_empty());
                game.enter_level(super::super::Dim::Overworld).unwrap();
                assert!(game.persist.mount_notifications.is_empty());
            }
        });
    });
}
#[test]
#[ignore = "daily"]
fn independent_live_cancellations_both_notify_and_retain_the_relationship() {
    live_cancels(false);
}
#[test]
#[ignore = "daily"]
fn scoped_cross_level_callbacks_restore_context_and_clear_notification_keys() {
    live_cancels(true);
}
#[test]
#[ignore = "daily"]
fn review_cycle_through_retained_object_is_refused() {
    with_vehicle_tree(false, true, |game| {
        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        game.mobs.push(Mob::new(74, kind, Vec3::ZERO, 0.0));
        game.mob_object_mut(72).unwrap().extra.mount = Some(74);
        assert!(
            !game.start_riding_target(
                super::super::commands::Target::Mob(74),
                super::super::commands::Target::Mob(73),
                true
            ),
            "cycle through retained object must be rejected"
        );
    });
}
struct ReparentSelf(Arc<AtomicUsize>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for ReparentSelf {
    fn entity_mount(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        if !event.mounting && event.entity == 72 && event.vehicle == 71 {
            self.0.fetch_add(1, Ordering::Relaxed);
            host.entity(71).unwrap().discard(host);
            let rider = host.entity(72).unwrap();
            let replacement = host.entity(74).unwrap();
            assert!(rider.start_riding(host, replacement, true));
        }
        mod_api::Flow::Continue
    }
}
#[test]
#[ignore = "daily"]
fn dismount_preserves_its_own_riders_callback_replacement() {
    let count = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "reparent_self",
        Box::new(ReparentSelf(count.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_vehicle_tree(false, false, |game| {
            let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            game.mobs.push(Mob::new(74, kind, Vec3::ZERO, 0.0));
            game.dismount_mob(72);
            assert_eq!(game.mob_object(72).unwrap().extra.mount, Some(74));
            assert_eq!(game.mob_passenger_ids(74), vec![72]);
            assert!(
                !game
                    .seated_passengers(71)
                    .iter()
                    .any(|(_, id, _)| *id == 72)
            );
            assert_eq!(count.load(Ordering::Relaxed), 1);
            assert!(game.persist.mount_notifications.is_empty());
        })
    });
}
struct ReviewKillOnMount;
#[mod_api::__subscriptions]
impl mod_api::Hooks for ReviewKillOnMount {
    fn entity_mount(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        if event.mounting {
            host.entity(event.vehicle).unwrap().discard(host);
        }
        mod_api::Flow::Continue
    }
}
#[test]
#[ignore = "daily"]
fn review_mount_callback_must_not_link_removed_vehicle() {
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "review",
        Box::new(ReviewKillOnMount),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_vehicle_tree(false, false, |game| {
            game.mob_object_mut(72).unwrap().extra.mount = None;
            let ok = game.start_riding_target(
                super::super::commands::Target::Mob(72),
                super::super::commands::Target::Boat(71),
                true,
            );
            assert!(!ok, "mount must refuse when callback removes vehicle");
            assert_eq!(game.mob_object(72).unwrap().extra.mount, None);
        })
    });
}

/// `LivingEntity.dismountVehicle`: a removed vehicle leaves its rider at the higher of the two
/// feet, not on top of the vehicle's box.
#[test]
#[ignore = "daily"]
fn a_discarded_interaction_or_armor_stand_leaves_its_rider_at_its_feet() {
    for kind in ["interaction", "armor_stand"] {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let (vehicle, at) = (71, Vec3::new(10.5, 200.0, 20.5));
            if kind == "armor_stand" {
                let stand = horizon_client::entities::ArmorStand::new(vehicle, at, 0.0);
                game.armor_stands.push(stand);
            } else {
                let mut tag = horizon_core::nbt::parse_snbt("{Pos:[10.5d,200d,20.5d]}")
                    .unwrap()
                    .0;
                let other = Game::other_from_nbt(&mut tag, vehicle, "minecraft:interaction");
                game.others.push(other.unwrap());
            }
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mut rider = Mob::new(72, pig, Vec3::new(10.5, 199.9, 20.5), 0.0);
            rider.extra.mount = Some(vehicle);
            game.mobs.push(rider);
            let entity = game.entity(vehicle).unwrap();
            assert!(game.entity_remove(entity, mod_api::RemovalReason::Discarded));
            let rider = game.mob_object(72).unwrap();
            assert_eq!(rider.extra.mount, None);
            assert_eq!(rider.position, at, "{kind}");
        });
    }
}
