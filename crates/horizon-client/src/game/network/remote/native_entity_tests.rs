//! A window joined to a server through memory, fed the server's packets as
//! it would receive them: what its native mods read of the entities and the
//! menu the server showed it.
use crate::game::{
    Audio, Game, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
};
use horizon_core::nbt::Tag;
use horizon_protocol::entity_data::Value;
use horizon_protocol::item::{Component, Stack, component};
use horizon_protocol::packets::play::{self, Clientbound as C};
use mod_api::EquipmentSlot;

fn spawn(dimension: &str) -> play::SpawnInfo {
    play::SpawnInfo {
        dimension_type: 0,
        dimension: dimension.into(),
        seed: 1,
        game_type: 0,
        previous_game_type: None,
        debug: false,
        flat: false,
        last_death: None,
        portal_cooldown: 0,
        sea_level: 63,
    }
}

#[test]
#[ignore = "daily"]
fn a_client_reads_the_entities_and_menu_the_server_shows_it() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    // Populate the same Parts registry epoch that the resource fixture will use.
    crate::game::api_values::register_game_keys([]);
    crate::game::mods::register_iterated_registries(&root).unwrap();
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        ExecutionRole::Client,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Setup);
        assert_eq!(
            mod_api::prelude::ClientViewClientHost::local_item_use(&game),
            None
        );
    }
    let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
    game.connect_local(pipe, "Steve").unwrap();
    let builtin = game.remote.as_ref().unwrap().builtin.clone();
    let id = |registry: &str, name: &str| builtin.get(registry).unwrap().id(name).unwrap();
    let item = |name: &str| id("minecraft:item", name);
    let add = |entity: i32, uuid: u128, kind: &str, position: [f64; 3]| {
        C::AddEntity(play::AddEntity {
            id: entity,
            uuid,
            kind: id("minecraft:entity_type", kind),
            position,
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 64,
            head_yaw: 64,
            data: 0,
        })
    };
    // No client level yet: no handle.
    assert_eq!(game.entity(20), None);
    game.handle_packet(C::Login(play::Login {
        player_id: 7,
        hardcore: false,
        levels: vec!["minecraft:overworld".into(), "minecraft:the_nether".into()],
        max_players: 20,
        chunk_radius: 8,
        simulation_distance: 8,
        reduced_debug_info: false,
        show_death_screen: true,
        limited_crafting: false,
        spawn: spawn("minecraft:overworld"),
        online_mode: false,
        enforces_secure_chat: false,
    }))
    .unwrap();

    // The window's own player, once the server's first teleport made it.
    game.handle_packet(C::PlayerPosition(play::PlayerPosition {
        teleport: 1,
        position: [0.5, 65.0, 0.5],
        delta: [0.0; 3],
        yaw: 45.0,
        pitch: 10.0,
        relatives: 0,
    }))
    .unwrap();
    let me = game.entity(7).expect("the own player");
    assert_eq!(
        game.entity_kind(me).map(|kind| kind.id(&game)).as_deref(),
        Some("minecraft:player")
    );
    assert_eq!(game.entity_position(me), Some([0.5, 65.0, 0.5]));
    assert_eq!(game.entity_rotation(me), Some([45.0, 10.0]));
    // The profile the login named (the net thread's `Joined`).
    game.remote.as_mut().unwrap().profile_name = "Steve".into();
    assert_eq!(
        me.name(&game as &dyn mod_api::ClientHost).as_deref(),
        Some("Steve")
    );
    assert_eq!(me.custom_name(&game as &dyn mod_api::ClientHost), Ok(None));

    // An armor stand with a custom name and a helmet.
    let uuid = 0x0011_2233_4455_6677_8899_aabb_ccdd_eeff;
    game.handle_packet(add(20, uuid, "minecraft:armor_stand", [1.5, 64.0, 2.5]))
        .unwrap();
    game.handle_packet(C::SetEntityData(play::SetEntityData {
        id: 20,
        values: vec![(2, 6, Value::OptText(Some(Tag::String("Greeter".into()))))],
    }))
    .unwrap();
    game.handle_packet(C::SetEquipment(play::SetEquipment {
        id: 20,
        slots: vec![(5, Some(Stack::new(item("minecraft:diamond_helmet"), 1)))],
    }))
    .unwrap();
    let stand = game.entity(20).expect("the stand is tracked");
    assert_eq!(
        game.entity_kind(stand)
            .map(|kind| kind.id(&game))
            .as_deref(),
        Some("minecraft:armor_stand")
    );
    assert_eq!(game.entity_position(stand), Some([1.5, 64.0, 2.5]));
    assert_eq!(game.entity_block_position(stand), Some([1, 64, 2]));
    assert_eq!(game.entity_rotation(stand), Some([90.0, 0.0]));
    assert_eq!(game.entity_uuid(stand), Some(uuid));
    assert_eq!(
        stand.name(&game as &dyn mod_api::ClientHost).as_deref(),
        Some("Greeter")
    );
    assert_eq!(
        stand.custom_name(&game as &dyn mod_api::ClientHost),
        Ok(Some(mod_api::Text::literal("Greeter")))
    );
    // The client keeps the stand's equipment for rendering, but only its own
    // player is exposed as a LivingRef.
    assert_eq!(game.living(stand), None);
    let head = &game
        .armor_stands
        .iter()
        .find(|a| a.id == 20)
        .unwrap()
        .equipment[EquipmentSlot::Head as usize];
    assert_eq!(
        head.as_ref().map(|s| &*s.item),
        Some("minecraft:diamond_helmet")
    );
    // A client knows no saved data or tags, and changes nothing itself.
    assert_eq!(game.entity_nbt(stand), None);
    assert_eq!(game.entity_tags(stand), None);
    assert!(!game.entity_add_tag(stand, "seen"));
    assert!(!game.entity_set_velocity(stand, [0.0, 1.0, 0.0]));

    // An entity the client keeps no list of its own for: its type and
    // where the server put it.
    game.handle_packet(add(21, 5, "minecraft:text_display", [4.0, 70.0, -3.0]))
        .unwrap();
    let display = game.entity(21).expect("the display is tracked");
    assert_eq!(
        display.custom_name(&game as &dyn mod_api::ClientHost),
        Ok(None)
    );
    let styled_tag = horizon_client::scoreboard::json_to_tag(&serde_json::json!({
        "text": "Banner",
        "color": "#55ffff",
        "bold": true
    }));
    game.handle_packet(C::SetEntityData(play::SetEntityData {
        id: 21,
        values: vec![(2, 6, Value::OptText(Some(styled_tag.clone())))],
    }))
    .unwrap();
    let mut banner_style = mod_api::text::TextStyle::default();
    // The synced component's colour reads back under its vanilla name.
    banner_style.color = Some("aqua".into());
    banner_style.bold = Some(true);
    let expected_banner = mod_api::Text::literal("Banner").with_style(banner_style);
    assert_eq!(
        display.custom_name(&game as &dyn mod_api::ClientHost),
        Ok(Some(expected_banner.clone()))
    );
    game.handle_packet(C::SetEntityData(play::SetEntityData {
        id: 21,
        values: vec![(2, 6, Value::OptText(None))],
    }))
    .unwrap();
    assert_eq!(
        display.custom_name(&game as &dyn mod_api::ClientHost),
        Ok(None)
    );
    assert_eq!(
        game.entity_kind(display)
            .map(|kind| kind.id(&game))
            .as_deref(),
        Some("minecraft:text_display")
    );
    assert_eq!(game.entity_position(display), Some([4.0, 70.0, -3.0]));
    assert_eq!(game.entity_uuid(display), Some(5));
    assert_eq!(game.entity(99), None);

    // Client mods can read the actual vehicle and type, including the local
    // player's predicted ride and the other passengers the server reports.
    game.handle_packet(add(22, 22, "minecraft:oak_boat", [3.5, 64.0, 3.5]))
        .unwrap();
    let boat = game.entity(22).expect("the boat is tracked");
    assert_eq!(
        game.entity_kind(boat).map(|kind| kind.id(&game)).as_deref(),
        Some("minecraft:oak_boat")
    );
    assert_eq!(game.entity_vehicle(me), None);
    assert_eq!(game.entity_vehicle(stand), None);
    assert_eq!(game.entity_is_passenger(me), Some(false));
    assert_eq!(game.entity_is_passenger(stand), Some(false));
    assert_eq!(game.entity_is_vehicle(boat), Some(false));
    assert_eq!(game.entity_passengers(boat), Some(Vec::new()));
    assert_eq!(game.entity_root_vehicle(me), Some(me));
    game.remote_set_passengers(22, &[7, 20]);
    assert_eq!(game.entity_vehicle(me), Some(boat));
    assert_eq!(game.entity_vehicle(stand), Some(boat));
    assert_eq!(game.entity_is_passenger(me), Some(true));
    assert_eq!(game.entity_is_passenger(stand), Some(true));
    assert_eq!(game.entity_is_vehicle(boat), Some(true));
    assert_eq!(game.entity_passengers(boat), Some(vec![me, stand]));
    assert_eq!(game.entity_root_vehicle(me), Some(boat));
    assert_eq!(game.entity_root_vehicle(stand), Some(boat));
    assert_eq!(game.entity_root_vehicle(boat), Some(boat));
    // Reversing packet order updates passenger order.
    game.remote_set_passengers(22, &[20, 7]);
    assert_eq!(game.entity_passengers(boat), Some(vec![stand, me]));
    // The client's own vehicle motion, pose and speed are already exposed
    // through the generic entity reads, without a boat-specific API.
    assert!(game.entity_position(boat).is_some());
    assert!(game.entity_rotation(boat).is_some());
    assert!(game.entity_velocity(boat).is_some());

    // Nested riding tree: display rides boat, me rides display.
    game.remote_set_passengers(22, &[21, 20]);
    game.remote_set_passengers(21, &[7]);
    assert_eq!(game.entity_vehicle(me), Some(display));
    assert_eq!(game.entity_vehicle(display), Some(boat));
    assert_eq!(game.entity_root_vehicle(me), Some(boat));
    assert_eq!(game.entity_root_vehicle(display), Some(boat));
    assert_eq!(game.entity_passengers(boat), Some(vec![display, stand]));
    assert_eq!(game.entity_passengers(display), Some(vec![me]));
    assert_eq!(game.entity_is_vehicle(display), Some(true));

    // Unknown vehicle, marker, ominous item spawner, unknown passenger, and cycles
    // leave existing rides untouched and never board invalid links.
    game.handle_packet(add(23, 23, "minecraft:marker", [0.0, 64.0, 0.0]))
        .unwrap();
    game.handle_packet(add(
        24,
        24,
        "minecraft:ominous_item_spawner",
        [0.0, 64.0, 0.0],
    ))
    .unwrap();
    let marker = game.entity(23).expect("marker is tracked");
    let spawner = game.entity(24).expect("spawner is tracked");
    game.remote_set_passengers(999, &[7]);
    game.remote_set_passengers(23, &[7]);
    game.remote_set_passengers(24, &[7]);
    assert_eq!(game.entity_vehicle(me), Some(display));
    assert_eq!(game.entity_is_vehicle(marker), Some(false));
    assert_eq!(game.entity_is_vehicle(spawner), Some(false));
    assert_eq!(game.entity_passengers(marker), Some(Vec::new()));
    assert_eq!(game.entity_passengers(spawner), Some(Vec::new()));

    // Cycle attempts (boat riding me or display, or self) are ignored.
    game.remote_set_passengers(7, &[22, 21, 7]);
    assert_eq!(game.entity_is_vehicle(me), Some(false));
    assert_eq!(game.entity_passengers(me), Some(Vec::new()));
    assert_eq!(game.entity_vehicle(boat), None);
    assert_eq!(game.entity_vehicle(display), Some(boat));

    // Unknown passenger 998 is ignored and does not retroactively board when added later.
    game.remote_set_passengers(22, &[998, 20]);
    assert_eq!(game.entity_passengers(boat), Some(vec![stand]));
    game.handle_packet(add(998, 998, "minecraft:pig", [1.0, 64.0, 1.0]))
        .unwrap();
    let late = game.entity(998).expect("late entity is tracked");
    assert_eq!(game.entity_vehicle(late), None);
    assert_eq!(game.entity_is_passenger(late), Some(false));
    assert_eq!(game.entity_passengers(boat), Some(vec![stand]));

    game.remote_set_passengers(22, &[]);
    game.remote_set_passengers(21, &[]);
    assert_eq!(game.entity_vehicle(me), None);
    assert_eq!(game.entity_vehicle(stand), None);
    assert_eq!(game.entity_is_vehicle(boat), Some(false));
    // Reusing a vehicle id discards the old seats, not an unrelated ride.
    game.remote_set_passengers(22, &[7, 20, 21]);
    game.remote_set_passengers(998, &[24]);
    game.handle_packet(add(22, 222, "minecraft:oak_boat", [3.5, 64.0, 3.5]))
        .unwrap();
    assert_eq!(game.riding, None);
    assert_eq!(
        game.armor_stands
            .iter()
            .find(|a| a.id == 20)
            .unwrap()
            .vehicle,
        None
    );
    assert_eq!(game.text_displays[&21].vehicle, None);
    assert_eq!(game.entity_vehicle(spawner), Some(late));
    game.remote_set_passengers(998, &[]);
    // A retained stale link cannot resolve a vehicle the client lacks, and a
    // manually injected cycle returns None for root_vehicle without looping.
    game.remote.as_mut().unwrap().passenger_vehicles.insert(
        20,
        super::PassengerSeat {
            vehicle: 999,
            index: 0,
        },
    );
    assert_eq!(game.entity_vehicle(stand), None);
    assert_eq!(game.entity_is_passenger(stand), Some(false));
    assert_eq!(game.entity_root_vehicle(stand), Some(stand));
    game.remote.as_mut().unwrap().passenger_vehicles.insert(
        20,
        super::PassengerSeat {
            vehicle: 21,
            index: 0,
        },
    );
    game.remote.as_mut().unwrap().passenger_vehicles.insert(
        21,
        super::PassengerSeat {
            vehicle: 20,
            index: 0,
        },
    );
    assert_eq!(game.entity_root_vehicle(stand), None);
    assert_eq!(game.entity_root_vehicle(display), None);
    game.remote.as_mut().unwrap().passenger_vehicles.remove(&20);
    game.remote.as_mut().unwrap().passenger_vehicles.remove(&21);

    // Client Ender Dragon parts resolve as handles, report empty riding state,
    // and never become SetPassengers endpoints.
    game.handle_packet(add(50, 50, "minecraft:ender_dragon", [0.0, 80.0, 0.0]))
        .unwrap();
    let dragon_part = game.entity(51).expect("dragon part handle");
    game.remote_set_passengers(51, &[20]);
    game.remote_set_passengers(22, &[51]);
    assert_eq!(game.entity_vehicle(dragon_part), None);
    assert_eq!(game.entity_is_passenger(dragon_part), Some(false));
    assert_eq!(game.entity_root_vehicle(dragon_part), Some(dragon_part));
    assert_eq!(game.entity_passengers(dragon_part), Some(Vec::new()));
    assert_eq!(game.entity_is_vehicle(dragon_part), Some(false));

    // Same-level death respawn while riding a Happy Ghast detaches the local player
    // as both rider and vehicle without detaching unrelated passengers or triggering
    // voluntary Happy Ghast dismount state.
    game.handle_packet(add(60, 60, "minecraft:happy_ghast", [0.0, 70.0, 0.0]))
        .unwrap();
    let ghast = game.entity(60).expect("happy ghast is tracked");
    game.remote_set_passengers(60, &[7, 20]);
    game.remote_set_passengers(7, &[21]);
    assert_eq!(game.entity_passengers(ghast), Some(vec![me, stand]));
    assert_eq!(game.entity_passengers(me), Some(vec![display]));
    game.handle_packet(C::Respawn(play::Respawn {
        spawn: spawn("minecraft:overworld"),
        keep: 0,
    }))
    .unwrap();
    assert_eq!(game.entity_passengers(ghast), Some(vec![stand]));
    assert_eq!(game.entity_is_vehicle(ghast), Some(true));
    assert_eq!(game.entity_vehicle(stand), Some(ghast));
    assert_eq!(game.entity_vehicle(display), None);
    assert_eq!(game.entity_is_passenger(display), Some(false));
    assert_eq!(game.remote.as_ref().unwrap().ghast_dismount, None);
    assert_eq!(
        game.mobs.iter().find(|m| m.id == 60).unwrap().extra.counter,
        0
    );
    // Restore local player body for the rest of the test.
    game.handle_packet(C::PlayerPosition(play::PlayerPosition {
        teleport: 2,
        position: [0.5, 65.0, 0.5],
        delta: [0.0; 3],
        yaw: 45.0,
        pitch: 10.0,
        relatives: 0,
    }))
    .unwrap();
    assert_eq!(game.entity_vehicle(me), None);
    assert_eq!(game.entity_is_passenger(me), Some(false));
    assert_eq!(game.entity_is_vehicle(me), Some(false));

    // Before the chest opens, the player's inventory menu is current.
    let player = game.local_player().unwrap();
    let inventory = game.player_container_menu(player).unwrap();
    assert_eq!(game.menu_slot_count(inventory), Some(46));
    // A chest the server opened, by its slot numbers: the chest's 9,
    // then the inventory's 27, then the hotbar's 9.
    game.handle_packet(C::OpenScreen(play::OpenScreen {
        container: 3,
        menu: id("minecraft:menu", "minecraft:generic_9x1"),
        title: Tag::String("Loot".into()),
    }))
    .unwrap();
    let mut named = Stack::new(item("minecraft:diamond"), 2);
    named.added.push((
        component::CUSTOM_NAME,
        Component::Text(Tag::String("Gem".into())),
    ));
    let mut items = vec![None; 45];
    items[0] = Some(named);
    items[36] = Some(Stack::new(item("minecraft:stone"), 5));
    game.handle_packet(C::ContainerSetContent(play::ContainerSetContent {
        container: 3,
        state: 1,
        items,
        carried: None,
    }))
    .unwrap();
    let menu = game
        .player_container_menu(player)
        .expect("a server menu is open");
    assert_eq!(game.menu_slot_count(inventory), None);
    assert_eq!(game.menu_slot_count(menu), Some(45));
    let gem = game
        .menu_slot(menu, 0)
        .flatten()
        .expect("the chest's first slot");
    assert_eq!((&*gem.item, gem.count), ("minecraft:diamond", 2));
    assert_eq!(gem.custom_name().as_deref(), Some("Gem"));
    assert_eq!(game.menu_slot(menu, 1), Some(None));
    let stone = game
        .menu_slot(menu, 36)
        .flatten()
        .expect("the hotbar's first slot");
    assert_eq!((&*stone.item, stone.count), ("minecraft:stone", 5));
    // The hotbar's first slot is the player's inventory slot 0.
    assert_eq!(game.inventory[0].as_ref().map(|s| s.count), Some(5));

    // SynchedEntityData.assignValues invokes each accessor callback before
    // applying the next value. The enderman only plays its stare sound when
    // the stared-at flag is already set at the DATA_CREEPY callback.
    use horizon_protocol::entity_data::serializer;
    game.handle_packet(add(31, 31, "minecraft:enderman", [3.0, 64.0, 0.0]))
        .unwrap();
    game.handle_packet(add(32, 32, "minecraft:enderman", [4.0, 64.0, 0.0]))
        .unwrap();
    game.audio.heard.clear();
    game.audio.capture = Some(Vec::new());
    let metadata = |id, values| C::SetEntityData(play::SetEntityData { id, values });
    let creepy = |value| (17, serializer::BOOLEAN, Value::Bool(value));
    let stared = |value| (18, serializer::BOOLEAN, Value::Bool(value));
    game.handle_packet(metadata(31, vec![creepy(true), stared(true)]))
        .unwrap();
    assert_eq!(
        game.audio.heard.get("minecraft:entity.enderman.stare"),
        None
    );
    let enderman = game.entity(31).expect("the enderman is tracked");
    assert_eq!(
        enderman.custom_name(&game as &dyn mod_api::ClientHost),
        Ok(None)
    );
    game.handle_packet(metadata(
        31,
        vec![(
            2,
            serializer::OPTIONAL_COMPONENT,
            Value::OptText(Some(styled_tag)),
        )],
    ))
    .unwrap();
    assert_eq!(
        enderman.custom_name(&game as &dyn mod_api::ClientHost),
        Ok(Some(expected_banner))
    );
    game.handle_packet(metadata(
        31,
        vec![(2, serializer::OPTIONAL_COMPONENT, Value::OptText(None))],
    ))
    .unwrap();
    assert_eq!(
        enderman.custom_name(&game as &dyn mod_api::ClientHost),
        Ok(None)
    );
    game.handle_packet(metadata(32, vec![stared(true), creepy(true)]))
        .unwrap();
    assert_eq!(
        game.audio.heard.get("minecraft:entity.enderman.stare"),
        Some(&1)
    );
    game.handle_packet(metadata(32, vec![creepy(false), stared(false)]))
        .unwrap();
    assert_eq!(
        game.audio.heard.get("minecraft:entity.enderman.stare"),
        Some(&1)
    );
    game.mobs.iter_mut().find(|mob| mob.id == 31).unwrap().age = 400;
    game.handle_packet(metadata(31, vec![creepy(false), stared(false)]))
        .unwrap();
    assert_eq!(
        game.audio.heard.get("minecraft:entity.enderman.stare"),
        Some(&2)
    );
    assert!(game.audio.capture.as_ref().unwrap().is_empty());

    // A new client level: the handles of the old one read as None.
    game.handle_packet(C::Respawn(play::Respawn {
        spawn: spawn("minecraft:the_nether"),
        keep: 0,
    }))
    .unwrap();
    assert_eq!(game.entity_position(stand), None);
    assert_eq!(game.entity_kind(display), None);
    assert_eq!(game.entity_vehicle(me), None);
    assert_eq!(game.entity_is_passenger(stand), None);
    assert_eq!(game.entity_root_vehicle(stand), None);
    assert_eq!(game.entity_passengers(boat), None);
    assert_eq!(game.entity_is_vehicle(boat), None);
}

/// #8589: the server sends entity event 42 (the raid sweat) for a villager;
/// the client must draw the particles, as it does for the events it let
/// through before. An event with no particle table row (2) draws nothing.
#[test]
#[ignore = "daily"]
fn a_villager_raid_sweat_event_draws_particles() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        ExecutionRole::Client,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
    game.connect_local(pipe, "Steve").unwrap();
    let builtin = game.remote.as_ref().unwrap().builtin.clone();
    let kind = builtin
        .get("minecraft:entity_type")
        .unwrap()
        .id("minecraft:villager")
        .unwrap();
    game.handle_packet(C::Login(play::Login {
        player_id: 7,
        hardcore: false,
        levels: vec!["minecraft:overworld".into()],
        max_players: 20,
        chunk_radius: 8,
        simulation_distance: 8,
        reduced_debug_info: false,
        show_death_screen: true,
        limited_crafting: false,
        spawn: spawn("minecraft:overworld"),
        online_mode: false,
        enforces_secure_chat: false,
    }))
    .unwrap();
    game.handle_packet(C::PlayerPosition(play::PlayerPosition {
        teleport: 1,
        position: [0.5, 65.0, 0.5],
        delta: [0.0; 3],
        yaw: 45.0,
        pitch: 10.0,
        relatives: 0,
    }))
    .unwrap();
    game.handle_packet(C::AddEntity(play::AddEntity {
        id: 21,
        uuid: 0x0011_2233_4455_6677_8899_aabb_ccdd_eeff,
        kind,
        // Within 32 blocks of the camera, which starts at the origin: the
        // particle engine drops a particle farther away than that.
        position: [1.5, 1.0, 2.5],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 64,
        head_yaw: 64,
        data: 0,
    }))
    .unwrap();
    // `len` counts only particles already ticked in; `made` counts every
    // particle created, which is what the event handler does at once.
    let made = |g: &Game| g.particles.made().values().sum::<u64>();
    let before = made(&game);
    game.handle_packet(C::EntityEvent(play::EntityEvent { id: 21, event: 2 }))
        .unwrap();
    assert_eq!(made(&game), before, "event 2 has no particle row");
    game.handle_packet(C::EntityEvent(play::EntityEvent { id: 21, event: 42 }))
        .unwrap();
    assert!(made(&game) > before, "event 42 draws the sweat");
}

#[test]
#[ignore = "daily"]
fn client_entity_piston_push_reaction_and_hanging_reads() {
    use mod_api::PushReaction;

    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::api_values::register_game_keys([]);
    crate::game::mods::register_iterated_registries(&root).unwrap();
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        ExecutionRole::Client,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
    game.connect_local(pipe, "Steve").unwrap();
    let builtin = game.remote.as_ref().unwrap().builtin.clone();
    let add = |id: i32, kind: &str, position: [f64; 3]| {
        C::AddEntity(play::AddEntity {
            id,
            uuid: id as u128,
            kind: builtin
                .get("minecraft:entity_type")
                .unwrap()
                .id(kind)
                .unwrap(),
            position,
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        })
    };
    game.handle_packet(C::Login(play::Login {
        player_id: 7,
        hardcore: false,
        levels: vec!["minecraft:overworld".into()],
        max_players: 20,
        chunk_radius: 8,
        simulation_distance: 8,
        reduced_debug_info: false,
        show_death_screen: true,
        limited_crafting: false,
        spawn: spawn("minecraft:overworld"),
        online_mode: false,
        enforces_secure_chat: false,
    }))
    .unwrap();

    // Armor stand: add packet defaults to PushPull; metadata marker flag toggles to IgnoreEntity.
    game.handle_packet(add(20, "minecraft:armor_stand", [1.5, 64.0, 2.5]))
        .unwrap();
    let stand = game.entity(20).expect("tracked armor stand");
    assert_eq!(
        stand.piston_push_reaction(&game as &dyn mod_api::ClientHost),
        Some(PushReaction::PushPull)
    );
    assert_eq!(
        stand.is_hanging(&game as &dyn mod_api::ClientHost),
        Some(false)
    );
    // ArmorStand.DATA_CLIENT_FLAGS = 15, marker bit = 16.
    game.handle_packet(C::SetEntityData(play::SetEntityData {
        id: 20,
        values: vec![(15, 0, Value::Byte(16))],
    }))
    .unwrap();
    assert_eq!(
        stand.piston_push_reaction(&game as &dyn mod_api::ClientHost),
        Some(PushReaction::IgnoreEntity)
    );
    game.handle_packet(C::SetEntityData(play::SetEntityData {
        id: 20,
        values: vec![(15, 0, Value::Byte(0))],
    }))
    .unwrap();
    assert_eq!(
        stand.piston_push_reaction(&game as &dyn mod_api::ClientHost),
        Some(PushReaction::PushPull)
    );

    // Hanging entities vs leash knot and text display on the client.
    for (id, kind, hanging, reaction) in [
        (21, "minecraft:painting", true, PushReaction::PushPull),
        (22, "minecraft:item_frame", true, PushReaction::PushPull),
        (
            23,
            "minecraft:glow_item_frame",
            true,
            PushReaction::PushPull,
        ),
        (24, "minecraft:leash_knot", false, PushReaction::PushPull),
        (
            25,
            "minecraft:text_display",
            false,
            PushReaction::IgnoreEntity,
        ),
    ] {
        game.handle_packet(add(id, kind, [2.5, 64.0, 2.5])).unwrap();
        let handle = game.entity(id as u32).expect(kind);
        let host = &game as &dyn mod_api::ClientHost;
        assert_eq!(handle.is_hanging(host), Some(hanging), "{kind}");
        assert_eq!(handle.piston_push_reaction(host), Some(reaction), "{kind}");
    }

    // Tracked general entity row without a simulated body reads the catalog's reaction.
    let general_decl = mod_api::__private::GeneralEntityTypeDeclaration {
        mod_id: "testmod".into(),
        id: "testmod:anchored".into(),
        push_reaction: PushReaction::IgnoreEntity,
        ..Default::default()
    };
    crate::game::general::with_test_general_catalog(&[general_decl], || {
        game.remote.as_mut().unwrap().entities.insert(
            26,
            super::Tracked {
                uuid: 26,
                kind: "testmod:anchored".into(),
                position: [3.5, 64.0, 2.5],
                codec_base: [3.5, 64.0, 2.5],
                silent: false,
                spawn_data: 0,
                vehicle: None,
                pose: mod_api::Pose::Standing,
                size_answer: None,
                tick_count: 0,
            },
        );
        let general = game.entity(26).expect("tracked general row");
        let host = &game as &dyn mod_api::ClientHost;
        assert_eq!(
            general.piston_push_reaction(host),
            Some(PushReaction::IgnoreEntity)
        );
        assert_eq!(general.is_hanging(host), Some(false));
    });

    // Removed / stale handles refuse both reads.
    game.handle_packet(C::RemoveEntities(play::RemoveEntities { ids: vec![20] }))
        .unwrap();
    let host = &game as &dyn mod_api::ClientHost;
    assert_eq!(stand.piston_push_reaction(host), None);
    assert_eq!(stand.is_hanging(host), None);
}

impl super::Remote {
    /// Lists this client's own player with `latency`, as the server's player info update does.
    pub(in crate::game) fn list_self(&mut self, latency: i32) {
        let mut me = horizon_client::tab_list::TabPlayer::new(self.profile, "SessionReadTest");
        me.latency = latency;
        self.tab_players.insert(self.profile, me);
    }
}
