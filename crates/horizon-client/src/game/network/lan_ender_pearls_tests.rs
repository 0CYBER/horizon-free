//! A player's ender pearls leave with them and come back at login
//! (`PlayerList.remove`, `ServerPlayer.saveEnderPearls`,
//! `ServerPlayer.loadAndSpawnEnderPearl`): #20694.
use crate::game::{Game, lan::LanSettings};
use horizon_client::{
    chunk::Chunk,
    lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig},
    projectiles::ProjectileKind,
};
use horizon_core::nbt::{Tag, parse_snbt};
use horizon_protocol::packets::configuration::ClientInformation;
use std::sync::{Arc, atomic::AtomicI32, mpsc};

/// The guest's UUID, 1, as the `[I; ...]` ints a save writes.
const OWNER: [i32; 4] = [0, 0, 0, 1];

/// A server with one placed guest, connection 1 and UUID 1, in the Overworld.
fn server_with_guest<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> Game<'a> {
    let mut game = crate::game::native_machines::tests::server_game(resources);
    game.lan_host(
        LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        },
        NetConfig {
            listen: false,
            announce: false,
            ..NetConfig::loopback(0, "ender-pearl-unit".into(), 2)
        },
        HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players: 2,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .expect("the level opens to a guest");
    let (tx, _rx) = mpsc::channel();
    let entity = game.take_entity_id() as i32;
    let mut guest = Guest::new(
        Joined {
            conn: 1,
            uuid: 1,
            name: "Pearler".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "unit".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:1".parse().unwrap(),
            expected: false,
        },
        entity,
        [8.5, 100.0, 8.5],
        2,
    );
    guest.placed = true;
    guest.loaded = true;
    guest.dimension = "minecraft:overworld".into();
    game.lan.as_mut().unwrap().hub.guests.push(guest);
    game
}

/// A saved ender pearl at `pos`, thrown by the player `owner`.
fn pearl(uuid: i32, owner: [i32; 4], pos: [f64; 3]) -> Tag {
    let [x, y, z] = pos;
    let [a, b, c, d] = owner;
    parse_snbt(&format!(
        "{{id:\"minecraft:ender_pearl\",Pos:[{x}d,{y}d,{z}d],Motion:[0d,0d,0d],\
         UUID:[I;7,7,7,{uuid}],Owner:[I;{a},{b},{c},{d}]}}"
    ))
    .unwrap()
    .0
}

fn pearls_of(game: &Game<'_>, owner: [i32; 4]) -> Vec<[f64; 3]> {
    game.creatures
        .projectiles
        .iter()
        .filter(|p| matches!(p.kind, ProjectileKind::EnderPearl) && p.owner_uuid == Some(owner))
        .map(|p| [p.position.x, p.position.y, p.position.z])
        .collect()
}

/// A guest who leaves takes the pearl they threw out of the world and into
/// their file, with its level; another player's pearl stays.
#[test]
#[ignore = "daily"]
fn a_leaving_guests_pearl_goes_into_their_file() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    game.load_throwable(pearl(1, OWNER, [4.5, 101.0, 4.5]), Some([7, 7, 7, 1]), None);
    game.load_throwable(
        pearl(2, [9; 4], [6.5, 101.0, 6.5]),
        Some([7, 7, 7, 2]),
        None,
    );
    assert_eq!(pearls_of(&game, OWNER), vec![[4.5, 101.0, 4.5]]);

    let mut guest = game.lan.as_mut().unwrap().hub.guests.remove(0);
    game.take_ender_pearls(&mut guest);

    assert!(
        pearls_of(&game, OWNER).is_empty(),
        "the pearl left the world"
    );
    assert_eq!(
        pearls_of(&game, [9; 4]).len(),
        1,
        "another player's pearl stays"
    );
    let Some(Tag::List(saved)) = guest.saved.as_ref().and_then(|f| f.get("ender_pearls")) else {
        panic!("the file holds ender_pearls: {:?}", guest.saved);
    };
    assert_eq!(saved.len(), 1);
    assert_eq!(
        saved[0].get("ender_pearl_dimension"),
        Some(&Tag::String("minecraft:overworld".into()))
    );
    assert_eq!(saved[0].get("UUID"), Some(&Tag::IntArray(vec![7, 7, 7, 1])));
    assert_eq!(
        saved[0].get("id"),
        Some(&Tag::String("minecraft:ender_pearl".into()))
    );
}

/// At login, a pearl in the player's file joins its level again with an
/// `ENDER_PEARL` ticket on its chunk; one whose chunk is not loaded holds a
/// ticket there and joins once the chunk is in. The list leaves the file.
#[test]
#[ignore = "daily"]
fn a_joining_guests_pearls_come_back_with_a_ticket() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    let near = pearl(1, OWNER, [4.5, 101.0, 4.5]);
    let far = pearl(2, OWNER, [1000.5, 101.0, 2000.5]);
    let mut file = Tag::Compound(Default::default());
    if let Tag::Compound(map) = &mut file {
        let with_level = |mut tag: Tag| {
            if let Tag::Compound(m) = &mut tag {
                m.insert(
                    "ender_pearl_dimension".into(),
                    Tag::String("minecraft:overworld".into()),
                );
            }
            tag
        };
        map.insert(
            "ender_pearls".into(),
            Tag::List(vec![with_level(near), with_level(far)]),
        );
    }
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |g| g.saved = Some(file));

    game.load_and_spawn_ender_pearls(1);

    assert_eq!(pearls_of(&game, OWNER), vec![[4.5, 101.0, 4.5]]);
    let tickets: Vec<(i32, i32)> = game
        .tickets
        .ender_pearl_tickets()
        .iter()
        .map(|t| t.chunk)
        .collect();
    assert_eq!(tickets, vec![(0, 0), (62, 125)]);
    let guest = &game.lan.as_ref().unwrap().hub.guests[0];
    assert!(
        guest.saved.as_ref().unwrap().get("ender_pearls").is_none(),
        "the pearls are in the world, not the file"
    );
    let pearl = game
        .creatures
        .projectiles
        .iter()
        .find(|p| p.owner_uuid == Some(OWNER))
        .unwrap();
    assert_eq!(pearl.guest, Some(1), "the pearl is the guest's again");

    // The far chunk loads: its pearl joins.
    game.world
        .chunks
        .insert((62, 125), Arc::new(Chunk::empty(62, 125)));
    game.land_waiting_ender_pearls();
    assert_eq!(
        pearls_of(&game, OWNER),
        vec![[4.5, 101.0, 4.5], [1000.5, 101.0, 2000.5]]
    );
}
