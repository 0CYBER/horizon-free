use super::*;
use horizon_protocol::connection::Connection;
use std::sync::mpsc::{Receiver, Sender, channel};

#[derive(Debug, PartialEq)]
enum Seen {
    Packet(i32, Vec<u8>),
    Left(String),
    Closed,
}
struct Probe {
    seen: Sender<Seen>,
    /// The packet id answered with a kick.
    kick_on: Option<i32>,
    /// Sent at the first sweep.
    unprompted: Option<Vec<u8>>,
}
impl Session for Probe {
    fn packet(&mut self, id: i32, payload: Vec<u8>) -> Verdict {
        let _ = self.seen.send(Seen::Packet(id, payload));
        if self.kick_on == Some(id) {
            Verdict::Kick("kicked".into(), body(0x7f, 3))
        } else {
            Verdict::Go
        }
    }
    fn tick(&mut self, _: Instant) -> Option<Vec<u8>> {
        self.unprompted.take()
    }
    fn left(&mut self, reason: String) {
        let _ = self.seen.send(Seen::Left(reason));
    }
    fn closed(&mut self) {
        let _ = self.seen.send(Seen::Closed);
    }
}

/// A packet body: a one-byte id, then `len` bytes.
fn body(id: u8, len: usize) -> Vec<u8> {
    std::iter::once(id)
        .chain((0..len).map(|j| (j * 31 + usize::from(id)) as u8))
        .collect()
}
fn packet(body: &[u8]) -> (i32, Vec<u8>) {
    (i32::from(body[0]), body[1..].to_vec())
}

struct Served {
    outbox: Arc<Outbox>,
    pending: Arc<AtomicUsize>,
    seen: Receiver<Seen>,
}
impl Served {
    fn send(&self, bodies: Vec<Vec<u8>>, end: Option<End>) {
        let bodies: Vec<Body> = bodies.into_iter().map(Body::from).collect();
        let len: usize = bodies.iter().map(|b| charge(b.retained())).sum();
        self.pending.fetch_add(len, Ordering::Relaxed);
        self.outbox.send(bodies, end);
    }
    fn next(&self) -> Seen {
        self.seen.recv_timeout(Duration::from_secs(10)).unwrap()
    }
}
fn serve(
    server: Connection,
    probe: impl FnOnce(Sender<Seen>) -> Probe,
    timeout: Duration,
) -> Served {
    serve_with(server, probe, timeout, true)
}
fn serve_with(
    server: Connection,
    probe: impl FnOnce(Sender<Seen>) -> Probe,
    timeout: Duration,
    capped: bool,
) -> Served {
    let pending = Arc::new(AtomicUsize::new(0));
    let outbox = Outbox::new(pending.clone(), capped).unwrap();
    let (tx, seen) = channel();
    let (socket, reader, writer) = server.detach();
    adopt(
        socket,
        (reader, writer),
        outbox.clone(),
        Box::new(probe(tx)),
        timeout,
    );
    Served {
        outbox,
        pending,
        seen,
    }
}
fn quiet(seen: Sender<Seen>) -> Probe {
    Probe {
        seen,
        kick_on: None,
        unprompted: None,
    }
}

#[test]
#[ignore = "daily"]
fn a_socket_carries_packets_both_ways_in_order_then_disconnects() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut client = Connection::connect("127.0.0.1", port, Duration::from_secs(5)).unwrap();
    let mut server = Connection::from_stream(listener.accept().unwrap().0).unwrap();
    for c in [&mut client, &mut server] {
        c.set_compression(64);
        c.enable_encryption(&[5; 16]);
    }
    // The second arrives with the first, before the pool has the connection.
    client.send(&body(1, 10)).unwrap();
    client.send(&body(2, 10)).unwrap();
    assert_eq!(server.recv().unwrap(), packet(&body(1, 10)));
    let served = serve(server, quiet, Duration::from_secs(30));
    assert_eq!(served.next(), Seen::Packet(2, body(2, 10)[1..].to_vec()));
    // Small, compressed and shared (past 8 KiB) frames.
    let bodies: Vec<Vec<u8>> = (0..60)
        .map(|i| body(i as u8 + 3, [0, 63, 64, 300, 9000, 70_000][i % 6]))
        .collect();
    served.send(bodies.clone(), None);
    for b in &bodies {
        assert_eq!(client.recv().unwrap(), packet(b));
    }
    for i in 0..20u8 {
        client.send(&body(i + 3, 50)).unwrap();
    }
    for i in 0..20u8 {
        assert_eq!(
            served.next(),
            Seen::Packet(i32::from(i + 3), body(i + 3, 50)[1..].to_vec())
        );
    }
    assert_eq!(served.pending.load(Ordering::Relaxed), 0);
    served.send(vec![body(0x1d, 5)], Some(End::Disconnect));
    assert_eq!(client.recv().unwrap(), packet(&body(0x1d, 5)));
    assert!(client.recv().unwrap_err().is_end_of_stream());
    assert_eq!(served.next(), Seen::Left("Disconnected".into()));
    assert_eq!(served.next(), Seen::Closed);
}

/// Real packets of every size around the compression threshold and the length's
/// VarInt, some past what a shared frame is kept for.
fn run_packets(count: usize) -> Vec<Vec<u8>> {
    use horizon_protocol::entity_data::{Value, serializer};
    use horizon_protocol::packets::play::{self, Clientbound as C};
    [
        0usize, 1, 3, 20, 21, 22, 40, 60, 100, 300, 3000, 20_000, 2, 2, 7,
    ]
    .iter()
    .cycle()
    .take(count)
    .enumerate()
    .map(|(i, &n)| match i % 4 {
        // A packet every release has, small.
        3 => C::RotateHead(play::RotateHead {
            id: i as i32,
            head_yaw: i as i8,
        })
        .encode(),
        _ => C::SetEntityData(play::SetEntityData {
            id: i as i32,
            values: vec![(0, serializer::BYTE, Value::Byte(i as i8)); n],
        })
        .encode(),
    })
    .collect()
}

/// Everything a connection writes for `queue`, until it closes: the bytes on the wire.
fn wire(compression: Option<i32>, encrypted: bool, queue: impl FnOnce() -> Vec<Body>) -> Vec<u8> {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut raw = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    raw.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut server = Connection::from_stream(listener.accept().unwrap().0).unwrap();
    if let Some(t) = compression {
        server.set_compression(t);
    }
    if encrypted {
        server.enable_encryption(&[5; 16]);
    }
    let served = serve(server, quiet, Duration::from_secs(30));
    let bodies = queue();
    let len: usize = bodies.iter().map(|b| charge(b.retained())).sum();
    served.pending.fetch_add(len, Ordering::Relaxed);
    served.outbox.send(bodies, Some(End::Disconnect));
    let mut bytes = Vec::new();
    let _ = raw.read_to_end(&mut bytes);
    bytes
}

#[cfg(feature = "wire-fixture")]
#[test]
fn wire_fixture_compares_packet_bodies_independently_of_compression() {
    let session = |threshold: Option<i32>, changed: bool| {
        let bytes = wire(threshold, false, || {
            let mut packets = run_packets(12);
            if changed {
                packets[3][2] ^= 1;
            }
            packets.into_iter().map(Body::from).collect()
        });
        let dir = tempfile::tempdir().unwrap();
        let mut recorder =
            super::fixture::Recorder::open(dir.path().to_owned(), 1, threshold.map(|t| t as usize));
        recorder.frames(&bytes);
        recorder.stop(true);
        std::fs::read_to_string(dir.path().join("1.jsonl")).unwrap()
    };
    let plain = session(None, false);
    assert_eq!(plain, session(Some(64), false));
    let changed = session(Some(64), true);
    let entries = |s: &str| {
        s.lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let (a, b) = (entries(&plain), entries(&changed));
    assert_eq!(a[13]["packets"], 12);
    assert_eq!(a[13]["complete"], true);
    assert_eq!(&a[..4], &b[..4]);
    assert_ne!(a[4]["digest"], b[4]["digest"]);
    assert_eq!(a[5]["digest"], b[5]["digest"]);
    assert_ne!(a[5]["hash"], b[5]["hash"]);
}

/// A run of packets (`Body::Run`), framed packet by packet on the connection, is
/// written as the same bytes as the packets one by one: on the wire (no client
/// decoding in between), with and without compression and encryption, among bodies of
/// their own, with some packets that must be compressed in the middle of it, and for
/// several connections at once that share the chunks. (A client of an older release
/// takes the same per-packet framing; its session has no play state in a test.)
#[test]
fn a_run_is_written_as_its_packets_are() {
    use super::super::body::{Run, RunBuilder};
    let packets = run_packets(300);
    let mut builder = RunBuilder::default();
    for p in &packets {
        builder.push(p);
    }
    let chunks = builder.finish();
    assert!(
        chunks.len() > 1,
        "the packets span chunks ({})",
        chunks.len()
    );
    let own = |i: usize| Body::from(packets[i].clone());
    for compression in [None, Some(64)] {
        for encrypted in [false, true] {
            let by_bodies = wire(compression, encrypted, || {
                let mut all: Vec<Body> = packets.iter().cloned().map(Body::from).collect();
                all.insert(0, own(5));
                all.insert(packets.len() + 1, own(6));
                all
            });
            let by_runs = || {
                wire(compression, encrypted, || {
                    let mut all = vec![own(5)];
                    for chunk in &chunks {
                        all.push(Run::new(chunk, 0, chunk.mark()).into_body());
                    }
                    all.push(own(6));
                    all
                })
            };
            let what = format!("compression {compression:?}, encrypted {encrypted}");
            assert!(
                by_bodies.len() > 100,
                "{what}: the packets were written ({})",
                by_bodies.len()
            );
            // Four connections at once, one set of chunks: the same bytes each.
            let four: Vec<Vec<u8>> = std::thread::scope(|scope| {
                let handles: Vec<_> = (0..4).map(|_| scope.spawn(by_runs)).collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });
            for bytes in four {
                assert!(bytes == by_bodies, "{what}");
            }
        }
    }
}

/// A run is given to a client of this process (a memory connection) as its packets,
/// in order, when an older/other path reads the channel: the connection frames them.
#[test]
fn a_run_reaches_a_memory_client_as_its_packets() {
    use super::super::body::{Run, RunBuilder};
    let packets = run_packets(30);
    let mut builder = RunBuilder::default();
    for p in &packets {
        builder.push(p);
    }
    let chunks = builder.finish();
    let (a, b) = Pipe::pair();
    let mut client = Connection::local(a);
    let served = serve(Connection::local(b), quiet, Duration::from_secs(30));
    let queued: Vec<Body> = chunks
        .iter()
        .map(|chunk| Run::new(chunk, 0, chunk.mark()).into_body())
        .collect();
    let len: usize = queued.iter().map(|b| charge(b.retained())).sum();
    served.pending.fetch_add(len, Ordering::Relaxed);
    served.outbox.send(queued, None);
    for p in &packets {
        assert_eq!(client.recv().unwrap(), packet(p));
    }
}

#[test]
fn a_kick_goes_after_what_was_queued_and_ends_the_packets() {
    let (a, b) = Pipe::pair();
    let mut client = Connection::local(a);
    let probe = |seen| Probe {
        seen,
        kick_on: Some(9),
        unprompted: Some(body(0x21, 2)),
    };
    let served = serve(Connection::local(b), probe, Duration::from_secs(30));
    // The queued packet and the one the session sends of its own accord
    // are framed by different paths (`Outbox::take` and `Session::tick`
    // in `sweep`), so which of the two goes out first is the sweep's
    // timing, not an order the pool promises: take both, then tell them
    // apart. The kick still has to come after the queued one.
    served.send(vec![body(3, 10)], None);
    // The first worker sweep may send the session's unsolicited packet
    // before the test queues its packet. Both must arrive before the kick,
    // but these independent producers have no ordering between them.
    let mut received = [client.recv().unwrap(), client.recv().unwrap()];
    received.sort();
    assert_eq!(received, [packet(&body(3, 10)), packet(&body(0x21, 2))]);
    client.send(&body(9, 1)).unwrap();
    client.send(&body(10, 1)).unwrap();
    assert_eq!(client.recv().unwrap(), packet(&body(0x7f, 3)));
    assert!(client.recv().is_err());
    assert_eq!(served.next(), Seen::Packet(9, body(9, 1)[1..].to_vec()));
    assert_eq!(served.next(), Seen::Left("kicked".into()));
    assert_eq!(served.next(), Seen::Closed);
    // Nothing after the kick, and nothing queued once closed.
    assert!(served.seen.try_recv().is_err());
    assert!(served.outbox.push(vec![body(4, 1).into()], None).is_none());
}

#[test]
fn a_silent_client_times_out() {
    let (a, b) = Pipe::pair();
    let mut client = Connection::local(a);
    let served = serve(Connection::local(b), quiet, Duration::from_millis(300));
    assert_eq!(served.next(), Seen::Left("Timed out".into()));
    assert_eq!(served.next(), Seen::Closed);
    assert!(client.recv().is_err());
}

/// A client that reads nothing holds its disconnect unwritten; a close
/// then ends the connection at once.
#[test]
#[ignore = "daily"]
fn a_close_ends_a_disconnect_the_client_does_not_take() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = Connection::connect("127.0.0.1", port, Duration::from_secs(5)).unwrap();
    let mut socket = listener.accept().unwrap().0;
    socket.set_nonblocking(true).unwrap();
    // Windows may buffer an entire large first write. Establish actual backpressure with
    // small framed writes before adoption, rather than assuming the batch below fills it.
    let fill = horizon_protocol::frame::encode(&body(0, 65535), None).unwrap();
    let mut filled = 0;
    let mut offset = 0;
    let fill_until = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < fill_until, "socket prefill timed out");
        match socket.write(&fill[offset..]) {
            Ok(n) => {
                assert!(n > 0, "socket closed during prefill");
                filled += n;
                assert!(filled < MAX_PENDING, "socket did not apply backpressure");
                offset = (offset + n) % fill.len();
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => panic!("socket prefill: {e}"),
        }
    }
    socket.set_nonblocking(false).unwrap();
    let server = Connection::from_stream(socket).unwrap();
    let served = serve(server, quiet, Duration::from_secs(30));
    // Fill the socket until the outbox waits. A fixed amount may all go
    // through: Windows takes a write of any size whole while its buffer
    // has room.
    let full = || {
        std::thread::sleep(Duration::from_millis(50));
        served.pending.load(Ordering::Relaxed) > 0
    };
    for i in 0..=u8::MAX {
        if full() && full() && full() {
            break;
        }
        assert!(i < u8::MAX, "the socket took everything");
        served.send(vec![body(i, 1 << 20)], None);
    }
    served.send(Vec::new(), Some(End::Disconnect));
    std::thread::sleep(Duration::from_millis(300));
    assert!(served.seen.try_recv().is_err(), "still writing");
    served.send(Vec::new(), Some(End::Close));
    assert_eq!(served.next(), Seen::Left("Disconnected".into()));
    assert_eq!(served.next(), Seen::Closed);
    drop(client);
}

#[test]
fn a_close_or_too_much_queued_drops_what_waits() {
    for overflow in [false, true] {
        let (a, b) = Pipe::pair();
        let mut client = Connection::local(a);
        let served = serve(Connection::local(b), quiet, Duration::from_secs(30));
        if overflow {
            served.pending.store(MAX_PENDING, Ordering::Relaxed);
            served.send(vec![body(3, 10)], None);
        } else {
            served.send(Vec::new(), Some(End::Close));
        }
        assert!(client.recv().is_err());
        assert_eq!(served.next(), Seen::Left("Disconnected".into()));
        assert_eq!(served.next(), Seen::Closed);
    }
}

/// A client in this process takes a join's whole first view at once: queued past the
/// limit, it is served and stays connected.
#[test]
fn an_uncapped_connection_outlasts_too_much_queued() {
    let (a, b) = Pipe::pair();
    let mut client = Connection::local(a);
    let served = serve_with(Connection::local(b), quiet, Duration::from_secs(30), false);
    served.pending.store(MAX_PENDING, Ordering::Relaxed);
    served.send(vec![body(3, 10)], None);
    assert_eq!(client.recv().unwrap().0, 3);
    assert!(served.seen.try_recv().is_err());
}

#[test]
fn read_budget_yields_to_peer_and_sweeps_then_drains_without_stall() {
    struct RecordingSession {
        packets: Arc<Mutex<Vec<i32>>>,
        ticks: Arc<AtomicUsize>,
        disconnected: Arc<AtomicUsize>,
    }
    impl Session for RecordingSession {
        fn packet(&mut self, id: i32, _: Vec<u8>) -> Verdict {
            self.packets.lock().unwrap().push(id);
            Verdict::Go
        }
        fn tick(&mut self, _: Instant) -> Option<Vec<u8>> {
            self.ticks.fetch_add(1, Ordering::Relaxed);
            None
        }
        fn left(&mut self, _: String) {
            self.disconnected.fetch_add(1, Ordering::Relaxed);
        }
        fn closed(&mut self) {}
    }

    enum ClientEnd {
        Tcp(std::net::TcpStream),
        Memory(Connection),
    }
    impl ClientEnd {
        fn send_burst(&mut self, ids: &[i32]) {
            match self {
                Self::Tcp(stream) => {
                    let mut framed = Vec::new();
                    for &id in ids {
                        framed.extend_from_slice(
                            &horizon_protocol::frame::encode(&body(id as u8, 4), None).unwrap(),
                        );
                    }
                    stream.write_all(&framed).unwrap();
                }
                Self::Memory(conn) => {
                    for &id in ids {
                        conn.send(&body(id as u8, 4)).unwrap();
                    }
                }
            }
        }
    }

    const TOTAL: usize = MAX_PACKETS_PER_TURN * 3 + 15;
    let expected_a: Vec<i32> = (0..TOTAL).map(|i| (i % 120) as i32).collect();

    for use_tcp in [true, false] {
        let mut poll = Poll::new().unwrap();
        let worker = Arc::new(Worker {
            waker: Waker::new(poll.registry(), WAKER).unwrap(),
            inbox: Mutex::default(),
            load: AtomicUsize::new(0),
        });
        let mut state = WorkerLoop::new(Instant::now());

        let make_pair = || -> (ClientEnd, Connection) {
            if use_tcp {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
                client.set_nodelay(true).unwrap();
                let server = Connection::from_stream(listener.accept().unwrap().0).unwrap();
                (ClientEnd::Tcp(client), server)
            } else {
                let (a, b) = Pipe::pair();
                (
                    ClientEnd::Memory(Connection::local(a)),
                    Connection::local(b),
                )
            }
        };

        let (mut client_a, server_a) = make_pair();
        let (mut client_b, server_b) = make_pair();

        let packets_a = Arc::new(Mutex::new(Vec::new()));
        let ticks_a = Arc::new(AtomicUsize::new(0));
        let disconnected_a = Arc::new(AtomicUsize::new(0));
        let packets_b = Arc::new(Mutex::new(Vec::new()));
        let ticks_b = Arc::new(AtomicUsize::new(0));
        let disconnected_b = Arc::new(AtomicUsize::new(0));

        for (server, packets, ticks, disconnected) in [
            (
                server_a,
                packets_a.clone(),
                ticks_a.clone(),
                disconnected_a.clone(),
            ),
            (
                server_b,
                packets_b.clone(),
                ticks_b.clone(),
                disconnected_b.clone(),
            ),
        ] {
            let (socket, reader, writer) = server.detach();
            let outbox = Arc::new(Outbox {
                #[cfg(any(test, feature = "test-payload-probe"))]
                probe: std::array::from_fn(|_| AtomicUsize::new(0)),
                queue: Mutex::default(),
                pending: Arc::default(),
                capped: true,
                worker: worker.clone(),
            });
            worker.load.fetch_add(1, Ordering::Relaxed);
            let adopted = Adopted {
                socket,
                reader,
                writer,
                outbox,
                session: Box::new(RecordingSession {
                    packets,
                    ticks,
                    disconnected,
                }),
                timeout: Duration::from_secs(30),
            };
            if worker.post(|i| i.adopt.push(adopted)) {
                worker.wake();
            }
        }

        // Adopt and register both connections on this single worker.
        state.step(&mut poll, &worker);
        assert_eq!(state.conns.len(), 2);

        // Send a single burst exceeding MAX_PACKETS_PER_TURN on A, plus one packet on B.
        client_a.send_burst(&expected_a);
        client_b.send_burst(&[0x55]);

        let mut prev_a = 0usize;
        let mut b_seen_while_a_pending = false;
        let mut sweep_ran_while_a_pending = false;
        let mut triggered_sweep = false;
        let started = Instant::now();

        for _ in 0..32 {
            state.step(&mut poll, &worker);
            let count_a = packets_a.lock().unwrap().len();
            let delta_a = count_a - prev_a;
            assert!(
                delta_a <= MAX_PACKETS_PER_TURN,
                "use_tcp={use_tcp}: single turn delivered {delta_a} > {MAX_PACKETS_PER_TURN}"
            );
            prev_a = count_a;

            if count_a > 0 && count_a < TOTAL {
                if !packets_b.lock().unwrap().is_empty() {
                    b_seen_while_a_pending = true;
                }
                if ticks_a.load(Ordering::Relaxed) > 0 && ticks_b.load(Ordering::Relaxed) > 0 {
                    sweep_ran_while_a_pending = true;
                }
                if !triggered_sweep {
                    assert!(
                        !state.pending_reads.is_empty(),
                        "use_tcp={use_tcp}: budget yield must queue a re-poll"
                    );
                    // Trigger a sweep on the next turn while A still has buffered packets.
                    state.sweep_at = Instant::now();
                    triggered_sweep = true;
                } else {
                    // Push sweep_at far ahead so draining the rest of A proves zero-timeout
                    // re-poll continuation with no new edge event and no sweep wake.
                    state.sweep_at = Instant::now() + Duration::from_secs(60);
                }
            }

            if count_a == TOTAL
                && packets_b.lock().unwrap().len() == 1
                && state.pending_reads.is_empty()
            {
                break;
            }
        }

        assert!(
            started.elapsed() < Duration::from_secs(5),
            "use_tcp={use_tcp}: draining remaining buffered bytes stalled"
        );
        assert_eq!(disconnected_a.load(Ordering::Relaxed), 0);
        assert_eq!(disconnected_b.load(Ordering::Relaxed), 0);
        assert!(
            b_seen_while_a_pending,
            "use_tcp={use_tcp}: peer connection B was starved until A finished"
        );
        assert!(
            sweep_ran_while_a_pending,
            "use_tcp={use_tcp}: sweeps were starved until A finished"
        );
        assert_eq!(*packets_a.lock().unwrap(), expected_a);
        assert_eq!(*packets_b.lock().unwrap(), vec![0x55]);
        assert!(state.pending_reads.is_empty());

        for c in state.conns.drain(..).flatten() {
            c.close(poll.registry(), &worker);
        }
    }
}
