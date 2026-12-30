use crate::items::ItemStack;
use crate::lan::{
    Joined, Lan, NetConfig, Out, PlayerSender,
    chunks::ChunkEncoder,
    data,
    guest::Guest,
    hub::{Hub, HubConfig, TickCtx},
};
use horizon_protocol::ids::play::clientbound as id;
use horizon_protocol::packets::play::Serverbound;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

fn hub() -> Hub {
    hub_with(NetConfig {
        announce: false,
        ..NetConfig::loopback(0, "ArrivalsTest".into(), 4)
    })
}

fn hub_with(config: NetConfig) -> Hub {
    let mut sync = data::SyncData::empty();
    // The entity types the tracker names: the player, as id 0.
    sync.builtin.registries.insert(
        "minecraft:entity_type".to_string(),
        horizon_protocol::registry::Ids::from_names(vec!["minecraft:player".to_string()]),
    );
    let sync = std::sync::Arc::new(sync);
    // No listener: these tests drive the hub directly and never connect.
    let config = NetConfig {
        listen: false,
        ..config
    };
    let lan = Lan::start_with(sync.clone(), config).unwrap();
    let encoder = ChunkEncoder::new(
        [] as [(std::sync::Arc<str>, bool); 0],
        &horizon_protocol::registry::Builtin::default(),
        &[],
        &[],
    );
    let config = HubConfig {
        default_game_mode: 0,
        guest_commands: false,
        force_game_mode: false,
        hardcore: false,
        view_distance: 4,
        simulation_distance: 4,
        dimension: "minecraft:overworld".into(),
        allow_flight: false,
        seed: 0,
        max_players: 4,
        integrated: false,
        levels: Default::default(),
        level_seeds: Default::default(),
    };
    let mut hub = Hub::new(
        lan,
        sync,
        encoder,
        config,
        crate::test_resources::loop_context(horizon_world::native_load_context::LoopSide::Server),
    );
    hub.transfers = Some(super::Transfers::new(super::Settings::default()));
    hub
}

/// The table a server with transfers on keeps.
fn table(hub: &Hub) -> std::sync::MutexGuard<'_, super::Expectations> {
    hub.transfers.as_ref().unwrap().table()
}

/// A guest in the overworld and the end of the channel its packets go to.
fn guest(conn: u32, uuid: u128, name: &str) -> (Guest, Receiver<Out>) {
    let (tx, rx) = channel();
    let mut g = Guest::new(
        Joined {
            conn,
            uuid,
            name: name.into(),
            properties: Vec::new(),
            info: horizon_protocol::packets::configuration::ClientInformation::new(4),
            brand: "vanilla".into(),
            sender: PlayerSender::new(tx, std::sync::Arc::default()),
            latency: std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        conn as i32,
        [0.5, 64.0, 0.5],
        4,
    );
    g.dimension = "minecraft:overworld".into();
    (g, rx)
}

/// The packets waiting in a channel, in order, each as its id and payload.
fn packets(rx: &Receiver<Out>) -> Vec<(i32, Vec<u8>)> {
    let mut out = Vec::new();
    let mut one = |body: &[u8]| {
        let mut r = horizon_protocol::buf::Reader::new(body);
        let id = r.varint().unwrap();
        out.push((id, r.rest().to_vec()));
    };
    while let Ok(o) = rx.try_recv() {
        match o {
            Out::Packet(b) => one(&b),
            Out::Packets(bs) => bs.iter().for_each(|b| one(b)),
            _ => {}
        }
    }
    out
}

/// The ids of the packets waiting in a channel, in order.
fn ids(rx: &Receiver<Out>) -> Vec<i32> {
    packets(rx).into_iter().map(|(id, _)| id).collect()
}

/// What the network thread does as a login starts (`lan/conn.rs`): the login
/// uses up the player's expectation, if there is one.
fn login_starts(hub: &mut Hub, uuid: u128) {
    let taken = table(hub).take(uuid, Instant::now());
    if let Some(index) = hub.guests.iter().position(|g| g.uuid == uuid) {
        hub.guests.update(index, |g| g.expected = taken);
    }
}

fn place(hub: &mut Hub, conn: u32) {
    let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    let border = crate::worldborder::WorldBorder::default();
    let mut next = 100;
    let mut ctx = tick_context(&mut world, &border, &mut next);
    hub.place_new_player(conn, &mut ctx);
}

fn tick_context<'a>(
    world: &'a mut crate::world::World,
    border: &'a crate::worldborder::WorldBorder,
    next: &'a mut u32,
) -> TickCtx<'a> {
    TickCtx {
        sea_level: 63,
        world,
        entities: &[],
        next_entity: next,
        spawn: [0.5, 64.0, 0.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: "minecraft:overworld",
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 1.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: None,
        border,
        streaming: None,
    }
}

fn is_warn(event: &crate::lan::hub::HostEvent, needle: &str) -> bool {
    matches!(event, crate::lan::hub::HostEvent::Warn(w) if w.contains(needle))
}

/// An expectation nobody came for is reported once and forgotten.
#[test]
fn an_expectation_nobody_came_for_is_reported_and_swept() {
    let mut hub = hub();
    // Already past its time when the hub next ticks.
    table(&hub)
        .expect(7, Duration::ZERO, Instant::now())
        .unwrap();
    let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    let border = crate::worldborder::WorldBorder::default();
    let mut next = 100;
    let mut ctx = tick_context(&mut world, &border, &mut next);
    let events = hub.poll(&mut ctx);
    assert_eq!(
        events.iter().filter(|e| is_warn(e, "never came")).count(),
        1
    );
    assert!(table(&hub).is_empty());
}

/// The control: a player nobody expected is announced as always, to the
/// others by a chat line and a player-list entry.
#[test]
fn an_ordinary_login_is_announced_to_the_others() {
    let mut hub = hub();
    let (mut watcher, seen) = guest(1, 1, "Watcher");
    watcher.placed = true;
    hub.guests.push(watcher);
    let (newcomer, mine) = guest(2, 2, "Newcomer");
    hub.guests.push(newcomer);
    place(&mut hub, 2);
    let told = ids(&seen);
    assert!(told.contains(&id::SYSTEM_CHAT), "{told:?}");
    assert!(told.contains(&id::PLAYER_INFO_UPDATE), "{told:?}");
    assert!(hub.guests[1].placed && !hub.guests[1].held);
    assert_eq!(ids(&mine)[0], id::LOGIN);
}

/// A player the proxy announced is held: it gets the whole join sequence,
/// and the player already there is told nothing at all.
#[test]
fn an_expected_player_is_held_and_no_one_else_hears_of_it() {
    let mut hub = hub();
    let (mut watcher, seen) = guest(1, 1, "Watcher");
    watcher.placed = true;
    hub.guests.push(watcher);
    hub.publish_roster();
    hub.sync_tab_lists();
    let _ = ids(&seen);
    let (newcomer, mine) = guest(2, 2, "Newcomer");
    hub.guests.push(newcomer);
    table(&hub)
        .expect(2, Duration::from_secs(10), Instant::now())
        .unwrap();
    login_starts(&mut hub, 2);
    place(&mut hub, 2);
    assert_eq!(
        ids(&seen),
        Vec::<i32>::new(),
        "the watcher must hear nothing"
    );
    let g = &hub.guests[1];
    assert!(g.held && !g.placed);
    assert!(table(&hub).is_empty(), "the login used up the expectation");
    let sent = ids(&mine);
    assert_eq!(sent[0], id::LOGIN);
    for wanted in [id::PLAYER_INFO_UPDATE, id::SET_CHUNK_CACHE_CENTER] {
        assert!(
            sent.contains(&wanted),
            "packet {wanted} missing from {sent:?}"
        );
    }
    // The held player is in its own list but did not announce itself.
    assert!(!sent.contains(&id::SYSTEM_CHAT), "{sent:?}");
}

/// An expectation is for one player: another uuid logs in as usual.
#[test]
fn the_expectation_of_one_player_does_not_hold_another() {
    let mut hub = hub();
    let (mut watcher, seen) = guest(1, 1, "Watcher");
    watcher.placed = true;
    hub.guests.push(watcher);
    let (newcomer, _mine) = guest(2, 2, "Newcomer");
    hub.guests.push(newcomer);
    table(&hub)
        .expect(3, Duration::from_secs(10), Instant::now())
        .unwrap();
    login_starts(&mut hub, 2);
    place(&mut hub, 2);
    assert!(hub.guests[1].placed && !hub.guests[1].held);
    assert!(ids(&seen).contains(&id::SYSTEM_CHAT));
    assert_eq!(table(&hub).len(), 1, "the other player is still expected");
}

/// A held player whose hand-over never finishes is dropped after a minute of
/// ticks, and the players in the world are told nothing about it.
#[test]
fn a_held_player_that_is_never_imported_is_dropped_without_a_word() {
    let mut hub = hub();
    let (mut watcher, seen) = guest(1, 1, "Watcher");
    watcher.placed = true;
    hub.guests.push(watcher);
    let (newcomer, mine) = guest(2, 2, "Newcomer");
    hub.guests.push(newcomer);
    table(&hub)
        .expect(2, Duration::from_secs(10), Instant::now())
        .unwrap();
    login_starts(&mut hub, 2);
    place(&mut hub, 2);
    let _ = (ids(&seen), ids(&mine));
    let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    let border = crate::worldborder::WorldBorder::default();
    let mut next = 100;
    // Two ticks short of the limit (poll counts one): still waiting.
    hub.ticks = hub.guests[1].held_since + super::Settings::default().max_hold_ticks - 2;
    let mut ctx = tick_context(&mut world, &border, &mut next);
    let events = hub.poll(&mut ctx);
    assert!(!events.iter().any(|e| is_warn(e, "dropped")));
    // At the limit it is kicked, with a warning in the log.
    let events = hub.poll(&mut ctx);
    assert!(
        events
            .iter()
            .any(|e| is_warn(e, "Newcomer") && is_warn(e, "dropped"))
    );
    assert!(matches!(mine.try_recv(), Ok(Out::Disconnect(_))));
    // The connection closes: the hub removes the guest.
    let gone = hub.remove_guest(1, "Timed out");
    assert!(gone.held && !gone.placed);
    assert_eq!(
        ids(&seen),
        Vec::<i32>::new(),
        "the watcher must hear nothing"
    );
}

/// The control for the one above: when a placed player leaves, the others
/// are told.
#[test]
fn a_placed_player_leaving_is_announced() {
    let mut hub = hub();
    let (mut watcher, seen) = guest(1, 1, "Watcher");
    watcher.placed = true;
    hub.guests.push(watcher);
    let (mut leaver, _mine) = guest(2, 2, "Leaver");
    leaver.placed = true;
    hub.guests.push(leaver);
    hub.publish_roster();
    hub.sync_tab_lists();
    let _ = ids(&seen);
    hub.remove_guest(1, "bye");
    let told = ids(&seen);
    assert!(told.contains(&id::PLAYER_INFO_REMOVE), "{told:?}");
    assert!(told.contains(&id::SYSTEM_CHAT), "{told:?}");
}

/// A held player is sent the chunks and the entities around it, and takes
/// nothing from the players in the world: they still get their chunks, and
/// never learn the held player's entity.
#[test]
fn a_held_player_sees_the_world_without_the_world_seeing_it() {
    let mut hub = hub();
    let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    for x in -5..=5 {
        for z in -5..=5 {
            // Only a lit column is sent.
            let mut chunk = crate::chunk::Chunk::empty(x, z);
            chunk.lit = true;
            world.chunks.insert((x, z), std::sync::Arc::new(chunk));
        }
    }
    let border = crate::worldborder::WorldBorder::default();
    let (mut watcher, seen) = guest(1, 1, "Watcher");
    watcher.placed = true;
    hub.guests.push(watcher);
    let (newcomer, mine) = guest(2, 2, "Newcomer");
    hub.guests.push(newcomer);
    // A second player in the world, to show that players are tracked at all.
    let (mut other, _other_rx) = guest(3, 3, "Other");
    other.placed = true;
    hub.guests.push(other);
    table(&hub)
        .expect(2, Duration::from_secs(10), Instant::now())
        .unwrap();
    login_starts(&mut hub, 2);
    place(&mut hub, 2);
    // The server has run a few ticks since they joined.
    hub.ticks = 10;
    let mut next = 100;
    let mut ctx = tick_context(&mut world, &border, &mut next);
    let (mut held_chunks, mut watcher_chunks) = (0, 0);
    let (mut held_adds, mut watcher_adds) = (Vec::new(), Vec::new());
    for _ in 0..30 {
        hub.tick_level(&mut ctx);
        hub.end_tick();
        let mine_now = packets(&mine);
        let seen_now = packets(&seen);
        held_chunks += mine_now
            .iter()
            .filter(|p| p.0 == id::LEVEL_CHUNK_WITH_LIGHT)
            .count();
        watcher_chunks += seen_now
            .iter()
            .filter(|p| p.0 == id::LEVEL_CHUNK_WITH_LIGHT)
            .count();
        held_adds.extend(added_of(&mine_now));
        watcher_adds.extend(added_of(&seen_now));
    }
    assert!(
        held_chunks > 0,
        "the held player is sent chunks (held {held_chunks}, watcher {watcher_chunks})"
    );
    assert!(watcher_chunks > 0, "the placed player is still sent chunks");
    assert!(
        watcher_adds.contains(&3),
        "players are tracked at all: {watcher_adds:?}"
    );
    assert!(
        held_adds.contains(&1),
        "the held player sees the watcher: {held_adds:?}"
    );
    assert!(
        !watcher_adds.contains(&2),
        "the watcher must not see the held player: {watcher_adds:?}"
    );
}

/// The entity ids in the Add Entity packets among some packets.
fn added_of(packets: &[(i32, Vec<u8>)]) -> Vec<i32> {
    packets
        .iter()
        .filter(|(i, _)| *i == id::ADD_ENTITY)
        .map(|(_, payload)| {
            horizon_protocol::buf::Reader::new(payload)
                .varint()
                .unwrap()
        })
        .collect()
}

/// A held player's acknowledgements are handled (they keep the chunks
/// coming), and nothing else it sends reaches the world.
#[test]
fn a_held_player_is_heard_only_when_it_acknowledges() {
    use horizon_protocol::packets::play::{ChunkBatchReceived, MovePlayerPos};
    let mut hub = hub();
    let (newcomer, _mine) = guest(2, 2, "Newcomer");
    hub.guests.push(newcomer);
    table(&hub)
        .expect(2, Duration::from_secs(10), Instant::now())
        .unwrap();
    login_starts(&mut hub, 2);
    place(&mut hub, 2);
    let before = hub.guests.update(0, |g| {
        g.unacknowledged = 3;
        let before = g.position;
        g.inbox
            .push_back(horizon_client::lan::guest::InboxItem::uncredited(
                Serverbound::MovePlayerPos(MovePlayerPos {
                    x: before[0] + 40.0,
                    y: before[1],
                    z: before[2],
                    flags: 1,
                }),
            ));
        g.inbox
            .push_back(horizon_client::lan::guest::InboxItem::uncredited(
                Serverbound::ChunkBatchReceived(ChunkBatchReceived {
                    chunks_per_tick: 12.0,
                }),
            ));
        before
    });
    let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    let border = crate::worldborder::WorldBorder::default();
    let mut next = 100;
    let mut ctx = tick_context(&mut world, &border, &mut next);
    hub.drain_packets(&mut ctx);
    let g = &hub.guests[0];
    assert_eq!(g.position, before, "a held player does not move");
    assert_eq!(g.unacknowledged, 2, "its acknowledgement was handled");
    assert_eq!(g.chunks_per_tick, 12.0);
}

const UUID: &str = "123e4567-e89b-12d3-a456-426614174000";
const UUID_N: u128 = 0x123e4567_e89b_12d3_a456_426614174000;

#[test]
fn a_unique_id_is_read_with_or_without_dashes_and_nothing_else() {
    assert_eq!(super::parse_uuid(UUID), Some(UUID_N));
    assert_eq!(
        super::parse_uuid("123e4567e89b12d3a456426614174000"),
        Some(UUID_N)
    );
    assert_eq!(
        super::parse_uuid("123E4567-E89B-12D3-A456-426614174000"),
        Some(UUID_N)
    );
    assert_eq!(
        super::parse_uuid("123e4567-e89b-12d3-a456-42661417400"),
        None
    );
    assert_eq!(
        super::parse_uuid("123e4567-e89b-12d3-a456-42661417400g"),
        None
    );
    assert_eq!(super::parse_uuid(""), None);
}

/// `transfer-status` counts each kind of player once, takes the places from the player limit's
/// own count, and says the server is full once every place is taken.
#[test]
fn transfer_status_counts_the_players_and_the_places() {
    let mut hub = hub();
    let now = Instant::now();
    assert_eq!(
        super::status_request(&hub, now),
        serde_json::json!({"ok": true, "players": 0, "held": 0, "expected": 0, "frozen": 0,
            "online": 0, "max_players": 4, "full": false, "stopping": false})
    );
    let (mut placed, _a) = guest(1, 1, "Placed");
    placed.placed = true;
    let (mut frozen, _b) = guest(2, 2, "Frozen");
    frozen.placed = true;
    frozen.handover = Some(super::Handover {
        id: 7,
        since: 0,
        record: serde_json::Value::Null,
    });
    let (mut held, _c) = guest(3, 3, "Held");
    held.held = true;
    // Moved to another server, and on its way out.
    let (mut gone, _d) = guest(4, 4, "Gone");
    gone.placed = true;
    gone.released = true;
    hub.guests.extend([placed, frozen, held, gone]);
    table(&hub).expect(5, Duration::from_secs(10), now).unwrap();
    // A login takes its place on the network thread (`try_admit`): three logins here.
    let address = "127.0.0.1:25565".parse().unwrap();
    for uuid in 1..=3 {
        assert!(hub.lan.shared.try_admit(address, uuid, "p").is_none());
    }
    assert_eq!(
        super::status_request(&hub, now),
        serde_json::json!({"ok": true, "players": 2, "held": 1, "expected": 1, "frozen": 1,
            "online": 3, "max_players": 4, "full": false, "stopping": false})
    );
    assert!(hub.lan.shared.try_admit(address, 6, "p").is_none());
    let status = super::status_request(&hub, now);
    assert_eq!(status["online"], 4);
    assert_eq!(status["full"], true);
    // An expectation past its time is not counted, though nothing swept it yet.
    let later = super::status_request(&hub, now + Duration::from_secs(11));
    assert_eq!(later["expected"], 0);
    assert_eq!(table(&hub).len(), 1);
}

/// With `[transfer]` off it is refused like every request of a proxy, and its answer never
/// names a player.
#[test]
fn transfer_status_names_no_player_and_is_off_with_transfers() {
    let mut hub = hub();
    let (mut alex, _rx) = guest(1, UUID_N, "Alex");
    alex.placed = true;
    hub.guests.push(alex);
    let text = super::status_request(&hub, Instant::now()).to_string();
    let uuid = horizon_protocol::crypto::uuid_string(UUID_N);
    assert!(!text.contains("Alex") && !text.contains(&uuid), "{text}");
    hub.transfers = None;
    assert_eq!(
        super::status_request(&hub, Instant::now()),
        serde_json::json!({ "error": super::OFF })
    );
}

#[test]
fn player_expect_records_the_player_and_says_for_how_long() {
    let mut hub = hub();
    let now = Instant::now();
    let reply = super::expect_request(&mut hub, UUID, now);
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["renewed"], false);
    assert_eq!(reply["ttl_seconds"], 10);
    // Asking again renews, with the time asked.
    let reply = super::expect_request(&mut hub, &format!("{UUID} 30"), now);
    assert_eq!(
        (reply["renewed"].as_bool(), reply["ttl_seconds"].as_u64()),
        (Some(true), Some(30))
    );
    // A time past the maximum is cut, and the reply says what it became.
    let reply = super::expect_request(&mut hub, &format!("{UUID} 3600"), now);
    assert_eq!(reply["ttl_seconds"], 60);
    assert_eq!(table(&hub).len(), 1);
    assert!(table(&hub).take(UUID_N, now));
    // The default time is the server's own.
    hub.transfers = Some(super::Transfers::new(super::Settings {
        expect: Duration::from_secs(4),
        ..super::Settings::default()
    }));
    let reply = super::expect_request(&mut hub, UUID, now);
    assert_eq!(reply["ttl_seconds"], 4);
}

#[test]
fn player_expect_refuses_what_it_cannot_do_and_changes_nothing() {
    let mut hub = hub();
    let now = Instant::now();
    for args in [
        "",
        "not-a-uuid",
        &format!("{UUID} 0"),
        &format!("{UUID} soon"),
        &format!("{UUID} 5 6"),
    ] {
        let reply = super::expect_request(&mut hub, args, now);
        assert!(reply["error"].is_string(), "{args:?} gave {reply}");
    }
    // A player who is on the server already cannot be expected.
    let (online, _rx) = guest(1, UUID_N, "Online");
    hub.guests.push(online);
    let reply = super::expect_request(&mut hub, UUID, now);
    assert!(
        reply["error"]
            .as_str()
            .unwrap()
            .contains("already connected"),
        "{reply}"
    );
    assert!(table(&hub).is_empty());
}

#[test]
fn player_expect_refuses_when_the_table_is_full() {
    let mut hub = hub();
    // Places for every expectation: it is the table that is full, not the server.
    hub.lan.shared.set_max_players(1000);
    let now = Instant::now();
    for n in 0..super::Settings::default().max_expected as u128 {
        let reply = super::expect_request(&mut hub, &format!("{:032x}", 1000 + n), now);
        assert_eq!(reply["ok"], true);
    }
    let reply = super::expect_request(&mut hub, UUID, now);
    assert!(
        reply["error"].as_str().unwrap().contains("too many"),
        "{reply}"
    );
}

/// Each expectation holds a place: once the logins and the other expected players take every
/// place, a new expectation is refused as a login would be, though not for an op who bypasses
/// the limit. A renewal holds no second place, and one past its time frees its place.
#[test]
fn player_expect_refuses_a_full_server_and_the_expected_hold_their_places() {
    const OP: u128 = 0xF;
    let mut hub = hub_with(NetConfig {
        announce: false,
        bypasses_limit: Some(std::sync::Arc::new(|uuid| uuid == OP)),
        ..NetConfig::loopback(0, "ArrivalsTest".into(), 2)
    });
    let now = Instant::now();
    let expect = |hub: &mut Hub, uuid: u128, at: Instant| {
        super::expect_request(hub, &format!("{uuid:032x}"), at)
    };
    let address = "127.0.0.1:25565".parse().unwrap();
    assert!(hub.lan.shared.try_admit(address, 1, "p").is_none());
    assert_eq!(expect(&mut hub, 2, now)["ok"], true);
    assert_eq!(expect(&mut hub, 2, now)["renewed"], true);
    let full = serde_json::json!({ "error": super::FULL });
    assert_eq!(expect(&mut hub, 3, now), full);
    assert_eq!(expect(&mut hub, OP, now)["ok"], true);
    assert_eq!(table(&hub).len(), 2);
    // Player 2's expectation ran out: its place is free again.
    let later = now + Duration::from_secs(11);
    assert_eq!(expect(&mut hub, 3, later)["ok"], true);
    assert_eq!(expect(&mut hub, 4, later), full);
    // A login gives a place back when it ends (`Shared::release`).
    hub.lan.shared.release(1);
    assert_eq!(expect(&mut hub, 4, later)["ok"], true);
}

/// Once the server has begun to stop, no player is expected, imported or placed any more, and
/// `transfer-status` says so; a player here can still be exported and released, which is its
/// way out, and a held one dropped.
#[test]
fn a_server_that_is_stopping_takes_no_one_in_but_lets_its_players_go() {
    let stopping = serde_json::json!({ "error": super::STOPPING });
    let stop = |hub: &mut Hub| hub.transfers.as_mut().unwrap().stopping = true;
    let mut hub = hub();
    let now = Instant::now();
    stop(&mut hub);
    assert_eq!(super::expect_request(&mut hub, UUID, now), stopping);
    assert!(table(&hub).is_empty());
    assert_eq!(super::status_request(&hub, now)["stopping"], true);
    // A player here is exported and released as before.
    let (mut mover, _rx) = guest(1, UUID_N, "Mover");
    mover.placed = true;
    hub.guests.push(mover);
    assert!(super::export_record(&mut hub, 0, true, Default::default()).is_ok());
    let (mut hub, _seen, _mine, h) = frozen_with_a_watcher();
    stop(&mut hub);
    let reply = super::release_request(&mut hub, &format!("{UUID} {h} moved"));
    assert_eq!(reply["released"], "moved");
    // The record of a held player cannot be imported...
    let (record, mut hub, _seen, _mine) = held_in_a_second_hub();
    stop(&mut hub);
    let error =
        import_player(&mut hub, UUID_N, &serde_json::json!({ "record": record })).unwrap_err();
    assert_eq!(error, super::STOPPING);
    assert!(hub.guests[1].held && !hub.guests[1].imported);
    // ... nor one already imported confirmed, but it can be dropped.
    let (mut hub, seen, _mine) = import_without_placing(serde_json::json!({}));
    stop(&mut hub);
    assert_eq!(confirm(&mut hub, UUID), stopping);
    assert!(hub.guests[1].held && !hub.guests[1].placed);
    assert_eq!(super::drop_request(&mut hub, UUID)["held"], true);
    assert_eq!(ids(&seen), Vec::<i32>::new());
}

/// During a stop's wait a player is exported, and frozen while a hand-over can still finish in
/// time; later only an export already frozen is answered.
#[test]
fn a_stop_lets_a_hand_over_start_only_while_it_can_finish() {
    let (mut hub, _seen, _mine, _h) = frozen_with_a_watcher();
    let now = Instant::now();
    let transfers = hub.transfers.as_mut().unwrap();
    transfers.stop_wait =
        super::StopWait::start(&transfers.settings, now, Duration::from_millis(50));
    assert_eq!(super::placed_and_frozen(&hub), (2, 1));
    assert_eq!(
        super::check_freeze(&hub, 0, now + Duration::from_secs(10)),
        Ok(())
    );
    let late = now + Duration::from_secs(11);
    assert!(super::check_freeze(&hub, 0, late).is_err());
    assert_eq!(super::check_freeze(&hub, 1, late), Ok(()), "already frozen");
}

/// After the commit, a retry finds the player placed from that hand-over whatever came since:
/// a stop that began meanwhile does not turn the retry into a refusal.
#[test]
fn a_retry_after_the_commit_is_answered_on_a_server_that_is_stopping() {
    let (mut hub, _seen, _mine) = import_without_placing(serde_json::json!({}));
    let id = hub.guests[1].arrival_handover.unwrap();
    let args = format!("{UUID} {}", super::handover_text(id));
    assert_eq!(confirm(&mut hub, &args)["placed"], true);
    hub.transfers.as_mut().unwrap().stopping = true;
    assert_eq!(super::confirm_args(&hub, &args), Ok((UUID_N, id)));
}

/// Dropping a held player disconnects it and says nothing to the world.
#[test]
fn player_drop_removes_a_held_player_without_a_word_to_anyone() {
    let mut hub = hub();
    let (mut watcher, seen) = guest(1, 1, "Watcher");
    watcher.placed = true;
    hub.guests.push(watcher);
    // The proxy announces the player first; then the player logs in.
    assert_eq!(
        super::expect_request(&mut hub, UUID, Instant::now())["ok"],
        true
    );
    let (newcomer, mine) = guest(2, UUID_N, "Newcomer");
    hub.guests.push(newcomer);
    login_starts(&mut hub, UUID_N);
    place(&mut hub, 2);
    let _ = (ids(&seen), ids(&mine));
    let reply = super::drop_request(&mut hub, UUID);
    assert_eq!(
        (reply["held"].as_bool(), reply["expected"].as_bool()),
        (Some(true), Some(false))
    );
    assert!(matches!(mine.try_recv(), Ok(Out::Disconnect(_))));
    // The connection closes and the hub forgets the guest.
    let gone = hub.remove_guest(1, "dropped");
    assert!(gone.held && !gone.placed);
    assert_eq!(
        ids(&seen),
        Vec::<i32>::new(),
        "the watcher must hear nothing"
    );
}

#[test]
fn player_drop_forgets_an_expectation_and_refuses_a_stranger() {
    let mut hub = hub();
    super::expect_request(&mut hub, UUID, Instant::now());
    let reply = super::drop_request(&mut hub, UUID);
    assert_eq!(
        (reply["held"].as_bool(), reply["expected"].as_bool()),
        (Some(false), Some(true))
    );
    assert!(table(&hub).is_empty());
    let reply = super::drop_request(&mut hub, UUID);
    assert!(reply["error"].is_string(), "{reply}");
    assert!(super::drop_request(&mut hub, "nonsense")["error"].is_string());
}

/// A placed player cannot be dropped this way: only a held one.
#[test]
fn player_drop_leaves_a_placed_player_alone() {
    let mut hub = hub();
    let (mut here, rx) = guest(1, UUID_N, "Here");
    here.placed = true;
    hub.guests.push(here);
    let reply = super::drop_request(&mut hub, UUID);
    assert!(reply["error"].is_string(), "{reply}");
    assert!(
        rx.try_recv().is_err(),
        "a placed player must not be disconnected"
    );
}

/// The keys a vanilla server writes in every player's file, read with `javap` from the
/// 26.3 server jar: `Player.addAdditionalSaveData` (Inventory, SelectedItemSlot,
/// EnderItems, XpLevel, XpP, XpTotal, XpSeed, abilities), `FoodData` (foodLevel,
/// foodSaturationLevel, foodExhaustionLevel, foodTickTimer), `ServerPlayer` (Dimension),
/// `Entity.saveWithoutId` (Pos, Motion, Rotation, OnGround, Air, Fire) and
/// `LivingEntity` (Health, AbsorptionAmount).
const VANILLA_PLAYER_KEYS: [&str; 21] = [
    "Inventory",
    "SelectedItemSlot",
    "EnderItems",
    "XpLevel",
    "XpP",
    "XpTotal",
    "XpSeed",
    "abilities",
    "foodLevel",
    "foodSaturationLevel",
    "foodExhaustionLevel",
    "foodTickTimer",
    "Dimension",
    "Pos",
    "Motion",
    "Rotation",
    "OnGround",
    "Air",
    "Fire",
    "Health",
    "AbsorptionAmount",
];

/// A guest standing at a known place with known values.
fn exported_guest() -> (Hub, usize) {
    let mut hub = hub();
    let (mut g, _rx) = guest(5, UUID_N, "Alex");
    g.placed = true;
    g.position = [10.5, 70.0, -3.25];
    g.yaw = 90.0;
    g.pitch = 15.0;
    g.health = 14.0;
    g.food = 12;
    g.xp_level = 7;
    g.game_mode = 1;
    g.abilities.update_for_mode(g.game_mode);
    g.selected = 3;
    g.inventory[0] = Some(ItemStack::new("minecraft:stone", 5));
    hub.guests.push(g);
    (hub, 0)
}

/// Decodes the compound of a record back into its tag.
fn compound_of(record: &serde_json::Value) -> horizon_core::nbt::Tag {
    use horizon_core::nbt::{Limits, read_named};
    let bytes = crate::skins::base64_decode(record["player"].as_str().unwrap()).unwrap();
    read_named(&bytes, Limits::saved()).unwrap().0.tag
}

#[test]
fn a_player_who_cannot_be_exported_is_refused_with_the_reason() {
    let mut hub = hub();
    let expect = |hub: &Hub| super::check_exportable(hub, UUID_N);
    assert_eq!(
        expect(&hub),
        Err("that player is not connected to this server")
    );
    let (g, _rx) = guest(5, UUID_N, "Alex");
    hub.guests.push(g);
    assert_eq!(expect(&hub), Err("that player has not finished joining"));
    {
        let value = true;
        hub.guests.update(0, |g| g.placed = value);
    }
    assert_eq!(expect(&hub), Ok(0));
    {
        let value = Some(77);
        hub.guests.update(0, |g| g.vehicle = value);
    }
    assert_eq!(expect(&hub), Err("that player is riding"));
    {
        let value = None;
        hub.guests.update(0, |g| g.vehicle = value);
    }
    {
        let value = true;
        hub.guests.update(0, |g| g.sleeping = value);
    }
    assert_eq!(expect(&hub), Err("that player is asleep"));
    {
        let value = false;
        hub.guests.update(0, |g| g.sleeping = value);
    }
    {
        let value = true;
        hub.guests.update(0, |g| g.dead = value);
    }
    assert_eq!(expect(&hub), Err("that player is dead"));
    {
        let value = false;
        hub.guests.update(0, |g| g.dead = value);
    }
    {
        let value = false;
        hub.guests.update(0, |g| g.placed = value);
    }
    {
        let value = true;
        hub.guests.update(0, |g| g.held = value);
    }
    assert_eq!(
        expect(&hub),
        Err("that player is held: it has not been handed over yet")
    );
}

#[test]
fn the_record_carries_what_a_proxy_reads_and_the_vanilla_player_compound() {
    use crate::save::{float, number};
    let (mut hub, i) = exported_guest();
    let records = super::Records {
        advancements: serde_json::json!({"done": []}),
        stats: serde_json::json!({"stats": {"minecraft:custom": {"minecraft:jump": 3}}}),
    };
    let record = super::export_record(&mut hub, i, false, records).unwrap();
    assert!(
        hub.guests[i].transfer_unresolved.is_empty(),
        "a plain export is no hand-over"
    );
    assert_eq!(record["version"], 1);
    assert_eq!(record["data_version"], horizon_world::DATA_VERSION);
    assert_eq!(record["uuid"], UUID);
    assert_eq!(record["name"], "Alex");
    assert_eq!(record["dimension"], "minecraft:overworld");
    assert_eq!(record["position"], serde_json::json!([10.5, 70.0, -3.25]));
    assert_eq!(record["rotation"], serde_json::json!([90.0, 15.0]));
    assert_eq!(record["game_mode"], 1);
    assert_eq!(record["advancements"], serde_json::json!({"done": []}));
    assert_eq!(
        record["stats"]["stats"]["minecraft:custom"]["minecraft:jump"],
        3
    );
    // A read, not a hand-over: no id, and the player goes on.
    assert_eq!(record["handover"], serde_json::Value::Null);
    assert_eq!(hub.guests[i].handover, None, "no freeze was asked for");

    let tag = compound_of(&record);
    for key in VANILLA_PLAYER_KEYS {
        assert!(tag.get(key).is_some(), "the compound has no {key}");
    }
    assert_eq!(number(tag.get("XpLevel")), Some(7));
    assert_eq!(number(tag.get("foodLevel")), Some(12));
    assert_eq!(number(tag.get("SelectedItemSlot")), Some(3));
    assert_eq!(float(tag.get("Health")), Some(14.0));
    let horizon_core::nbt::Tag::String(dimension) = tag.get("Dimension").unwrap() else {
        panic!("Dimension is not a string");
    };
    assert_eq!(dimension.to_string_lossy(), "minecraft:overworld");
    // The stone in the first slot, as vanilla writes a stack: Slot, id, count.
    let horizon_core::nbt::Tag::List(items) = tag.get("Inventory").unwrap() else {
        panic!("Inventory is not a list");
    };
    let first = &items[0];
    assert_eq!(number(first.get("Slot")), Some(0));
    assert_eq!(number(first.get("count")), Some(5));
}

/// A frozen player's inputs are not acted on, its acknowledgements are, and a freeze
/// nobody finishes is let go.
#[test]
fn a_frozen_player_is_inert_until_it_is_let_go() {
    use horizon_protocol::packets::play::{ChunkBatchReceived, MovePlayerPos};
    let (mut hub, i) = exported_guest();
    let record = super::export_record(&mut hub, i, true, Default::default()).unwrap();
    let handover = hub.guests[i].handover.clone().unwrap();
    assert_eq!(handover.since, hub.ticks);
    assert_eq!(hub.guests[i].transfer_unresolved, [handover.id]);
    assert_eq!(
        record["handover"].as_str(),
        Some(super::handover_text(handover.id).as_str())
    );
    let before = hub.guests[i].position;
    hub.guests.update(i, |g| {
        g.unacknowledged = 2;
        g.inbox
            .push_back(horizon_client::lan::guest::InboxItem::uncredited(
                Serverbound::MovePlayerPos(MovePlayerPos {
                    x: before[0] + 30.0,
                    y: before[1],
                    z: before[2],
                    flags: 1,
                }),
            ));
        g.inbox
            .push_back(horizon_client::lan::guest::InboxItem::uncredited(
                Serverbound::ChunkBatchReceived(ChunkBatchReceived {
                    chunks_per_tick: 9.0,
                }),
            ));
    });
    let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    let border = crate::worldborder::WorldBorder::default();
    let mut next = 100;
    let mut ctx = tick_context(&mut world, &border, &mut next);
    hub.drain_packets(&mut ctx);
    assert_eq!(
        hub.guests[i].position, before,
        "a frozen player does not move"
    );
    assert_eq!(
        hub.guests[i].unacknowledged, 1,
        "its acknowledgement was handled"
    );
    // Nobody finishes the hand-over: thirty seconds of ticks later it is let go.
    let max = super::Settings::default().max_freeze_ticks;
    hub.ticks = handover.since + max - 2;
    assert!(!hub.poll(&mut ctx).iter().any(|e| is_warn(e, "frozen")));
    assert!(hub.guests[i].handover.is_some());
    assert!(hub.poll(&mut ctx).iter().any(|e| is_warn(e, "frozen")));
    assert_eq!(hub.guests[i].handover, None, "the hand-over is over");
    assert!(
        !hub.guests[i].transfer_unresolved.is_empty(),
        "a freeze running out does not say who owns the player"
    );
}

#[test]
fn the_freeze_lasts_the_settings_ticks() {
    assert_eq!(super::Settings::default().max_freeze_ticks, 600);
    assert!(!super::frozen_too_long(10, 10 + 599, 600));
    assert!(super::frozen_too_long(10, 10 + 600, 600));
    assert!(!super::frozen_too_long(500, 100, 600));
    assert!(super::frozen_too_long(10, 50, 40));
}

/// A proxy that lost the reply asks again: the same hand-over, the same
/// bytes, and the freeze is not restarted, however the player changed since.
#[test]
fn a_repeated_export_answers_with_the_first_record() {
    let (mut hub, i) = exported_guest();
    let first = super::export_record(&mut hub, i, true, Default::default()).unwrap();
    let since = hub.guests[i].handover.as_ref().unwrap().since;
    hub.ticks += 50;
    {
        let value = 3.0;
        hub.guests.update(i, |g| g.health = value);
    }
    hub.guests.update(i, |g| g.position[0] += 4.0);
    for freeze in [true, false] {
        let again = super::export_record(&mut hub, i, freeze, Default::default()).unwrap();
        assert_eq!(
            serde_json::to_string(&again).unwrap(),
            serde_json::to_string(&first).unwrap()
        );
    }
    assert_eq!(hub.guests[i].handover.as_ref().unwrap().since, since);
    // The reply says how long the freeze still lasts: 50 ticks have gone.
    let reply = super::export_reply(&hub, i, first.clone());
    assert_eq!(reply["freeze_ticks_left"], 550);
    assert_eq!(reply["record"], first);
    // Once it is over, a new freeze is a new hand-over.
    hub.guests.update(i, |g| g.handover = None);
    let next = super::export_record(&mut hub, i, true, Default::default()).unwrap();
    assert_ne!(next["handover"], first["handover"]);
    assert_eq!(next["position"][0], 14.5);
}

/// A player frozen in the rising part of a jump is not kicked for flying:
/// its moves are dropped, so the last one's floating is stale.
#[test]
fn a_frozen_player_is_not_kicked_for_floating() {
    let (mut hub, i) = exported_guest();
    super::export_record(&mut hub, i, true, Default::default()).unwrap();
    {
        let value = true;
        hub.guests.update(i, |g| g.client_is_floating = value);
    }
    let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    let border = crate::worldborder::WorldBorder::default();
    let mut next = 100;
    let mut ctx = tick_context(&mut world, &border, &mut next);
    for _ in 0..200 {
        hub.drain_packets(&mut ctx);
    }
    assert_eq!(hub.guests[i].above_ground_ticks, 0);
    assert!(hub.guests[i].left_reason.is_empty(), "not kicked");
}

/// A frozen player's chat acknowledgements are still taken, in order with
/// its chat message's last-seen update, and the message is dropped without
/// a kick.
#[test]
fn a_frozen_player_keeps_acknowledging_chat() {
    use horizon_protocol::packets::play::{Chat, ChatAck, LastSeenUpdate};
    let (mut hub, i) = exported_guest();
    super::export_record(&mut hub, i, true, Default::default()).unwrap();
    hub.guests.update(i, |g| {
        // One message sent to the player: the window's 21st entry. The ack that
        // comes first drops the oldest, so the message is at index 19 when the
        // chat names it; taken the other way round, index 19 is still empty and
        // the chat fails validation (a kick).
        g.last_seen
            .add_pending(&[7; horizon_protocol::secure_chat::SIGNATURE_BYTES]);
        g.inbox
            .push_back(horizon_client::lan::guest::InboxItem::uncredited(
                Serverbound::ChatAck(ChatAck { offset: 1 }),
            ));
        g.inbox
            .push_back(horizon_client::lan::guest::InboxItem::uncredited(
                Serverbound::Chat(Chat {
                    message: "hello".into(),
                    timestamp: 0,
                    salt: 0,
                    signature: None,
                    last_seen: LastSeenUpdate {
                        offset: 0,
                        acknowledged: [0, 0, 0b1000],
                        checksum: 0,
                    },
                }),
            ));
    });
    hub.keep_acknowledgements(i, &mut Vec::new());
    // Both were handled here, in the order they came; nothing is left for the inbox.
    assert!(hub.guests[i].inbox.is_empty());
    assert!(hub.guests[i].left_reason.is_empty(), "not kicked");
    assert_eq!(hub.guests[i].last_seen.tracked_count(), 20);
}

// ---- player-release ------------------------------------------------------

/// A watcher and a placed player frozen for a hand-over, and the hand-over's id.
fn frozen_with_a_watcher() -> (Hub, Receiver<Out>, Receiver<Out>, String) {
    let mut hub = hub();
    let (mut watcher, seen) = guest(1, 1, "Watcher");
    watcher.placed = true;
    hub.guests.push(watcher);
    let (mut mover, mine) = guest(2, UUID_N, "Mover");
    mover.placed = true;
    hub.guests.push(mover);
    hub.publish_roster();
    hub.sync_tab_lists();
    hub.ticks = 50;
    let record = super::export_record(&mut hub, 1, true, Default::default()).unwrap();
    let handover = record["handover"].as_str().unwrap().to_owned();
    let _ = (ids(&seen), ids(&mine));
    (hub, seen, mine, handover)
}

fn poll(hub: &mut Hub) -> Vec<crate::lan::hub::HostEvent> {
    let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    let border = crate::worldborder::WorldBorder::default();
    let mut next = 100;
    let mut ctx = tick_context(&mut world, &border, &mut next);
    hub.poll(&mut ctx)
}

fn left_events(hub: &mut Hub) -> Vec<Guest> {
    poll(hub)
        .into_iter()
        .filter_map(|e| match e {
            crate::lan::hub::HostEvent::Left(g) => Some(*g),
            _ => None,
        })
        .collect()
}

/// Moved to another server: the others see it go, but nothing is said and nothing saved.
#[test]
fn a_moved_player_leaves_the_world_without_the_leave_line_and_is_not_saved() {
    let (mut hub, seen, mine, h) = frozen_with_a_watcher();
    let reply = super::release_request(&mut hub, &format!("{UUID} {h} moved"));
    assert_eq!(
        reply,
        serde_json::json!({"ok": true, "released": "moved", "announced": false})
    );
    assert_eq!(hub.guests.len(), 1, "the mover is out of the hub");
    let told = ids(&seen);
    assert!(told.contains(&id::PLAYER_INFO_REMOVE), "{told:?}");
    assert!(told.contains(&id::REMOVE_ENTITIES), "{told:?}");
    assert!(!told.contains(&id::SYSTEM_CHAT), "no leave line: {told:?}");
    assert!(matches!(mine.try_recv(), Ok(Out::Disconnect(_))));
    // The game is told it left, released: it saves no file and no record.
    let left = left_events(&mut hub);
    assert_eq!(left.len(), 1);
    assert!(left[0].released && left[0].placed && left[0].handover.is_none());
    assert_eq!(left[0].left_reason, "moved to another server");
}

#[test]
fn a_moved_player_can_be_announced_as_leaving() {
    let (mut hub, seen, _mine, h) = frozen_with_a_watcher();
    let reply = super::release_request(&mut hub, &format!("{UUID} {h} moved announce"));
    assert_eq!(reply["announced"], true);
    assert!(ids(&seen).contains(&id::SYSTEM_CHAT));
}

#[test]
fn an_aborted_hand_over_lets_the_player_go_on_as_it_was() {
    let (mut hub, seen, mine, h) = frozen_with_a_watcher();
    // An earlier hand-over whose freeze ran out unsettled stays unsettled.
    hub.guests.update(1, |g| g.transfer_unresolved.insert(0, 7));
    let reply = super::release_request(&mut hub, &format!("{UUID} {h} abort"));
    assert_eq!(reply, serde_json::json!({"ok": true, "released": "abort"}));
    assert_eq!(
        hub.guests[1].transfer_unresolved,
        [7],
        "the abort settles its own only"
    );
    assert_eq!(hub.guests.len(), 2);
    assert!(hub.guests[1].handover.is_none() && hub.guests[1].placed);
    assert_eq!(ids(&seen), Vec::<i32>::new());
    assert_eq!(ids(&mine), Vec::<i32>::new());
    assert!(left_events(&mut hub).is_empty());
    // The hand-over is over: a late `moved` for it is refused.
    let reply = super::release_request(&mut hub, &format!("{UUID} {h} moved"));
    assert!(reply["error"].is_string(), "{reply}");
    assert_eq!(hub.guests.len(), 2);
}

/// A release names the hand-over: one for another (an older one, or one the proxy
/// mixed up) changes nothing.
#[test]
fn a_release_for_another_hand_over_is_refused_and_changes_nothing() {
    let (mut hub, seen, _mine, h) = frozen_with_a_watcher();
    let rest: String = h.chars().skip(1).collect();
    let other = format!("{}{rest}", if h.starts_with('0') { '1' } else { '0' });
    for how in ["moved", "abort"] {
        let reply = super::release_request(&mut hub, &format!("{UUID} {other} {how}"));
        assert!(
            reply["error"]
                .as_str()
                .unwrap()
                .contains("not the player's current hand-over"),
            "{reply}"
        );
    }
    assert_eq!(hub.guests.len(), 2);
    assert!(hub.guests[1].handover.is_some(), "still frozen");
    assert_eq!(ids(&seen), Vec::<i32>::new());
}

#[test]
fn a_release_is_refused_for_a_player_who_is_not_frozen_and_changes_nothing() {
    let (mut hub, seen, _mine, h) = frozen_with_a_watcher();
    {
        let value = None;
        hub.guests.update(1, |g| g.handover = value);
    }
    for how in ["moved", "abort"] {
        let reply = super::release_request(&mut hub, &format!("{UUID} {h} {how}"));
        assert!(
            reply["error"]
                .as_str()
                .unwrap()
                .contains("not in a hand-over"),
            "{reply}"
        );
    }
    // Not connected at all.
    let reply = super::release_request(
        &mut hub,
        &format!("00000000000000000000000000000001 {h} moved"),
    );
    assert!(reply["error"].is_string());
    assert_eq!(hub.guests.len(), 2);
    assert_eq!(ids(&seen), Vec::<i32>::new());
}

#[test]
fn a_release_must_say_which_hand_over_how_and_nothing_more() {
    let (mut hub, _seen, _mine, h) = frozen_with_a_watcher();
    for args in [
        String::new(),
        "nonsense moved".to_owned(),
        UUID.to_owned(),
        format!("{UUID} moved"),
        format!("{UUID} {h}"),
        format!("{UUID} not-an-id moved"),
        format!("{UUID} {h} later"),
        format!("{UUID} {h} moved quietly"),
        format!("{UUID} {h} abort announce"),
        format!("{UUID} {h} moved announce now"),
    ] {
        let reply = super::release_request(&mut hub, &args);
        assert!(reply["error"].is_string(), "{args:?} gave {reply}");
    }
    assert!(
        hub.guests[1].handover.is_some(),
        "no refusal touched the player"
    );
}

/// Once the freeze ran out the player played on, and the record the other server has is
/// older than it: a late `moved` is refused, and the proxy fails the hand-over.
#[test]
fn a_release_that_comes_after_the_freeze_ran_out_is_refused() {
    let (mut hub, seen, mine, h) = frozen_with_a_watcher();
    let since = hub.guests[1].handover.as_ref().unwrap().since;
    hub.ticks = since + super::Settings::default().max_freeze_ticks;
    assert!(poll(&mut hub).iter().any(|e| is_warn(e, "frozen")));
    assert!(hub.guests[1].handover.is_none());
    let reply = super::release_request(&mut hub, &format!("{UUID} {h} moved"));
    assert!(
        reply["error"].as_str().unwrap().contains("freeze ran out"),
        "{reply}"
    );
    assert_eq!(hub.guests.len(), 2, "the player stays");
    assert!(!ids(&seen).contains(&id::PLAYER_INFO_REMOVE));
    assert!(!matches!(mine.try_recv(), Ok(Out::Disconnect(_))));
}

/// A frozen player takes no damage, but the void and `/kill` still kill it: its record is
/// then not what is left, so `moved` is refused and the next tick ends the hand-over.
#[test]
fn a_player_who_died_while_frozen_cannot_be_released_as_moved() {
    let (mut hub, _seen, _mine, h) = frozen_with_a_watcher();
    {
        let value = true;
        hub.guests.update(1, |g| g.dead = value);
    }
    let reply = super::release_request(&mut hub, &format!("{UUID} {h} moved"));
    assert!(reply["error"].as_str().unwrap().contains("died"), "{reply}");
    assert_eq!(hub.guests.len(), 2);
    assert!(
        poll(&mut hub)
            .iter()
            .any(|e| is_warn(e, "died while frozen"))
    );
    assert!(hub.guests[1].handover.is_none());
}

// ---- the world is loaded for a held player; how a held player's connection ended --

// ---- the world loaded around a held player; how its connection ended ----

#[test]
fn the_world_is_loaded_around_the_players_placed_and_the_held_ones_only() {
    let mut hub = hub();
    let overworld = |mut g: Guest, at: [f64; 3]| {
        g.position = at;
        g
    };
    // Placed in the level in place.
    let (mut placed, _a) = guest(1, 1, "Placed");
    placed.placed = true;
    hub.guests.push(overworld(placed, [8.0, 64.0, 8.0]));
    // Held: sent the level too, so the level must be loaded around it.
    let (mut held, _b) = guest(2, 2, "Held");
    held.held = true;
    hub.guests.push(overworld(held, [100.5, 64.0, -3.0]));
    // Neither (still logging in): nothing to load for it.
    let (idle, _c) = guest(3, 3, "Idle");
    hub.guests.push(overworld(idle, [500.0, 64.0, 500.0]));
    // Placed in another level.
    let (mut elsewhere, _d) = guest(4, 4, "Elsewhere");
    elsewhere.placed = true;
    elsewhere.dimension = "minecraft:the_nether".into();
    hub.guests.push(overworld(elsewhere, [900.0, 64.0, 900.0]));
    assert_eq!(
        hub.loading_chunks(|_| true).collect::<Vec<_>>(),
        vec![(0, 0), (6, -1)]
    );
    // The caller can leave a player out (a spectator that may not load chunks).
    assert_eq!(
        hub.loading_chunks(|g| g.name != "Held").collect::<Vec<_>>(),
        vec![(0, 0)]
    );
}

#[test]
fn a_dropped_held_player_keeps_how_its_connection_really_ended() {
    let mut hub = hub();
    let (mut held, _rx) = guest(2, UUID_N, "Held");
    held.held = true;
    hub.guests.push(held);
    assert!(super::drop_request(&mut hub, UUID)["ok"] == true);
    let gone = hub.remove_guest(0, "Invalid packet 0: unexpected end of data");
    assert_eq!(
        gone.left_reason,
        "dropped before its hand-over (the connection ended: Invalid packet 0: unexpected end of data)"
    );
}

#[test]
fn a_held_player_whose_connection_ends_by_itself_logs_the_real_reason() {
    let mut hub = hub();
    let (mut held, _rx) = guest(2, UUID_N, "Held");
    held.held = true;
    hub.guests.push(held);
    let gone = hub.remove_guest(0, "Invalid packet 0: unexpected end of data");
    assert_eq!(gone.left_reason, "Invalid packet 0: unexpected end of data");
}

/// The control: a placed player keeps the reason it was kicked with, as vanilla logs it.
#[test]
fn a_placed_player_keeps_the_reason_it_was_kicked_with() {
    let mut hub = hub();
    let (mut placed, _rx) = guest(2, UUID_N, "Placed");
    placed.placed = true;
    placed.left_reason = "Timed out".into();
    hub.guests.push(placed);
    let gone = hub.remove_guest(0, "Disconnected");
    assert_eq!(gone.left_reason, "Timed out");
}

include!("held_players.rs");
