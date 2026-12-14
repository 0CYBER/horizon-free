//! A player's ender pearls leave with them and come back at login
//! (`PlayerList.remove`, `ServerPlayer.saveEnderPearls`,
//! `ServerPlayer.loadAndSpawnEnderPearl`): #20694.
use crate::game::{Game, lan::LanSettings};
use horizon_client::{
    chunk::Chunk,
    lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig, playerdata},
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

/// A saved pearl whose file entry carries no owner link still teleports the
/// player it was filed for: at login it is spawned as that player's pearl.
#[test]
#[ignore = "daily"]
fn a_saved_pearl_with_no_owner_link_comes_back_as_its_file_owners() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    let mut ownerless = pearl(3, OWNER, [4.5, 101.0, 4.5]);
    if let Tag::Compound(map) = &mut ownerless {
        map.remove(&"Owner".into());
        map.insert(
            "ender_pearl_dimension".into(),
            Tag::String("minecraft:overworld".into()),
        );
    }
    let mut file = Tag::Compound(Default::default());
    if let Tag::Compound(map) = &mut file {
        map.insert("ender_pearls".into(), Tag::List(vec![ownerless]));
    }
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |g| g.saved = Some(file));

    game.load_and_spawn_ender_pearls(1);

    assert_eq!(pearls_of(&game, OWNER), vec![[4.5, 101.0, 4.5]]);
    let pearl = game
        .creatures
        .projectiles
        .iter()
        .find(|p| matches!(p.kind, ProjectileKind::EnderPearl))
        .unwrap();
    assert_eq!(pearl.guest, Some(1), "the pearl is its file owner's again");
}

/// A pearl that loaded before its thrower joined this game (a login after its chunk loaded, a hand-off into
/// this region) has no link to them: it takes them where it lands all the same.
#[test]
#[ignore = "daily"]
fn a_pearl_loaded_before_its_thrower_joined_takes_them_where_it_lands() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    game.world.set(0, 63, 0, stone).unwrap();
    // The thrower is not here when their pearl loads.
    let guest = game.lan.as_mut().unwrap().hub.guests.remove(0);
    let (pearl, _) = parse_snbt(
        "{id:\"minecraft:ender_pearl\",Pos:[0.5d,64.2d,0.5d],Motion:[0d,-0.5d,0d],\
         UUID:[I;7,7,7,1],Owner:[I;0,0,0,1]}",
    )
    .unwrap();
    game.load_throwable(pearl, Some([7, 7, 7, 1]), None);
    assert_eq!(game.creatures.projectiles[0].guest, None);
    game.lan.as_mut().unwrap().hub.guests.push(guest);

    game.tick_projectiles_now().unwrap();

    assert!(
        pearls_of(&game, OWNER).is_empty(),
        "the pearl landed and is spent"
    );
    let at = game.lan.as_ref().unwrap().hub.guest(1).unwrap().position;
    assert!(
        (at[0] - 0.5).abs() < 1.0 && (at[2] - 0.5).abs() < 1.0,
        "their pearl took them from (8.5, 100, 8.5) to where it landed: {at:?}"
    );
}

/// A server whose world folder holds the file of the guest, as their last logout wrote it, with no pearls.
fn server_with_file<'a>(
    dir: &tempfile::TempDir,
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> Game<'a> {
    let mut game = server_with_guest(resources);
    game.world_root = dir.path().to_path_buf();
    playerdata::directory(dir.path());
    horizon_client::save::write_dat(
        &playerdata::path(dir.path(), 1),
        Tag::Compound(Default::default()),
    )
    .unwrap();
    game
}

/// How many pearls the guest's file holds.
fn pearls_in_file(game: &Game<'_>) -> usize {
    let file = playerdata::path(&game.world_root, 1);
    horizon_client::save::read_dat(&file).map_or(0, |tag| match tag.get("ender_pearls") {
        Some(Tag::List(pearls)) => pearls.len(),
        _ => 0,
    })
}

/// With regions on, a game other than the leaving player's files the pearls it holds of theirs when it runs the
/// task the leave asked of it. A player who joined again by then has those pearls in the world as they are: the
/// file they read at login holds none of them, and the next save of them would overwrite what the task wrote.
#[test]
#[ignore = "daily"]
fn a_far_games_pearl_stays_in_the_world_when_its_thrower_rejoined_first() {
    let dir = tempfile::tempdir().unwrap();
    let mut resources = None;
    let mut game = server_with_file(&dir, &mut resources);
    game.load_throwable(pearl(1, OWNER, [4.5, 101.0, 4.5]), Some([7, 7, 7, 1]), None);

    // They left (the other games are asked) and joined again before this game ran its task.
    game.ask_other_games_for_pearls(1);
    game.load_and_spawn_ender_pearls(1);
    game.file_pearls_of(1);

    assert_eq!(
        pearls_of(&game, OWNER),
        vec![[4.5, 101.0, 4.5]],
        "the pearl is still theirs in the world"
    );
    assert_eq!(pearls_in_file(&game), 0, "and the file holds none");
}

/// A task that ran before the thrower's join read their file again has put the pearls into it: the join spawns
/// them, as it spawns the ones the file held when it was read.
#[test]
#[ignore = "daily"]
fn a_pearl_filed_after_their_login_read_the_file_comes_back_at_their_join() {
    let dir = tempfile::tempdir().unwrap();
    let mut resources = None;
    let mut game = server_with_file(&dir, &mut resources);
    game.load_throwable(pearl(1, OWNER, [4.5, 101.0, 4.5]), Some([7, 7, 7, 1]), None);

    // They left, this game ran its task, and then they joined again with the file as it was before the task.
    game.ask_other_games_for_pearls(1);
    game.file_pearls_of(1);
    assert!(
        pearls_of(&game, OWNER).is_empty(),
        "the pearl left the world"
    );
    assert_eq!(pearls_in_file(&game), 1, "and is in their file");
    game.load_and_spawn_ender_pearls(1);

    assert_eq!(pearls_of(&game, OWNER), vec![[4.5, 101.0, 4.5]]);
}
