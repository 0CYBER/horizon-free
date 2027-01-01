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
        "{{id:\"minecraft:ender_pearl\",Pos:[{x}d,{y}d,{z}d],Motion:[0d,0d,0d],NoGravity:1b,\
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
/// their file, with its level; another player's pearl stays. The pearl that
/// left was unloaded, not destroyed: it keeps its scores and its team.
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
    let holder = "00000007-0000-0007-0000-000700000001";
    let board = &mut game.score.board;
    assert!(board.add_objective(
        "points",
        "dummy",
        serde_json::json!("points"),
        horizon_client::scoreboard::RenderType::Integer,
        false,
        None,
    ));
    board.set(holder, "points", 5);
    board.add_team("red");
    assert!(board.add_to_team(holder, "red"));
    game.score_destroyed_entities();
    assert!(game.score.board.score(holder, "points").is_some());

    let mut guest = game.lan.as_mut().unwrap().hub.guests.remove(0);
    game.take_ender_pearls(&mut guest);

    assert!(
        pearls_of(&game, OWNER).is_empty(),
        "the pearl left the world"
    );
    game.score_destroyed_entities();
    let board = &game.score.board;
    assert!(
        board.score(holder, "points").is_some(),
        "it keeps its score"
    );
    assert!(board.players_team(holder).is_some(), "it keeps its team");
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
    let in_file = |game: &Game<'_>| {
        let guest = &game.lan.as_ref().unwrap().hub.guests[0];
        match guest.saved.as_ref().unwrap().get("ender_pearls") {
            Some(Tag::List(pearls)) => pearls.len(),
            _ => 0,
        }
    };
    assert_eq!(in_file(&game), 1, "the one that waits for its chunk");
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
    assert_eq!(in_file(&game), 0, "both are in the world");
}

/// A live pearl refreshes its `ENDER_PEARL` ticket when its timer runs out,
/// keeping its distant chunk entity-ticking after its owner leaves.
#[test]
#[ignore = "daily"]
fn a_live_ender_pearl_keeps_refreshing_its_chunk_ticket() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    let chunk = (62, 125);
    game.load_throwable(
        pearl(1, OWNER, [1000.5, 101.0, 2000.5]),
        Some([7, 7, 7, 1]),
        None,
    );
    game.tickets.add_ender_pearl(chunk);

    for _ in 0..45 {
        game.tickets.tick_portal(|_| true);
        game.update_chunk_tickets();
        game.tick_projectiles_now().unwrap();
    }

    let ticket = game
        .tickets
        .ender_pearl_tickets()
        .iter()
        .find(|ticket| ticket.chunk == chunk)
        .expect("the live pearl continues to hold an ender-pearl ticket");
    assert_eq!(
        ticket.ticks_left, 35,
        "the live pearl renews on its 39-tick timer, not every tick"
    );
    assert!(
        game.tickets.levels().entity_ticking(chunk.0, chunk.1),
        "the pearl keeps its chunk ticking beyond the owner's view"
    );
}

/// A resting pearl's ticket ends with its remaining timeout after the pearl is
/// gone, instead of being refreshed again right before removal.
#[test]
#[ignore = "daily"]
fn a_resting_pearl_ticket_expires_with_its_remaining_timeout() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    let chunk = (62, 125);
    game.load_throwable(
        pearl(1, OWNER, [1000.5, 101.0, 2000.5]),
        Some([7, 7, 7, 1]),
        None,
    );
    game.tickets.add_ender_pearl(chunk);
    for _ in 0..30 {
        game.tickets.tick_portal(|_| true);
        game.update_chunk_tickets();
        game.tick_projectiles_now().unwrap();
    }
    game.creatures.projectiles.clear();
    // The pearl refreshed on its first tick, so 30 ticks later 11 ticks remain.
    for _ in 0..11 {
        game.tickets.tick_portal(|_| true);
    }
    assert!(
        game.tickets
            .ender_pearl_tickets()
            .iter()
            .any(|ticket| ticket.chunk == chunk),
        "the ticket stays until its remaining timeout runs out"
    );
    game.tickets.tick_portal(|_| true);
    assert!(
        game.tickets
            .ender_pearl_tickets()
            .iter()
            .all(|ticket| ticket.chunk != chunk),
        "the ticket ends with its remaining timeout, not 40 ticks later"
    );
}

/// A pearl that enters another chunk refreshes its ticket before the timer runs
/// out, so the new chunk entity-ticks.
#[test]
#[ignore = "daily"]
fn a_pearl_refreshes_its_ticket_when_it_crosses_a_chunk() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    let old_chunk = (62, 125);
    let new_chunk = (63, 125);
    game.load_throwable(
        pearl(1, OWNER, [1007.4, 101.0, 2000.5]),
        Some([7, 7, 7, 1]),
        None,
    );
    game.creatures
        .projectiles
        .for_each_mut(|p| p.velocity.x = 0.5);
    game.tickets.add_ender_pearl(old_chunk);
    for _ in 0..2 {
        game.tickets.tick_portal(|_| true);
        game.update_chunk_tickets();
        game.tick_projectiles_now().unwrap();
    }
    let at = game.creatures.projectiles.iter().next().unwrap().position;
    assert_eq!(Game::chunk_of(at), new_chunk);
    let ticket = game
        .tickets
        .ender_pearl_tickets()
        .iter()
        .find(|ticket| ticket.chunk == new_chunk)
        .expect("crossing a chunk border places a ticket on the new chunk");
    assert_eq!(ticket.ticks_left, 40, "the new chunk gets a fresh timeout");
}

/// A ticking pearl renews its ticket for an online owner, even when that owner
/// is not a guest in the game ticking the pearl.
fn assert_pearl_ticket_refreshed(game: &mut Game<'_>, owner: [i32; 4]) {
    let chunk = (62, 125);
    game.load_throwable(
        pearl(1, owner, [1000.5, 101.0, 2000.5]),
        Some([7, 7, 7, 1]),
        None,
    );
    game.tickets.add_ender_pearl(chunk);
    game.tickets.tick_portal(|_| true);
    game.update_chunk_tickets();
    game.tick_projectiles_now().unwrap();
    assert_eq!(
        game.tickets
            .ender_pearl_tickets()
            .iter()
            .find(|ticket| ticket.chunk == chunk)
            .map(|ticket| ticket.ticks_left),
        Some(40),
        "the online owner's pearl refreshes the ticket"
    );
}

#[test]
#[ignore = "daily"]
fn a_local_host_renews_its_ender_pearl_ticket() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    let host = [0, 0, 0, 42];
    game.level.player_uuid = Some(host);
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::new(8.5, 100.0, 8.5),
        )
        .unwrap(),
    );
    assert_pearl_ticket_refreshed(&mut game, host);
}

#[test]
#[ignore = "daily"]
fn a_player_in_another_region_renews_its_ender_pearl_ticket() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    game.lan.as_ref().unwrap().hub.publish_roster();
    let _other_region_guest = game.lan.as_mut().unwrap().hub.guests.remove(0);
    assert!(
        game.lan
            .as_ref()
            .unwrap()
            .hub
            .roster_others_list()
            .iter()
            .any(|entry| horizon_client::lan::playerdata::uuid_ints(entry.uuid) == OWNER)
    );
    assert_pearl_ticket_refreshed(&mut game, OWNER);
}

/// A pearl loaded before its owner joins still refreshes its ticket once that
/// owner's UUID is online, even though the saved owner has not resolved yet.
#[test]
#[ignore = "daily"]
fn a_late_joining_owner_refreshes_the_loaded_ender_pearl_ticket() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    let guest = game.lan.as_mut().unwrap().hub.guests.remove(0);
    let chunk = (62, 125);
    game.load_throwable(pearl(1, OWNER, [1000.5, 101.0, 2000.5]), None, None);
    let loaded = game
        .creatures
        .projectiles
        .iter()
        .find(|p| p.owner_uuid == Some(OWNER))
        .expect("the pearl loads with its saved owner UUID");
    assert_eq!(loaded.owner, None, "the owner is offline while loading");
    game.tickets.add_ender_pearl(chunk);

    for _ in 0..10 {
        game.tickets.tick_portal(|_| true);
        game.update_chunk_tickets();
        game.tick_projectiles_now().unwrap();
    }
    game.lan.as_mut().unwrap().hub.guests.push(guest);
    game.tickets.tick_portal(|_| true);
    game.update_chunk_tickets();
    game.tick_projectiles_now().unwrap();

    let ticket = game
        .tickets
        .ender_pearl_tickets()
        .iter()
        .find(|ticket| ticket.chunk == chunk)
        .expect("the pearl still holds a ticket after the owner returns");
    assert_eq!(
        ticket.ticks_left, 40,
        "the online UUID refreshes the ticket"
    );
}

/// A ticket expires when the pearl's owner is offline or the pearl does not
/// tick, matching ThrownEnderpearl.tick's owner lookup and entity tick list.
#[test]
#[ignore = "daily"]
fn an_offline_or_unticked_ender_pearl_does_not_refresh_its_ticket() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    let offline_owner = [0, 0, 0, 2];
    // A saved host UUID alone does not mean that player is online.
    game.level.player_uuid = Some(offline_owner);
    let offline_chunk = (62, 125);
    let unticked_chunk = (100, 150);
    game.load_throwable(
        pearl(1, offline_owner, [1000.5, 101.0, 2000.5]),
        Some([7, 7, 7, 1]),
        None,
    );
    game.load_throwable(
        pearl(2, OWNER, [1600.5, 101.0, 2400.5]),
        Some([7, 7, 7, 2]),
        None,
    );
    let offline_id = game
        .creatures
        .projectiles
        .iter()
        .find(|p| p.owner_uuid == Some(offline_owner))
        .expect("the offline owner's pearl loaded")
        .id;
    game.tickets.add_ender_pearl(offline_chunk);
    game.tickets.add_ender_pearl(unticked_chunk);

    // The first projectile ticks without its owner in the hub. The second
    // belongs to the online guest but falls beyond EntityTickList's cutoff.
    game.ticked_entities_through = offline_id;
    for _ in 0..45 {
        game.tickets.tick_portal(|_| true);
        game.update_chunk_tickets();
        game.tick_projectiles_now().unwrap();
    }

    assert!(
        game.tickets
            .ender_pearl_tickets()
            .iter()
            .all(|ticket| ticket.chunk != offline_chunk && ticket.chunk != unticked_chunk),
        "neither a ticked pearl with an offline owner nor an unticked pearl refreshes its ticket"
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

/// A pearl over a stone floor, linked to connection 1, whose thrower has logged out and in again on connection 3.
fn pearl_of_a_reconnected_thrower<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> Game<'a> {
    let mut game = server_with_guest(resources);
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
    game.load_throwable(pearl(1, OWNER, [0.5, 64.2, 0.5]), Some([7, 7, 7, 1]), None);
    assert_eq!(game.creatures.projectiles[0].guest, Some(1));
    game.creatures
        .projectiles
        .update(0, |p| p.velocity.y = -0.5);
    let guests = &mut game.lan.as_mut().unwrap().hub.guests;
    guests.update(0, |g| g.conn = 3);
    game
}

/// A thrower who logs out and in again before their pearl's region files it is on a new connection: the pearl names
/// them in its data, and takes them where it lands.
#[test]
#[ignore = "daily"]
fn a_pearl_takes_its_thrower_after_they_reconnected() {
    let mut resources = None;
    let mut game = pearl_of_a_reconnected_thrower(&mut resources);
    let id = game.creatures.projectiles[0].id;
    let data = game
        .command_target_nbt(crate::game::commands::Target::Projectile(id))
        .unwrap();
    assert_eq!(data.get("Owner"), Some(&Tag::IntArray(OWNER.to_vec())));

    game.tick_projectiles_now().unwrap();

    assert!(
        pearls_of(&game, OWNER).is_empty(),
        "the pearl landed and is spent"
    );
    let at = game.lan.as_ref().unwrap().hub.guest(3).unwrap().position;
    assert!(
        (at[0] - 0.5).abs() < 1.0 && (at[2] - 0.5).abs() < 1.0,
        "their pearl took them from (8.5, 100, 8.5) to where it landed: {at:?}"
    );
}

/// `ThrownEnderpearl.tick`: the pearl of a thrower who died goes (`ender_pearls_vanish_on_death`), whichever
/// connection it is linked to.
#[test]
#[ignore = "daily"]
fn a_pearl_goes_when_its_reconnected_thrower_is_dead() {
    let mut resources = None;
    let mut game = pearl_of_a_reconnected_thrower(&mut resources);
    game.creatures.projectiles.update(0, |p| p.velocity.y = 0.0);
    let guests = &mut game.lan.as_mut().unwrap().hub.guests;
    guests.update(0, |g| g.dead = true);

    game.tick_projectiles_now().unwrap();

    assert!(pearls_of(&game, OWNER).is_empty());
}

/// A thrower whose new connection is not in the world yet is not taken: the pearl lands as nobody's.
#[test]
#[ignore = "daily"]
fn a_pearl_leaves_a_thrower_who_is_not_placed_yet() {
    let mut resources = None;
    let mut game = pearl_of_a_reconnected_thrower(&mut resources);
    let guests = &mut game.lan.as_mut().unwrap().hub.guests;
    guests.update(0, |g| (g.conn, g.placed) = (1, false));

    game.tick_projectiles_now().unwrap();

    assert!(pearls_of(&game, OWNER).is_empty());
    let at = game.lan.as_ref().unwrap().hub.guest(1).unwrap().position;
    assert_eq!(at, [8.5, 100.0, 8.5]);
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

/// A mod changes the file of a player who just left while this game files their pearl: both are in it.
#[test]
#[ignore = "daily"]
fn a_pearl_filed_while_a_mod_changes_the_file_loses_neither() {
    use crate::game::native_inventories::with_offline_inventory_locks;
    use horizon_client::save::{read_dat, write_dat};

    let dir = tempfile::tempdir().unwrap();
    let mut resources = None;
    let mut game = server_with_file(&dir, &mut resources);
    game.load_throwable(pearl(1, OWNER, [4.5, 101.0, 4.5]), Some([7, 7, 7, 1]), None);
    game.ask_other_games_for_pearls(1);

    let file = playerdata::path(dir.path(), 1);
    let (reading, read) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let (root, changed) = (dir.path(), &file);
        scope.spawn(move || {
            with_offline_inventory_locks(root, &[1], || {
                let Some(Tag::Compound(mut data)) = read_dat(changed) else {
                    panic!("the file does not read");
                };
                reading.send(()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(500));
                data.insert("XpLevel".into(), Tag::Int(5));
                write_dat(changed, Tag::Compound(data)).unwrap();
            });
        });
        read.recv().unwrap();
        game.file_pearls_of(1);
    });

    assert_eq!(pearls_in_file(&game), 1, "the pearl is in the file");
    assert_eq!(read_dat(&file).unwrap().get("XpLevel"), Some(&Tag::Int(5)));
}
