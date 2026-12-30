use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use horizon_perf_format::v1::{
    Capture, Functions, HealthSample, SampleProfile, SampledThread, Side, SpanBlock, Stop,
    StringEntry,
};
use horizon_perf_format::{
    CHANNEL_CAPACITY, Field, Interner, PENDING_DEFINITION_CAPACITY, WriterThread,
};
use prost::Message;

/// A file that blocks every write until the test opens it, standing in for a stalled disk.
#[derive(Clone, Default)]
struct StalledDisk {
    open: Arc<(Mutex<bool>, Condvar)>,
    bytes: Arc<Mutex<Vec<u8>>>,
}

impl StalledDisk {
    fn release(&self) {
        *self.open.0.lock().unwrap() = true;
        self.open.1.notify_all();
    }
}

impl Write for StalledDisk {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let (lock, cvar) = &*self.open;
        drop(
            cvar.wait_while(lock.lock().unwrap(), |open| !*open)
                .unwrap(),
        );
        self.bytes.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn health(side: Side, t: f64) -> Field {
    Field::Health(HealthSample {
        side: side as i32,
        t,
        ..Default::default()
    })
}

#[test]
fn a_full_channel_drops_and_counts_without_waiting_and_stop_records_the_drops() {
    let disk = StalledDisk::default();
    let writer = WriterThread::spawn(disk.clone()).unwrap();
    let tx = writer.sender();

    for i in 0..4096 {
        assert!(
            tx.send(health(Side::Server, i as f64)),
            "message {i} fits the 4,096-message channel"
        );
    }
    let started = Instant::now();
    let refused = (0..100)
        .filter(|&i| !tx.send(health(Side::Server, i as f64)))
        .count()
        + (0..5)
            .filter(|&i| !tx.send(health(Side::Client, i as f64)))
            .count();
    let took = started.elapsed();
    assert_eq!(refused, 105, "every send past a full channel is refused");
    assert!(
        took < Duration::from_millis(500),
        "105 refused sends took {took:?}: they waited on the writer"
    );
    assert_eq!(
        (tx.dropped(Side::Server), tx.dropped(Side::Client)),
        (100, 5)
    );

    disk.release();
    assert!(tx.send(Field::Stop(Stop {
        side: Side::Server as i32,
        t: 9.0,
        ..Default::default()
    })));
    assert!(tx.send(Field::Stop(Stop {
        side: Side::Client as i32,
        t: 9.0,
        ..Default::default()
    })));
    drop(tx);
    writer.finish().unwrap();

    let mut inflated = Vec::new();
    GzDecoder::new(&disk.bytes.lock().unwrap()[..])
        .read_to_end(&mut inflated)
        .unwrap();
    let capture = Capture::decode(&inflated[..]).unwrap();
    assert_eq!(capture.format, 1);
    assert_eq!(capture.health.len(), 4096);
    assert!(
        capture
            .health
            .iter()
            .enumerate()
            .all(|(i, h)| h.t == i as f64),
        "queued fields keep their order"
    );
    let drops: Vec<_> = capture
        .stop
        .iter()
        .map(|s| (s.side(), s.overhead.unwrap_or_default().dropped_messages))
        .collect();
    assert_eq!(drops, [(Side::Server, 100), (Side::Client, 5)]);
}

#[test]
fn string_definitions_survive_full_channel_and_precede_dependent_samples() {
    let disk = StalledDisk::default();
    let writer = WriterThread::spawn(disk.clone()).unwrap();
    let tx = writer.sender();
    let mut strings = Interner::default();

    for i in 0..CHANNEL_CAPACITY {
        assert!(tx.send(health(Side::Server, i as f64)));
    }

    // Channel is now full while disk is stalled: intern strings and flush them into the retry queue.
    let thread_id = strings.intern("Server thread");
    let span_id = strings.intern("tick::entities");
    let cpu_fn_id = strings.intern("horizon_world::tick_entities");
    let alloc_fn_id = strings.intern("alloc::vec::Vec::push");
    let file_id = strings.intern("crates/horizon-world/src/lib.rs");
    let crate_id = strings.intern("horizon_world");

    let started = Instant::now();
    assert!(
        strings.flush(Side::Server, &tx),
        "definition fields queue for retry instead of dropping when the channel is full"
    );
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "queuing definitions while stalled must not block the caller"
    );
    assert_eq!(tx.pending_definitions(), 6);
    assert_eq!(tx.dropped_definitions(Side::Server), 0);

    // Ordinary live sample fields still drop without waiting while definitions are queued.
    let dropped_span = Field::SpanBlock(SpanBlock {
        side: Side::Server as i32,
        thread: thread_id,
        span: vec![span_id],
        parent: vec![0],
        wall_ms: vec![1.0],
        cpu_ms: vec![1.0],
        seen: vec![1],
        ..Default::default()
    });
    assert!(
        !tx.send(dropped_span),
        "live sample must drop rather than leapfrog pending string definitions"
    );
    assert_eq!(tx.dropped(Side::Server), 1);

    // Unblock the disk, intern more sample strings, and send dependent span and sample blocks.
    disk.release();

    let late_fn_id = strings.intern("horizon_world::chunk_gen");
    assert!(strings.flush_blocking(Side::Server, &tx));
    assert!(tx.send_blocking(Field::SpanBlock(SpanBlock {
        side: Side::Server as i32,
        thread: thread_id,
        span: vec![span_id],
        parent: vec![0],
        wall_ms: vec![2.5],
        cpu_ms: vec![2.0],
        seen: vec![1],
        ..Default::default()
    })));
    assert!(tx.send_blocking(Field::Samples(SampleProfile {
        side: Side::Server as i32,
        threads: vec![SampledThread {
            name: thread_id,
            units: 10,
            ..Default::default()
        }],
        functions: Some(Functions {
            name: vec![cpu_fn_id, alloc_fn_id, late_fn_id],
            file: vec![file_id, file_id, file_id],
            line: vec![10, 20, 30],
            crate_: vec![crate_id, crate_id, crate_id],
            addr: vec![0x1000, 0x2000, 0x3000],
        }),
        ..Default::default()
    })));
    assert!(tx.send(Field::Stop(Stop {
        side: Side::Server as i32,
        t: 10.0,
        ..Default::default()
    })));
    assert_eq!(tx.dropped_definitions(Side::Server), 0);
    drop(tx);
    writer.finish().unwrap();

    let mut inflated = Vec::new();
    GzDecoder::new(&disk.bytes.lock().unwrap()[..])
        .read_to_end(&mut inflated)
        .unwrap();
    let capture = Capture::decode(&inflated[..]).unwrap();

    let defined: HashMap<u32, &str> = capture
        .strings
        .iter()
        .map(|s| (s.id, s.text.as_str()))
        .collect();
    assert_eq!(capture.strings.len(), 7);
    assert!(
        capture
            .strings
            .iter()
            .enumerate()
            .all(|(i, s)| s.id == i as u32 + 1),
        "string definitions must preserve id order"
    );

    assert_eq!(capture.span_blocks.len(), 1);
    for block in &capture.span_blocks {
        assert!(defined.contains_key(&block.thread));
        for id in &block.span {
            assert!(defined.contains_key(id));
        }
    }

    assert_eq!(capture.samples.len(), 1);
    let profile = &capture.samples[0];
    for thread in &profile.threads {
        assert!(defined.contains_key(&thread.name));
    }
    let funcs = profile.functions.as_ref().unwrap();
    for &id in funcs.name.iter().chain(&funcs.file).chain(&funcs.crate_) {
        assert!(
            defined.contains_key(&id),
            "sample references string id {id} without a definition"
        );
    }
    assert_eq!(
        capture.stop[0]
            .overhead
            .unwrap_or_default()
            .dropped_messages,
        1
    );
}

#[test]
fn a_live_clone_can_queue_behind_a_stalled_flush_until_disconnect() {
    let disk = StalledDisk::default();
    let writer = WriterThread::spawn(disk.clone()).unwrap();
    let tx = writer.sender();
    for i in 0..CHANNEL_CAPACITY {
        assert!(tx.send(health(Side::Server, i as f64)));
    }
    let definition = |id| {
        Field::String(StringEntry {
            side: Side::Client as i32,
            id,
            text: format!("definition-{id}"),
        })
    };
    assert!(tx.send(definition(1)));
    let flusher = writer.sender();
    let flush = std::thread::spawn(move || flusher.send_blocking(health(Side::Server, 0.0)));
    let finish = std::thread::spawn(move || writer.finish());
    let (sent, received) = std::sync::mpsc::channel();
    let live = std::thread::spawn(move || {
        // The first definition has left the queue but cannot enter the full channel.
        while tx.pending_definitions() != 0 {
            std::thread::yield_now();
        }
        let _ = sent.send(tx.send(definition(2)));
    });
    let accepted = received.recv_timeout(Duration::from_secs(5));
    disk.release();
    live.join().unwrap();
    assert!(flush.join().unwrap());
    finish.join().unwrap().unwrap();
    assert_eq!(accepted, Ok(true));
    let mut inflated = Vec::new();
    GzDecoder::new(&disk.bytes.lock().unwrap()[..])
        .read_to_end(&mut inflated)
        .unwrap();
    let capture = Capture::decode(&inflated[..]).unwrap();
    assert_eq!(
        capture.strings.iter().map(|s| s.id).collect::<Vec<_>>(),
        [1, 2]
    );
}

#[test]
fn definition_retry_queue_is_bounded_and_counts_overflow() {
    let disk = StalledDisk::default();
    let writer = WriterThread::spawn(disk.clone()).unwrap();
    let tx = writer.sender();

    for i in 0..CHANNEL_CAPACITY {
        assert!(tx.send(health(Side::Server, i as f64)));
    }
    for i in 0..PENDING_DEFINITION_CAPACITY {
        assert!(
            tx.send(Field::String(StringEntry {
                side: Side::Server as i32,
                id: i as u32 + 1,
                text: format!("s{i}"),
            })),
            "definition {i} fits inside the bounded retry queue"
        );
    }
    for extra in 0..5 {
        assert!(
            !tx.send(Field::String(StringEntry {
                side: Side::Server as i32,
                id: (PENDING_DEFINITION_CAPACITY + extra + 1) as u32,
                text: format!("overflow-{extra}"),
            })),
            "definitions past the retry bound must drop to cap memory"
        );
    }
    assert_eq!(tx.pending_definitions(), PENDING_DEFINITION_CAPACITY);
    assert_eq!(tx.dropped_definitions(Side::Server), 5);
    assert_eq!(tx.dropped(Side::Server), 5);

    disk.release();
    assert!(tx.send(Field::Stop(Stop {
        side: Side::Server as i32,
        t: 5.0,
        ..Default::default()
    })));
    drop(tx);
    writer.finish().unwrap();

    let mut inflated = Vec::new();
    GzDecoder::new(&disk.bytes.lock().unwrap()[..])
        .read_to_end(&mut inflated)
        .unwrap();
    let capture = Capture::decode(&inflated[..]).unwrap();
    assert_eq!(capture.strings.len(), PENDING_DEFINITION_CAPACITY);
    assert_eq!(
        capture.stop[0]
            .overhead
            .unwrap_or_default()
            .dropped_messages,
        5
    );
}

struct FailingDisk;

impl Write for FailingDisk {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("disk full"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::other("disk full"))
    }
}

#[test]
fn writer_io_error_surfaces_closed_and_failed_state() {
    let writer = WriterThread::spawn(FailingDisk).unwrap();
    let tx = writer.sender();
    let result = writer.finish();
    assert!(result.is_err());
    assert!(tx.is_closed());
    assert!(tx.writer_failed());
    assert!(!tx.send(Field::String(StringEntry {
        side: Side::Server as i32,
        id: 1,
        text: "late".into(),
    })));
    assert_eq!(tx.dropped_definitions(Side::Server), 1);
}

#[test]
fn flush_blocking_attempts_every_entry_after_the_writer_closes() {
    let writer = WriterThread::spawn(FailingDisk).unwrap();
    let tx = writer.sender();
    assert!(writer.finish().is_err());
    let mut strings = Interner::default();
    strings.intern("one");
    strings.intern("two");
    strings.intern("three");
    assert!(!strings.flush_blocking(Side::Server, &tx));
    assert_eq!(
        tx.dropped_definitions(Side::Server),
        3,
        "entries behind the first failure are counted, not left uncounted in the interner"
    );
}
