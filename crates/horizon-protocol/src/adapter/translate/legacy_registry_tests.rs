use super::*;

#[test]
fn vanilla_765_login_and_respawn_resolve_the_synced_dimension_type() {
    use horizon_core::nbt::Tag;
    let session = Session::new(ServerVersion::V1_20_3);
    let mut handshake = Writer::new();
    handshake.varint(packet_ids::handshake::serverbound::INTENTION);
    handshake.varint(crate::PROTOCOL_VERSION);
    handshake.string("horizon.invalid");
    handshake.u16(25565);
    handshake.varint(2);
    session.serverbound(&handshake.data).unwrap();
    // Actual vanilla 1.20.3 and 1.20.4 GameProfile packet writers produce these bytes.
    let bytes = |hex: &str| {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect::<Vec<_>>()
    };
    session
        .clientbound(
            2,
            bytes("000000000000000000000000000000010b486f72697a6f6e5769726500"),
        )
        .unwrap();
    let entry = |name: &str, id| {
        Tag::compound([
            ("name", Tag::String(name.into())),
            ("id", Tag::Int(id)),
            ("element", Tag::compound([] as [(&str, Tag); 0])),
        ])
    };
    let registry = Tag::compound([(
        "minecraft:dimension_type",
        Tag::compound([
            ("type", Tag::String("minecraft:dimension_type".into())),
            (
                "value",
                Tag::List(vec![
                    entry("horizon_wire:custom_type", 1),
                    entry("minecraft:overworld", 0),
                ]),
            ),
        ]),
    )]);
    let mut config = Writer::new();
    config.nbt(&registry);
    session.clientbound(5, config.data).unwrap();
    session.clientbound(2, vec![]).unwrap();
    while session.next_incoming().is_some() {}
    assert_eq!(session.reading(), State::Play);

    // Independently encoded by each official release's full packet writer, including the
    // dimension-type identifier, previous mode, last-death position and portal cooldown.
    let old_login = bytes(
        "0000002a0003136d696e6563726166743a6f766572776f726c64146d696e6563726166743a7468655f6e657468657213686f72697a6f6e5f776972653a637573746f6d14080600010118686f72697a6f6e5f776972653a637573746f6d5f7479706513686f72697a6f6e5f776972653a637573746f6d11223344556677880103000101146d696e6563726166743a7468655f6e65746865720000007fffffd04007",
    );
    let (id, body) = session.clientbound(41, old_login).unwrap().unwrap();
    let play::Clientbound::Login(login) = play::Clientbound::decode(id, &body).unwrap() else {
        panic!("login")
    };
    assert_eq!(login.player_id, 42);
    assert_eq!(
        login.levels,
        [
            "minecraft:overworld",
            "minecraft:the_nether",
            "horizon_wire:custom"
        ]
    );
    assert_eq!(
        (
            login.max_players,
            login.chunk_radius,
            login.simulation_distance
        ),
        (20, 8, 6)
    );
    assert!(login.show_death_screen && login.limited_crafting);
    assert!(!login.online_mode && !login.enforces_secure_chat);
    assert_eq!(login.spawn.dimension_type, 1);
    assert_eq!(login.spawn.dimension, "horizon_wire:custom");
    assert_eq!(session.biome_seed(), 0x1122334455667788);
    assert_eq!(
        (login.spawn.game_type, login.spawn.previous_game_type),
        (1, Some(3))
    );
    assert!(login.spawn.flat);
    let death = login.spawn.last_death.as_ref().unwrap();
    assert_eq!(death.dimension, "minecraft:the_nether");
    assert_eq!(death.pos, [1, 64, -3]);
    assert_eq!(
        (login.spawn.portal_cooldown, login.spawn.sea_level),
        (7, 63)
    );
    assert_eq!(*session.local_player.lock().unwrap(), Some((42, false)));
    assert_eq!(*session.dimension.lock().unwrap(), "horizon_wire:custom");

    let old_respawn = bytes(
        "18686f72697a6f6e5f776972653a637573746f6d5f7479706513686f72697a6f6e5f776972653a637573746f6d11223344556677880103000101146d696e6563726166743a7468655f6e65746865720000007fffffd0400703",
    );
    let (id, body) = session.clientbound(69, old_respawn).unwrap().unwrap();
    let play::Clientbound::Respawn(respawn) = play::Clientbound::decode(id, &body).unwrap() else {
        panic!("respawn")
    };
    assert_eq!(respawn.spawn, login.spawn);
    assert_eq!(respawn.keep, 3);
}

#[test]
fn static_registries_arrive_before_clocks_and_configuration_finishes() {
    let session = Session::new(ServerVersion::V1_20_6);
    let finish = packet_ids::configuration::clientbound::FINISH_CONFIGURATION;
    let registry = packet_ids::configuration::clientbound::REGISTRY_DATA;
    let (id, body) = clientbound(&session, State::Configuration, finish, &[])
        .unwrap()
        .unwrap();
    assert_eq!(id, registry);
    let enchantments = configuration::RegistryData::read(&mut Reader::new(&body.unwrap())).unwrap();
    assert_eq!(enchantments.registry, "minecraft:enchantment");
    assert_eq!(enchantments.entries.len(), 42);
    assert_eq!(enchantments.entries[0].id, "minecraft:protection");
    assert_eq!(enchantments.entries[13].id, "minecraft:sharpness");
    assert_eq!(enchantments.entries[40].id, "minecraft:mending");
    assert!(
        enchantments
            .entries
            .iter()
            .all(|entry| entry.data.is_none())
    );
    let (id, body) = session.next_incoming().unwrap();
    assert_eq!(id, registry);
    let paintings = configuration::RegistryData::read(&mut Reader::new(&body)).unwrap();
    assert_eq!(paintings.registry, "minecraft:painting_variant");
    assert_eq!(paintings.entries.len(), 30);
    assert_eq!(paintings.entries[0].id, "minecraft:kebab");
    assert_eq!(paintings.entries[29].id, "minecraft:donkey_kong");
    let (id, body) = session.next_incoming().unwrap();
    assert_eq!(id, registry);
    let cats = configuration::RegistryData::read(&mut Reader::new(&body)).unwrap();
    assert_eq!(cats.registry, "minecraft:cat_variant");
    assert_eq!(cats.entries.len(), 11);
    assert_eq!(cats.entries[0].id, "minecraft:tabby");
    let (id, body) = session.next_incoming().unwrap();
    assert_eq!(id, registry);
    let frogs = configuration::RegistryData::read(&mut Reader::new(&body)).unwrap();
    assert_eq!(frogs.registry, "minecraft:frog_variant");
    assert_eq!(frogs.entries.len(), 3);
    assert_eq!(frogs.entries[0].id, "minecraft:temperate");
    let (id, body) = session.next_incoming().unwrap();
    assert_eq!(id, registry);
    let instruments = configuration::RegistryData::read(&mut Reader::new(&body)).unwrap();
    assert_eq!(instruments.registry, "minecraft:instrument");
    assert_eq!(instruments.entries.len(), 8);
    assert_eq!(instruments.entries[7].id, "minecraft:dream_goat_horn");
    let (id, body) = session.next_incoming().unwrap();
    assert_eq!(id, registry);
    assert_eq!(
        configuration::RegistryData::read(&mut Reader::new(&body))
            .unwrap()
            .registry,
        "minecraft:world_clock"
    );
    assert_eq!(session.next_incoming(), Some((finish, vec![])));
    assert!(session.next_incoming().is_none());
}

#[test]
fn item_cooldowns_use_the_target_registry_after_the_disc_insertions() {
    let session = Session::new(ServerVersion::V1_20_6);
    // Vanilla 1.20.5/1.20.6: trial_key is item 1325, versus 1328 in 1.21.
    let mut old = Writer::new();
    old.varint(1325);
    old.varint(17);
    let (_, body) = clientbound(
        &session,
        State::Play,
        packet_ids::play::clientbound::COOLDOWN,
        &old.data,
    )
    .unwrap()
    .unwrap();
    let body = body.unwrap();
    let mut r = Reader::new(&body);
    assert_eq!(r.string(32767).unwrap(), "minecraft:trial_key");
    assert_eq!(r.varint().unwrap(), 17);
    assert_eq!(r.remaining(), 0);
}

#[test]
fn legacy_configuration_supplies_both_dimension_clocks_before_play() {
    let finish = packet_ids::configuration::clientbound::FINISH_CONFIGURATION;
    for version in ServerVersion::ALL
        .into_iter()
        .filter(|v| v.protocol() <= 774)
    {
        let session = Session::new(version);
        let (id, body) = clientbound(&session, State::Configuration, finish, &[])
            .unwrap()
            .unwrap();
        let mut clocks = Vec::new();
        for (id, body) in std::iter::once((id, body.unwrap()))
            .chain(std::iter::from_fn(|| session.next_incoming()))
        {
            if id == finish {
                break;
            }
            let registry = configuration::RegistryData::read(&mut Reader::new(&body)).unwrap();
            if registry.registry == "minecraft:world_clock" {
                clocks.extend(registry.entries.into_iter().map(|entry| entry.id));
            }
        }
        assert_eq!(
            clocks.first().map(String::as_str),
            Some("minecraft:overworld")
        );
        assert!(
            clocks.iter().any(|id| id == "minecraft:the_end"),
            "{version:?}: {clocks:?}"
        );
    }
}
