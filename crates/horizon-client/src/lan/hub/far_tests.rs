use super::*;
use crate::lan::far::{Far, Saved};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn far_hub(
    read: impl Fn(i32, i32) -> Option<Vec<u8>> + Send + Sync + 'static,
) -> (Hub, std::sync::mpsc::Receiver<crate::lan::Out>) {
    let (mut hub, rx) = hub_with_a_guest();
    hub.config.view_distance = 8;
    hub.ticks = 3;
    hub.guests.update(0, |g| {
        g.center = Some((0, 0));
        g.info.view_distance = 24;
        g.chunks_per_tick = 2.0;
    });
    hub.far = Some(Far::reading(24, Arc::new(move |_, x, z| read(x, z))));
    let save = Arc::new(crate::save::SaveDir::new(
        std::env::temp_dir().join("horizon-far-send-test"),
        crate::save::LevelShape::OVERWORLD,
    ));
    hub.far_level(&save);
    (hub, rx)
}

fn send_chunks(hub: &mut Hub, world: &mut World) {
    let mut next_entity = 2;
    let border = crate::worldborder::WorldBorder::default();
    hub.update_chunks(&TickCtx {
        sea_level: 63,
        world,
        entities: &[],
        next_entity: &mut next_entity,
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
        border: &border,
        streaming: None,
    });
}

fn received(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<play::LevelChunkWithLight> {
    rx.try_iter()
        .flat_map(|out| match out {
            crate::lan::Out::Packet(body) => vec![body],
            crate::lan::Out::Packets(bodies) => bodies,
            _ => Vec::new(),
        })
        .filter_map(|body| {
            let mut r = horizon_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            match C::decode(id, r.rest()).unwrap() {
                C::LevelChunkWithLight(p) => Some(p),
                _ => None,
            }
        })
        .collect()
}

fn lit(world: &mut World, key: (i32, i32)) {
    let mut chunk = Chunk::empty(key.0, key.1);
    chunk.lit = true;
    world.chunks.insert(key, Arc::new(chunk));
}

#[test]
fn far_buffer_edge_sends_all_light_and_live_block_entities_without_neighbours() {
    let (mut hub, rx) = far_hub(|_, _| panic!("a lit resident chunk needs no saved copy"));
    let builtin = horizon_protocol::registry::Builtin::parse(
        r#"{"minecraft:block_entity_type":{"entries":{"minecraft:sign":{"protocol_id":7}}}}"#,
    )
    .unwrap();
    hub.encoder = ChunkEncoder::new(
        ["minecraft:air", "minecraft:oak_sign"].map(|s| (Arc::<str>::from(s), false)),
        &builtin,
        &[],
        &[],
    );
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    lit(&mut world, (12, 0));
    Arc::make_mut(world.chunks.get_mut(&(12, 0)).unwrap()).set(1, 70, 2, 1);
    world.block_entities.insert(
        (193, 70, 2),
        crate::containers::BlockEntity::Sign(crate::signs::SignData::default()),
    );
    hub.guests.update(0, |g| {
        g.far_queue = vec![(12, 0)];
    });
    send_chunks(&mut hub, &mut world);
    let packets = received(&rx);
    assert_eq!(packets.len(), 1);
    assert_eq!((packets[0].x, packets[0].z), (12, 0));
    assert_eq!(packets[0].light.sky.len(), world.layout().sections() + 1);
    assert!(
        packets[0]
            .light
            .sky
            .iter()
            .all(|layer| layer.iter().all(|&b| b == 255))
    );
    assert_eq!(packets[0].chunk.block_entities.len(), 1);
    assert_ne!(packets[0].chunk.block_entities[0].tag, Tag::End);
    assert!(hub.guests[0].far_queue.is_empty());
}

#[test]
fn far_scan_passes_more_than_a_ticks_worth_of_waiting_columns() {
    let (mut hub, rx) = far_hub(|_, _| None);
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let mut queue = Vec::new();
    requeue_ring(&mut queue, &Default::default(), (0, 0), 8, 24);
    queue.truncate(crate::lan::far::LOOKS + 1);
    let last = *queue.last().unwrap();
    for &(x, z) in &queue[..queue.len() - 1] {
        world.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
    }
    lit(&mut world, last);
    hub.guests.update(0, |g| {
        g.far_queue = queue;
    });
    send_chunks(&mut hub, &mut world);
    assert!(
        received(&rx).is_empty(),
        "the scan is still bounded per tick"
    );
    send_chunks(&mut hub, &mut world);
    let packets = received(&rx);
    assert_eq!(packets.len(), 1);
    assert_eq!((packets[0].x, packets[0].z), last);
    assert_eq!(hub.guests[0].far_queue.len(), crate::lan::far::LOOKS);
}

#[test]
fn completed_far_reads_send_before_the_large_ring_wraps() {
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let mut queue = Vec::new();
    requeue_ring(&mut queue, &Default::default(), (0, 0), 8, 24);
    let first = queue[0];
    let mut chunk = Chunk::empty(first.0, first.1);
    chunk.lit = true;
    let encoder = ChunkEncoder::new(
        [(Arc::<str>::from("minecraft:air"), false)],
        &horizon_protocol::registry::Builtin::default(),
        &[],
        &[],
    );
    let body = encoder.body_alone(&chunk);
    let (mut hub, rx) = far_hub(move |x, z| ((x, z) == first).then(|| body.clone()));
    hub.guests.update(0, |g| g.far_queue = queue);
    send_chunks(&mut hub, &mut world);
    assert!(received(&rx).is_empty());

    // Let the disk read finish between ticks, without advancing the player's scan.
    hub.far.as_mut().unwrap().finish_reads();
    send_chunks(&mut hub, &mut world);
    let packets = received(&rx);
    assert_eq!(packets.len(), 1);
    assert_eq!((packets[0].x, packets[0].z), first);
}

#[test]
fn saved_columns_beyond_the_read_limit_fill_the_gap_before_the_scan_wraps() {
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let mut queue = Vec::new();
    requeue_ring(&mut queue, &Default::default(), (0, 0), 8, 24);
    let gap = queue[..64].to_vec();
    let encoder = ChunkEncoder::new(
        [(Arc::<str>::from("minecraft:air"), false)],
        &horizon_protocol::registry::Builtin::default(),
        &[],
        &[],
    );
    let (mut hub, rx) = far_hub(move |x, z| {
        let mut chunk = Chunk::empty(x, z);
        chunk.lit = true;
        Some(encoder.body_alone(&chunk))
    });
    hub.guests.update(0, |g| {
        g.far_queue = queue;
        g.chunks_per_tick = 16.0;
    });
    let mut delivered = Vec::new();
    for _ in 0..8 {
        hub.guests.update(0, |g| {
            g.unacknowledged = 0;
            g.sender.pending.store(0, Ordering::Relaxed);
        });
        send_chunks(&mut hub, &mut world);
        delivered.extend(received(&rx).into_iter().map(|p| (p.x, p.z)));
        hub.far.as_mut().unwrap().finish_reads();
    }
    let missing: Vec<_> = gap.iter().filter(|pos| !delivered.contains(pos)).collect();
    assert!(missing.is_empty(), "skipped saved columns: {missing:?}");
}

#[test]
fn missing_far_column_retries_after_a_change_without_player_movement() {
    let available = Arc::new(AtomicBool::new(false));
    let ready = available.clone();
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let mut chunk = Chunk::empty(12, 0);
    chunk.lit = true;
    let encoder = ChunkEncoder::new(
        [(Arc::<str>::from("minecraft:air"), false)],
        &horizon_protocol::registry::Builtin::default(),
        &[],
        &[],
    );
    let body = encoder.body_alone(&chunk);
    let (mut hub, rx) = far_hub(move |_, _| ready.load(Ordering::Relaxed).then(|| body.clone()));
    // An unlit resident column must not mask a usable saved copy.
    world.chunks.insert((12, 0), Arc::new(Chunk::empty(12, 0)));
    hub.guests.update(0, |g| {
        g.far_queue = vec![(12, 0)];
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        send_chunks(&mut hub, &mut world);
        if matches!(hub.far.as_mut().unwrap().saved(12, 0), Saved::Missing) {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(hub.guests[0].far_queue, [(12, 0)]);
    assert!(!hub.guests[0].sent_chunks.contains(&(12, 0)));
    available.store(true, Ordering::Relaxed);
    hub.far.as_mut().unwrap().changed(12, 0);
    while !hub.guests[0].sent_chunks.contains(&(12, 0)) {
        send_chunks(&mut hub, &mut world);
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(hub.guests[0].center, Some((0, 0)));
    assert!(hub.guests[0].far_queue.is_empty());
    let packets = received(&rx);
    assert_eq!(packets.len(), 1);
    assert_eq!((packets[0].x, packets[0].z), (12, 0));
    assert!(!packets[0].light.sky.is_empty());
}

#[test]
fn wrapped_far_scan_removes_only_sent_columns_and_keeps_the_near_quota() {
    let (mut hub, rx) = far_hub(|_, _| None);
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let keys = [(12, 0), (13, 0), (14, 0), (15, 0)];
    for key in keys.into_iter().chain([(0, 0)]) {
        lit(&mut world, key);
    }
    hub.guests.update(0, |g| {
        g.chunks_per_tick = 3.0;
        g.chunk_queue = vec![(0, 0)];
        g.far_queue = keys.into();
        g.far_cursor = 3;
    });
    send_chunks(&mut hub, &mut world);
    assert_eq!(
        received(&rx).iter().map(|p| (p.x, p.z)).collect::<Vec<_>>(),
        [(0, 0), (12, 0), (15, 0)]
    );
    hub.guests.update(0, |g| {
        g.unacknowledged = 0;
    });
    send_chunks(&mut hub, &mut world);
    assert_eq!(
        received(&rx).iter().map(|p| (p.x, p.z)).collect::<Vec<_>>(),
        [(13, 0), (14, 0)]
    );
    assert!(hub.guests[0].far_queue.is_empty());
}

/// Reading ahead looks past the quota, and the next batch still starts at the closest column.
#[test]
fn columns_read_ahead_are_sent_closest_first() {
    let (mut hub, rx) = far_hub(|_, _| None);
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    for x in 12..18 {
        lit(&mut world, (x, 0));
    }
    hub.guests
        .update(0, |g| g.far_queue = (12..18).map(|x| (x, 0)).collect());
    for first in [12, 14, 16] {
        hub.guests.update(0, |g| g.unacknowledged = 0);
        send_chunks(&mut hub, &mut world);
        assert_eq!(
            received(&rx).iter().map(|p| p.x).collect::<Vec<_>>(),
            [first, first + 1]
        );
    }
}

/// Reads still out don't keep a batch with quota from the columns behind them.
#[test]
fn waiting_reads_don_t_hold_back_ready_columns() {
    let (mut hub, rx) = far_hub(|_, _| None);
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    for x in 14..16 {
        lit(&mut world, (x, 0));
    }
    hub.guests.update(0, |g| {
        g.chunks_per_tick = 1.0;
        g.far_queue = (12..16).map(|x| (x, 0)).collect();
    });
    send_chunks(&mut hub, &mut world);
    assert_eq!(received(&rx).iter().map(|p| p.x).collect::<Vec<_>>(), [14]);
}

#[test]
fn wrapped_far_batch_resumes_at_the_next_unsent_column() {
    let (mut hub, rx) = far_hub(|_, _| None);
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    hub.guests.update(0, |g| {
        g.far_queue = (12..18).map(|x| (x, 0)).collect();
        g.far_cursor = 3;
    });
    for x in [13, 16] {
        lit(&mut world, (x, 0));
    }
    for (ready, expected) in [
        (&[][..], vec![13, 16]),
        // The first column it had to wait for, then on from there.
        (&[12, 14, 15, 17], vec![15, 17]),
        (&[], vec![12, 14]),
    ] {
        for &x in ready {
            lit(&mut world, (x, 0));
        }
        hub.guests.update(0, |g| g.unacknowledged = 0);
        send_chunks(&mut hub, &mut world);
        assert_eq!(
            received(&rx).iter().map(|p| p.x).collect::<Vec<_>>(),
            expected
        );
    }
    assert!(hub.guests[0].far_queue.is_empty());
}

#[test]
fn rapid_moves_across_large_views_deliver_each_ready_chunk_once() {
    let (mut hub, rx) = hub_with_a_guest();
    hub.ticks = 3;
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    for x in -4..=4 {
        lit(&mut world, (x, 0));
    }
    // All nine columns stay in range as the nearest end changes each tick.
    for (center, expected) in [
        (24, vec![4, 3, 2]),
        (-24, vec![-4, -3, -2]),
        (16, vec![1, 0, -1]),
        (-16, vec![]),
    ] {
        hub.guests.update(0, |g| {
            g.view_distance = 32;
            g.position[0] = f64::from(center * 16);
            g.position[2] = 0.0;
            g.chunks_per_tick = 3.0;
            g.unacknowledged = 0;
        });
        send_chunks(&mut hub, &mut world);
        assert_eq!(
            received(&rx).iter().map(|p| p.x).collect::<Vec<_>>(),
            expected
        );
    }
    assert_eq!(hub.guests[0].sent_chunks.len(), 9);
}

#[test]
fn a_region_hub_sends_its_players_as_far_as_the_servers_max_view_distance() {
    let (mut server, _rx) = far_hub(|_, _| None);
    let mut region = server.region_shell();
    region.copy_region_settings(&server);
    region.guests.extend(server.lend_guest(1));
    assert_eq!(region.far.as_ref().map(|far| far.max), Some(24));
    assert_eq!(region.chunk_radius(), 24);
    let guest = &region.guests[0];
    assert_eq!(region.reach(guest), 24);
}

/// More than vanilla's 64 a tick is for a server with time to spare: without it a client whose rate has
/// grown past 64 is sent 64 again.
#[test]
fn a_busy_server_sends_no_one_more_than_64_columns_a_tick() {
    let (mut hub, _rx) = far_hub(|_, _| None);
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let columns: Vec<_> = (0..150).map(|i| (12 + i % 10, i / 10 - 7)).collect();
    for &at in &columns {
        lit(&mut world, at);
    }
    hub.guests.update(0, |g| g.brand = "horizon".into());
    for (spare, sent) in [(true, 100), (false, 64)] {
        hub.far.as_mut().unwrap().set_spare(spare);
        hub.guests.update(0, |g| {
            g.chunks_per_tick = 100.0;
            g.batch_quota = 0.0;
            g.unacknowledged = 0;
            (g.far_cursor, g.far_retry) = (0, None);
            g.far_queue = columns.clone();
        });
        let batch = hub.next_batch(0, &world, None).expect("columns to send");
        assert_eq!(batch.far.len(), sent, "time to spare: {spare}");
    }
}
