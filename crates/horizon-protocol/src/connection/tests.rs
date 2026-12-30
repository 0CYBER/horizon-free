use super::*;
use crate::packets::{custom_payload::CustomPayload, play::Clientbound};
use std::net::TcpListener;

#[test]
fn ipv4_first_keeps_each_familys_order() {
    let a = |s: &str| s.parse::<SocketAddr>().unwrap();
    let resolved = vec![
        a("[2001:db8::1]:25565"),
        a("192.0.2.1:25565"),
        a("[2001:db8::2]:25565"),
        a("10.0.0.1:25565"),
    ];
    assert_eq!(
        ipv4_first(resolved),
        [
            a("192.0.2.1:25565"),
            a("10.0.0.1:25565"),
            a("[2001:db8::1]:25565"),
            a("[2001:db8::2]:25565"),
        ]
    );
}

/// Moves every place a block update or a chunk forget names one chunk along X, and drops sounds.
struct EastAndQuiet;
impl ClientboundRewriter for EastAndQuiet {
    fn wants(&self, id: i32) -> bool {
        use crate::ids::play::clientbound::*;
        [BLOCK_UPDATE, FORGET_LEVEL_CHUNK, SOUND].contains(&id)
    }
    fn rewrite(&self, packet: &mut crate::packets::play::Clientbound) -> bool {
        if matches!(packet, crate::packets::play::Clientbound::Sound(_)) {
            return false;
        }
        crate::places::places_mut(packet, |place| match place {
            crate::places::Place::Block(p) => p[0] += 16,
            crate::places::Place::Chunk { x, .. } => *x += 1,
            _ => {}
        });
        true
    }
}

/// A registered channel's payload past the discard cap of an unregistered one (1 MiB) reaches
/// the rewriter on the prepared path: it is decoded with the connection's codecs.
#[test]
fn a_rewriter_reads_a_large_registered_payload() {
    use crate::packets::custom_payload::{PayloadCodecs, PayloadFlow, PayloadProtocol};
    struct Mark;
    impl ClientboundRewriter for Mark {
        fn wants(&self, id: i32) -> bool {
            id == crate::ids::play::clientbound::CUSTOM_PAYLOAD
        }
        fn rewrite(&self, packet: &mut Clientbound) -> bool {
            if let Clientbound::CustomPayload(p) = packet {
                p.data.push(7);
            }
            true
        }
    }
    let codecs = Arc::new(PayloadCodecs::from_channels([(
        "test:big".into(),
        PayloadProtocol::Play,
        PayloadFlow::ToClient,
    )]));
    let size = crate::packets::custom_payload::CLIENTBOUND_LIMIT + 1;
    let body = Clientbound::CustomPayload(CustomPayload {
        channel: "test:big".into(),
        data: vec![1; size],
    })
    .try_encode_with_payload_codecs(&codecs)
    .unwrap();
    let mut w = writer(false);
    let prepared = w.contents(&body).unwrap();
    // Without the codecs the payload is refused as an unregistered one would be.
    w.set_rewriter(Arc::new(Mark), None);
    assert!(w.rewritten_contents(&prepared).is_err());
    w.set_rewriter(Arc::new(Mark), Some(codecs.clone()));
    let out = w.rewritten_contents(&prepared).unwrap().remove(0);
    let body = match crate::frame::body(
        &out,
        if w.memory { None } else { w.threshold },
        &mut crate::frame::Inflater::default(),
    )
    .unwrap()
    {
        crate::frame::Body::Plain(start) => out[start..].to_vec(),
        crate::frame::Body::Inflated(body) => body,
    };
    let mut r = crate::buf::Reader::new(&body);
    let id = r.varint().unwrap();
    let packet =
        Clientbound::decode_with_payload_codecs(id, &body[body.len() - r.remaining()..], &codecs)
            .unwrap();
    assert!(matches!(packet, Clientbound::CustomPayload(p) if p.data.len() == size + 1));
}

/// A published body for an older client is in that client's numbering: the rewriter reads it
/// under this release's id and what it makes goes back down. 1.21.5 numbers custom_payload
/// 26, one up from pinned 26.4's 25 (1.21.4's 25 is the pinned one now).
#[test]
fn a_rewriter_reads_an_older_clients_published_payload() {
    struct Mark;
    impl ClientboundRewriter for Mark {
        fn wants(&self, id: i32) -> bool {
            id == crate::ids::play::clientbound::CUSTOM_PAYLOAD
        }
        fn rewrite(&self, packet: &mut Clientbound) -> bool {
            if let Clientbound::CustomPayload(p) = packet {
                p.data.push(7);
            }
            true
        }
    }
    let version = crate::adapter::ServerVersion::V1_21_5;
    let body = Clientbound::CustomPayload(CustomPayload {
        channel: "test:small".into(),
        data: vec![1, 2],
    })
    .encode();
    let down = version
        .clientbound_body_down(crate::State::Play, body)
        .unwrap();
    let older_id = crate::buf::Reader::new(&down).varint().unwrap();
    assert_ne!(older_id, crate::ids::play::clientbound::CUSTOM_PAYLOAD);
    let mut w = writer(false);
    w.older_client = Some(Arc::new(crate::adapter::ClientSession::in_play(version)));
    w.set_rewriter(Arc::new(Mark), None);
    let prepared = w.contents(&down).unwrap();
    let out = w.rewritten_contents(&prepared).unwrap().remove(0);
    let threshold = if w.memory { None } else { w.threshold };
    let body = match crate::frame::body(&out, threshold, &mut crate::frame::Inflater::default())
        .unwrap()
    {
        crate::frame::Body::Plain(start) => out[start..].to_vec(),
        crate::frame::Body::Inflated(body) => body,
    };
    let mut r = crate::buf::Reader::new(&body);
    assert_eq!(r.varint().unwrap(), older_id);
    let packet = Clientbound::decode(
        crate::ids::play::clientbound::CUSTOM_PAYLOAD,
        &body[body.len() - r.remaining()..],
    )
    .unwrap();
    assert!(matches!(packet, Clientbound::CustomPayload(p) if p.data == [1, 2, 7]));
}

/// A rewriter that turns an older client's published payload into another packet, whose
/// layout differs by release (an entity's velocity): the prepared route adapts it to the
/// client's release as `for_client` does, not only its id.
#[test]
fn a_rewritten_payload_becomes_the_older_clients_own_packet() {
    use crate::packets::play::AddEntity;
    fn spawn() -> Clientbound {
        Clientbound::AddEntity(AddEntity {
            id: 5,
            uuid: 9,
            // Pinned 100 has no 1.21.4 counterpart (the spawn would be dropped); 1 maps to 1.
            kind: 1,
            position: [1.5, 64.0, -3.25],
            velocity: [0.25, 0.5, -0.125],
            pitch: 0,
            yaw: 64,
            head_yaw: 64,
            data: 0,
        })
    }
    struct Spawn;
    impl ClientboundRewriter for Spawn {
        fn wants(&self, id: i32) -> bool {
            id == crate::ids::play::clientbound::CUSTOM_PAYLOAD
        }
        fn rewrite(&self, packet: &mut Clientbound) -> bool {
            *packet = spawn();
            true
        }
    }
    let version = crate::adapter::ServerVersion::V1_21_4;
    let session = Arc::new(crate::adapter::ClientSession::in_play(version));
    let payload = Clientbound::CustomPayload(CustomPayload {
        channel: "test:small".into(),
        data: vec![1, 2],
    })
    .encode();
    let down = version
        .clientbound_body_down(crate::State::Play, payload)
        .unwrap();
    let mut w = writer(false);
    w.older_client = Some(session.clone());
    w.set_rewriter(Arc::new(Spawn), None);
    let prepared = w.contents(&down).unwrap();
    let out = w.rewritten_contents(&prepared).unwrap();
    let expected: Vec<_> = session
        .clientbound_all(&spawn().encode())
        .unwrap()
        .iter()
        .map(|body| w.contents(body).unwrap())
        .collect();
    assert!(!expected.is_empty());
    assert_eq!(out.iter().map(|c| c.to_vec()).collect::<Vec<_>>(), expected);
    // Not just the id renumbered: the older layout differs from this release's.
    let renumbered = version
        .clientbound_body_down(crate::State::Play, spawn().encode())
        .unwrap();
    assert_ne!(expected[0], w.contents(&renumbered).unwrap());
}

/// Prepared contents, compressed or not, go through the rewriter as a body does: rewritten,
/// dropped, or the same bytes when it doesn't want them.
#[test]
fn a_rewriter_sees_prepared_contents_too() {
    use crate::packets::play::{BlockUpdate, SetChunkCacheCenter, Sound};
    let mut w = writer(false);
    let center = w
        .contents(&Clientbound::SetChunkCacheCenter(SetChunkCacheCenter { x: 2, z: 3 }).encode())
        .unwrap();
    assert!(matches!(
        w.rewritten_contents(&center).unwrap()[..],
        [std::borrow::Cow::Borrowed(_)]
    ));
    w.set_rewriter(Arc::new(EastAndQuiet), None);
    assert!(
        matches!(&w.rewritten_contents(&center).unwrap()[..], [std::borrow::Cow::Borrowed(b)] if *b == &center[..])
    );
    let block = Clientbound::BlockUpdate(BlockUpdate {
        pos: [6, 64, 2],
        state: 1,
    })
    .encode();
    let moved = Clientbound::BlockUpdate(BlockUpdate {
        pos: [22, 64, 2],
        state: 1,
    })
    .encode();
    let prepared = w.contents(&block).unwrap();
    let out = w.rewritten_contents(&prepared).unwrap().remove(0);
    assert_eq!(&out[..], &w.contents(&moved).unwrap()[..]);
    // Over the threshold the contents are compressed: still read and rewritten.
    w.threshold = Some(1);
    let prepared = w.contents(&block).unwrap();
    let out = w.rewritten_contents(&prepared).unwrap().remove(0);
    assert_eq!(&out[..], &w.contents(&moved).unwrap()[..]);
    let sound = Clientbound::Sound(Sound {
        sound: (1, None),
        source: 0,
        x: 0,
        y: 0,
        z: 0,
        volume: 1.0,
        pitch: 1.0,
        seed: 0,
    })
    .encode();
    assert!(
        w.rewritten_contents(&w.contents(&sound).unwrap())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_rewriter_changes_or_drops_what_it_wants_and_leaves_the_rest() {
    use crate::packets::play::{BlockUpdate, SetChunkCacheCenter, Sound};
    let mut w = writer(false);
    let center = Clientbound::SetChunkCacheCenter(SetChunkCacheCenter { x: 2, z: 3 }).encode();
    assert!(w.for_client_is_plain());
    w.set_rewriter(Arc::new(EastAndQuiet), None);
    assert!(!w.for_client_is_plain());
    let block = Clientbound::BlockUpdate(BlockUpdate {
        pos: [6, 64, 2],
        state: 1,
    })
    .encode();
    let out = w.for_client(&block).unwrap();
    let mut r = crate::buf::Reader::new(&out[0]);
    let id = r.varint().unwrap();
    let moved = Clientbound::decode(id, &out[0][out[0].len() - r.remaining()..]).unwrap();
    assert!(matches!(moved, Clientbound::BlockUpdate(b) if b.pos == [22, 64, 2]));
    // Not wanted: the same bytes, not decoded again.
    let out = w.for_client(&center).unwrap();
    assert!(matches!(&out[..], [std::borrow::Cow::Borrowed(b)] if *b == &center[..]));
    let sound = Clientbound::Sound(Sound {
        sound: (1, None),
        source: 0,
        x: 0,
        y: 0,
        z: 0,
        volume: 1.0,
        pitch: 1.0,
        seed: 0,
    })
    .encode();
    assert!(w.for_client(&sound).unwrap().is_empty());
}

fn writer(encrypted: bool) -> ConnWriter {
    ConnWriter {
        memory: false,
        #[cfg(windows)]
        write_limit: None,
        stream: Stream::Detached,
        encrypt: encrypted.then(|| Cfb8::new(&[7; 16], &[9; 16])),
        threshold: Some(256),
        counters: Arc::default(),
        adapter: None,
        older_client: None,
        rewriter: None,
        rewriter_codecs: None,
    }
}

/// A body under the compression threshold framed in place is the frame the general path
/// makes of it (`contents`, then `frame_into`), byte for byte, encrypted or not, with the
/// counters of the same frames, across the lengths where the VarInt grows a byte.
#[test]
fn a_small_body_framed_in_place_is_its_general_frame() {
    for encrypted in [false, true] {
        let (mut general, mut small) = (writer(encrypted), writer(encrypted));
        let (mut want, mut got) = (Vec::new(), Vec::new());
        for len in [0, 1, 5, 62, 63, 64, 126, 127, 128, 200, 254, 255] {
            let body: Vec<u8> = (0..len).map(|i| (i * 7 + len) as u8).collect();
            let contents = general.contents(&body).unwrap();
            general.frame_into(&contents, &mut want);
            small.frame_small_into(&body, &mut got);
            assert_eq!(got, want, "length {len}, encrypted {encrypted}");
        }
        let counted = |w: &ConnWriter| {
            (
                w.counters.sent.load(Ordering::Relaxed),
                w.counters.bytes_out.load(Ordering::Relaxed),
            )
        };
        assert_eq!(counted(&small), counted(&general));
        // A run framed with its counters given once adds up to the same.
        let mut tallied = writer(encrypted);
        let (mut bytes, mut frames, mut out) = (0, 0, Vec::new());
        for len in [3, 130, 3] {
            bytes += tallied.frame_small_uncounted(&vec![1; len], &mut out);
            frames += 1;
        }
        tallied.count_frames(frames, bytes);
        assert_eq!(
            tallied.counters.bytes_out.load(Ordering::Relaxed),
            out.len() as i64
        );
        assert_eq!(tallied.counters.sent.load(Ordering::Relaxed), 3);
    }
}

/// What a small frame costs by each path, for the pull request's numbers: run with
/// `cargo test --release -p horizon-protocol --lib -- --ignored --nocapture frame_cost`.
#[test]
#[ignore = "daily"]
fn frame_cost() {
    let body = vec![0x2Fu8; 50];
    let n = 2_000_000;
    let time = |name: &str, f: &mut dyn FnMut(&mut ConnWriter, &mut Vec<u8>)| {
        let mut w = writer(false);
        let mut out = Vec::new();
        let start = Instant::now();
        for i in 0..n {
            if i % 4096 == 0 {
                out.clear();
            }
            f(&mut w, &mut out);
        }
        println!(
            "{name}: {:.1} ns a frame",
            start.elapsed().as_nanos() as f64 / n as f64
        );
    };
    time("general (contents, then frame_into)", &mut |w, out| {
        let contents = w.contents(&body).unwrap();
        w.frame_into(&contents, out);
    });
    time("in place (frame_small_into)", &mut |w, out| {
        w.frame_small_into(&body, out);
    });
    // Counted once for each run of 256 frames, as `frame_drain` does.
    let mut tally = (0, 0);
    time("in place, counted once a run", &mut |w, out| {
        tally.1 += w.frame_small_uncounted(&body, out);
        tally.0 += 1;
        if tally.0 == 256 {
            w.count_frames(tally.0, tally.1);
            tally = (0, 0);
        }
    });
}

fn peer(c: &Connection) -> SocketAddr {
    match &c.reader.stream {
        Stream::Tcp(s) => s.peer_addr().unwrap(),
        Stream::Memory(_) | Stream::Detached => panic!("not a socket"),
    }
}

/// Binds `[::1]`, or `None` where the machine has no IPv6 loopback.
fn ipv6_loopback() -> Option<TcpListener> {
    let listener = TcpListener::bind("[::1]:0");
    if listener.is_err() {
        eprintln!("skipped: no IPv6 loopback");
    }
    listener.ok()
}

#[test]
#[ignore = "daily"]
fn connects_to_ipv4_although_the_resolver_lists_ipv6_first() {
    // Both listen, as with a server whose IPv6 address accepts and then resets.
    let Some(v6_listener) = ipv6_loopback() else {
        return;
    };
    let v4_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let v6 = v6_listener.local_addr().unwrap();
    let v4 = v4_listener.local_addr().unwrap();
    let c = Connection::connect_addresses("test", vec![v6, v4], Duration::from_secs(5)).unwrap();
    assert_eq!(peer(&c), v4);
}

#[test]
#[ignore = "daily"]
fn falls_back_to_ipv6_when_ipv4_refuses() {
    let Some(v6_listener) = ipv6_loopback() else {
        return;
    };
    let v6 = v6_listener.local_addr().unwrap();
    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let c =
        Connection::connect_addresses("test", vec![v6, closed], Duration::from_secs(5)).unwrap();
    assert_eq!(peer(&c), v6);
}

#[test]
#[ignore = "daily"]
fn a_dead_address_does_not_hold_up_the_next() {
    // A controlled pending dial cannot be intercepted by a VPN or proxy.
    let held_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = held_listener.local_addr().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let live = listener.local_addr().unwrap();
    let start = Instant::now();
    let mut entered = false;
    let stream = dial::connect_with(
        vec![dead, live],
        Duration::from_secs(10),
        |poll, i, addr| {
            if addr == dead {
                entered = true;
                // Keep a socket alive without registering a completion for it.
                mio::net::TcpStream::connect(addr)
            } else {
                dial::start(poll, i, addr)
            }
        },
    )
    .unwrap();
    let c = Connection::from_stream(stream).unwrap();
    assert!(entered);
    assert_eq!(peer(&c), live);
    assert!(
        start.elapsed() >= ATTEMPT_DELAY && start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

#[test]
#[ignore = "daily"]
fn every_failure_reports_the_first_address() {
    let closed = |_| {
        TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
    };
    let error = |host, addrs| {
        Connection::connect_addresses(host, addrs, Duration::from_secs(5))
            .err()
            .unwrap()
            .to_string()
    };
    let refused = error("test", (0..3).map(closed).collect());
    assert!(refused.starts_with("Connection refused"), "{refused}");
    assert_eq!(error("nowhere", Vec::new()), "Unknown host nowhere");
}

#[test]
fn an_address_list_with_no_host_is_an_unknown_host() {
    let unknown = Connection::connect_addresses("nowhere", Vec::new(), Duration::from_secs(5))
        .err()
        .unwrap();
    assert!(unknown.is_unknown_host(), "{unknown}");
    assert_eq!(unknown.to_string(), "Unknown host nowhere");
    assert!(!Error::new("Connection refused: refused").is_unknown_host());
}

#[test]
#[ignore = "daily"]
fn a_silent_peer_times_out_and_a_closed_one_ends_the_stream() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut c = Connection::connect("127.0.0.1", port, Duration::from_secs(5)).unwrap();
    let (server, _) = listener.accept().unwrap();
    c.reader
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let silent = c.recv().unwrap_err();
    assert!(silent.is_timed_out(), "{silent}");
    assert_eq!(silent.to_string(), "Timed out");
    drop(server);
    let closed = c.recv().unwrap_err();
    assert!(closed.is_end_of_stream(), "{closed}");
}

#[test]
#[ignore = "daily"]
fn loopback_with_compression_and_encryption() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut c = Connection::from_stream(stream).unwrap();
        let (id, payload) = c.recv().unwrap();
        assert_eq!((id, payload.as_slice()), (0, &b"plain"[..]));
        c.enable_encryption(&[7; 16]);
        c.set_compression(64);
        let (id, payload) = c.recv().unwrap();
        assert_eq!((id, payload.len()), (5, 1000));
        let mut body = vec![9];
        body.extend_from_slice(b"reply");
        c.send(&body).unwrap();
    });
    let mut c = Connection::connect("127.0.0.1", port, Duration::from_secs(5)).unwrap();
    let mut body = vec![0];
    body.extend_from_slice(b"plain");
    c.send(&body).unwrap();
    c.enable_encryption(&[7; 16]);
    c.set_compression(64);
    let mut big = vec![5];
    big.extend(std::iter::repeat_n(3u8, 1000));
    c.send(&big).unwrap();
    let (id, payload) = c.recv().unwrap();
    assert_eq!((id, payload.as_slice()), (9, &b"reply"[..]));
    server.join().unwrap();
}

#[test]
fn fragmented_plain_frame_header_and_following_packet() {
    let (pipe, _peer) = Pipe::pair();
    let mut connection = Connection::local(pipe);
    connection.reader.memory = false;
    let payload: Vec<u8> = (0..300).map(|i| i as u8).collect();
    let mut body = vec![0xac, 0x02]; // Packet id 300, two-byte VarInt.
    body.extend_from_slice(&payload);
    let mut framed = frame::encode(&body, None).unwrap();
    framed.extend(frame::encode(&[7, 9, 8], None).unwrap());

    for chunk in [&framed[..1], &framed[1..2]] {
        let mut input = chunk;
        assert_eq!(
            connection.reader.read_from(&mut input).unwrap(),
            chunk.len()
        );
        assert!(connection.reader.buffered().unwrap().is_none());
    }
    assert_eq!(
        connection.reader.next_header().unwrap(),
        Some((2, body.len()))
    );
    let mut remaining = &framed[2..];
    assert_eq!(
        connection.reader.read_from(&mut remaining).unwrap(),
        framed.len() - 2
    );
    assert_eq!(connection.reader.buffered().unwrap(), Some((300, payload)));
    assert_eq!(connection.reader.buffered().unwrap(), Some((7, vec![9, 8])));
    assert!(connection.reader.buffered().unwrap().is_none());
    assert_eq!(
        connection.reader.counters.received.load(Ordering::Relaxed),
        2
    );
}

#[test]
fn a_drained_reader_releases_a_burst_sized_buffer() {
    let (pipe, _peer) = Pipe::pair();
    let mut connection = Connection::local(pipe);
    connection.reader.memory = false;
    let big: Vec<u8> = (0..(1 << 20)).map(|i| (i % 251) as u8).collect();
    let mut body = vec![0xac, 0x02]; // Packet id 300, two-byte VarInt.
    body.extend_from_slice(&big);
    let framed = frame::encode(&body, None).unwrap();
    assert!(framed.len() > (1 << 20));
    let mut input = &framed[..];
    while connection.reader.read_from(&mut input).unwrap() > 0 {}
    assert!(
        connection.reader.buffer.capacity() > (1 << 20),
        "the burst was buffered whole"
    );
    assert_eq!(connection.reader.buffered().unwrap(), Some((300, big)));
    assert_eq!(
        connection.reader.buffer.capacity(),
        0,
        "a drained burst buffer is released, not retained for the connection's life"
    );
    // The next frame after the release still decodes byte for byte.
    let small = frame::encode(&[7, 9, 8], None).unwrap();
    let mut small_input = &small[..];
    while connection.reader.read_from(&mut small_input).unwrap() > 0 {}
    assert_eq!(connection.reader.buffered().unwrap(), Some((7, vec![9, 8])));
}

#[test]
fn a_buffer_at_or_below_the_release_capacity_is_kept_when_drained() {
    let (pipe, _peer) = Pipe::pair();
    let mut connection = Connection::local(pipe);
    connection.reader.memory = false;
    let body: Vec<u8> = std::iter::once(42)
        .chain((0..256_000).map(|i| (i % 251) as u8))
        .collect();
    let framed = frame::encode(&body, None).unwrap();
    assert!(framed.len() <= (1 << 20));
    let mut input = &framed[..];
    while connection.reader.read_from(&mut input).unwrap() > 0 {}
    let capacity = connection.reader.buffer.capacity();
    assert!(capacity > 0 && capacity <= RELEASE_CAPACITY, "{capacity}");
    assert_eq!(
        connection
            .reader
            .buffered()
            .unwrap()
            .map(|(id, p)| (id, p.len())),
        Some((42, 256_000))
    );
    assert_eq!(
        connection.reader.buffer.capacity(),
        capacity,
        "at or below the release capacity a drained buffer is kept"
    );
}

#[test]
fn a_partially_consumed_buffer_is_not_released() {
    let (pipe, _peer) = Pipe::pair();
    let mut connection = Connection::local(pipe);
    connection.reader.memory = false;
    let big: Vec<u8> = (0..(1 << 20)).map(|i| (i % 251) as u8).collect();
    let mut body = vec![0xac, 0x02];
    body.extend_from_slice(&big);
    let mut framed = frame::encode(&body, None).unwrap();
    framed.extend(frame::encode(&[7, 9, 8], None).unwrap());
    let mut input = &framed[..];
    while connection.reader.read_from(&mut input).unwrap() > 0 {}
    let capacity = connection.reader.buffer.capacity();
    assert!(capacity > (1 << 20), "the burst was buffered whole");
    assert_eq!(connection.reader.buffered().unwrap(), Some((300, big)));
    assert_eq!(
        connection.reader.buffer.capacity(),
        capacity,
        "unconsumed bytes remain, so the buffer is kept"
    );
    assert_eq!(connection.reader.buffered().unwrap(), Some((7, vec![9, 8])));
    assert_eq!(
        connection.reader.buffer.capacity(),
        0,
        "once the last buffered packet is taken the burst buffer is released"
    );
}

#[test]
fn releasing_the_buffer_does_not_disturb_decryption() {
    let (pipe, _peer) = Pipe::pair();
    let mut connection = Connection::local(pipe);
    connection.reader.memory = false;
    connection.reader.threshold = Some(256);
    connection.reader.decrypt = Some(Cfb8::new(&[7; 16], &[9; 16]));
    let mut writer = writer(true);
    // Incompressible, so the framed contents themselves pass the release capacity.
    let mut seed = 0x1234_5678u32;
    let payload: Vec<u8> = (0..(1 << 20) + 4096)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 24) as u8
        })
        .collect();
    let mut body = vec![42u8];
    body.extend_from_slice(&payload);
    let contents = writer.contents(&body).unwrap();
    let mut framed = Vec::new();
    writer.frame_into(&contents, &mut framed);
    assert!(framed.len() > (1 << 20), "{}", framed.len());
    let mut input = &framed[..];
    while connection.reader.read_from(&mut input).unwrap() > 0 {}
    assert!(connection.reader.buffer.capacity() > (1 << 20));
    assert_eq!(connection.reader.buffered().unwrap(), Some((42, payload)));
    assert_eq!(connection.reader.buffer.capacity(), 0);
    // The cipher state is not in the buffer: the next encrypted packet still reads.
    let contents = writer.contents(&[7, 9, 8]).unwrap();
    let mut framed = Vec::new();
    writer.frame_into(&contents, &mut framed);
    let mut input = &framed[..];
    while connection.reader.read_from(&mut input).unwrap() > 0 {}
    assert_eq!(connection.reader.buffered().unwrap(), Some((7, vec![9, 8])));
}

#[test]
fn malformed_frame_headers_preserve_read_and_error_behaviour() {
    for (header, message) in [
        (&[0_u8][..], "Frame length cannot be zero"),
        (&[0x80_u8, 0x80, 0x80][..], "length wider than 21 bits"),
    ] {
        let (pipe, _peer) = Pipe::pair();
        let mut connection = Connection::local(pipe);
        connection.reader.memory = false;
        let mut input = header;
        assert_eq!(
            connection.reader.read_from(&mut input).unwrap(),
            header.len()
        );
        assert!(input.is_empty());
        assert_eq!(
            connection.reader.next_header().unwrap_err().to_string(),
            message
        );

        // A malformed buffered header must not make read_from stop reading.
        let mut more = &[1_u8][..];
        assert_eq!(connection.reader.read_from(&mut more).unwrap(), 1);
        assert!(more.is_empty());
        assert_eq!(
            connection.reader.buffered().unwrap_err().to_string(),
            message
        );
    }
}

/// In-memory decoding only; not a network or whole-server benchmark.
/// Run with cargo test --release -p horizon-protocol --lib
/// packet_decoder_in_memory_microbenchmark -- --ignored --nocapture
#[test]
#[ignore = "manual release-mode microbenchmark"]
fn packet_decoder_in_memory_microbenchmark() {
    use std::hint::black_box;
    const RUNS: usize = 4;
    const SAMPLES_PER_RUN: usize = 15;
    const PACKETS_PER_SAMPLE: usize = 10_000;

    for payload_len in [0, 48, 1024, 65_536] {
        let mut body = vec![0_u8]; // Packet id 0.
        body.extend(vec![0x2a; payload_len]);
        let frame = frame::encode(&body, None).unwrap();
        let mut run_medians = Vec::with_capacity(RUNS);

        for _ in 0..RUNS {
            let mut samples = Vec::with_capacity(SAMPLES_PER_RUN);
            for _ in 0..SAMPLES_PER_RUN {
                let (pipe, _peer) = Pipe::pair();
                let mut connection = Connection::local(pipe);
                connection.reader.memory = false;
                let started = Instant::now();

                for _ in 0..PACKETS_PER_SAMPLE {
                    let mut input = frame.as_slice();
                    while !input.is_empty() {
                        assert!(connection.reader.read_from(&mut input).unwrap() > 0);
                    }
                    let (id, decoded) = connection.reader.buffered().unwrap().unwrap();
                    assert_eq!(id, 0);
                    assert_eq!(decoded.len(), payload_len);
                    black_box(decoded);
                }
                samples.push(started.elapsed().as_secs_f64() * 1e9 / PACKETS_PER_SAMPLE as f64);
            }
            samples.sort_by(f64::total_cmp);
            run_medians.push(samples[SAMPLES_PER_RUN / 2]);
        }
        run_medians.sort_by(f64::total_cmp);
        let median = (run_medians[1] + run_medians[2]) / 2.0;
        println!(
            "payload={payload_len} bytes: {median:.2} ns/packet (4 runs, 15 samples/run, 10000 packets/sample)"
        );
    }
}

#[test]
fn local_pipe_carries_packets_and_closes() {
    let (a, b) = Pipe::pair();
    let server = std::thread::spawn(move || {
        let mut c = Connection::local(b);
        c.set_compression(64);
        let (id, payload) = c.recv().unwrap();
        assert_eq!((id, payload.len()), (5, 1000));
        c.send(&[9, 1, 2]).unwrap();
        let (_, writer) = c.split();
        writer.shutdown();
    });
    let mut c = Connection::local(a);
    c.set_compression(64);
    let mut big = vec![5];
    big.extend(std::iter::repeat_n(3u8, 1000));
    c.send(&big).unwrap();
    assert_eq!(c.recv().unwrap(), (9, vec![1, 2]));
    assert_eq!(c.reader.counters.sent.load(Ordering::Relaxed), 1);
    assert_eq!(c.reader.counters.received.load(Ordering::Relaxed), 1);
    server.join().unwrap();
    assert!(c.recv().is_err());
}

/// Packets from one byte to past the read size, compressed and
/// encrypted, arrive whole and in order however the reads cut them.
#[test]
#[ignore = "daily"]
fn packets_of_every_size_arrive_whole() {
    let (a, b) = Pipe::pair();
    let bodies: Vec<Vec<u8>> = (0..400u32)
        .map(|i| {
            let len = [1, 2, 63, 64, 65, 300, 4000, 70_000, 200_000][i as usize % 9];
            (0..len).map(|j| (j as u32 * 31 + i) as u8 & 0x7f).collect()
        })
        .collect();
    let sent = bodies.clone();
    let server = std::thread::spawn(move || {
        let mut c = Connection::local(b);
        c.set_compression(64);
        c.enable_encryption(&[3; 16]);
        for body in &sent {
            c.send(body).unwrap();
        }
        c
    });
    let mut c = Connection::local(a);
    c.set_compression(64);
    c.enable_encryption(&[3; 16]);
    for body in &bodies {
        let (id, payload) = c.recv().unwrap();
        assert_eq!(id, i32::from(body[0]));
        assert_eq!(payload, body[1..]);
    }
    drop(server.join().unwrap());
}

#[test]
fn dropping_a_pipe_end_closes_it() {
    let (a, b) = Pipe::pair();
    let mut c = Connection::local(a);
    drop(b);
    assert!(c.recv().is_err());
    assert!(c.send(&[1]).is_err());
}

#[test]
fn local_pipe_read_times_out() {
    let (a, _b) = Pipe::pair();
    let mut c = Connection::local(a);
    c.reader
        .set_read_timeout(Some(Duration::from_millis(20)))
        .unwrap();
    assert!(c.recv().is_err());
}

/// Encrypted bytes that arrive in the same read as the last plain packet
/// are decrypted once encryption is enabled.
#[test]
#[ignore = "daily"]
fn encrypted_bytes_read_before_enabling_encryption() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sent, both_sent) = std::sync::mpsc::channel();
    let client = std::thread::spawn(move || {
        let mut c = Connection::connect("127.0.0.1", port, Duration::from_secs(5)).unwrap();
        c.send(&[0, 1, 2]).unwrap();
        c.enable_encryption(&[7; 16]);
        c.send(&[5, 4, 3]).unwrap();
        sent.send(c).unwrap();
    });
    let (stream, _) = listener.accept().unwrap();
    let mut c = Connection::from_stream(stream).unwrap();
    let _keep_open = both_sent.recv().unwrap();
    assert_eq!(c.recv().unwrap(), (0, vec![1, 2]));
    c.enable_encryption(&[7; 16]);
    assert_eq!(c.recv().unwrap(), (5, vec![4, 3]));
    client.join().unwrap();
}

/// A server may send a compressed frame that carries no packet: the
/// uncompressed length is 0 and the frame holds nothing else. Vanilla
/// skips it (its PacketDecoder only reads a packet from a readable
/// buffer), so the client stays connected.
#[test]
#[ignore = "daily"]
fn an_empty_compressed_frame_is_skipped() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut c = Connection::from_stream(stream).unwrap();
        c.set_compression(64);
        // The empty frame: its length prefix, then the uncompressed
        // length 0 and nothing else.
        c.writer.send_contents(&[0]).unwrap();
        let mut body = vec![3];
        body.extend_from_slice(b"after");
        c.writer.send(&body).unwrap();
    });
    let mut c = Connection::connect("127.0.0.1", port, Duration::from_secs(5)).unwrap();
    c.set_compression(64);
    let (id, payload) = c.recv().unwrap();
    assert_eq!((id, payload.as_slice()), (3, &b"after"[..]));
    server.join().unwrap();
}

/// A connection over one end of a [`Pipe`] that frames as the network
/// does (VarInt lengths, compression), not as the in-memory transport.
fn network_pipe(pipe: Pipe) -> Connection {
    let mut c = Connection::local(pipe);
    c.reader.memory = false;
    c.writer.memory = false;
    c
}

/// A body of `len` bytes (its id first) that does not compress to nothing.
fn body_of(id: u8, len: usize) -> Vec<u8> {
    let mut body = vec![id];
    body.extend((1..len).map(|i| (i * 31 % 251) as u8));
    body
}

#[test]
fn recv_into_reuses_plain_storage_and_replaces_the_whole_payload() {
    let (a, b) = Pipe::pair();
    let mut sender = network_pipe(b);
    let mut c = network_pipe(a);
    sender.set_compression(8);
    c.set_compression(8);
    let mut payload = vec![99; 32];
    let storage = payload.as_ptr();
    sender.writer.send_contents(&[0]).unwrap();
    sender.send(&[0xac, 2, 0, 255, 7]).unwrap();
    assert_eq!(c.reader.recv_into(&mut payload).unwrap(), 300);
    assert_eq!(payload, [0, 255, 7]);
    assert_eq!(payload.as_ptr(), storage);
    sender.send(&[1]).unwrap();
    assert_eq!(c.reader.recv_into(&mut payload).unwrap(), 1);
    assert!(payload.is_empty());
    assert_eq!(payload.as_ptr(), storage);

    sender.send(&[2, 9, 8, 7, 6, 5, 4, 3]).unwrap();
    assert_eq!(c.reader.recv_into(&mut payload).unwrap(), 2);
    assert_eq!(payload, [9, 8, 7, 6, 5, 4, 3]);
    sender.writer.send_contents(&[0, 0x80]).unwrap();
    assert!(c.reader.recv_into(&mut payload).is_err());
    assert!(payload.is_empty());
    assert_eq!(c.reader.counters.received.load(Ordering::Relaxed), 3);
}

/// The frame a framed read gives is, byte for byte, the frame's contents
/// the sender wrote, for bodies around the threshold and far past it, with
/// encryption on; a body under the threshold has none.
#[test]
fn a_framed_read_gives_the_frame_as_it_was_sent() {
    let (a, b) = Pipe::pair();
    let lens = [1, 2, 63, 64, 65, 300, 4000, 70_000, 200_000];
    let mut sender = network_pipe(b);
    sender.set_compression(64);
    sender.enable_encryption(&[5; 16]);
    let mut c = network_pipe(a);
    c.set_compression(64);
    c.enable_encryption(&[5; 16]);
    for (i, &len) in lens.iter().enumerate() {
        let body = body_of(i as u8 + 1, len);
        let sent = frame::contents(&body, Some(64)).unwrap();
        sender.writer.send_contents(&sent).unwrap();
        let got = c.reader.recv_framed().unwrap();
        assert_eq!((got.id, &got.payload[..]), (i32::from(body[0]), &body[1..]));
        let expected = (len >= 64).then_some(sent);
        assert_eq!(got.compressed, expected, "body of {len} bytes");
    }
    assert_eq!(
        c.reader.counters.received.load(Ordering::Relaxed),
        lens.len() as i64
    );
}

#[test]
fn forwarding_preserves_mixed_wire_order_and_reframes_for_other_thresholds() {
    use flate2::{Compression, write::ZlibEncoder};

    for (threshold, encrypted) in [(16, false), (16, true), (512, false)] {
        let (a, b) = Pipe::pair();
        let (c, d) = Pipe::pair();
        let (mut game, mut input) = (network_pipe(a), network_pipe(b));
        let (mut output, mut client) = (network_pipe(c), network_pipe(d));
        game.set_compression(16);
        input.set_compression(16);
        output.set_compression(threshold);
        client.set_compression(threshold);
        if encrypted {
            output.enable_encryption(&[3; 16]);
            client.enable_encryption(&[3; 16]);
        }
        let mut scratch = ForwardScratch::new(&input.reader, &output.writer);
        // A stored zlib block, unlike our normal compressor's output. Recompressing
        // would decode correctly but would not preserve these bytes.
        let mut zlib = ZlibEncoder::new(vec![101], Compression::none());
        zlib.write_all(&[7; 101]).unwrap();
        let stored = zlib.finish().unwrap();
        let mut batch = Vec::new();
        for i in 0..=33 {
            game.send(&[0x80, 1, i]).unwrap();
            batch.push(scratch.recv(&mut input.reader).unwrap());
            if i != 33 {
                game.writer.send_contents(&stored).unwrap();
                batch.push(scratch.recv(&mut input.reader).unwrap());
            }
        }
        output.writer.forward_batch(&batch, &mut scratch).unwrap();
        drop(output);
        for i in 0..=33 {
            assert_eq!(client.recv().unwrap(), (128, vec![i]));
            if i != 33 {
                let packet = client.reader.recv_framed().unwrap();
                assert_eq!((packet.id, packet.payload), (7, vec![7; 100]));
                assert_eq!(
                    packet.compressed.as_ref(),
                    (threshold == 16).then_some(&stored)
                );
            }
        }
    }
}

#[test]
fn forwarding_does_not_bypass_an_older_clients_adapter() {
    use crate::packets::play::{Clientbound, SetChunkCacheCenter};

    let (a, b) = Pipe::pair();
    let (mut output, mut client) = (network_pipe(a), network_pipe(b));
    output.set_compression(1);
    client.set_compression(1);
    let version = crate::adapter::ServerVersion::V1_21_4;
    let body = Clientbound::SetChunkCacheCenter(SetChunkCacheCenter { x: 2, z: 3 }).encode();
    let mut scratch = ForwardScratch::new(&output.reader, &output.writer);
    client.send(&body).unwrap();
    let packet = scratch.recv(&mut output.reader).unwrap();
    // Even a frame already retained must not bypass the destination's adapter.
    output.writer.older_client = Some(Arc::new(crate::adapter::ClientSession::in_play(version)));
    let expected = version
        .clientbound_body_down(crate::State::Play, body)
        .unwrap();
    output
        .writer
        .forward_batch(&[packet], &mut scratch)
        .unwrap();
    drop(output);
    let (id, payload) = client.recv().unwrap();
    let mut got = Vec::new();
    crate::buf::write_varint(&mut got, id);
    got.extend_from_slice(&payload);
    assert_eq!(got, expected);
}

/// With compression off no frame is compressed, so none is given.
#[test]
fn no_frame_with_compression_off() {
    let (a, b) = Pipe::pair();
    let mut sender = network_pipe(b);
    let mut c = network_pipe(a);
    let lens = [1, 300, 70_000];
    // The largest frame is more than the pipe holds: it is sent while read.
    let sending = std::thread::spawn(move || {
        for len in lens {
            sender.send(&body_of(4, len)).unwrap();
        }
    });
    for len in lens {
        let body = body_of(4, len);
        let got = c.reader.recv_framed().unwrap();
        assert_eq!(
            got,
            Framed {
                id: 4,
                payload: body[1..].to_vec(),
                compressed: None
            }
        );
    }
    sending.join().unwrap();
}

/// Framed and plain reads mixed on one stream that arrives 7 bytes at a
/// time, compressed and encrypted, with empty frames between the packets:
/// each read gives the next packet, the framed ones with their frame, and
/// the empty frames are skipped and not counted.
#[test]
fn framed_and_plain_reads_mix_on_a_stream_cut_in_pieces() {
    let (a, b) = Pipe::pair();
    let mut sender = network_pipe(b);
    sender.set_compression(64);
    sender.enable_encryption(&[9; 16]);
    let bodies: Vec<Vec<u8>> = [3, 70, 64, 500, 1, 63, 9000, 65]
        .iter()
        .enumerate()
        .map(|(i, &len)| body_of(i as u8 + 1, len))
        .collect();
    let mut stream = Vec::new();
    let mut sent = Vec::new();
    for body in &bodies {
        sender.writer.frame_into(&[0], &mut stream);
        let contents = frame::contents(body, Some(64)).unwrap();
        sender.writer.frame_into(&contents, &mut stream);
        sent.push(contents);
    }
    let mut c = network_pipe(a);
    c.set_compression(64);
    c.enable_encryption(&[9; 16]);
    let mut got = Vec::new();
    for piece in stream.chunks(7) {
        assert_eq!(c.reader.read_from(&mut &piece[..]).unwrap(), piece.len());
        loop {
            let next = if got.len() % 2 == 0 {
                c.reader.buffered_framed().unwrap()
            } else {
                let plain = c.reader.buffered().unwrap();
                plain.map(|(id, payload)| Framed {
                    id,
                    payload,
                    compressed: None,
                })
            };
            match next {
                Some(packet) => got.push(packet),
                None => break,
            }
        }
    }
    assert_eq!(got.len(), bodies.len());
    for (i, ((packet, body), contents)) in got.iter().zip(&bodies).zip(&sent).enumerate() {
        assert_eq!(
            (packet.id, &packet.payload[..]),
            (i32::from(body[0]), &body[1..])
        );
        let framed = i % 2 == 0 && body.len() >= 64;
        assert_eq!(
            packet.compressed.as_ref(),
            framed.then_some(contents),
            "packet {i}"
        );
    }
    assert_eq!(
        c.reader.counters.received.load(Ordering::Relaxed),
        bodies.len() as i64
    );
}

/// A detached reader fed with `read_from`: the frame the caller holds is
/// its own copy, unchanged while the reader's buffer is moved, grown and
/// refilled for the next packets.
#[test]
fn a_held_frame_outlives_the_buffer_moving() {
    let (a, b) = Pipe::pair();
    let mut sender = network_pipe(b);
    sender.set_compression(64);
    let mut c = network_pipe(a);
    c.set_compression(64);
    let (_socket, mut reader, _writer) = c.detach();
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut noise = |len: usize| -> Vec<u8> {
        (0..len)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect()
    };
    let first = [vec![1], noise(1000)].concat();
    let second = [vec![2], noise(300_000)].concat();
    let first_sent = frame::contents(&first, Some(64)).unwrap();
    let mut stream = Vec::new();
    sender.writer.frame_into(&first_sent, &mut stream);
    let second_at = stream.len();
    let second_sent = frame::contents(&second, Some(64)).unwrap();
    sender.writer.frame_into(&second_sent, &mut stream);

    // The first frame and 3 bytes of the second: the reader keeps those 3
    // at the end of its buffer.
    let mut input = &stream[..second_at + 3];
    while !input.is_empty() {
        reader.read_from(&mut input).unwrap();
    }
    let held = reader.buffered_framed().unwrap().expect("the first packet");
    assert!(reader.buffered_framed().unwrap().is_none());
    // The rest is far larger than the buffer: it is moved to the front and grown.
    let mut input = &stream[second_at + 3..];
    while !input.is_empty() {
        reader.read_from(&mut input).unwrap();
    }
    let next = reader
        .buffered_framed()
        .unwrap()
        .expect("the second packet");
    assert_eq!((next.id, &next.payload[..]), (2, &second[1..]));
    assert_eq!(next.compressed, Some(second_sent));
    assert_eq!((held.id, &held.payload[..]), (1, &first[1..]));
    assert_eq!(held.compressed, Some(first_sent));
}

/// Frames that lie about their size, or declare one under the threshold,
/// are refused by the framed reads with the error `recv` and `buffered`
/// give, and counted as they are.
#[test]
fn framed_reads_refuse_what_recv_refuses() {
    let body = body_of(1, 200);
    let sent = frame::contents(&body, Some(64)).unwrap();
    let mut size_bytes = Vec::new();
    crate::buf::write_varint(&mut size_bytes, body.len() as i32);
    let stream = &sent[size_bytes.len()..];
    let declaring = |size: i32| {
        let mut contents = Vec::new();
        crate::buf::write_varint(&mut contents, size);
        contents.extend_from_slice(stream);
        contents
    };
    let small = frame::contents(&body_of(1, 10), Some(1)).unwrap();
    let cases = [
        (declaring(150), "Badly compressed packet"),
        (declaring(250), "Badly compressed packet"),
        (
            declaring(frame::MAX_UNCOMPRESSED as i32 + 1),
            "protocol maximum",
        ),
        (small, "below server threshold of 64"),
    ];
    for (contents, message) in cases {
        let refusals: Vec<(String, i64)> = (0..4)
            .map(|how| {
                let (a, b) = Pipe::pair();
                let mut sender = network_pipe(b);
                sender.set_compression(64);
                sender.writer.send_contents(&contents).unwrap();
                let mut c = network_pipe(a);
                c.set_compression(64);
                let counters = c.reader.counters.clone();
                let error = match how {
                    0 => c.reader.recv().unwrap_err(),
                    1 => c.reader.recv_framed().unwrap_err(),
                    _ => {
                        let mut bytes = Vec::new();
                        sender.writer.frame_into(&contents, &mut bytes);
                        let (_, mut reader, _) = c.detach();
                        reader.read_from(&mut &bytes[..]).unwrap();
                        if how == 2 {
                            reader.buffered().unwrap_err()
                        } else {
                            reader.buffered_framed().unwrap_err()
                        }
                    }
                };
                let received = counters.received.load(Ordering::Relaxed);
                (error.to_string(), received)
            })
            .collect();
        assert!(refusals[0].0.contains(message), "{}", refusals[0].0);
        assert!(refusals.iter().all(|r| *r == refusals[0]), "{refusals:?}");
    }
}

/// A login disconnect (id 0) whose text is long enough to be compressed.
fn login_disconnect() -> Vec<u8> {
    let mut w = crate::buf::Writer::new();
    w.varint(crate::ids::login::clientbound::LOGIN_DISCONNECT);
    w.string(&format!(
        "{{\"text\":\"{}\"}}",
        "closed for the night ".repeat(8)
    ));
    w.data
}
/// A login hello (id 0) from a player.
fn login_hello() -> Vec<u8> {
    let mut w = crate::buf::Writer::new();
    w.varint(crate::ids::login::serverbound::HELLO);
    w.string("Kim_the_long_one");
    w.data.extend_from_slice(&[7; 16]);
    w.data
}
/// A connection to a server of an older release, past its handshake (in login), and the
/// server's end of the pipe.
fn adapted() -> (Connection, Connection) {
    let (a, b) = Pipe::pair();
    let mut c = network_pipe(a);
    c.adapt(crate::adapter::ServerVersion::V26_2);
    let mut intention = crate::buf::Writer::new();
    intention.varint(crate::ids::handshake::serverbound::INTENTION);
    intention.varint(crate::PROTOCOL_VERSION);
    intention.string("localhost");
    intention.u16(25565);
    intention.varint(2);
    c.send(&intention.data).unwrap();
    c.set_compression(16);
    let mut server = network_pipe(b);
    assert_eq!(server.recv().unwrap().0, 0, "the handshake");
    server.set_compression(16);
    (c, server)
}

/// `recv_framed` on a connection that renumbers what arrives gives no frame, a version
/// adapter's packet or an older client's: the packet it returns is not the frame's.
#[test]
fn recv_framed_gives_no_frame_for_a_renumbered_packet() {
    let (mut c, mut server) = adapted();
    server.send(&login_disconnect()).unwrap();
    let got = c.reader.recv_framed().unwrap();
    assert_eq!(got.id, crate::ids::login::clientbound::LOGIN_DISCONNECT);
    assert_eq!(got.compressed, None, "a version adapter's packet");

    let (a, b) = Pipe::pair();
    let mut client = network_pipe(b);
    client.set_compression(16);
    let mut c = network_pipe(a);
    c.serve_older(crate::adapter::ServerVersion::V26_2);
    c.set_compression(16);
    client.send(&login_hello()).unwrap();
    let got = c.reader.recv_framed().unwrap();
    assert_eq!(got.id, crate::ids::login::serverbound::HELLO);
    assert_eq!(got.compressed, None, "an older client's packet");
}

/// `buffered_framed` follows `buffered`: an older client's packet (renumbered) has no frame;
/// with a version adapter, which `buffered` does not apply, the packet comes as it arrived and
/// so does its frame.
#[test]
fn buffered_framed_gives_a_frame_only_for_a_packet_as_it_arrived() {
    let (a, b) = Pipe::pair();
    let mut client = network_pipe(b);
    client.set_compression(16);
    let mut c = network_pipe(a);
    c.serve_older(crate::adapter::ServerVersion::V26_2);
    c.set_compression(16);
    let mut bytes = Vec::new();
    let hello = login_hello();
    client
        .writer
        .frame_into(&frame::contents(&hello, Some(16)).unwrap(), &mut bytes);
    let (_, mut reader, _) = c.detach();
    reader.read_from(&mut &bytes[..]).unwrap();
    let got = reader.buffered_framed().unwrap().expect("the hello");
    assert_eq!(got.id, crate::ids::login::serverbound::HELLO);
    assert_eq!(got.compressed, None, "an older client's packet");

    let (c, mut server) = adapted();
    let disconnect = login_disconnect();
    let sent = frame::contents(&disconnect, Some(16)).unwrap();
    let mut bytes = Vec::new();
    server.writer.frame_into(&sent, &mut bytes);
    let (_, mut reader, _) = c.detach();
    reader.read_from(&mut &bytes[..]).unwrap();
    let got = reader.buffered_framed().unwrap().expect("the disconnect");
    assert_eq!((got.id, &got.payload[..]), (0, &disconnect[1..]));
    assert_eq!(
        got.compressed,
        Some(sent),
        "a version adapter's packet, unchanged"
    );
}

#[test]
#[ignore = "daily"]
fn tcp_stream_enables_nodelay_and_keepalive() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let _server = listener.accept().unwrap();
    assert!(Connection::from_stream(stream).is_ok());
}
