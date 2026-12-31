use super::*;
use crate::game::minecarts::{CartKind, Minecart};
use crate::game::remote::PassengerSeat;
use horizon_client::projectiles::{Projectile, ProjectileKind};
use horizon_core::position::BlockPos;

#[derive(Clone, Default)]
struct ClickSpy(Arc<Mutex<Vec<&'static str>>>);

#[mod_api::__subscriptions]
impl Hooks for ClickSpy {
    fn client_packet_send(
        &self,
        _: &dyn mod_api::ClientHost,
        event: &mut mod_api::ClientPacketSendEvent<'_>,
    ) -> Flow {
        let action = match event.packet.id.path() {
            "attack" => "attack",
            "interact" => "interact",
            "use_item" => "use_item",
            "use_item_on" => "use_item_on",
            _ => return Flow::Continue,
        };
        self.0.lock().unwrap().push(action);
        Flow::Continue
    }

    fn sweep_attack(&self, _: HostSide<'_>, event: &mut mod_api::SweepAttackEvent<'_>) -> Flow {
        if event.target == "minecraft:tnt" {
            self.0.lock().unwrap().push("tnt-sweep-check");
        }
        Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn the_crosshair_picks_only_visible_in_reach_primed_tnt() {
    let spy = ClickSpy::default();
    let mods = vec![mod_api::ModEntry::new(
        "tnt_pick_spy",
        Box::new(spy.clone()),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_interaction_game(true, |game| {
            game.set_mode_id(0);
            game.yaw = 0.0;
            game.pitch = 0.0;
            game.add_primed_tnt(BlockPos::new(0, 65, 5), 0.0, 80, None, None);
            let id = game.tnts[0].id as i32;
            let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let air = game.res.facts().air;
            for (case, visible) in [
                ("open", true),
                ("wall", false),
                ("nearer_cow", false),
                ("farther_cow", true),
                ("out_of_reach", false),
                ("removed", false),
            ] {
                game.world
                    .set(0, 65, 4, if case == "wall" { stone } else { air })
                    .unwrap();
                game.crosshair.invalidate_block();
                game.mobs.clear();
                if case.ends_with("_cow") {
                    let z = if case == "nearer_cow" { 4.5 } else { 6.5 };
                    game.mobs.push(horizon_client::mobs::Mob::new(
                        id as u32 + 1,
                        cow.clone(),
                        Vec3::new(0.5, 65.0, z),
                        0.0,
                    ));
                }
                if case == "out_of_reach" {
                    game.tnts[0].position.z = 7.5;
                } else if case == "removed" {
                    game.tnts[0].position.z = 5.5;
                    assert_eq!(
                        game.pick_entity_hit_at().and_then(|(_, target)| target),
                        Some(id),
                        "the TNT is in reach before the removal packet"
                    );
                    game.remove_entity(id);
                }
                let hit = game
                    .pick_entity_hit_at()
                    .is_some_and(|(_, target)| target == Some(id));
                println!("tnt-crosshair: {case} {hit}");
                assert_eq!(hit, visible, "{case}");
                let living = (case == "nearer_cow").then_some(true);
                assert_eq!(game.crosshair_living(), living, "attack indicator: {case}");
                if case == "open" {
                    assert!(game.entity_targeted());
                    game.remote_start_attack();
                    assert_eq!(*spy.0.lock().unwrap(), ["attack", "tnt-sweep-check"]);
                    spy.0.lock().unwrap().clear();
                    game.world.set(0, 65, 6, stone).unwrap();
                    assert_eq!(game.pick().map(|hit| hit.pos), Some([0, 65, 6]));
                    game.inventory[game.selected] = Some(ItemStack::new("minecraft:stick", 1));
                    game.offhand = None;
                    game.remote_use(mod_api::InteractionAttempt::Press);
                    assert_eq!(*spy.0.lock().unwrap(), ["interact", "use_item", "interact"]);
                    game.world.set(0, 65, 6, air).unwrap();
                }
            }
            check_projectile_order(game, &spy);
            check_spectator_crosshair(game);
        });
    });
    print_use_clicks();
}

/// One use click for each order of a wind charge and the TNT along the view, a stick in the main
/// hand and the off hand empty: the pick, then the packets as the server's end of the connection
/// reads them. The harness compares these lines with the pinned client's `LocalPlayer.pick` and
/// `Minecraft.startUseItem`.
fn print_use_clicks() {
    use horizon_protocol::packets::{Empty, play::Serverbound as S};

    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::native_entity_refs::tests::with_game_at(root, |game| {
        // Play packets reach the wire only once login and configuration are done.
        let (mut server, _writer) = crate::game::remote::tests::connect_menu_test(game);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 3.5)).unwrap());
        game.set_mode_id(0);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:stick", 1));
        game.offhand = None;
        game.yaw = 0.0;
        game.pitch = 0.0;
        game.add_primed_tnt(BlockPos::new(0, 65, 5), 0.0, 80, None, None);
        // The oracle's game mode has the selected slot as sent (`ensureHasSentCarriedItem` adds
        // nothing); this connection has sent none yet, and its first click would carry it.
        game.remote_send_carried();
        let tnt = game.tnts[0].id as i32;
        for (order, z) in [("tnt_first", 7.35), ("charge_first", 5.0)] {
            game.creatures.projectiles.clear();
            let charge = game.add_projectile(Projectile::new(
                ProjectileKind::WindCharge,
                Vec3::new(0.5, 65.5, z),
                None,
            )) as i32;
            let name = |id: i32| match id {
                id if id == tnt => "tnt",
                id if id == charge => "wind_charge",
                _ => "other",
            };
            let picked = game.crosshair_entity(false).map_or("none", |p| name(p.id));
            println!("tnt-crosshair: pick {order} {picked}");
            // A punch fences the click: what was sent before it is dropped, what follows is the
            // click's.
            let mut fenced = |game: &mut Game<'_>, click: bool| {
                game.send(S::Punch(Empty));
                loop {
                    let (id, body) = server.recv().unwrap();
                    let line = match S::decode(id, &body).unwrap() {
                        S::Punch(_) => return,
                        S::Interact(p) => {
                            let hand = if p.hand == 0 { "main" } else { "off" };
                            format!("interact {hand} {}", name(p.id))
                        }
                        S::UseItem(p) => {
                            format!("use_item {}", if p.hand == 0 { "main" } else { "off" })
                        }
                        _ => format!("other {id}"),
                    };
                    if click {
                        println!("tnt-crosshair: use {order} {line}");
                    }
                }
            };
            fenced(game, false);
            game.remote_use(mod_api::InteractionAttempt::Press);
            fenced(game, true);
        }
        print_falling_and_chain_clicks(game, tnt);
    });
}

/// The falling-block picks and the camera root-vehicle chain cases the
/// oracle prints after the TNT clicks, on the same geometry: a falling
/// block at z=5.5 (7.5 out of reach), a cow at 4.5 or 6.5, a wall at z=4,
/// and passenger links making the falling block a co-passenger of the
/// camera's root vehicle, the root vehicle itself, or an unrelated rider.
fn print_falling_and_chain_clicks(game: &mut Game<'_>, tnt: i32) {
    use horizon_client::mobs::Mob;

    game.remove_entity(tnt);
    game.creatures.projectiles.clear();
    if let Some(r) = game.remote.as_mut() {
        r.entity_id = 7;
        r.camera = None;
        r.passenger_vehicles.clear();
    }
    game.riding = None;
    let sand = game
        .pack
        .assets
        .registry
        .default_state("minecraft:sand")
        .unwrap();
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    let air = game.res.facts().air;
    let cow_type = game.res.mob_types().get("minecraft:cow").unwrap().clone();
    let falling_id = 801_u32;
    let cow_id = 802_u32;
    spawn_test_falling_block(game, falling_id, sand, Vec3::new(0.5, 65.0, 5.5));
    let picked = |game: &Game<'_>| match game.pick_entity_hit_at().and_then(|(_, target)| target) {
        Some(id) if id == falling_id as i32 => "falling",
        Some(id) if id == cow_id as i32 => "cow",
        _ => "none",
    };
    let fresh = |game: &mut Game<'_>| {
        game.mobs.clear();
        game.crosshair.invalidate_block();
        game.crosshair.mob = crate::game::client_targeting::Pick::Live;
    };
    for case in ["open", "nearer_cow", "farther_cow", "wall", "out_of_reach"] {
        fresh(game);
        game.falling.update(0, |f| {
            f.position.z = if case == "out_of_reach" { 7.5 } else { 5.5 }
        });
        if case == "nearer_cow" || case == "farther_cow" {
            let z = if case == "nearer_cow" { 4.5 } else { 6.5 };
            game.mobs.push(Mob::new(
                cow_id,
                cow_type.clone(),
                Vec3::new(0.5, 65.0, z),
                0.0,
            ));
        }
        game.world
            .set(0, 65, 4, if case == "wall" { stone } else { air })
            .unwrap();
        game.crosshair.invalidate_block();
        println!("tnt-crosshair: falling {case} {}", picked(game));
    }
    game.world.set(0, 65, 4, air).unwrap();
    game.falling.update(0, |f| f.position.z = 5.5);

    // Copassenger: player 7 and the falling block ride, through 901, the
    // root vehicle 900; the cow behind rides nothing.
    fresh(game);
    game.mobs
        .push(Mob::new(cow_id, cow_type, Vec3::new(0.5, 65.0, 6.5), 0.0));
    game.riding = Some(901);
    if let Some(r) = game.remote.as_mut() {
        r.passenger_vehicles.insert(
            901,
            PassengerSeat {
                vehicle: 900,
                index: 0,
            },
        );
        r.passenger_vehicles.insert(
            falling_id,
            PassengerSeat {
                vehicle: 901,
                index: 0,
            },
        );
    }
    println!("tnt-crosshair: chain copassenger {}", picked(game));

    // Root: the falling block is the player's vehicle, hence the root.
    fresh(game);
    game.riding = None;
    if let Some(r) = game.remote.as_mut() {
        r.passenger_vehicles.clear();
        r.passenger_vehicles.insert(
            7,
            PassengerSeat {
                vehicle: falling_id,
                index: 0,
            },
        );
    }
    println!("tnt-crosshair: chain root {}", picked(game));

    // Unrelated: the falling block rides 999, the player rides 900.
    fresh(game);
    if let Some(r) = game.remote.as_mut() {
        r.passenger_vehicles.clear();
        r.passenger_vehicles.insert(
            7,
            PassengerSeat {
                vehicle: 900,
                index: 0,
            },
        );
        r.passenger_vehicles.insert(
            falling_id,
            PassengerSeat {
                vehicle: 999,
                index: 0,
            },
        );
    }
    println!("tnt-crosshair: chain unrelated {}", picked(game));
}

fn check_projectile_order(game: &mut Game<'_>, spy: &ClickSpy) {
    game.add_primed_tnt(BlockPos::new(0, 65, 5), 0.0, 80, None, None);
    let id = game.tnts[0].id as i32;
    for (z, tnt_first) in [(7.35, true), (5.0, false)] {
        game.creatures.projectiles.clear();
        let charge = game.add_projectile(Projectile::new(
            ProjectileKind::WindCharge,
            Vec3::new(0.5, 65.5, z),
            None,
        )) as i32;
        assert!(game.redirectable_hit().is_some());
        assert_eq!(
            game.pick_entity_hit(),
            Some(tnt_first.then_some(id)),
            "wind charge at z={z}"
        );

        spy.0.lock().unwrap().clear();
        game.remote_start_attack();
        let expected_attack: &[&str] = if tnt_first {
            &["attack", "tnt-sweep-check"]
        } else {
            &["attack"]
        };
        assert_eq!(*spy.0.lock().unwrap(), expected_attack);

        // `Minecraft.startUseItem`: each hand's turn interacts with the crosshair's entity
        // whatever it is (`MultiPlayerGameMode.interact` always sends the packet). A wind
        // charge passes as primed TNT does (`Entity.interact`), so the packets are the same
        // and only their target tells the two apart.
        assert_eq!(
            game.crosshair_entity(false).map(|pick| pick.id),
            Some(if tnt_first { id } else { charge }),
            "use target with the wind charge at z={z}"
        );
        spy.0.lock().unwrap().clear();
        game.remote_use(mod_api::InteractionAttempt::Press);
        assert_eq!(*spy.0.lock().unwrap(), ["interact", "use_item", "interact"]);
    }
    game.creatures.projectiles.clear();
    game.remove_entity(id);
}

fn check_spectator_crosshair(game: &mut Game<'_>) {
    game.set_mode_id(3);
    game.carts.push(Minecart::new(
        700,
        CartKind::Chest,
        Vec3::new(0.5, 65.25, 6.5),
    ));
    assert!(game.spectator_crosshair(), "the chest cart is in reach");
    game.add_primed_tnt(BlockPos::new(0, 65, 5), 0.0, 80, None, None);
    assert!(!game.spectator_crosshair(), "the TNT covers the chest cart");
    game.tnts[0].position.x = 1.5;
    assert!(game.spectator_crosshair(), "the ray misses the TNT's box");

    game.carts.clear();
    game.tnts[0].position.x = 0.5;
    let barrel = game
        .pack
        .assets
        .registry
        .default_state("minecraft:barrel")
        .unwrap();
    game.world.set(0, 65, 7, barrel).unwrap();
    game.tnts[0].position.z = 9.5;
    assert!(game.spectator_crosshair(), "the barrel is in block reach");
    // LocalPlayer.pick sees the closer entity within block reach and
    // returns a miss after applying the shorter entity reach.
    game.tnts[0].position.z = 7.1;
    assert!(
        game.primed_tnt_hit(game.entity_interaction_range())
            .is_none()
    );
    assert!(
        !game.spectator_crosshair(),
        "the reach-filtered pick misses"
    );
}

#[derive(Clone, Debug, PartialEq)]
enum ServerNotice {
    Attack(i32),
    InteractSpecific(i32, [f64; 3]),
    Interact(i32, Hand),
}

#[derive(Clone, Default)]
struct HookSpy(Arc<Mutex<Vec<ServerNotice>>>);

#[mod_api::__subscriptions]
impl Hooks for HookSpy {
    fn attack_entity(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::AttackEntityEvent<'_>,
    ) -> Flow {
        assert_eq!(event.kind, "minecraft:tnt");
        self.0
            .lock()
            .unwrap()
            .push(ServerNotice::Attack(event.entity));
        Flow::Continue
    }

    fn entity_interact_specific(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::EntityInteractSpecificEvent<'_>,
    ) -> Flow {
        assert_eq!(event.kind, "minecraft:tnt");
        self.0
            .lock()
            .unwrap()
            .push(ServerNotice::InteractSpecific(event.entity, event.location));
        Flow::Continue
    }

    fn entity_interact(
        &self,
        host: HostSide<'_>,
        event: &mut mod_api::EntityInteractEvent<'_>,
    ) -> Option<Answer> {
        assert!(matches!(host, HostSide::Server(_)));
        assert_eq!(event.kind, "minecraft:tnt");
        self.0
            .lock()
            .unwrap()
            .push(ServerNotice::Interact(event.entity, event.hand));
        None
    }
}

#[test]
#[ignore = "daily"]
fn primed_tnt_packets_reach_the_hooks_and_leave_bystanders_untouched() {
    use horizon_protocol::packets::play::{self, Serverbound as S};

    let spy = HookSpy::default();
    let mods = vec![mod_api::ModEntry::new(
        "tnt_action_spy",
        Box::new(spy.clone()),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let _guest = setup_interaction_guest(game);
            game.as_guest(12, |game| game.attack_ticks = 5).unwrap();
            game.add_primed_tnt(
                horizon_core::position::BlockPos::new(0, 65, 5),
                0.0,
                80,
                None,
                None,
            );
            let id = game.tnts[0].id as i32;
            let original_velocity = game.tnts[0].velocity;
            // A closer cow on the same ray, as when an entity has moved since
            // the client picked the packet's TNT target.
            let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            game.mobs.push(horizon_client::mobs::Mob::new(
                id as u32 + 1,
                cow,
                Vec3::new(0.5, 65.0, 4.5),
                0.0,
            ));
            let health = game.mobs[0].health;
            game.lan_guest_packet(12, S::Attack(play::Attack { id }));
            assert_eq!(game.as_guest(12, |g| g.attack_ticks).unwrap(), 0);
            let location = [0.0, 0.625, -f64::from(0.49_f32)];
            game.lan_guest_packet(
                12,
                S::Interact(play::Interact {
                    id,
                    hand: 1,
                    location,
                    secondary: false,
                }),
            );
            assert_eq!(
                *spy.0.lock().unwrap(),
                [
                    ServerNotice::Attack(id),
                    ServerNotice::InteractSpecific(id, location),
                    ServerNotice::Interact(id, Hand::Off),
                ]
            );
            assert_eq!(game.mobs[0].health, health);
            assert_eq!(game.tnts[0].fuse, 80);
            assert_eq!(game.tnts[0].velocity, original_velocity);

            spy.0.lock().unwrap().clear();
            game.tnts[0].position.z = 28.5;
            game.lan_guest_packet(12, S::Attack(play::Attack { id }));
            game.lan_guest_packet(
                12,
                S::Interact(play::Interact {
                    id,
                    hand: 1,
                    location,
                    secondary: false,
                }),
            );
            assert!(spy.0.lock().unwrap().is_empty(), "out-of-reach packets");
        });
    });
    check_falling_blocks_and_camera_vehicle_chain();
}

fn spawn_test_falling_block(
    game: &mut Game<'_>,
    id: u32,
    state: horizon_world::registry::BlockStateId,
    at: Vec3,
) {
    game.falling.push(Box::new(crate::game::FallingBlock {
        random: crate::game::FallingBlock::initial_random().0,
        on_ground: false,
        support: Default::default(),
        attachment_lifetime: Default::default(),
        rotation: [0.0; 2],
        join: Default::default(),
        id,
        state,
        start_pos: BlockPos::new(
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        ),
        position: at,
        previous: at,
        velocity: Vec3::ZERO,
        age: 0,
        no_gravity: false,
        portal: Default::default(),
        drop_item: false,
        fall_distance: 0.0,
        stuck: Vec3::ZERO,
        touched_water: false,
        damage: Default::default(),
        saved: None,
        size_answer: None,
    }));
}

/// An entity spawned straight into a local list still needs the remote
/// client's tracked-entity entry for `Game::entity` handles (and
/// `targeting_entity_hit`) to resolve it, as a server-sent AddEntity would.
fn track_test_entity(game: &mut Game<'_>, id: u32, kind: &str, position: [f64; 3]) {
    if let Some(r) = game.remote.as_mut() {
        r.entities.insert(
            id as i32,
            crate::game::remote::Tracked {
                kind: kind.to_owned(),
                uuid: u128::from(id),
                position,
                codec_base: position,
                silent: false,
                spawn_data: 0,
                vehicle: None,
                pose: mod_api::Pose::Standing,
                size_answer: None,
                tick_count: 0,
            },
        );
    }
}

fn check_falling_blocks_and_camera_vehicle_chain() {
    let spy = ClickSpy::default();
    let mods = vec![mod_api::ModEntry::new(
        "falling_pick_spy",
        Box::new(spy.clone()),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_interaction_game(true, |game| {
            game.native_lifecycle
                .begin_open(mod_api::Authority::RemoteClient);
            game.title = None;
            if let Some(r) = game.remote.as_mut() {
                r.logged_in = true;
                r.entity_id = 7;
            }
            game.set_mode_id(0);
            game.yaw = 0.0;
            game.pitch = 0.0;

            let sand = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sand")
                .unwrap();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let barrel = game
                .pack
                .assets
                .registry
                .default_state("minecraft:barrel")
                .unwrap();
            let air = game.res.facts().air;
            let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();

            let falling_id = 801_u32;
            spawn_test_falling_block(game, falling_id, sand, Vec3::new(0.5, 65.0, 5.5));
            track_test_entity(
                game,
                falling_id,
                "minecraft:falling_block",
                [0.5, 65.0, 5.5],
            );
            let falling_ref = game.entity(falling_id).unwrap();

            // Open view: falling block is picked by crosshair, remote object hit, and client targeting.
            assert_eq!(
                game.pick_entity_hit_at().and_then(|(_, target)| target),
                Some(falling_id as i32)
            );
            assert_eq!(
                game.remote_object_hit(true).map(|h| h.id),
                Some(falling_id as i32)
            );
            assert_eq!(
                game.crosshair_entity(true).map(|p| p.id),
                Some(falling_id as i32)
            );
            assert!(game.entity_targeted());
            assert!(game.targeting_entity_hit(falling_ref).is_some());

            // Use click on a falling block passes like primed TNT (`Entity.interact`).
            spy.0.lock().unwrap().clear();
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:stick", 1));
            game.offhand = None;
            game.remote_use(mod_api::InteractionAttempt::Press);
            assert_eq!(*spy.0.lock().unwrap(), ["interact", "use_item", "interact"]);

            // Occludes a farther cow behind it.
            game.mobs.push(horizon_client::mobs::Mob::new(
                802,
                cow.clone(),
                Vec3::new(0.5, 65.0, 6.5),
                0.0,
            ));
            assert_eq!(
                game.pick_entity_hit_at().and_then(|(_, target)| target),
                Some(falling_id as i32)
            );
            assert_eq!(game.crosshair_living(), None);
            // An attack click ends at the falling block: the cow behind it
            // is not hit through it.
            let cow_health = game.mobs[0].health;
            assert!(game.attack());
            assert_eq!(game.mobs[0].health, cow_health);
            game.mobs.clear();

            // Nearest wins between primed TNT and falling block.
            game.add_primed_tnt(BlockPos::new(0, 65, 6), 0.0, 80, None, None);
            let tnt_id = game.tnts[0].id;
            assert_eq!(
                game.pick_entity_hit_at().and_then(|(_, target)| target),
                Some(falling_id as i32),
                "nearer falling block wins over farther primed TNT"
            );
            // A falling block consumes the click without resetting attack charge.
            game.attack_ticks = 20;
            assert!(game.attack());
            assert_eq!(game.attack_ticks, 20);

            // The next click must see the moved TNT and reset the charge.
            game.tnts[0].position.z = 4.8;
            assert_eq!(
                game.pick_entity_hit_at().and_then(|(_, target)| target),
                Some(tnt_id as i32),
                "nearer primed TNT wins over farther falling block"
            );
            assert!(game.attack());
            assert_eq!(game.attack_ticks, 0);

            let at = game.tnts[0].position;
            game.add_primed_tnt(BlockPos::new(0, 65, 4), 0.0, 80, None, None);
            game.tnts[1].position = at;
            let tied_id = game.tnts[1].id;
            assert_eq!(game.primed_tnt_hit(3.0).map(|(t, _)| t.id), Some(tnt_id));
            game.remove_entity(tied_id as i32);

            // At the size limit, the box can still reach the ray from a distant position.
            let vanilla = [0.98, 0.98, 0.15];
            for (position, size) in [
                (Vec3::new(at.x, at.y, at.z + 16.0), [32.0, 0.98, 0.15]),
                (Vec3::new(at.x, at.y - 31.0, at.z), [0.98, 32.0, 0.15]),
            ] {
                game.tnts[0].position = position;
                track_test_entity(
                    game,
                    tnt_id,
                    "minecraft:tnt",
                    [position.x, position.y, position.z],
                );
                assert!(game.primed_tnt_hit(3.0).is_none());
                game.remote
                    .as_mut()
                    .unwrap()
                    .entities
                    .get_mut(&(tnt_id as i32))
                    .unwrap()
                    .size_answer = Some(horizon_client::pose::SizeAnswer {
                    pose: mod_api::Pose::Standing,
                    vanilla,
                    size: Some(size),
                });
                assert_eq!(game.primed_tnt_hit(3.0).map(|(t, _)| t.id), Some(tnt_id));
            }
            game.remove_entity(tnt_id as i32);

            // A block a size answer made wider than the reach is picked by its box,
            // however far off its position is.
            game.falling.update(0, |f| {
                let vanilla = f.vanilla_dims();
                f.position.z = 15.5;
                f.size_answer = Some(horizon_client::pose::SizeAnswer {
                    pose: mod_api::Pose::Standing,
                    vanilla,
                    size: Some([22.0, vanilla[1], vanilla[2]]),
                });
            });
            assert_eq!(
                game.pick_entity_hit_at().and_then(|(_, target)| target),
                Some(falling_id as i32),
                "a resized block is picked from beyond the reach"
            );
            game.falling.update(0, |f| {
                f.position.z = 5.5;
                f.size_answer = None;
            });

            // Occluded by a wall in front.
            game.world.set(0, 65, 4, stone).unwrap();
            game.crosshair.invalidate_block();
            assert_eq!(game.pick_entity_hit_at(), None);
            assert!(game.crosshair_entity(true).is_none());
            game.world.set(0, 65, 4, air).unwrap();
            game.crosshair.invalidate_block();

            // Spectator crosshair: falling block occludes chest cart and barrel behind it.
            game.set_mode_id(3);
            game.carts.push(Minecart::new(
                803,
                CartKind::Chest,
                Vec3::new(0.5, 65.25, 6.5),
            ));
            assert!(
                !game.spectator_crosshair(),
                "falling block occludes chest cart behind it"
            );
            game.carts.clear();
            game.world.set(0, 65, 7, barrel).unwrap();
            game.falling.update(0, |f| f.position.z = 7.1);
            assert!(
                game.falling_block_hit(game.entity_interaction_range())
                    .is_none()
            );
            assert!(
                !game.spectator_crosshair(),
                "out-of-entity-reach falling block still hides barrel behind it"
            );
            game.world.set(0, 65, 7, air).unwrap();
            game.set_mode_id(0);

            // Camera root-vehicle chain exclusion:
            // root cart 900 <- intermediate cart 901 <- player 7 & falling block 801
            // root cart 900 <- primed TNT & cow 902
            // unrelated falling block 804 behind all of them at z = 6.0.
            game.falling
                .update(0, |f| f.position = Vec3::new(0.5, 65.0, 5.2));
            game.carts.push(Minecart::new(
                900,
                CartKind::Rideable,
                Vec3::new(0.5, 65.0, 5.0),
            ));
            game.carts.push(Minecart::new(
                901,
                CartKind::Rideable,
                Vec3::new(0.5, 65.0, 5.1),
            ));
            game.add_primed_tnt(BlockPos::new(0, 65, 5), 0.0, 80, None, None);
            let chained_tnt_id = game.tnts[0].id;
            game.tnts[0].position = Vec3::new(0.5, 65.0, 5.3);
            track_test_entity(game, chained_tnt_id, "minecraft:tnt", [0.5, 65.0, 5.3]);
            game.mobs.push(horizon_client::mobs::Mob::new(
                902,
                cow,
                Vec3::new(0.5, 65.0, 5.4),
                0.0,
            ));
            track_test_entity(game, 902, "minecraft:cow", [0.5, 65.0, 5.4]);
            let outside_falling_id = 804_u32;
            spawn_test_falling_block(game, outside_falling_id, sand, Vec3::new(0.5, 65.0, 6.0));
            track_test_entity(
                game,
                outside_falling_id,
                "minecraft:falling_block",
                [0.5, 65.0, 6.0],
            );

            game.riding = Some(901);
            if let Some(r) = game.remote.as_mut() {
                r.passenger_vehicles.insert(
                    901,
                    PassengerSeat {
                        vehicle: 900,
                        index: 0,
                    },
                );
                r.passenger_vehicles.insert(
                    7,
                    PassengerSeat {
                        vehicle: 901,
                        index: 0,
                    },
                );
                r.passenger_vehicles.insert(
                    falling_id,
                    PassengerSeat {
                        vehicle: 901,
                        index: 0,
                    },
                );
                r.passenger_vehicles.insert(
                    chained_tnt_id,
                    PassengerSeat {
                        vehicle: 900,
                        index: 0,
                    },
                );
                r.passenger_vehicles.insert(
                    902,
                    PassengerSeat {
                        vehicle: 900,
                        index: 0,
                    },
                );
            }

            assert_eq!(
                game.remote_object_hit(true).map(|h| h.id),
                Some(outside_falling_id as i32),
                "root vehicle, direct vehicle, and co-passenger TNT/falling block are skipped"
            );
            assert_eq!(
                game.pick_entity_hit_at().and_then(|(_, target)| target),
                Some(outside_falling_id as i32)
            );
            assert_eq!(
                game.crosshair_entity(true).map(|p| p.id),
                Some(outside_falling_id as i32)
            );
            assert!(
                game.mob_hit().is_none(),
                "co-passenger mob in the same root vehicle chain is skipped"
            );
            assert!(game.targeting_entity_hit(falling_ref).is_none());
            assert!(
                game.targeting_entity_hit(game.entity(chained_tnt_id).unwrap())
                    .is_none()
            );
            assert!(
                game.targeting_entity_hit(game.entity(902).unwrap())
                    .is_none()
            );
            assert!(
                game.targeting_entity_hit(game.entity(outside_falling_id).unwrap())
                    .is_some()
            );

            // Spectated camera entity's root vehicle chain is excluded even when player isn't riding.
            game.riding = None;
            if let Some(r) = game.remote.as_mut() {
                r.passenger_vehicles.remove(&7);
                r.passenger_vehicles.insert(
                    903,
                    PassengerSeat {
                        vehicle: 900,
                        index: 0,
                    },
                );
                r.camera = Some(crate::game::remote_camera::ServerCamera::Entity(903));
            }
            assert_eq!(
                game.remote_object_hit(true).map(|h| h.id),
                Some(outside_falling_id as i32)
            );
            assert!(game.targeting_entity_hit(falling_ref).is_none());
            assert!(
                game.targeting_entity_hit(game.entity(outside_falling_id).unwrap())
                    .is_some()
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn client_host_crosshair_living_gates_on_client_window_title_and_player() {
    use crate::game::execution_role::ExecutionRole;
    use mod_api::prelude::ClientViewClientHost;

    with_interaction_game(true, |game| {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Setup);
        game.set_mode_id(0);
        game.yaw = 0.0;
        game.pitch = 0.0;

        // Empty crosshair: false.
        assert!(!ClientViewClientHost::crosshair_living(game));

        let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        game.mobs.push(horizon_client::mobs::Mob::new(
            950,
            cow,
            Vec3::new(0.5, 65.0, 4.5),
            0.0,
        ));
        assert_eq!(game.crosshair_living(), Some(true));
        assert!(ClientViewClientHost::crosshair_living(game));

        // Server execution role: host API is false while internal HUD path stays unchanged.
        game.options.execution_role = ExecutionRole::IntegratedServer;
        assert!(!ClientViewClientHost::crosshair_living(game));
        assert_eq!(game.crosshair_living(), Some(true));
        game.options.execution_role = ExecutionRole::Client;
        assert!(ClientViewClientHost::crosshair_living(game));

        // Title screen: host API is false.
        game.title = Some(game.new_title(std::path::PathBuf::from("saves")));
        assert!(!ClientViewClientHost::crosshair_living(game));
        game.title = None;
        assert!(ClientViewClientHost::crosshair_living(game));

        // No local player: host API is false.
        let saved_player = game.player.take();
        assert!(!ClientViewClientHost::crosshair_living(game));
        game.player = saved_player;
        assert!(ClientViewClientHost::crosshair_living(game));
    });
}
