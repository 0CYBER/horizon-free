use super::{ridden_known_movement, vehicle_driver};
use crate::game::Game;
use horizon_client::chunk::Chunk;
use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
use horizon_core::geometry::Vec3;
use horizon_core::position::ChunkPos;
use horizon_protocol::packets::{configuration::ClientInformation, play};
use std::sync::{Arc, atomic::AtomicI32, mpsc};

fn movement_resource_root() -> std::path::PathBuf {
    std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        })
}

fn forceload_origin(game: &mut Game<'_>, chunk: Chunk) {
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
}

fn forceload_stone_floor(game: &mut Game<'_>) {
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap()
        .0;
    let mut chunk = Chunk::empty(0, 0);
    for x in 0..16 {
        for z in 0..16 {
            chunk.set(x, 199, z, stone);
        }
    }
    forceload_origin(game, chunk);
}

fn host_vehicle_game(game: &mut Game<'_>, motd: &str, max_players: usize) {
    game.lan_host(
        super::super::lan::LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        NetConfig {
            announce: false,
            ..NetConfig::loopback(0, motd.into(), max_players)
        },
        HubConfig {
            default_game_mode: 0,
            guest_commands: true,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();
}

/// What a server tick takes of the vehicle `conn` drives (`tickPlayer`).
fn take_vehicle(game: &mut Game<'_>, conn: u32) {
    let id = game.lan.as_ref().unwrap().hub.guest(conn).unwrap().vehicle;
    let first = id.and_then(|id| {
        let at = game
            .boats
            .iter()
            .find(|b| b.id == id)
            .map(|b| b.position)
            .or_else(|| game.mobs.iter().find(|m| m.id == id).map(|m| m.position))?;
        Some((id, [at.x, at.y, at.z]))
    });
    let host = game.lan.as_mut().unwrap();
    host.hub
        .update_guest(conn, |g| g.vehicle_first_good = first);
}

/// One move in a server tick of its own.
fn tick_then_move(game: &mut Game<'_>, conn: u32, p: &play::MoveVehicleRequest) {
    take_vehicle(game, conn);
    game.guest_move_vehicle(conn, p);
}

fn guest(conn: u32, uuid: u128) -> Guest {
    guest_with_packets(conn, uuid).0
}

/// A guest and what is sent to it.
fn guest_with_packets(conn: u32, uuid: u128) -> (Guest, mpsc::Receiver<horizon_client::lan::Out>) {
    let (tx, rx) = mpsc::channel();
    let mut g = Guest::new(
        Joined {
            conn,
            uuid,
            name: format!("Rider{conn}"),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        1000 + conn as i32,
        [4.5, 200.0, 4.5],
        2,
    );
    g.dimension = "minecraft:overworld".into();
    g.placed = true;
    g.loaded = true;
    // PlayerLoaded came in: its moves count.
    g.load_timeout = 0;
    (g, rx)
}

/// `ServerPlayer.getKnownMovement` of a rider that is not at the reins: it
/// takes the vehicle's (`Entity.getKnownSpeed`), the move its controlling
/// passenger's client sent for it (`handleMoveVehicle` →
/// `handlePlayerKnownMovement`). A rider sends no position of its own, so
/// the second seat of a boat has nothing of its own to carry: a spear
/// charge there reads the boat's speed, as the driver's does (#17092).
#[test]
fn a_passenger_that_does_not_drive_takes_its_vehicles_move() {
    let (mut passenger, _) = guest_with_packets(2, 21);
    let (mut driver, _) = guest_with_packets(3, 22);
    (driver.vehicle, driver.vehicle_order) = (Some(7), 1);
    (passenger.vehicle, passenger.vehicle_order) = (Some(7), 2);
    driver.known_movement = [0.3, 0.0, 0.0];
    assert_eq!(
        passenger.known_movement, [0.0; 3],
        "a rider that drives nothing sent no move of its own"
    );
    let guests = [passenger, driver];
    assert_eq!(
        vehicle_driver(&guests, 7),
        Some(3),
        "the one that got in first drives it"
    );
    assert_eq!(
        ridden_known_movement(&guests, 2, 7),
        Some(Vec3::new(0.3, 0.0, 0.0)),
        "the second seat carries the boat's move"
    );
    assert_eq!(
        ridden_known_movement(&guests, 3, 7),
        None,
        "the driver's known movement is the one it sent"
    );
    assert_eq!(
        ridden_known_movement(&guests, 2, 9),
        None,
        "a passenger of another vehicle takes nothing from it"
    );
}

/// `Game::known_player_movement` of a guest on a mob: a ride vanilla hands
/// no player the reins of — no saddle, no carrot on a stick, whatever a
/// `/ride` puts a player on — takes the mount's own move of the tick
/// (`ServerPlayer.getKnownSpeed` → `Entity.getKnownSpeed` →
/// `Entity.lastKnownSpeed`), where the rider carries nothing of its own; a
/// ride it does steer keeps the move its client sent for the mount
/// (#17092). The game is built from the prepared vanilla data
/// `test_fixtures::vanilla` reads — `HORIZON_TEST_RESOURCES`, else the
/// checkout's `.local` — so it runs in the daily prepared-resource tier.
#[test]
#[ignore = "daily"]
fn a_mount_nobody_steers_carries_its_rider_with_its_own_move() {
    let root = movement_resource_root();
    if !root.join("movement-properties.nbt").exists() {
        return;
    }
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!(
            "horizon-unsaddled-mount-unit-{}",
            std::process::id()
        ))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_origin(&mut game, Chunk::empty(0, 0));
    assert!(game.run_command("summon minecraft:horse 4.5 200 4.5 {NoAI:1b,Tame:1b}"));
    let horse = game.mobs[0].id;
    // The move the horse made in the tick, `Entity.computeSpeed`'s
    // `lastKnownSpeed`: from where it stood to where it stands now, a
    // canter's 0.2 blocks a tick.
    game.mobs[0].previous = Vec3::new(4.5, 200.0, 4.5);
    game.mobs[0].position = Vec3::new(4.7, 200.0, 4.5);
    host_vehicle_game(&mut game, "unsaddled-mount-test", 3);
    let mut host = game.lan.take().unwrap();
    let (mut rider, _) = guest_with_packets(2, 21);
    (rider.vehicle, rider.vehicle_order) = (Some(horse), 1);
    // The move such a rider's client sends for its mount when it does
    // steer it (`handleMoveVehicle`).
    rider.known_movement = [0.3, 0.0, 0.0];
    host.hub.guests.push(rider);
    game.lan = Some(host);
    // Nobody steers an unsaddled horse (`AbstractHorse.getControllingPassenger`
    // is null), so the charge carries the horse's own move.
    let seen = game.as_guest(2, |g| g.known_player_movement()).unwrap();
    assert!(
        (seen.x - 0.2).abs() < 1.0e-9 && seen.y == 0.0 && seen.z == 0.0,
        "a mount nobody steers charges with its own move: {seen:?}"
    );
    // A second guest does not turn the first rider into a controlling
    // passenger while the horse is still unsaddled.
    let (mut passenger, _) = guest_with_packets(3, 22);
    (passenger.vehicle, passenger.vehicle_order) = (Some(horse), 2);
    game.lan.as_mut().unwrap().hub.guests.push(passenger);
    let seen = game.as_guest(3, |g| g.known_player_movement()).unwrap();
    assert!(
        (seen.x - 0.2).abs() < 1.0e-9 && seen.y == 0.0 && seen.z == 0.0,
        "the second passenger also takes the unsteered mount's own move: {seen:?}"
    );
    // Saddled, with its rider at the reins (`equine::controlled`): the move
    // that rider's client sent, not the mount's.
    game.mobs[0].extra.set_saddled(true);
    game.mobs[0].rider = Some(horizon_client::mobs::equine::Rider {
        client: true,
        ..Default::default()
    });
    let seen = game.as_guest(2, |g| g.known_player_movement()).unwrap();
    assert!(
        (seen.x - 0.3).abs() < 1.0e-9 && seen.y == 0.0 && seen.z == 0.0,
        "a rider at the reins charges with its own move: {seen:?}"
    );
    let seen = game.as_guest(3, |g| g.known_player_movement()).unwrap();
    assert!(
        (seen.x - 0.3).abs() < 1.0e-9 && seen.y == 0.0 && seen.z == 0.0,
        "the second passenger takes the controlling rider's client move: {seen:?}"
    );
}
/// #21285: a spear charge on horseback damages the mob charged into,
/// as it does on foot: the rider at the reins carries the move its
/// client sent for the mount, and the charge lands.
#[test]
#[ignore = "daily"]
fn a_spear_charge_on_horseback_damages_the_mob_charged_into() {
    use horizon_client::mobs::Species;
    let root = movement_resource_root();
    if !root.join("movement-properties.nbt").exists() {
        return;
    }
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-mounted-spear-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_origin(&mut game, Chunk::empty(0, 0));
    assert!(game.run_command("summon minecraft:horse 4.5 200 4.5 {NoAI:1b,Tame:1b}"));
    let horse = game.mobs[0].id;
    game.mobs[0].extra.set_saddled(true);
    game.mobs[0].rider = Some(horizon_client::mobs::equine::Rider {
        client: true,
        ..Default::default()
    });
    assert!(game.run_command("summon minecraft:pig 7.5 200 4.5 {NoAI:1b}"));
    let pig = game
        .mobs
        .iter()
        .find(|m| m.species() == Species::Pig)
        .unwrap()
        .id;
    let pig_health = game.mobs.iter().find(|m| m.id == pig).unwrap().health;
    host_vehicle_game(&mut game, "mounted-spear-test", 3);
    let mut host = game.lan.take().unwrap();
    let (mut rider, _) = guest_with_packets(2, 21);
    (rider.vehicle, rider.vehicle_order) = (Some(horse), 1);
    rider.known_movement = [0.1, 0.0, 0.0];
    rider.position = [4.5, 201.6, 4.5];
    rider.yaw = -90.0;
    rider.pitch = 40.0;
    rider.inventory[0] = Some(horizon_client::items::ItemStack::new(
        "minecraft:iron_spear",
        1,
    ));
    rider.selected = 0;
    host.hub.guests.push(rider);
    game.lan = Some(host);
    game.as_guest(2, |g| {
        g.using = Some((0, 100));
    });
    // First contact at a walk: too slow to damage, and no stab is
    // made, so no contact cooldown starts either.
    game.tick_guests();
    assert_eq!(
        game.mobs.iter().find(|m| m.id == pig).unwrap().health,
        pig_health,
        "too slow to damage"
    );
    // At a gallop the same pig, still in reach, is charged.
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |g| g.known_movement = [0.45, 0.0, 0.0]);
    game.tick_guests();
    let pig_after = game.mobs.iter().find(|m| m.id == pig).unwrap();
    assert!(
        pig_after.health < pig_health,
        "the mounted charge damaged the pig: {} -> {}",
        pig_health,
        pig_after.health
    );
}

/// vanilla's `containsInvalidValues`: only a NaN coordinate or a non-finite rotation is invalid.
#[test]
fn only_a_nan_coordinate_or_a_non_finite_rotation_is_invalid() {
    use super::contains_invalid_values as invalid;
    assert!(!invalid([1.0, 64.0, -3.5], 90.0, 10.0));
    for at in [f64::INFINITY, f64::NEG_INFINITY] {
        assert!(!invalid([at, 64.0, 0.0], 0.0, 0.0), "x {at}");
        assert!(!invalid([0.0, at, 0.0], 0.0, 0.0), "y {at}");
        assert!(!invalid([0.0, 64.0, at], 0.0, 0.0), "z {at}");
    }
    assert!(invalid([f64::NAN, 64.0, 0.0], 0.0, 0.0));
    assert!(invalid([0.0, f64::NAN, 0.0], 0.0, 0.0));
    assert!(invalid([0.0, 64.0, f64::NAN], 0.0, 0.0));
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(invalid([0.0, 64.0, 0.0], bad, 0.0), "yaw {bad}");
        assert!(invalid([0.0, 64.0, 0.0], 0.0, bad), "pitch {bad}");
    }
}

/// `Game::known_player_movement` of a passenger that is not its vehicle's
/// controlling passenger: a spear charge in a boat's second seat carries
/// the boat's move (`ServerPlayer.getKnownMovement` →
/// `Entity.getKnownSpeed`), the one the driver's client sent, and not the
/// nothing a rider sends of its own (#17092). The game is built from the
/// prepared vanilla data `test_fixtures::vanilla` reads —
/// `HORIZON_TEST_RESOURCES`, else the checkout's `.local` — so it runs in
/// the daily prepared-resource tier.
#[test]
#[ignore = "daily"]
fn a_second_seats_charge_carries_the_boats_move() {
    let root = movement_resource_root();
    if !root.join("movement-properties.nbt").exists() {
        return;
    }
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-second-seat-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_origin(&mut game, Chunk::empty(0, 0));
    assert!(game.run_command("summon minecraft:oak_boat 4.5 200 4.5"));
    let boat = game.boats[0].id;
    host_vehicle_game(&mut game, "second-seat-test", 3);
    let mut host = game.lan.take().unwrap();
    let (mut passenger, _) = guest_with_packets(2, 21);
    let (mut driver, _) = guest_with_packets(3, 22);
    (passenger.vehicle, passenger.vehicle_order) = (Some(boat), 2);
    (driver.vehicle, driver.vehicle_order) = (Some(boat), 1);
    // What the driver's client sent for the boat (`handleMoveVehicle`).
    driver.known_movement = [0.3, 0.0, 0.0];
    host.hub.guests.push(passenger);
    host.hub.guests.push(driver);
    game.lan = Some(host);
    let seen = game.as_guest(2, |g| g.known_player_movement()).unwrap();
    assert!(
        (seen.x - 0.3).abs() < 1.0e-9 && seen.y == 0.0 && seen.z == 0.0,
        "the second seat charges with the boat's move: {seen:?}"
    );
}

/// Two players in one boat: the one that got in first drives it
/// (`getControllingPassenger`), whichever joined the server first. Its
/// client hears it sits first, and only its moves count; the second
/// seat's client, which still sends where it sees the boat, used to put
/// the boat back every tick (#11541).
#[test]
#[ignore = "daily"]
fn the_first_rider_in_drives_the_boat() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-boat-driver-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_stone_floor(&mut game);
    assert!(game.run_command("summon minecraft:oak_boat 4.5 200 4.5"));
    let boat = game.boats[0].id;
    let start = game.boats[0].position;
    host_vehicle_game(&mut game, "boat-driver-test", 3);
    let mut host = game.lan.take().unwrap();
    // The second seat's player joined the server first; the driver got
    // into the boat first.
    let (mut passenger, mut driver) = (guest(2, 21), guest(3, 22));
    (driver.vehicle, driver.vehicle_order) = (Some(boat), 1);
    (passenger.vehicle, passenger.vehicle_order) = (Some(boat), 2);
    let (passenger_id, driver_id) = (passenger.entity_id, driver.entity_id);
    host.hub.guests.push(passenger);
    host.hub.guests.push(driver);

    let mut seated: Vec<_> = host
        .hub
        .guests
        .iter()
        .filter_map(|g| Some((g.vehicle_order, g.vehicle?, g.entity_id)))
        .collect();
    seated.sort_by_key(|&(order, ..)| order);
    let guests: Vec<_> = seated
        .into_iter()
        .map(|(_, vehicle, id)| (vehicle, id))
        .collect();
    game.lan_riding(&guests, &mut host.hub.riding);
    assert_eq!(
        host.hub.riding.passengers(boat as i32),
        [driver_id, passenger_id],
        "the driver sits first"
    );

    let move_to = |x: f64| play::MoveVehicleRequest {
        position: [x, start.y, start.z],
        yaw: 0.0,
        pitch: 0.0,
        on_ground: true,
    };
    game.lan = Some(host);
    tick_then_move(&mut game, 2, &move_to(start.x + 0.3));
    assert_eq!(
        game.boats[0].position, start,
        "the second seat moves nothing"
    );
    tick_then_move(&mut game, 3, &move_to(start.x + 0.3));
    assert!(
        (game.boats[0].position.x - (start.x + 0.3)).abs() < 1.0e-9,
        "the driver moves the boat: {:?}",
        game.boats[0].position
    );
    // The server boat keeps no motion (vanilla `AbstractBoat.tick`'s
    // non-authoritative branch zeroes it): the tracker broadcasts this
    // velocity, so storing the client's displacement would feed the
    // `floatBoat` snap displacement back to the driver on land→water
    // entry and plunge the boat under water, where it sticks.
    assert_eq!(
        game.boats[0].velocity,
        Vec3::ZERO,
        "no displacement stored as the boat's motion"
    );
    // `ServerPlayer.getKnownMovement` of the second seat: it does not
    // drive the boat, so it takes the vehicle's (`Entity.getKnownSpeed`)
    // — the move the driver's client sent. A rider sends no position of
    // its own, and a spear charge reads this as the speed it stabs with
    // (`KineticWeapon.getMotion`), so without it the second seat stabbed
    // as if it stood still.
    let seen = game.as_guest(2, |g| g.known_player_movement());
    let [x, y, z] = seen.map(|m| [m.x, m.y, m.z]).unwrap();
    assert!(
        (x - 0.3).abs() < 1.0e-9 && y == 0.0 && z == 0.0,
        "the second seat's charge carries the boat's move: {seen:?}"
    );
    // A snap-like vertical displacement (the `floatBoat` snap on
    // land→water entry) is accepted as a position but likewise leaves
    // the server boat with no motion to broadcast.
    tick_then_move(
        &mut game,
        3,
        &play::MoveVehicleRequest {
            position: [start.x + 0.6, start.y + 0.5, start.z],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
        },
    );
    assert_eq!(
        game.boats[0].position.y,
        start.y + 0.5,
        "the vertical move is accepted"
    );
    assert_eq!(
        game.boats[0].velocity,
        Vec3::ZERO,
        "a snap-like vertical displacement is not stored either"
    );
    // handleMoveVehicle's `vehicle.move` runs AbstractBoat.checkFallDamage:
    // a boat that lands on the ground (a fall loaded from its save, here)
    // has no fall left.
    game.boats.update(0, |b| b.fall_distance = 5.0);
    tick_then_move(&mut game, 3, &move_to(start.x + 0.6));
    assert_eq!(
        game.boats[0].fall_distance, 0.0,
        "a guest's boat on the ground"
    );
    // `AbstractBoat.tick` still runs `applyEffectsFromBlocks` on the server
    // for the boat its guest drives: `WebBlock.entityInside` resets the fall
    // (`Entity.makeStuckInBlock`).
    let cobweb = game
        .pack
        .assets
        .registry
        .default_state("minecraft:cobweb")
        .unwrap();
    let p = game.boats[0].position;
    game.world
        .set(
            p.x.floor() as i32,
            p.y.floor() as i32,
            p.z.floor() as i32,
            cobweb,
        )
        .unwrap();
    game.boats.update(0, |b| b.fall_distance = 4.0);
    tick_then_move(
        &mut game,
        3,
        &play::MoveVehicleRequest {
            position: [p.x, p.y, p.z],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
        },
    );
    assert_eq!(game.boats[0].fall_distance, 4.0, "still falling");
    game.tick_boats();
    assert_eq!(
        game.boats[0].fall_distance, 0.0,
        "a cobweb resets the fall of a boat its guest drives"
    );
    // `clientVehicleIsFloating`: a boat held in the air with nothing around
    // it floats -- unless it is NoGravity, which never floats.
    for _ in 0..20 {
        let cur = game.boats[0].position;
        tick_then_move(
            &mut game,
            3,
            &play::MoveVehicleRequest {
                position: [cur.x, cur.y + 0.5, cur.z],
                yaw: 0.0,
                pitch: 0.0,
                on_ground: false,
            },
        );
    }
    let level = |game: &mut Game<'_>| {
        let cur = game.boats[0].position;
        tick_then_move(
            game,
            3,
            &play::MoveVehicleRequest {
                position: [cur.x, cur.y, cur.z],
                yaw: 0.0,
                pitch: 0.0,
                on_ground: false,
            },
        );
    };
    level(&mut game);
    assert!(
        game.lan.as_ref().unwrap().hub.guests[1].vehicle_floating,
        "a boat held in the air floats"
    );
    game.boats.update(0, |b| b.no_gravity = true);
    level(&mut game);
    assert!(
        !game.lan.as_ref().unwrap().hub.guests[1].vehicle_floating,
        "a NoGravity boat never floats"
    );
}

/// `ServerLevel.tickPassenger` still seats the other passenger when a
/// guest's client supplies the boat's movement.
#[test]
#[ignore = "daily"]
fn a_cloud_follows_a_guest_driven_boat_only_when_it_ticks() {
    let root = movement_resource_root();
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-boat-cloud-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_stone_floor(&mut game);
    assert!(game.run_command("summon oak_boat 4.5 200 4.5"));
    let boat = game.boats[0].id;
    host_vehicle_game(&mut game, "boat-cloud-test", 2);
    let mut driver = guest(2, 21);
    (driver.vehicle, driver.vehicle_order) = (Some(boat), 1);
    game.lan.as_mut().unwrap().hub.guests.push(driver);
    game.settings.simulation_distance = 4;
    game.update_chunk_tickets();
    assert!(game.run_command("summon area_effect_cloud 4.5 200 4.5 {Duration:600}"));
    assert!(
        game.run_command("ride @e[type=area_effect_cloud,limit=1] mount @e[type=oak_boat,limit=1]")
    );

    tick_then_move(
        &mut game,
        2,
        &play::MoveVehicleRequest {
            position: [10.5, 200.0, 4.5],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
        },
    );
    assert_eq!(
        game.boats[0].position.x, 10.5,
        "the server accepted the move"
    );
    assert!(game.entity_ticking_area()(10, 4));
    game.position_saved_passengers();
    assert_eq!(
        game.breath_clouds[0].at[0], 4.5,
        "a move packet is not a tick"
    );
    game.tick_boats();
    game.position_saved_passengers();
    assert_eq!(
        game.breath_clouds[0].at[0], 10.5,
        "the cloud followed the boat"
    );

    // A guest in the boat alone must not wake a vehicle outside the ticking area.
    let seat = game.breath_clouds[0].at;
    game.ticks += 1;
    game.boats.update(0, |b| b.position.x = 136.5);
    assert!(!game.entity_ticking_area()(136, 4));
    game.tick_boats();
    game.position_saved_passengers();
    assert_eq!(game.breath_clouds[0].at, seat);
}

/// `ServerExplosion.hurtEntities`: the push of a boat a player drives goes to that player's
/// client, which moves the boat; an empty boat takes its push here. The driver, a passenger, gets
/// none of their own (`Entity.isPushedByExplosions`).
#[test]
#[ignore = "daily"]
fn a_blast_sends_a_driven_boats_push_to_its_driver() {
    use horizon_protocol::packets::play::Clientbound as C;
    let root = movement_resource_root();
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-boat-blast-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_stone_floor(&mut game);
    for z in ["4.5", "10.5"] {
        // Invulnerable: this near, the blast would break them.
        assert!(game.run_command(&format!("summon oak_boat 4.5 200 {z} {{Invulnerable:1b}}")));
    }
    let boat = game.boats[0].id;
    host_vehicle_game(&mut game, "boat-blast-test", 2);
    let (mut driver, sent) = guest_with_packets(2, 21);
    (driver.vehicle, driver.vehicle_order) = (Some(boat), 1);
    game.lan.as_mut().unwrap().hub.guests.push(driver);
    while sent.try_recv().is_ok() {}

    game.explode(None, [4.5, 200.0, 7.5], 2.0, Default::default())
        .unwrap();

    let speeds: Vec<_> = game.boats.iter().map(|b| b.velocity.z).collect();
    assert_eq!(speeds[0], 0.0, "the server leaves the driven boat alone");
    assert!(speeds[1] > 0.1, "{speeds:?}");
    let pushes: Vec<_> = sent
        .try_iter()
        .filter_map(|out| match out {
            horizon_client::lan::Out::Packet(body) => {
                let mut r = horizon_protocol::buf::Reader::new(&body);
                let id = r.varint().unwrap();
                match C::decode(id, r.rest()) {
                    Ok(C::AddEntityMotion(p)) => Some((p.id, p.impulse[2])),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect();
    // Both boats stand three blocks from the blast: the same push the other way.
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    let (pushed, push) = pushes[0];
    assert_eq!(pushed, boat as i32);
    assert!((push + speeds[1]).abs() < 0.001, "{push} {speeds:?}");
}

/// `AbstractBoat` seats a player a third of its height up (`getPassengerAttachmentPoint`), less
/// that player's own attachment, also when the packet comes outside the guest's turn.
#[test]
#[ignore = "daily"]
fn a_guest_sits_in_the_boat_it_steers_at_its_own_scale() {
    let root = movement_resource_root();
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-boat-scale-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_origin(&mut game, Chunk::empty(0, 0));
    host_vehicle_game(&mut game, "boat-scale-test", 2);
    let start = Vec3::new(3.5, 205.5, 4.5);
    let boat = crate::game::boats::Boat::new(7, "oak".into(), start, 0.0);
    game.boats.push(boat);
    let mut driver = guest(2, 21);
    (driver.vehicle, driver.vehicle_order) = (Some(7), 1);
    driver.vehicle_good = Some(start.components());
    game.lan.as_mut().unwrap().hub.guests.push(driver);
    for (scale, below) in [(1.0, 0.6), (2.0, 1.2)] {
        game.as_guest(2, |game| game.player.as_mut().unwrap().scale = scale)
            .unwrap();
        let packet = play::MoveVehicleRequest {
            position: [3.5, 205.375, 4.5],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
        };
        tick_then_move(&mut game, 2, &packet);
        let y = game.lan.as_ref().unwrap().hub.guest(2).unwrap().position[1];
        assert!(
            (y - (205.375 + 0.1875 - below)).abs() < 1e-6,
            "{scale}: {y}"
        );
    }
}

/// The move of a guest's last packet presses what it passed once.
#[test]
#[ignore = "daily"]
fn a_guest_boat_without_a_new_packet_passes_nothing() {
    let root = movement_resource_root();
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-boat-wire-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_stone_floor(&mut game);
    assert!(game.run_command("summon oak_boat 4.5 200 4.5"));
    let boat = game.boats[0].id;
    host_vehicle_game(&mut game, "boat-wire-test", 2);
    let mut driver = guest(2, 21);
    (driver.vehicle, driver.vehicle_order) = (Some(boat), 1);
    game.lan.as_mut().unwrap().hub.guests.push(driver);
    game.settings.simulation_distance = 4;
    game.update_chunk_tickets();
    let registry = &game.pack.assets.registry;
    let wire = registry.default_state("minecraft:tripwire").unwrap();
    let pressed = |game: &Game| {
        let state = game.world.block(7, 200, 4);
        game.pack.assets.registry.state(state).unwrap().properties["powered"] == "true"
    };

    game.world.set(7, 200, 4, wire).unwrap();
    tick_then_move(
        &mut game,
        2,
        &play::MoveVehicleRequest {
            position: [10.5, 200.0, 4.5],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
        },
    );
    game.tick_boats();
    game.tick_entity_contacts().unwrap();
    assert!(pressed(&game));

    game.world.set(7, 200, 4, wire).unwrap();
    game.ticks += 1;
    game.tick_boats();
    game.tick_entity_contacts().unwrap();
    assert!(!pressed(&game));
}

/// AbstractBoat.tick runs the block passes on both sides of a ride. Only
/// the authority counts the drop there. The server checks its guest's
/// packets before it knows which blocks the boat crossed.
#[test]
#[ignore = "daily"]
fn a_boats_fall_uses_the_water_or_web_crossed_between_packets() {
    use crate::game::boats::Boat;
    let root = movement_resource_root();
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-boat-fall-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_origin(&mut game, Chunk::empty(0, 0));
    host_vehicle_game(&mut game, "boat-fall-test", 2);
    let mut driver = guest(2, 21);
    (driver.vehicle, driver.vehicle_order) = (Some(7), 1);
    game.lan.as_mut().unwrap().hub.guests.push(driver);

    let start = Vec3::new(3.5, 205.5, 4.5);
    let air = game
        .pack
        .assets
        .registry
        .default_state("minecraft:air")
        .unwrap();
    // At z=6 only the straight line between the endpoints crosses the
    // block. The packet's axis-ordered path goes around it.
    for (name, z, after_effects, next) in [
        ("minecraft:water", 4, 4.125, 0.0),
        ("minecraft:cobweb", 4, 0.0, 0.0),
        ("minecraft:water", 6, 4.125, 4.125),
        ("minecraft:cobweb", 6, 4.125, 4.125),
    ] {
        let dz = if z == 4 { 0.0 } else { 4.0 };
        let packet = play::MoveVehicleRequest {
            position: [8.5, 205.375, start.z + dz],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
        };
        let state = game.pack.assets.registry.default_state(name).unwrap();
        game.world.set(6, 205, z, state).unwrap();
        let mut boat = Boat::new(7, "oak".into(), start, 0.0);
        boat.fall_distance = 4.0;
        boat.velocity = Vec3::new(5.0, -0.125, dz);
        let moved = game.tick_boat(boat.clone(), false);
        assert!(moved.position.x > 7.75 && moved.position.y < start.y);
        if z == 6 && name == "minecraft:water" {
            // The second pass touches water after counting the drop.
            assert!((moved.fall_distance - 4.165).abs() < 1e-8);
        } else {
            assert_eq!(moved.fall_distance, 0.0, "server move through {name}");
        }

        boat.velocity = Vec3::ZERO;
        game.boats.clear();
        game.boats.push(boat);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(2, |g| g.vehicle_good = Some(start.components()))
            .unwrap();
        tick_then_move(&mut game, 2, &packet);
        assert_eq!(game.boats[0].position.x, 8.5);
        assert_eq!(game.boats[0].fall_distance, 4.125, "packet before {name}");
        game.tick_boats();
        assert_eq!(game.boats[0].fall_distance, after_effects, "crossed {name}");
        tick_then_move(&mut game, 2, &packet);
        assert_eq!(game.boats[0].fall_distance, next, "next check after {name}");
        game.world.set(6, 205, z, air).unwrap();
    }
}

#[test]
#[ignore = "daily"]
fn reboarding_after_an_undriven_tick_does_not_replay_a_web_crossing() {
    use crate::game::boats::Boat;
    let root = movement_resource_root();
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-boat-reboard-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_origin(&mut game, Chunk::empty(0, 0));
    host_vehicle_game(&mut game, "boat-reboard-test", 2);
    let start = Vec3::new(3.5, 205.5, 4.5);
    let mut driver = guest(2, 21);
    (driver.vehicle, driver.vehicle_order) = (Some(7), 1);
    driver.vehicle_good = Some(start.components());
    game.lan.as_mut().unwrap().hub.guests.push(driver);
    let mut boat = Boat::new(7, "oak".into(), start, 0.0);
    boat.no_gravity = true;
    boat.fall_distance = 4.0;
    game.boats.push(boat);
    assert!(game.run_command("setblock 6 205 4 cobweb"));
    tick_then_move(
        &mut game,
        2,
        &play::MoveVehicleRequest {
            position: [8.5, 205.375, 4.5],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
        },
    );
    assert_eq!(game.boats[0].fall_distance, 4.125);
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(2, Guest::stop_riding)
        .unwrap();
    game.tick_boats();
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(2, |g| g.vehicle = Some(7))
        .unwrap();
    game.tick_boats();
    assert_eq!(game.boats[0].fall_distance, 4.125);
    assert_eq!(game.boats[0].stuck, Vec3::ZERO);
}

/// The SMP land→water sink (#23894): the driver's client ticks its boat,
/// sends each new place with `guest_move_vehicle`, and applies the
/// server boat's velocity whenever the tracker would broadcast it (only
/// changes are sent). Paddling off the stone shore into the water must
/// float at the surface, never go under: with the displacement stored
/// as motion, the `floatBoat` snap displacement comes back as a
/// downward velocity and the boat plunges in and sticks on the seabed.
#[test]
#[ignore = "daily"]
fn a_guest_boat_paddled_from_land_into_water_floats() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-boat-loop-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    let registry = &game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    let water = registry.default_state("minecraft:water").unwrap();
    for cz in 0..3 {
        game.world.chunks.insert(
            (0, cz),
            Arc::new(horizon_client::chunk::Chunk::empty(0, cz)),
        );
    }
    // Stone shore with its top at 200 for z < 8, then seabed top at 199
    // under one water block (surface at 199 + 8/9).
    for x in 0..10 {
        for z in 0..40 {
            if z < 8 {
                game.world.set(x, 199, z, stone).unwrap();
            } else {
                game.world.set(x, 198, z, stone).unwrap();
                game.world.set(x, 199, z, water).unwrap();
            }
        }
    }
    let start = Vec3::new(4.5, 200.0, 4.5);
    game.boats
        .push(crate::game::boats::Boat::new(7, "oak".into(), start, 0.0));
    host_vehicle_game(&mut game, "boat-loop-test", 3);
    let mut host = game.lan.take().unwrap();
    let mut driver = guest(2, 21);
    (driver.vehicle, driver.vehicle_order) = (Some(7), 1);
    host.hub.guests.push(driver);
    game.lan = Some(host);
    let mut client = crate::game::boats::Boat::new(7, "oak".into(), start, 0.0);
    client.input = [false, false, true, false];
    let mut sent = Vec3::ZERO;
    let mut entered = false;
    for _ in 0..120 {
        client = game.tick_boat(client, true);
        tick_then_move(
            &mut game,
            2,
            &play::MoveVehicleRequest {
                position: [client.position.x, client.position.y, client.position.z],
                yaw: client.yaw,
                pitch: 0.0,
                on_ground: client.on_ground,
            },
        );
        let server_velocity = game.boats[0].velocity;
        if server_velocity != sent {
            client.velocity = server_velocity;
            sent = server_velocity;
        }
        entered |= client.status == crate::game::boats::Status::InWater;
        assert!(
            !entered || client.status != crate::game::boats::Status::UnderWater,
            "the boat went under water at y={}",
            client.position.y
        );
    }
    assert_eq!(client.status, crate::game::boats::Status::InWater);
    // The surface (summed in float as vanilla does) less the depth at
    // which buoyancy balances gravity: 0.65 × the 0.5625 hull height.
    let surface = f64::from(199.0_f32 + 8.0 / 9.0);
    let expected = surface - 0.65 * 0.5625;
    assert!(
        (client.position.y - expected).abs() < 0.002,
        "floating at {}, expected {expected}",
        client.position.y
    );
    assert_eq!(game.boats[0].velocity, Vec3::ZERO);
}

/// handleMoveVehicle for a horse its guest's client moves: `vehicle.move`
/// leaves the fall alone (the server isn't the mount's authority), then
/// `doCheckFallDamage` with the client's move and ground adds each drop and,
/// on the ground, lands the horse: `AbstractHorse.causeFallDamage` of the
/// whole fall. The horse used to keep no fall at all (#13042).
#[test]
#[ignore = "daily"]
fn a_guests_horse_falls_and_lands() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-horse-fall-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap()
        .0;
    let cobweb = game
        .pack
        .assets
        .registry
        .default_state("minecraft:cobweb")
        .unwrap()
        .0;
    let mut chunk = Chunk::empty(0, 0);
    for x in 0..16 {
        for z in 0..16 {
            chunk.set(x, 199, z, stone);
        }
    }
    // A short accepted move into the first cobweb, then a rejected move
    // through the second one into the wall.
    chunk.set(6, 205, 4, cobweb);
    chunk.set(9, 205, 4, cobweb);
    for y in 205..=207 {
        chunk.set(11, y, 4, stone);
    }
    forceload_origin(&mut game, chunk);
    assert!(game.run_command("summon minecraft:horse 4.5 210 4.5 {NoAI:1b,Tame:1b}"));
    let horse = game.mobs[0].id;
    game.mobs[0].extra.set_saddled(true);
    game.mobs[0].rider = Some(horizon_client::mobs::equine::Rider {
        client: true,
        ..Default::default()
    });
    host_vehicle_game(&mut game, "horse-fall-test", 3);

    let (mut rider, packets) = guest_with_packets(2, 21);
    (rider.vehicle, rider.vehicle_order) = (Some(horse), 1);
    game.lan.as_mut().unwrap().hub.guests.push(rider);
    // What the landing should do: the horse's own fall damage for the whole drop.
    let mut twin = game.mobs[0].clone();
    twin.cause_fall_damage_from(
        &game.loop_context,
        &mut crate::health::TestLevel::new(0).level(),
        10.0,
        1.0,
        horizon_world::block_landing::LandingDamage::Fall,
        &mut Vec::new(),
    );
    assert!(
        twin.health < game.mobs[0].health,
        "a 10-block fall hurts a horse"
    );

    let move_to = |y: f64, on_ground: bool| play::MoveVehicleRequest {
        position: [4.5, y, 4.5],
        yaw: 0.0,
        pitch: 0.0,
        on_ground,
    };
    for y in [209.0, 207.0, 204.0] {
        tick_then_move(&mut game, 2, &move_to(y, false));
    }
    assert_eq!(game.mobs[0].position.y, 204.0, "the guest moves the horse");
    assert_eq!(
        game.mobs[0].fall_distance, 6.0,
        "each drop adds to the fall"
    );
    tick_then_move(&mut game, 2, &move_to(200.0, true));
    assert_eq!(game.mobs[0].fall_distance, 0.0, "the landing ends the fall");
    assert_eq!(
        game.mobs[0].health, twin.health,
        "the landing hurts as the fall does"
    );
    // propagateFallToPassengers: the rider's own causeFallDamage of the fall,
    // ceil((10 - 3) * 1) = 7.
    assert_eq!(
        game.lan.as_mut().unwrap().hub.guests[0].health,
        13.0,
        "the rider takes the fall too"
    );
    // LivingEntity.checkFallDamage sends the landing's block crumbs to every
    // player near, the rider too.
    let dust = packets.try_iter().any(|out| match out {
        horizon_client::lan::Out::Packet(body) => {
            let mut r = horizon_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            matches!(
                play::Clientbound::decode(id, r.rest()),
                Ok(play::Clientbound::LevelParticles(_))
            )
        }
        _ => false,
    });
    assert!(dust, "the guest sees the landing dust");

    let effects = |game: &mut Game<'_>| {
        let mut horse = game.mobs[0].clone();
        horse.apply_effects_from_blocks(&game.mob_world_base(&[]), &mut Vec::new());
        game.mobs[0] = horse;
    };
    let steer = |game: &mut Game<'_>, x, y| {
        tick_then_move(
            game,
            2,
            &play::MoveVehicleRequest {
                position: [x, y, 4.5],
                yaw: 0.0,
                pitch: 0.0,
                on_ground: false,
            },
        );
    };
    steer(&mut game, 5.25, 205.5);
    effects(&mut game);
    game.mobs[0].fall_distance = 4.0;
    steer(&mut game, 6.125, 205.375);
    assert_eq!(game.mobs[0].position.x, 6.125);
    // The packet checks the fall before LivingEntity.aiStep processes the
    // recorded move. Even a move shorter than a block reaches the cobweb.
    assert_eq!(game.mobs[0].fall_distance, 4.125);
    effects(&mut game);
    assert_eq!(game.mobs[0].fall_distance, 0.0);
    steer(&mut game, 7.875, 205.375);
    effects(&mut game);
    game.mobs[0].fall_distance = 4.0;
    steer(&mut game, 12.5, 205.375);
    assert_eq!(game.mobs[0].position.x, 7.875, "the move is put back");
    effects(&mut game);
    assert_eq!(
        game.mobs[0].fall_distance, 4.0,
        "a rejected move leaves no contact"
    );

    // The horse's side brushes water while its centre stays in the dry
    // column. The next fall check sees the water visited by the walk.
    let water = game
        .pack
        .assets
        .registry
        .default_state("minecraft:water")
        .unwrap();
    game.world.set(8, 205, 5, water).unwrap();
    steer(&mut game, 8.125, 205.25);
    effects(&mut game);
    assert_eq!(game.mobs[0].fall_distance, 4.125);
    steer(&mut game, 8.125, 205.25);
    assert_eq!(game.mobs[0].fall_distance, 0.0);
}

/// handleMoveVehicle's `vehicle.move(PLAYER, ...)` runs
/// `Entity.applyMovementEmissionAndPlaySound` on the server for a horse
/// its guest's client moves: `AbstractHorse.playStepSound` plays there
/// and reaches every player, the rider too (#20784). A ridden horse's
/// first five steps are `entity.horse.step_wood` whatever it walks on.
#[test]
#[ignore = "daily"]
fn a_guests_horse_steps_on_the_server() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-horse-steps-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_stone_floor(&mut game);
    assert!(game.run_command("summon minecraft:horse 1.5 200 4.5 {NoAI:1b,Tame:1b}"));
    let horse = game.mobs[0].id;
    game.mobs[0].extra.set_saddled(true);
    game.mobs[0].on_ground = true;
    game.mobs[0].rider = Some(horizon_client::mobs::equine::Rider {
        client: true,
        ..Default::default()
    });
    host_vehicle_game(&mut game, "horse-steps-test", 3);
    let (mut rider, _packets) = guest_with_packets(2, 21);
    (rider.vehicle, rider.vehicle_order) = (Some(horse), 1);
    game.lan.as_mut().unwrap().hub.guests.push(rider);
    game.audio.heard.clear();
    // Ten half-block moves east on the stone: 3 blocks of moveDist (×0.6).
    for step in 1..=10 {
        tick_then_move(
            &mut game,
            2,
            &play::MoveVehicleRequest {
                position: [1.5 + 0.5 * f64::from(step), 200.0, 4.5],
                yaw: -90.0,
                pitch: 0.0,
                on_ground: true,
            },
        );
    }
    assert_eq!(game.mobs[0].position.x, 6.5, "the guest moves the horse");
    let steps = game
        .audio
        .heard
        .get("minecraft:entity.horse.step_wood")
        .copied()
        .unwrap_or(0);
    assert!(
        (2..=3).contains(&steps),
        "the server plays the ridden horse's steps: {:?}",
        game.audio.heard
    );
}

/// handleMoveVehicle's `handlePlayerKnownMovement(clientDeltaMovement)`: the
/// move a rider gives its horse is that player's known movement
/// (`ServerPlayer.getKnownSpeed`), which a spear charge reads as the speed
/// it stabs with (`Player.stabAttack`'s `getMotion`): a rider sends no
/// position of its own, only the vehicle's. `handleClientTickEnd` keeps it
/// for that tick, and zeroes it without a move.
#[test]
#[ignore = "daily"]
fn a_guests_horse_move_is_its_riders_known_movement() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-horse-move-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_stone_floor(&mut game);
    assert!(game.run_command("summon minecraft:horse 4.5 200 4.5 {NoAI:1b,Tame:1b}"));
    let horse = game.mobs[0].id;
    game.mobs[0].extra.set_saddled(true);
    game.mobs[0].rider = Some(horizon_client::mobs::equine::Rider {
        client: true,
        ..Default::default()
    });
    host_vehicle_game(&mut game, "horse-move-test", 3);
    let mut host = game.lan.take().unwrap();
    let (mut rider, _packets) = guest_with_packets(2, 21);
    (rider.vehicle, rider.vehicle_order) = (Some(horse), 1);
    host.hub.guests.push(rider);
    game.lan = Some(host);
    take_vehicle(&mut game, 2);
    let mut host = game.lan.take().unwrap();

    let move_to = |x: f64| play::MoveVehicleRequest {
        position: [x, 200.0, 4.5],
        yaw: 0.0,
        pitch: 0.0,
        on_ground: true,
    };
    // The rider's client sends its vehicle's move and its tick end in one
    // client tick, and both go through the inbox: the hub hands the game the
    // MoveVehicle and queues the tick-end reset behind it, so the game sets
    // the rider's movement before the reset keeps it for the tick. Calling
    // guest_move_vehicle directly would apply the move ahead of the drain and
    // miss that order (#17206's review): the reset used to run inline before
    // the queued move, leaving the flag set and a stale movement kept into the
    // next tick.
    host.hub.guests.update(0, |g| {
        g.inbox.push_back(crate::lan::guest::InboxItem::Packet(
            play::Serverbound::MoveVehicle(move_to(4.9)),
            None,
        ));
        g.inbox.push_back(crate::lan::guest::InboxItem::Packet(
            play::Serverbound::ClientTickEnd(horizon_protocol::packets::Empty),
            None,
        ));
    });
    game.lan = Some(host);
    game.tick_lan_packets();
    host = game.lan.take().unwrap();
    assert_eq!(game.mobs[0].position.x, 4.9, "the guest moves the horse");
    let moved = host.hub.guests[0].known_movement;
    assert!(
        (moved[0] - 0.4).abs() < 1.0e-9 && moved[1] == 0.0 && moved[2] == 0.0,
        "the horse's move is its rider's known movement: {moved:?}"
    );
    assert!(
        !host.hub.guests[0].movement_this_tick,
        "the tick end cleared the flag after the queued move, not before it"
    );
    // The horse's own tick kept its position as the last one it had
    // (`Entity.computeSpeed`'s last known position, which a mob that its
    // rider's client moves never beats: `travelRidden` only stops it). Its
    // rider's speed is still the move the client sent, so a spear charge
    // on horseback carries the horse's speed instead of none.
    game.mobs[0].previous = game.mobs[0].position;
    game.lan = Some(host);
    let seen = game.as_guest(2, |g| g.known_player_movement());
    host = game.lan.take().unwrap();
    assert_eq!(
        seen.map(|m| [m.x, m.y, m.z]),
        Some(moved),
        "a spear charge on horseback carries the horse's speed"
    );
    // The next client tick: the level pass's packet gate opens again.
    game.lan = Some(host);
    game.tick_lan(false);
    host = game.lan.take().unwrap();
    // That tick has no move of either, so its tick end zeroes the movement
    // the last tick kept. With the reset ahead of the queued move the flag
    // stayed set, and this tick kept the stale move instead of zeroing it.
    host.hub.guests.update(0, |g| {
        g.inbox.push_back(crate::lan::guest::InboxItem::Packet(
            play::Serverbound::ClientTickEnd(horizon_protocol::packets::Empty),
            None,
        ));
    });
    game.lan = Some(host);
    game.tick_lan_packets();
    host = game.lan.take().unwrap();
    assert_eq!(
        host.hub.guests[0].known_movement, [0.0; 3],
        "a client tick with no move of either has none"
    );
    game.lan = Some(host);
}

/// #20756: a player is client-authoritative, so the rider's client moves a
/// harnessed adult happy ghast and a saddled nautilus
/// (`getControllingPassenger`, `travelRidden` without
/// `canSimulateMovement`) and `handleMoveVehicle` takes that move. The
/// ghast is a flying vehicle (`HappyGhast.isFlyingVehicle`): a move that
/// holds it in the air is not floating, so its rider is never kicked for
/// flying.
#[test]
#[ignore = "daily"]
fn a_guest_moves_its_happy_ghast_and_its_nautilus() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-rider-move-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_stone_floor(&mut game);
    assert!(game.run_command("summon minecraft:happy_ghast 4.5 210 4.5 {NoAI:1b}"));
    assert!(game.run_command("summon minecraft:nautilus 11.5 200 11.5 {NoAI:1b,Tame:1b}"));
    let kind = |game: &Game, id: &str| game.mobs.iter().position(|m| &*m.kind.id == id).unwrap();
    let (g, n) = (
        kind(&game, "minecraft:happy_ghast"),
        kind(&game, "minecraft:nautilus"),
    );
    let (ghast, nautilus) = (game.mobs[g].id, game.mobs[n].id);
    game.mobs[g]
        .extra
        .set_body(Some("minecraft:white_happy_ghast_harness".into()));
    game.mobs[n].extra.set_saddled(true);
    for m in &mut game.mobs {
        m.rider = Some(horizon_client::mobs::equine::Rider {
            client: true,
            ..Default::default()
        });
    }
    host_vehicle_game(&mut game, "rider-move-test", 3);
    for (conn, vehicle) in [(2, ghast), (3, nautilus)] {
        let mut rider = guest(conn, 20 + u128::from(conn));
        (rider.vehicle, rider.vehicle_order) = (Some(vehicle), 1);
        game.lan.as_mut().unwrap().hub.guests.push(rider);
    }
    let move_to = |[x, y, z]: [f64; 3], on_ground: bool| play::MoveVehicleRequest {
        position: [x, y, z],
        yaw: 0.0,
        pitch: 0.0,
        on_ground,
    };
    // The ghast hovers: its rider flies it up and along.
    tick_then_move(&mut game, 2, &move_to([4.9, 210.5, 4.5], false));
    assert_eq!(
        game.mobs[g].position,
        Vec3::new(4.9, 210.5, 4.5),
        "the guest moves the ghast"
    );
    let host = game.lan.as_ref().unwrap();
    assert_eq!(
        host.hub.guests[0].vehicle_good,
        Some([4.9, 210.5, 4.5]),
        "the ghast's move is its last good position"
    );
    assert!(
        !host.hub.guests[0].vehicle_floating,
        "a flying vehicle never floats"
    );
    tick_then_move(&mut game, 3, &move_to([11.9, 200.0, 11.5], true));
    assert_eq!(
        game.mobs[n].position,
        Vec3::new(11.9, 200.0, 11.5),
        "the guest moves the nautilus"
    );
}

/// `HappyGhast.addPassenger` / `removePassenger`: the goggles sound is
/// played server-side when the first rider boards and when the last one
/// gets off (`Entity.playSound` with no excluded player: every player in
/// range hears it, the rider too), and at no other boarding or dismount;
/// the last rider leaving also clears the ghast's home, a riders-staying
/// dismount keeps it. A guest's interact and sneak-off reach the same
/// server emission, through the tick's captured sounds.
#[test]
#[ignore = "daily"]
fn a_guests_goggles_sound_only_for_first_on_and_last_off() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-goggles-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_stone_floor(&mut game);
    assert!(game.run_command("summon minecraft:happy_ghast 4.5 200 4.5 {NoAI:1b}"));
    let gi = game
        .mobs
        .iter()
        .position(|m| &*m.kind.id == "minecraft:happy_ghast")
        .unwrap();
    let ghast = game.mobs[gi].id;
    game.mobs[gi]
        .extra
        .set_body(Some("minecraft:white_happy_ghast_harness".into()));
    host_vehicle_game(&mut game, "goggles-repro-test", 3);
    for conn in [2u32, 3] {
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .push(guest(conn, 20 + u128::from(conn)));
    }
    let captured = |game: &Game| -> Vec<String> {
        game.audio
            .capture
            .as_ref()
            .map_or_else(Vec::new, |c| c.iter().map(|s| s.event.clone()).collect())
    };
    let clear = |game: &mut Game| {
        if let Some(c) = game.audio.capture.as_mut() {
            c.clear();
        }
    };
    let down = "minecraft:entity.happy_ghast.harness_goggles_down";
    let up = "minecraft:entity.happy_ghast.harness_goggles_up";
    let vehicle =
        |game: &Game, conn: u32| game.lan.as_ref().unwrap().hub.guest(conn).unwrap().vehicle;
    // Guest 2 boards the empty ghast (first rider): the goggles go down.
    clear(&mut game);
    assert_eq!(
        game.guest_interact(
            2,
            0,
            ghast as i32,
            crate::game::Hand::Main,
            [4.5, 201.0, 4.5]
        ),
        Ok(true),
        "the first guest boards"
    );
    assert_eq!(vehicle(&game, 2), Some(ghast), "the first guest is aboard");
    assert_eq!(captured(&game), [down], "goggles down for the first rider");
    // Guest 3 boards second: no sound.
    clear(&mut game);
    assert_eq!(
        game.guest_interact(
            3,
            1,
            ghast as i32,
            crate::game::Hand::Main,
            [4.5, 201.0, 4.5]
        ),
        Ok(true),
        "the second guest boards"
    );
    assert_eq!(vehicle(&game, 3), Some(ghast), "the second guest is aboard");
    assert!(
        !captured(&game).iter().any(|s| s == down),
        "no goggles down for a later rider: {:?}",
        captured(&game)
    );
    // Give the ghast a home (`Mob.restrictTo`'s position and radius):
    // `removePassenger` clears it only when the last rider leaves.
    let home = ([4, 200, 4], 8);
    game.mobs[gi].ai.home = Some(home);
    // Guest 2 sneaks off while guest 3 stays aboard: no sound, home kept.
    clear(&mut game);
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |g| g.input = 32);
    game.guest_vehicle_tick(2);
    assert_eq!(vehicle(&game, 2), None, "the first guest got off");
    assert!(
        !captured(&game).iter().any(|s| s == up),
        "no goggles up while a rider stays: {:?}",
        captured(&game)
    );
    assert_eq!(
        game.mobs[gi].ai.home,
        Some(home),
        "the home survives a dismount while a rider stays aboard"
    );
    // Guest 3 sneaks off last: the goggles go up and the home is cleared
    // (`clearHome` drops the radius; the retained position is not the home).
    clear(&mut game);
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(1, |g| g.input = 32);
    game.guest_vehicle_tick(3);
    assert_eq!(vehicle(&game, 3), None, "the last guest got off");
    assert_eq!(
        captured(&game),
        [up],
        "goggles up when the last rider leaves"
    );
    assert_eq!(
        game.mobs[gi].ai.home, None,
        "the home is cleared when the last rider leaves"
    );
}

/// `ServerGamePacketListenerImpl.handleMoveVehicle` passes
/// `clientDeltaMovement` (`target - old`) to `setOnGroundWithMovement`:
/// a guest-driven boat stepping off a blue-ice ledge onto air with
/// `on_ground = true` retries its pre-move horizontal footprint and
/// retains the ledge as its supporting block even though the server
/// zeroes `b.velocity`.
#[test]
#[ignore = "daily"]
fn a_guest_boat_stepping_off_a_ledge_retains_the_ledge_as_support() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-boat-ledge-unit-{}", std::process::id()))
    );
    game.build_registries();
    let blue_ice = game
        .pack
        .assets
        .registry
        .default_state("minecraft:blue_ice")
        .unwrap();
    game.world
        .chunks
        .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
    game.world.set(4, 199, 4, blue_ice).unwrap();
    let start = Vec3::new(4.5, 200.0, 4.5);
    let boat_id = 7;
    game.boats.push(crate::game::boats::Boat::new(
        boat_id,
        "oak".into(),
        start,
        0.0,
    ));
    host_vehicle_game(&mut game, "boat-ledge-test", 2);
    let mut host = game.lan.take().unwrap();
    let mut driver = guest(2, 21);
    driver.vehicle = Some(boat_id);
    driver.vehicle_order = 1;
    driver.vehicle_good = Some([start.x, start.y, start.z]);
    host.hub.guests.push(driver);
    game.lan = Some(host);

    // Boat width is 1.375 (half-width 0.6875): at x = 5.8 its final
    // footprint [5.1125, 6.4875] is entirely over air, while the pre-move
    // footprint [3.8125, 5.1875] covers (4, 199, 4).
    tick_then_move(
        &mut game,
        2,
        &play::MoveVehicleRequest {
            position: [5.8, start.y, start.z],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
        },
    );
    assert!(
        (game.boats[0].position.x - 5.8).abs() < 1.0e-9,
        "the driver's step off the ledge is accepted: {:?}",
        game.boats[0].position
    );
    assert_eq!(
        game.boats[0].support.supporting_block,
        Some(horizon_core::position::BlockPos::new(4, 199, 4)),
        "the pre-move horizontal retry must retain the blue-ice ledge"
    );
}

/// `handleMoveVehicle` measures "moved too quickly" from where the vehicle
/// was at the tick (`vehicleFirstGood`), however many moves one tick
/// handles: a lagging rider's ordinary moves all count, and together they
/// may go no further than one move could.
#[test]
#[ignore = "daily"]
fn a_boats_speed_limit_is_measured_from_the_start_of_the_tick() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-boat-limit-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let start = Vec3::new(1.5, 200.0, 4.5);
    game.boats
        .push(crate::game::boats::Boat::new(7, "oak".into(), start, 0.0));
    host_vehicle_game(&mut game, "boat-limit-test", 2);
    let mut driver = guest(2, 21);
    (driver.vehicle, driver.vehicle_order) = (Some(7), 1);
    game.lan.as_mut().unwrap().hub.guests.push(driver);
    let move_to = |x: f64| play::MoveVehicleRequest {
        position: [x, start.y, start.z],
        yaw: 0.0,
        pitch: 0.0,
        on_ground: false,
    };

    game.guest_vehicle_tick(2);
    for step in 1..=10 {
        let x = start.x + f64::from(step) * 0.4;
        game.guest_move_vehicle(2, &move_to(x));
        assert_eq!(game.boats[0].position.x, x, "late move {step} counts");
    }

    game.guest_vehicle_tick(2);
    let first = game.boats[0].position.x;
    game.guest_move_vehicle(2, &move_to(first + 4.0));
    game.guest_move_vehicle(2, &move_to(first + 8.0));
    game.guest_move_vehicle(2, &move_to(first + 10.5));
    assert_eq!(
        game.boats[0].position.x,
        first + 8.0,
        "more than 10 blocks from the tick's position"
    );
    game.guest_vehicle_tick(2);
    game.guest_move_vehicle(2, &move_to(first + 10.5));
    assert_eq!(
        game.boats[0].position.x,
        first + 10.5,
        "the next tick measures from where it is"
    );
}

/// `vehicle != lastVehicle`: no tick has taken the vehicle on the one its
/// rider got in, so vanilla ignores the move and sends no correction.
#[test]
#[ignore = "daily"]
fn a_move_before_the_first_tick_in_a_boat_is_ignored() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-boat-mount-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let start = Vec3::new(4.5, 200.0, 4.5);
    game.boats
        .push(crate::game::boats::Boat::new(7, "oak".into(), start, 0.0));
    host_vehicle_game(&mut game, "boat-mount-test", 2);
    let (mut driver, packets) = guest_with_packets(2, 21);
    (driver.vehicle, driver.vehicle_order) = (Some(7), 1);
    game.lan.as_mut().unwrap().hub.guests.push(driver);
    let request = play::MoveVehicleRequest {
        position: [start.x + 0.4, start.y, start.z],
        yaw: 0.0,
        pitch: 0.0,
        on_ground: false,
    };

    packets.try_iter().for_each(drop);
    game.guest_move_vehicle(2, &request);
    assert_eq!(game.boats[0].position, start);
    let guests = &game.lan.as_ref().unwrap().hub.guests;
    horizon_client::lan::flush_all(guests.iter().map(|g| &g.sender));
    assert!(packets.try_recv().is_err(), "ignored, not put back");
    game.guest_vehicle_tick(2);
    game.guest_move_vehicle(2, &request);
    assert_eq!(game.boats[0].position.x, start.x + 0.4);
}

/// Vanilla takes the tick's position after the level tick, so a boat that
/// comes out of an End gateway after its rider's turn is measured from the
/// exit.
#[test]
#[ignore = "daily"]
fn a_boat_out_of_a_gateway_is_measured_from_its_exit() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-boat-gateway-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    for x in [0, 6] {
        game.world
            .chunks
            .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(x, 0))
            .unwrap();
    }
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("forceload add 96 0"));
    let start = Vec3::new(4.5, 200.0, 4.5);
    game.boats
        .push(crate::game::boats::Boat::new(7, "oak".into(), start, 0.0));
    host_vehicle_game(&mut game, "boat-gateway-test", 2);
    let mut driver = guest(2, 21);
    (driver.vehicle, driver.vehicle_order) = (Some(7), 1);
    game.lan.as_mut().unwrap().hub.guests.push(driver);
    game.end
        .travel
        .arrivals
        .push(crate::game::end::GatewayArrival::live_for_test(
            7,
            [100, 200, 4],
        ));

    game.tick_world(true).unwrap();
    let exit = game.boats[0].position;
    assert!(exit.x > 90.0, "the boat came out: {exit:?}");
    // The rider's client accepts the teleport and drives on.
    let host = game.lan.as_mut().unwrap();
    host.hub
        .update_guest(2, |g| g.awaiting_teleport = None)
        .unwrap();
    game.guest_move_vehicle(
        2,
        &play::MoveVehicleRequest {
            position: [exit.x + 0.4, exit.y, exit.z],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
        },
    );
    assert_eq!(game.boats[0].position.x, exit.x + 0.4);
}

/// `getControllingPassenger`: only the rider that drives a mount takes a
/// position to move it from.
#[test]
#[ignore = "daily"]
fn a_second_rider_of_a_camel_takes_no_position_to_move_it_from() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-camel-seat-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_origin(&mut game, Chunk::empty(0, 0));
    assert!(game.run_command("summon minecraft:camel 4.5 200 4.5 {NoAI:1b,Tame:1b}"));
    let camel = game.mobs[0].id;
    game.mobs[0].extra.set_saddled(true);
    host_vehicle_game(&mut game, "camel-seat-test", 3);
    for (conn, order) in [(2, 1), (3, 2)] {
        let mut rider = guest(conn, 20 + u128::from(conn));
        (rider.vehicle, rider.vehicle_order) = (Some(camel), order);
        game.lan.as_mut().unwrap().hub.guests.push(rider);
    }

    game.guest_vehicle_tick(2);
    game.guest_vehicle_tick(3);
    let guests = &game.lan.as_ref().unwrap().hub.guests;
    assert!(guests[0].vehicle_first_good.is_some(), "the driver");
    assert_eq!(guests[1].vehicle_first_good, None, "the passenger");
}

/// The ride tick is what hands a new rider's client its mount, so the
/// position is taken after it: the moves after that first tick count.
#[test]
#[ignore = "daily"]
fn a_horses_moves_count_from_its_riders_first_tick() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::temp_dir().join(format!("horizon-horse-first-unit-{}", std::process::id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    forceload_origin(&mut game, Chunk::empty(0, 0));
    assert!(game.run_command("summon minecraft:horse 4.5 200 4.5 {NoAI:1b,Tame:1b}"));
    let horse = game.mobs[0].id;
    game.mobs[0].extra.set_saddled(true);
    host_vehicle_game(&mut game, "horse-first-test", 2);
    let mut rider = guest(2, 21);
    (rider.vehicle, rider.vehicle_order) = (Some(horse), 1);
    game.lan.as_mut().unwrap().hub.guests.push(rider);

    game.guest_vehicle_tick(2);
    game.guest_move_vehicle(
        2,
        &play::MoveVehicleRequest {
            position: [4.9, 200.0, 4.5],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
        },
    );
    assert_eq!(game.mobs[0].position.x, 4.9);
}

/// The server's movement check uses the horse's gravity. At half gravity
/// the first kick is on tick 161, as for the player on foot.
#[test]
#[ignore = "daily"]
fn gravity_of_the_mount_sets_the_vehicle_floating_deadline() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        forceload_origin(game, Chunk::empty(0, 0));
        assert!(game.run_command(r#"summon minecraft:horse 4.5 210 4.5 {NoAI:1b,Tame:1b,attributes:[{id:"minecraft:gravity",base:0.04d}]}"#));
        let horse = game.mobs[0].id;
        game.mobs[0].extra.set_saddled(true);
        game.mobs[0].rider = Some(horizon_client::mobs::equine::Rider {
            client: true,
            ..Default::default()
        });
        host_vehicle_game(game, "horse-gravity-test", 3);
        let (mut rider, packets) = guest_with_packets(2, 21);
        (rider.vehicle, rider.vehicle_order) = (Some(horse), 1);
        rider.above_ground_vehicle_ticks = 159;
        game.lan.as_mut().unwrap().hub.guests.push(rider);
        for expected in [false, true] {
            tick_then_move(
                game,
                2,
                &play::MoveVehicleRequest {
                    position: [4.5, 210.0, 4.5],
                    yaw: 0.0,
                    pitch: 0.0,
                    on_ground: false,
                },
            );
            game.level_pass.packets_drained = false;
            game.tick_lan_packets();
            assert_eq!(
                packets
                    .try_iter()
                    .any(|out| matches!(out, horizon_client::lan::Out::Disconnect(_))),
                expected
            );
        }
    });
}
