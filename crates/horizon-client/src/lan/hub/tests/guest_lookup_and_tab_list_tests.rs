use super::*;
use crate::lan::guest::GuestKind;
use crate::lan::{NetConfig, Out, data};
use horizon_protocol::ids::play::clientbound as id;
use std::sync::mpsc::{Receiver, channel};

fn test_hub() -> Hub {
    let mut sync = data::SyncData::empty();
    sync.builtin.registries.insert(
        "minecraft:entity_type".to_string(),
        horizon_protocol::registry::Ids::from_names(vec!["minecraft:player".to_string()]),
    );
    let sync = Arc::new(sync);
    let net = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "LookupTest".into(), 4)
    };
    let lan = Lan::start_with(sync.clone(), net).unwrap();
    let encoder = ChunkEncoder::new(
        [] as [(Arc<str>, bool); 0],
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
        max_players: 600,
        integrated: false,
        levels: Default::default(),
        level_seeds: Default::default(),
    };
    Hub::new(
        lan,
        sync,
        encoder,
        config,
        crate::test_resources::loop_context(horizon_world::native_load_context::LoopSide::Server),
    )
}

#[test]
fn dropped_stack_follows_component_edits_and_replacement_in_the_same_slot() {
    use crate::lan::entity::States;
    use horizon_protocol::entity_data::{Value, serializer};
    use horizon_protocol::item::{Component, component};

    let mut hub = test_hub();
    let mut states = States::default();
    let mut check = |source: &ItemStack, count, map| {
        states.reuse_drop_stacks(1);
        states.clear();
        let (e, stack) = states.add_drop(5, 7, Some(source), &mut hub);
        let stack = stack.unwrap();
        assert_eq!(stack.count, count);
        assert_eq!(
            stack.component(component::MAP_ID),
            Some(&Component::Int(map))
        );
        e.meta
            .push((8, serializer::ITEM_STACK, Value::Item(Some(stack))));
    };
    let mut first = ItemStack::new("minecraft:filled_map", 2);
    first.data_mut().map_id = Some(42);
    check(&first, 2, 42);
    check(&first, 2, 42);
    first.data_mut().map_id = Some(43);
    check(&first, 2, 43);
    first.count = 1;
    check(&first, 1, 43);
    let mut replacement = ItemStack::new("minecraft:filled_map", 1);
    replacement.data_mut().map_id = Some(44);
    check(&replacement, 1, 44);
}

fn hub_with_named_clocks(names: &[&str]) -> Hub {
    let mut sync = data::SyncData::empty();
    sync.dynamic.registries.insert(
        "minecraft:world_clock".to_string(),
        names.iter().map(|&name| (name.to_string(), None)).collect(),
    );
    let sync = Arc::new(sync);
    let net = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "PartialTest".into(), 4)
    };
    let lan = Lan::start_with(sync.clone(), net).unwrap();
    let encoder = ChunkEncoder::new(
        [] as [(Arc<str>, bool); 0],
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
        max_players: 600,
        integrated: false,
        levels: Default::default(),
        level_seeds: Default::default(),
    };
    Hub::new(
        lan,
        sync,
        encoder,
        config,
        crate::test_resources::loop_context(horizon_world::native_load_context::LoopSide::Server),
    )
}

/// A hub whose sync knows three world clocks: overworld (0), the end (1)
/// and a test clock (2).
fn hub_with_clock_ids() -> Hub {
    hub_with_named_clocks(&[
        "minecraft:overworld",
        "minecraft:the_end",
        "minecraft:test_clock",
    ])
}

/// `ServerClockInstance.packNetworkState`: the full sync packet carries each
/// clock instance's partial tick (and rate), not a 0 partial.
#[test]
fn time_packet_carries_each_clocks_partial_tick() {
    let mut hub = hub_with_clock_ids();
    hub.overworld_partial = 0.37;
    hub.end_partial = 0.61;
    hub.level_clock = Some(("minecraft:test_clock".to_string(), 2.0, 0.53));
    let world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let C::SetTime(packet) = hub.time_packet(&world, 1.0) else {
        panic!("a SetTime packet");
    };
    let by_id: std::collections::HashMap<i32, (f32, f32)> = packet
        .clocks
        .iter()
        .map(|c| (c.clock, (c.partial_tick, c.rate)))
        .collect();
    assert_eq!(by_id[&0], (0.37, 1.0), "the overworld clock");
    assert_eq!(by_id[&1], (0.61, 1.0), "the end clock");
    assert_eq!(by_id[&2], (0.53, 2.0), "the level clock");
}

/// `time_packet` / `time_packet_for` builds the LAN join full-sync `SetTime`
/// packet (sent in `send_level_info` and on clock mutations). Every registered
/// world clock must carry its own `(total_ticks, partial_tick, rate)` rather than
/// falling back to End values when neither Overworld nor the active level clock.
#[test]
fn lan_join_full_sync_time_packet_carries_every_clocks_total_partial_and_fractional_rate() {
    let mut hub = hub_with_named_clocks(&[
        "minecraft:overworld",
        "minecraft:the_end",
        "minecraft:test_clock",
        "custom:lunar",
    ]);
    hub.overworld_day = Some(1000);
    hub.overworld_partial = 0.37;
    hub.end_partial = 0.61;
    hub.level_clock = Some(("minecraft:test_clock".to_string(), 1.25, 0.25));
    hub.clocks
        .insert("minecraft:overworld".to_string(), (1000, 0.37, 1.0));
    hub.clocks
        .insert("minecraft:the_end".to_string(), (500, 0.61, 0.75));
    hub.clocks
        .insert("minecraft:test_clock".to_string(), (2400, 0.25, 1.25));
    hub.clocks
        .insert("custom:lunar".to_string(), (777, 0.53, 2.5));

    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    world.day_time = 2400;
    world.end_clock = 500;
    world.game_time = 9000;

    let triples = |packet: C| -> std::collections::HashMap<i32, (i64, f32, f32)> {
        let C::SetTime(set_time) = packet else {
            panic!("a SetTime packet");
        };
        assert_eq!(set_time.game_time, 9000);
        set_time
            .clocks
            .into_iter()
            .map(|c| (c.clock, (c.total_ticks, c.partial_tick, c.rate)))
            .collect()
    };

    let by_id = triples(hub.time_packet(&world, 1.0));
    assert_eq!(by_id[&0], (1000, 0.37, 1.0), "overworld clock");
    assert_eq!(
        by_id[&1],
        (500, 0.61, 0.75),
        "end clock with fractional rate"
    );
    assert_eq!(by_id[&2], (2400, 0.25, 1.25), "active level clock");
    assert_eq!(
        by_id[&3],
        (777, 0.53, 2.5),
        "non-active custom clock keeps its own total, partial, and fractional rate"
    );

    // Per-player `time_override` still adjusts only the visible level clock.
    let relative = triples(hub.time_packet_for(&world, 1.0, Some((100, true))));
    assert_eq!(
        relative[&2],
        (2500, 0.25, 1.25),
        "relative override on visible clock"
    );
    assert_eq!(relative[&3], (777, 0.53, 2.5), "custom clock untouched");

    let fixed = triples(hub.time_packet_for(&world, 1.0, Some((6000, false))));
    assert_eq!(
        fixed[&2],
        (6000, 0.25, 0.0),
        "fixed override freezes visible clock"
    );
    assert_eq!(fixed[&1], (500, 0.61, 0.75), "end clock untouched");
    assert_eq!(fixed[&3], (777, 0.53, 2.5), "custom clock untouched");
}

/// `modifyClock`: a partial reset whose total moved within the tick's
/// step (a paused clock set +1) is still published at once, not
/// swallowed by the jump threshold in `sync_world`.
#[test]
fn a_clock_mutation_publishes_even_inside_the_jump_step() {
    let mut hub = hub_with_clock_ids();
    let (mut guest, rx) = make_guest(1, 42, "Paused");
    guest.placed = true;
    hub.guests.push(guest);
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    world.day_time = 100;
    let mut next_entity = 2;
    let border = crate::worldborder::WorldBorder::default();
    let mut ctx = TickCtx {
        sea_level: 63,
        world: &mut world,
        entities: &[],
        next_entity: &mut next_entity,
        spawn: [0.5, 64.0, 0.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: "minecraft:overworld",
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 0.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: None,
        border: &border,
        streaming: None,
    };
    hub.overworld_partial = 0.5;
    hub.sync_world(&ctx);
    drain_packet_ids(&rx);
    hub.ticks = 1;
    // Paused: total +1 is inside the step (1) and the rate is unchanged,
    // so without a mutation nothing is told.
    ctx.world.day_time = 101;
    hub.sync_world(&ctx);
    assert!(drain_packet_ids(&rx).is_empty(), "inside the step, silence");
    // The mutation (the partial reset to 0) is told whole at once; the
    // revision this level has now published is recorded with its clocks.
    hub.overworld_partial = 0.0;
    hub.clock_revision = hub.clock_revision.wrapping_add(1);
    hub.tick(&mut ctx);
    assert_eq!(
        drain_packet_ids(&rx)
            .into_iter()
            .filter(|packet| *packet == id::SET_TIME)
            .count(),
        1,
        "the mutation is told once"
    );
    hub.sync_world(&ctx);
    assert!(drain_packet_ids(&rx).is_empty(), "not told twice");
}

/// `modifyClock` across levels: a mutation is retained until each level's
/// pass has published it. The first level's publication and the dimension
/// switch must not swallow it for the next level (or tell it twice there).
#[test]
fn a_clock_mutation_is_retained_for_the_next_dimension_pass() {
    let mut hub = hub_with_clock_ids();
    let (mut usual, usual_rx) = make_guest(1, 42, "Usual");
    usual.placed = true;
    let (mut far, far_rx) = make_guest(2, 43, "Far");
    far.placed = true;
    far.dimension = "minecraft:the_nether".into();
    hub.guests.push(usual);
    hub.guests.push(far);
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    world.day_time = 100;
    let mut next_entity = 2;
    let border = crate::worldborder::WorldBorder::default();
    let ctx = TickCtx {
        sea_level: 63,
        world: &mut world,
        entities: &[],
        next_entity: &mut next_entity,
        spawn: [0.5, 64.0, 0.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: "minecraft:overworld",
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 0.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: None,
        border: &border,
        streaming: None,
    };
    let set_times = |rx: &Receiver<Out>| {
        drain_packet_ids(rx)
            .into_iter()
            .filter(|packet| *packet == id::SET_TIME)
            .count()
    };
    hub.ticks = 1;
    hub.last_clock = 100;
    hub.last_rate = 0.0;
    hub.sync_world(&ctx);
    assert_eq!(set_times(&usual_rx), 0, "settled");
    assert_eq!(set_times(&far_rx), 0, "settled");
    // Paused +1 inside the step, with the partial reset: the mutation.
    ctx.world.day_time = 101;
    hub.clock_revision = hub.clock_revision.wrapping_add(1);
    hub.sync_world(&ctx);
    assert_eq!(set_times(&usual_rx), 1, "the level in place is told");
    assert_eq!(set_times(&far_rx), 0, "the other level is not watching");
    hub.set_dimension("minecraft:the_nether");
    hub.sync_world(&ctx);
    assert_eq!(
        set_times(&far_rx),
        1,
        "the next dimension's pass is told as well"
    );
    assert_eq!(set_times(&usual_rx), 0);
    hub.sync_world(&ctx);
    assert_eq!(set_times(&far_rx), 0, "and only once there");
    hub.set_dimension("minecraft:overworld");
    hub.sync_world(&ctx);
    assert_eq!(set_times(&usual_rx), 0, "back in the first, already told");
}

fn make_guest(conn: u32, uuid: u128, name: &str) -> (Guest, Receiver<Out>) {
    let (tx, rx) = channel();
    let g = Guest::new(
        super::super::Joined {
            conn,
            uuid,
            name: name.into(),
            properties: Vec::new(),
            info: horizon_protocol::packets::configuration::ClientInformation::new(4),
            brand: "vanilla".into(),
            sender: super::super::PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(std::sync::atomic::AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        conn as i32 + 100,
        [0.5, 64.0, 0.5],
        4,
    );
    (g, rx)
}

fn drain_packet_ids(rx: &Receiver<Out>) -> Vec<i32> {
    let mut ids = Vec::new();
    let mut one = |body: &[u8]| {
        let mut r = horizon_protocol::buf::Reader::new(body);
        if let Ok(pid) = r.varint() {
            ids.push(pid);
        }
    };
    while let Ok(out) = rx.try_recv() {
        match out {
            Out::Packet(bytes) => one(&bytes),
            Out::Packets(batch) => batch.iter().for_each(|b| one(b)),
            Out::Disconnect(_) => {}
        }
    }
    ids
}

#[test]
fn duplicate_uuid_lookups_match_linear_scan() {
    let mut hub = test_hub();

    // Duplicate UUID 42: row 0 unplaced, row 1 placed.
    let (mut g0, _rx0) = make_guest(1, 42, "DupPlayer");
    g0.placed = false;
    let (mut g1, _rx1) = make_guest(2, 42, "DupPlayer");
    g1.placed = true;
    // Single UUID 77 unplaced, single UUID 78 placed.
    let (mut g2, _rx2) = make_guest(3, 77, "UnplacedSolo");
    g2.placed = false;
    let (mut g3, _rx3) = make_guest(4, 78, "PlacedSolo");
    g3.placed = true;

    hub.guests.extend([g0, g1, g2, g3]);

    // entity_hidden_from / set_entity_hidden_from / with_viewer_tracker
    assert_eq!(hub.entity_hidden_from(42, 999), Some(false));
    assert_eq!(hub.set_entity_hidden_from(42, 999, true), Some(true));
    assert_eq!(hub.entity_hidden_from(42, 999), Some(true));
    assert!(!hub.guests[0].tracker.entity_hidden(999));
    assert!(hub.guests[1].tracker.entity_hidden(999));
    assert_eq!(
        hub.with_viewer_tracker(42, |t| t.entity_hidden(999)),
        Some(true)
    );
    assert_eq!(hub.entity_hidden_from(77, 999), None);
    assert_eq!(hub.entity_hidden_from(78, 999), Some(false));

    // holder_guest: duplicate UUID 55 with fake in nether (row 4), unplaced network (row 5), placed network (row 6).
    let (mut f0, _) = make_guest(0, 55, "FakeHolder");
    f0.kind = GuestKind::Fake;
    f0.placed = true;
    f0.dimension = "minecraft:the_nether".into();
    let (mut n0, _) = make_guest(10, 55, "OfflineHolder");
    n0.placed = false;
    let (mut n1, _) = make_guest(11, 55, "OnlineHolder");
    n1.placed = true;
    n1.dimension = "minecraft:overworld".into();

    // Single-row fake (uuid 56) and single-row online (uuid 57).
    let (mut f1, _) = make_guest(0, 56, "SoloFake");
    f1.kind = GuestKind::Fake;
    f1.placed = true;
    f1.dimension = "minecraft:the_end".into();
    let (mut n2, _) = make_guest(12, 57, "SoloOnline");
    n2.placed = true;
    n2.dimension = "minecraft:the_end".into();

    hub.guests.extend([f0, n0, n1, f1, n2]);

    // Online placed row takes priority over fake in matching dimension.
    assert_eq!(
        hub.holder_guest(55, "minecraft:the_nether").map(|g| g.conn),
        Some(11)
    );
    // Remove the placed online row (index 6): now falls back to placed fake in matching dimension.
    let _ = hub.guests.remove(6);
    assert_eq!(
        hub.holder_guest(55, "minecraft:the_nether").map(|g| g.conn),
        Some(0)
    );
    assert!(hub.holder_guest(55, "minecraft:overworld").is_none());
    assert_eq!(
        hub.holder_guest_any_level(55, "minecraft:overworld")
            .map(|g| g.conn),
        Some(0)
    );
    // Single-row fast paths:
    assert_eq!(
        hub.holder_guest(56, "minecraft:the_end").map(|g| g.uuid),
        Some(56)
    );
    assert!(hub.holder_guest(56, "minecraft:overworld").is_none());
    assert_eq!(
        hub.holder_guest_any_level(56, "minecraft:overworld")
            .map(|g| g.uuid),
        Some(56)
    );
    assert_eq!(
        hub.holder_guest(57, "minecraft:overworld").map(|g| g.conn),
        Some(12)
    );

    // resolve_profile index parity (UUID and ASCII case-insensitive name).
    assert_eq!(
        hub.guests.uuid_index(42).map(|i| hub.guests[i].conn),
        Some(1)
    );
    assert_eq!(
        hub.guests
            .name_indexes("placedsolo")
            .next()
            .map(|i| hub.guests[i].conn),
        Some(4)
    );
}

#[test]
fn duplicate_conn_lookups_for_tick_end_and_flush_progress() {
    let mut hub = test_hub();

    let (mut f0, _) = make_guest(0, 1001, "Fake0");
    f0.kind = GuestKind::Fake;
    f0.known_movement = [1.0, 2.0, 3.0];
    f0.movement_this_tick = false;
    f0.sent_health = Some((20.0, 20, false));
    f0.post_effects_dirty = true;

    let (mut f1, _) = make_guest(0, 1002, "Fake1");
    f1.kind = GuestKind::Fake;
    f1.known_movement = [4.0, 5.0, 6.0];
    f1.movement_this_tick = false;
    f1.sent_health = Some((20.0, 20, false));
    f1.post_effects_dirty = true;

    let (mut p0, _) = make_guest(5, 1005, "Player5");
    p0.known_movement = [7.0, 8.0, 9.0];
    p0.movement_this_tick = false;
    p0.sent_health = Some((20.0, 20, false));
    p0.post_effects_dirty = true;

    hub.guests.extend([f0, f1, p0]);

    hub.client_tick_end(0, None);
    assert_eq!(hub.guests[0].known_movement, [0.0; 3]);
    assert_eq!(hub.guests[1].known_movement, [4.0, 5.0, 6.0]);

    hub.client_tick_end(5, None);
    assert_eq!(hub.guests[2].known_movement, [0.0; 3]);

    hub.flush_progress(0);
    assert!(!hub.guests[0].post_effects_dirty);
    assert!(hub.guests[1].post_effects_dirty);

    hub.flush_progress(5);
    assert!(!hub.guests[2].post_effects_dirty);
}

#[test]
fn a_hide_and_a_show_send_one_packet_to_each_viewer_they_change() {
    let mut hub = test_hub();

    let (mut alice, rx_alice) = make_guest(1, 101, "Alice");
    alice.placed = true;
    alice.permission = 0;

    let (mut bob, rx_bob) = make_guest(2, 102, "Bob");
    bob.placed = true;
    bob.permission = 0;

    let (mut carol, rx_carol) = make_guest(3, 103, "Carol");
    carol.placed = true;
    carol.permission = 2;

    let (mut dave, rx_dave) = make_guest(4, 104, "Dave");
    dave.placed = true;
    dave.permission = 1;

    hub.guests.extend([alice, bob, carol, dave]);

    hub.publish_roster();
    hub.sync_tab_lists();
    for rx in [&rx_alice, &rx_bob, &rx_carol, &rx_dave] {
        drain_packet_ids(rx);
    }

    // Hide Bob from players with permission < 2.
    hub.set_hidden(102, Some(2));
    hub.sync_tab_lists();

    assert_eq!(drain_packet_ids(&rx_alice), vec![id::PLAYER_INFO_REMOVE]);
    assert!(drain_packet_ids(&rx_bob).is_empty());
    assert!(drain_packet_ids(&rx_carol).is_empty());
    assert_eq!(drain_packet_ids(&rx_dave), vec![id::PLAYER_INFO_REMOVE]);

    hub.set_hidden(102, None);
    hub.sync_tab_lists();

    assert_eq!(drain_packet_ids(&rx_alice), vec![id::PLAYER_INFO_UPDATE]);
    assert!(drain_packet_ids(&rx_bob).is_empty());
    assert!(drain_packet_ids(&rx_carol).is_empty());
    assert_eq!(drain_packet_ids(&rx_dave), vec![id::PLAYER_INFO_UPDATE]);

    // A second sync is a no-op.
    hub.sync_tab_lists();
    assert!(drain_packet_ids(&rx_alice).is_empty());
    assert!(drain_packet_ids(&rx_dave).is_empty());
}

#[test]
fn bench_guest_lookups_scaling() {
    let mut hub = test_hub();
    let n = 512_u32;
    let mut rxs = Vec::with_capacity(n as usize);
    for c in 1..=n {
        let (mut g, rx) = make_guest(c, u128::from(c) + 10_000, &format!("P{c}"));
        g.placed = true;
        g.sent_health = Some((20.0, 20, false));
        hub.guests.push(g);
        rxs.push(rx);
    }

    // 1. client_tick_end + flush_progress (512 players x 20 ticks): indexed vs linear scan
    let ticks = 20;
    let t0 = std::time::Instant::now();
    let mut acc_lin = 0usize;
    for _ in 0..ticks {
        for c in 1..=n {
            if let Some(i) = hub.guests.iter().position(|g| g.conn == c) {
                acc_lin = acc_lin.wrapping_add(i);
            }
            if let Some(i) = hub.guests.iter().position(|g| g.conn == c) {
                acc_lin = acc_lin.wrapping_add(i);
            }
        }
    }
    let dt_conn_lin = t0.elapsed();

    let t1 = std::time::Instant::now();
    let mut acc_idx = 0usize;
    for _ in 0..ticks {
        for c in 1..=n {
            if let Some(i) = hub.guests.connection_index(c) {
                acc_idx = acc_idx.wrapping_add(i);
            }
            if let Some(i) = hub.guests.connection_index(c) {
                acc_idx = acc_idx.wrapping_add(i);
            }
        }
    }
    let dt_conn_idx = t1.elapsed();
    assert_eq!(acc_lin, acc_idx);

    // 2. holder_guest (512 players x 20 passes): indexed vs linear scan
    let t2 = std::time::Instant::now();
    let mut h_lin = 0u32;
    for _ in 0..ticks {
        for c in 1..=n {
            let uuid = u128::from(c) + 10_000;
            let g = hub
                .guests
                .iter()
                .find(|g| g.placed && g.uuid == uuid && g.participates_online())
                .or_else(|| {
                    hub.guests.iter().find(|g| {
                        g.placed
                            && g.uuid == uuid
                            && !g.participates_online()
                            && g.dimension == "minecraft:overworld"
                    })
                });
            if let Some(g) = g {
                h_lin = h_lin.wrapping_add(g.conn);
            }
        }
    }
    let dt_holder_lin = t2.elapsed();

    let t3 = std::time::Instant::now();
    let mut h_idx = 0u32;
    for _ in 0..ticks {
        for c in 1..=n {
            let uuid = u128::from(c) + 10_000;
            if let Some(g) = hub.holder_guest(uuid, "minecraft:overworld") {
                h_idx = h_idx.wrapping_add(g.conn);
            }
        }
    }
    let dt_holder_idx = t3.elapsed();
    assert_eq!(h_lin, h_idx);

    eprintln!(
        "BENCH hub 512 guests | conn (20 ticks x2): lin={:.3}ms idx={:.3}ms ({:.1}x) | holder_guest (20x): lin={:.3}ms idx={:.3}ms ({:.1}x)",
        dt_conn_lin.as_secs_f64() * 1e3,
        dt_conn_idx.as_secs_f64() * 1e3,
        dt_conn_lin.as_secs_f64() / dt_conn_idx.as_secs_f64().max(1e-9),
        dt_holder_lin.as_secs_f64() * 1e3,
        dt_holder_idx.as_secs_f64() * 1e3,
        dt_holder_lin.as_secs_f64() / dt_holder_idx.as_secs_f64().max(1e-9),
    );
}

#[test]
fn for_each_far_player_id_visits_the_players_of_other_hubs() {
    let mut hub = test_hub();
    let (mut local, _rx_local) = make_guest(1, 10_001, "Local");
    local.placed = true;
    hub.guests.push(local);

    let (tx_far, _rx_far) = channel();
    let far_sender =
        crate::lan::PlayerSender::new(tx_far, Arc::new(std::sync::atomic::AtomicUsize::new(0)));
    for (conn, uuid, entity_id, name) in [
        (1u32, 10_001u128, 100u32, "Local"),
        (2u32, 20_002u128, 200u32, "RemoteA"),
        (3u32, 30_003u128, 300u32, "RemoteB"),
    ] {
        hub.lan.shared.roster_set(crate::lan::RosterEntry {
            conn,
            uuid,
            name: name.into(),
            entity_id,
            sender: far_sender.clone(),
            info: play::PlayerInfo {
                uuid,
                name: Some(name.into()),
                properties: Vec::new(),
                chat_session: None,
                game_mode: Some(0),
                listed: Some(true),
                latency: Some(10),
                display_name: None,
                list_order: Some(0),
                show_hat: Some(true),
            },
            latency: Arc::new(std::sync::atomic::AtomicI32::new(10)),
            permission: 0,
            debug_subscriptions: Vec::new(),
            chat_visibility: 0,
            scoreboard: None,
            place: None,
            held_by: None,
        });
    }

    let mut ids = Vec::new();
    hub.for_each_far_player_id(|entity_id, uuid| ids.push((entity_id, uuid)));
    assert_eq!(ids, vec![(200, 20_002), (300, 30_003)]);
}
