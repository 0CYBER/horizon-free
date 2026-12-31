/// A recorder that keeps what reaches it, as (id, payload).
#[derive(Clone, Default)]
struct TestRecorder(Arc<Mutex<Vec<(i32, Vec<u8>)>>>);
impl PacketRecorder for TestRecorder {
    fn is_active(&self) -> bool {
        true
    }
    fn received(&self, _packet: &play::Clientbound, id: i32, payload: &[u8]) {
        self.0.lock().unwrap().push((id, payload.to_vec()));
    }
    fn record_packet(&self, id: i32, payload: &[u8]) {
        self.0.lock().unwrap().push((id, payload.to_vec()));
    }
    fn status(&self) -> RecorderStatus {
        RecorderStatus {
            active: true,
            path: PathBuf::from("test.mcpr"),
            elapsed: Duration::ZERO,
            packet_count: self.0.lock().unwrap().len() as u64,
            bytes_written: 0,
            error: None,
        }
    }
    fn stop(self: Box<Self>) -> std::io::Result<PathBuf> {
        Ok(PathBuf::from("test.mcpr"))
    }
}
impl TestRecorder {
    fn decoded(&self) -> Vec<play::Clientbound> {
        let packets = self.0.lock().unwrap();
        packets
            .iter()
            .map(|(id, payload)| play::Clientbound::decode(*id, payload).unwrap())
            .collect()
    }
}

#[test]
fn session_recorder_gets_the_play_packets_the_network_thread_receives() {
    let (root, data) = empty_item_data("studio_recording");
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    let (mut reader, writer) = Connection::local(client).split();
    let (send, events) = event_channel();
    let session = local_test_session(writer, events, "StudioTester");
    let recorder = TestRecorder::default();
    session.start_recording(recorder.clone(), |_| {});
    assert!(session.is_recording());

    let (thread_writer, thread_configuring, thread_play_epoch, thread_recorder) = (
        session.writer.clone(),
        session.configuring.clone(),
        session.play_epoch.clone(),
        session.recorder.clone(),
    );
    let thread = std::thread::spawn(move || {
        receive_play(
            &mut reader,
            &thread_writer,
            &thread_configuring,
            &thread_play_epoch,
            &Language::new(),
            &send,
            &Cookies::default(),
            &crate::lod_net::Inbox::default(),
            &data,
            &thread_recorder,
            &crate::raw_payloads::Transport::empty(),
        )
    });

    let mut server = Connection::local(server);
    let pos_pkt = play::Clientbound::PlayerPosition(play::PlayerPosition {
        teleport: 1,
        position: [100.0, 64.0, -200.0],
        delta: [0.0; 3],
        yaw: 45.0,
        pitch: 10.0,
        relatives: 0,
    });
    server.send(&pos_pkt.encode()).unwrap();
    // Disconnect ends receive_play's loop.
    let disc_pkt = play::Clientbound::Disconnect(cfg::Disconnect {
        reason: Tag::String("Replay tap test completed".into()),
    });
    server.send(&disc_pkt.encode()).unwrap();
    let _ = thread.join().unwrap();

    assert_eq!(
        session.stop_recording().unwrap().unwrap(),
        PathBuf::from("test.mcpr")
    );
    assert!(!session.is_recording());
    // The recorder is handed both; what a recording keeps is the recorder's choice.
    assert_eq!(recorder.decoded(), [pos_pkt, disc_pkt]);
    std::fs::remove_dir_all(root).unwrap();
}

/// A recorder whose archive is done when the test says so.
struct SlowRecorder(std::sync::mpsc::Receiver<()>);
impl PacketRecorder for SlowRecorder {
    fn is_active(&self) -> bool {
        true
    }
    fn received(&self, _packet: &play::Clientbound, _id: i32, _payload: &[u8]) {}
    fn record_packet(&self, _id: i32, _payload: &[u8]) {}
    fn status(&self) -> RecorderStatus {
        RecorderStatus {
            active: true,
            path: PathBuf::from("slow.mcpr"),
            elapsed: Duration::ZERO,
            packet_count: 0,
            bytes_written: 0,
            error: None,
        }
    }
    fn stop(self: Box<Self>) -> std::io::Result<PathBuf> {
        let _ = self.0.recv();
        Ok(PathBuf::from("slow.mcpr"))
    }
}

#[test]
fn stopping_in_the_background_answers_before_the_archive_is_finished() {
    let session = Session::replay("StudioTester");
    assert!(session.stop_recording_in_background(|_| {}).is_none());
    let (release, archive_wait) = std::sync::mpsc::channel();
    let (finished, written) = std::sync::mpsc::channel();
    session.start_recording(SlowRecorder(archive_wait), |_| {});

    let status = session
        .stop_recording_in_background(move |result| finished.send(result).unwrap())
        .expect("a recording was running");
    // The call is back while the archive is still being written.
    assert_eq!(status.path, PathBuf::from("slow.mcpr"));
    assert!(!session.is_recording());
    assert!(
        written.try_recv().is_err(),
        "the archive is not finished yet"
    );

    release.send(()).unwrap();
    let path = written
        .recv_timeout(Duration::from_secs(30))
        .expect("the archive finishes in the background")
        .unwrap();
    assert_eq!(path, PathBuf::from("slow.mcpr"));
    assert!(session.stop_recording_in_background(|_| {}).is_none());
}

#[test]
fn session_recorder_gets_the_packets_the_client_makes() {
    use horizon_protocol::entity_data::{Value, serializer};

    let session = Session::replay("StudioTester");
    session.record_clientbound(&play::Clientbound::SwingAnimation(play::SwingAnimation {
        id: 1,
        hand: 0,
        kind: 0,
        duration: 6,
    }));
    let recorder = TestRecorder::default();
    // What `initialize` writes comes first.
    let snapshot = play::Clientbound::PlayerPosition(play::PlayerPosition {
        teleport: 0,
        position: [12.5, 64.0, -88.5],
        delta: [0.0; 3],
        yaw: 90.0,
        pitch: 15.0,
        relatives: 0,
    });
    session.start_recording(recorder.clone(), |rec| {
        let encoded = snapshot.encode();
        let mut reader = horizon_protocol::buf::Reader::new(&encoded);
        let id = reader.varint().unwrap();
        rec.record_packet(id, reader.rest());
    });
    let swing_pkt = play::Clientbound::SwingAnimation(play::SwingAnimation {
        id: 42,
        hand: 0,
        kind: 1,
        duration: 6,
    });
    session.record_clientbound(&swing_pkt);
    let data_pkt = play::Clientbound::SetEntityData(play::SetEntityData {
        id: 42,
        values: vec![
            (0, serializer::BYTE, Value::Byte(0x02)),
            (6, serializer::POSE, Value::Id(5)),
        ],
    });
    session.record_clientbound(&data_pkt);
    assert_eq!(session.recorder_status().unwrap().packet_count, 3);
    session.stop_recording().unwrap().unwrap();
    // Nothing reaches a stopped recording.
    session.record_clientbound(&swing_pkt);

    assert_eq!(recorder.decoded(), [snapshot, swing_pkt, data_pkt]);
}

#[test]
fn fill_known_entries_rejects_path_traversal_and_reads_valid_entries() {
    let temp_dir =
        std::env::temp_dir().join(format!("horizon-net-reg-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp_dir);
    let resources = temp_dir.join("res");
    let valid_dir = resources.join("data/minecraft/worldgen/biome");
    std::fs::create_dir_all(&valid_dir).unwrap();
    std::fs::write(
        valid_dir.join("plains.json"),
        br#"{"has_precipitation":true}"#,
    )
    .unwrap();
    std::fs::write(temp_dir.join("secret.json"), br#"{"leaked":true}"#).unwrap();

    let mut reg = cfg::RegistryData {
        registry: "minecraft:worldgen/biome".into(),
        entries: vec![
            cfg::RegistryEntry {
                id: "minecraft:plains".into(),
                data: None,
            },
            cfg::RegistryEntry {
                id: "minecraft:../../../../secret".into(),
                data: None,
            },
            cfg::RegistryEntry {
                id: "..:plains".into(),
                data: None,
            },
        ],
    };
    fill_known_entries(&mut reg, &resources);
    assert!(reg.entries[0].data.is_some());
    assert!(reg.entries[1].data.is_none());
    assert!(reg.entries[2].data.is_none());

    let _ = std::fs::remove_dir_all(&temp_dir);
}

struct BundleReceiver {
    server: Connection,
    writer: Arc<Mutex<Option<QueuedWriter>>>,
    thread: std::thread::JoinHandle<Result<Reason, Reason>>,
}

fn bundle_receiver(
    data: Arc<ItemData>,
    send: ingress::Producer<Event>,
    payloads: Arc<crate::raw_payloads::Transport>,
) -> BundleReceiver {
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    let (mut reader, writer) = Connection::local(client).split();
    let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
    let thread_writer = writer.clone();
    let thread = std::thread::spawn(move || {
        receive_play(
            &mut reader,
            &thread_writer,
            &Arc::new(AtomicBool::new(false)),
            &Arc::new(AtomicU64::new(0)),
            &Language::new(),
            &send,
            &Cookies::default(),
            &crate::lod_net::Inbox::default(),
            &data,
            &Arc::new(Mutex::new(None)),
            &payloads,
        )
    });
    BundleReceiver {
        server: Connection::local(server),
        writer,
        thread,
    }
}

/// A client behind a busy server has a full queue: a bundle arriving then
/// waits for the game to drain it, it does not end the connection.
#[test]
fn a_bundle_waits_for_room_in_a_full_queue() {
    let (root, data) = empty_item_data("bundle-full-queue");
    let filler = Event::Packet(Box::new(play::Clientbound::Unknown(1, vec![0; 64 * 1024])));
    let capacity =
        filler.ingress_charge() + horizon_mod_runtime::byte_channel::message_overhead::<Event>();
    let (send, events) = event_channel_with_capacity(capacity);
    send.send(filler).unwrap();
    let BundleReceiver {
        mut server,
        writer,
        thread,
    } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
    let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
    server.send(&delimiter).unwrap();
    server.send(&ping(7).encode()).unwrap();
    server.send(&delimiter).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(!thread.is_finished(), "a full queue ended the connection");
    drop(events.try_recv_owned().unwrap());
    let (event, _credit) = events
        .recv_timeout_owned(Duration::from_secs(5))
        .unwrap()
        .into_parts();
    assert!(matches!(event, Event::Bundle(bundle) if bundle.len() == 1));
    writer.lock().unwrap().take().unwrap().shutdown();
    assert!(thread.join().unwrap().is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_bundle_is_dispatched_only_when_its_closing_delimiter_arrives() {
    let (root, data) = empty_item_data("bundle");
    let (send, events) = event_channel();
    let BundleReceiver {
        mut server,
        writer,
        thread,
    } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
    let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
    server.send(&delimiter).unwrap();
    server.send(&ping(7).encode()).unwrap();
    server.send(&ping(8).encode()).unwrap();
    // PacketBundlePacker holds the sub-packets until the closing delimiter.
    let timeout = Duration::from_millis(200);
    assert!(
        events.recv_timeout_owned(timeout).is_err(),
        "a bundled packet was handled before the bundle closed"
    );
    server.send(&delimiter).unwrap();
    let timeout = Duration::from_secs(5);
    let (event, _credit) = events.recv_timeout_owned(timeout).unwrap().into_parts();
    let Event::Bundle(bundle) = event else {
        panic!("a closed bundle must be dispatched as one unit");
    };
    assert_eq!(bundle.len(), 2, "a bundle lost or gained a packet");
    assert!(
        matches!(&bundle[0], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
    );
    assert!(
        matches!(&bundle[1], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 8 }))
    );
    assert!(
        events.try_recv_owned().is_err(),
        "the bundle was split across publications"
    );
    writer.lock().unwrap().take().unwrap().shutdown();
    assert!(thread.join().unwrap().is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_bundle_carries_a_brand_event_in_packet_order() {
    let (root, data) = empty_item_data("bundle-brand");
    let (send, events) = event_channel();
    let BundleReceiver {
        mut server,
        writer,
        thread,
    } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
    let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
    let brand_payload = play::Clientbound::CustomPayload(cfg::CustomPayload {
        channel: "minecraft:brand".into(),
        data: brand(),
    })
    .encode();
    server.send(&delimiter).unwrap();
    server.send(&ping(7).encode()).unwrap();
    server.send(&brand_payload).unwrap();
    server.send(&ping(8).encode()).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        events.take_turn().is_empty(),
        "a bundled brand was published before the bundle closed"
    );
    server.send(&delimiter).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while events.stats().queued_items == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let turn = events.take_turn();
    assert_eq!(turn.len(), 1, "the brand was published outside its bundle");
    let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
    let Event::Bundle(bundle) = event else {
        panic!("a closed bundle must stay one polled unit");
    };
    assert_eq!(bundle.len(), 3, "the bundle lost or gained an event");
    assert!(
        matches!(&bundle[0], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
    );
    assert!(
        matches!(&bundle[1], Event::Brand(brand) if brand.as_str() == "vanilla"),
        "the brand is not in packet order inside the bundle"
    );
    assert!(
        matches!(&bundle[2], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 8 }))
    );
    assert!(
        events.take_turn().is_empty(),
        "the brand was also published separately"
    );
    // A brand outside a bundle is still published directly.
    server.send(&brand_payload).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while events.stats().queued_items == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let turn = events.take_turn();
    assert_eq!(turn.len(), 1);
    let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
    assert!(matches!(event, Event::Brand(brand) if brand == "vanilla"));
    writer.lock().unwrap().take().unwrap().shutdown();
    assert!(thread.join().unwrap().is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_transfer_inside_a_closed_bundle_publishes_the_events_staged_before_it() {
    let (root, data) = empty_item_data("bundle-transfer");
    let (send, events) = event_channel();
    let BundleReceiver {
        mut server,
        writer: _writer,
        thread,
    } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
    let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
    let transfer = play::Clientbound::Transfer(cfg::Transfer {
        host: "example.net".into(),
        port: 25566,
        properties: Vec::new(),
    })
    .encode();
    server.send(&delimiter).unwrap();
    server.send(&ping(7).encode()).unwrap();
    server.send(&ping(8).encode()).unwrap();
    server.send(&transfer).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(events.take_turn().is_empty(), "an open bundle was polled");
    server.send(&delimiter).unwrap();
    // The transfer is the terminal return. The events staged before it
    // in the closed bundle must already be published when it happens.
    assert!(thread.join().unwrap().is_ok());
    let turn = events.take_turn();
    assert_eq!(
        turn.len(),
        1,
        "the transfer dropped the staged events instead of publishing them"
    );
    let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
    let Event::Bundle(bundle) = event else {
        panic!("a closed bundle must stay one polled unit");
    };
    assert_eq!(
        bundle.len(),
        3,
        "the staged events or the transfer were lost"
    );
    assert!(
        matches!(&bundle[0], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
    );
    assert!(
        matches!(&bundle[1], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 8 }))
    );
    assert!(
        matches!(&bundle[2], Event::Transfer { host, port: 25566 } if host == "example.net"),
        "the transfer is not after the events it closed"
    );
    assert!(
        events.take_turn().is_empty(),
        "the transfer was also published separately"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_disconnect_inside_a_closed_bundle_publishes_the_events_staged_before_it() {
    let (root, data) = empty_item_data("bundle-disconnect");
    let (send, events) = event_channel();
    let BundleReceiver {
        mut server,
        writer: _writer,
        thread,
    } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
    let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
    let disconnect = play::Clientbound::Disconnect(cfg::Disconnect {
        reason: Tag::compound([
            ("text", Tag::String("Closed by the server".into())),
            ("color", Tag::String("red".into())),
        ]),
    })
    .encode();
    server.send(&delimiter).unwrap();
    server.send(&ping(7).encode()).unwrap();
    server.send(&ping(8).encode()).unwrap();
    server.send(&disconnect).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(events.take_turn().is_empty(), "an open bundle was polled");
    server.send(&delimiter).unwrap();
    // The disconnect is the terminal return. The events staged before it
    // in the closed bundle must already be published when it happens.
    let Ok(reason) = thread.join().unwrap() else {
        panic!("the server's disconnect was reported as an error");
    };
    assert_eq!(reason.text, "Closed by the server");
    let turn = events.take_turn();
    assert_eq!(
        turn.len(),
        1,
        "the disconnect dropped the staged events instead of publishing them"
    );
    let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
    let Event::Bundle(bundle) = event else {
        panic!("a closed bundle must stay one polled unit");
    };
    assert_eq!(
        bundle.len(),
        3,
        "the staged events or the disconnect were lost"
    );
    assert!(
        matches!(&bundle[0], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
    );
    assert!(
        matches!(&bundle[1], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 8 }))
    );
    assert!(
        matches!(
            &bundle[2],
            Event::Disconnected {
                reason,
                key: None,
                component: Some(component),
                from_server: true,
                ..
            } if reason == "Closed by the server"
                && crate::text::Text::from(serde_json::from_str::<serde_json::Value>(component).unwrap())
                    .spans[0]
                    .style
                    .color
                    .is_some()
        ),
        "the disconnect is not after the events it closed"
    );
    assert!(
        events.take_turn().is_empty(),
        "the disconnect was also published separately"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_payload_error_inside_a_closed_bundle_publishes_the_events_staged_before_it() {
    let (root, data) = empty_item_data("bundle-payload-error");
    let (send, events) = event_channel();
    let BundleReceiver {
        mut server,
        writer: _writer,
        thread,
    } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
    let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
    let ping = ping(7).encode();
    // The negotiation channel with nothing negotiated: classification
    // fails, which ends the connection.
    let unnegotiated = play::Clientbound::CustomPayload(cfg::CustomPayload {
        channel: horizon_protocol::payload_negotiation::CHANNEL.into(),
        data: vec![0],
    })
    .encode();
    server.send(&delimiter).unwrap();
    server.send(&ping).unwrap();
    server.send(&unnegotiated).unwrap();
    server.send(&delimiter).unwrap();
    assert!(
        thread.join().unwrap().is_err(),
        "an unnegotiated payload was admitted"
    );
    let turn = events.take_turn();
    assert_eq!(
        turn.len(),
        1,
        "the payload error dropped the staged events instead of publishing them"
    );
    let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
    let Event::Bundle(bundle) = event else {
        panic!("a closed bundle must stay one polled unit");
    };
    assert_eq!(bundle.len(), 1, "the staged ping was lost");
    assert!(
        matches!(&bundle[0], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_bundled_transfer_refused_by_ingress_is_not_a_successful_handoff() {
    let (root, data) = empty_item_data("bundle-transfer-refused");
    let (send, events) = event_channel();
    // The connection may still receive the bundle after its game consumer
    // has closed. Successful decoding does not mean the target was delivered.
    drop(events);
    let BundleReceiver {
        mut server,
        writer,
        thread,
    } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
    let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
    server.send(&delimiter).unwrap();
    server.send(&ping(7).encode()).unwrap();
    server
        .send(
            &play::Clientbound::Transfer(cfg::Transfer {
                host: "example.net".into(),
                port: 25566,
                properties: Vec::new(),
            })
            .encode(),
        )
        .unwrap();
    server.send(&delimiter).unwrap();
    let Err(reason) = thread.join().unwrap() else {
        panic!("a refused bundled transfer was reported as a successful handoff");
    };
    assert_eq!(reason.text, "Disconnected");
    writer.lock().unwrap().take().unwrap().shutdown();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn poll_returns_a_whole_bundle_and_never_a_prefix() {
    let (root, data) = empty_item_data("bundle-poll");
    let (send, events) = event_channel_with_capacity(1 << 20);
    let BundleReceiver {
        mut server,
        writer,
        thread,
    } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
    let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
    server.send(&delimiter).unwrap();
    server.send(&ping(7).encode()).unwrap();
    server.send(&ping(8).encode()).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    // `Session::poll` is `take_turn`: a bundle that is still open is not
    // visible, and a closed one is never visible in parts.
    assert!(events.take_turn().is_empty(), "an open bundle was polled");
    server.send(&delimiter).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while events.stats().queued_items == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let turn = events.take_turn();
    assert_eq!(turn.len(), 1, "poll returned a prefix of the bundle");
    let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
    let Event::Bundle(bundle) = event else {
        panic!("a closed bundle must be one polled unit");
    };
    assert_eq!(bundle.len(), 2);
    assert!(
        matches!(&bundle[0], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
    );
    assert!(
        matches!(&bundle[1], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 8 }))
    );
    // A packet outside delimiters is still its own polled event.
    server.send(&ping(9).encode()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while events.stats().queued_items == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let turn = events.take_turn();
    assert_eq!(turn.len(), 1);
    let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
    assert!(
        matches!(event, Event::Packet(p) if *p == play::Clientbound::Ping(cfg::Ping { id: 9 }))
    );
    writer.lock().unwrap().take().unwrap().shutdown();
    assert!(thread.join().unwrap().is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_bundle_over_the_ingress_budget_is_rejected() {
    let (root, data) = empty_item_data("bundle-budget");
    // A tiny budget keeps the test allocation small; the check itself is
    // the production one, against the channel's capacity.
    let (send, _events) = event_channel_with_capacity(4 << 10);
    let BundleReceiver {
        mut server,
        writer,
        thread,
    } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
    let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
    server.send(&delimiter).unwrap();
    // Retained raw payload plus decoded packet exceeds the 4 KiB budget,
    // long before the 4096-packet cap.
    server
        .send(
            &play::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: "horizon:test-large-bundle".into(),
                data: vec![0; 8 << 10],
            })
            .encode(),
        )
        .unwrap();
    let Err(error) = thread.join().unwrap() else {
        panic!("a bundle over the retained budget was accepted");
    };
    assert!(
        error.text.contains("byte budget"),
        "unexpected rejection reason: {}",
        error.text
    );
    writer.lock().unwrap().take().unwrap().shutdown();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_bundle_owns_a_registered_application_payload() {
    use crate::raw_payloads::test_support::{CLIENT_MAIN_CHANNEL, CLIENT_NETWORK_CHANNEL};
    let (root, data) = empty_item_data("bundle-application");
    crate::raw_payloads::test_support::with_client_peer(|payloads, main, network| {
        let (send, events) = event_channel();
        let BundleReceiver {
            mut server,
            writer,
            thread,
        } = bundle_receiver(data, send, payloads);
        let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
        let application = |channel: &str, byte: u8| {
            play::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: channel.into(),
                data: vec![byte],
            })
            .encode()
        };
        server.send(&delimiter).unwrap();
        server.send(&ping(7).encode()).unwrap();
        server.send(&application(CLIENT_MAIN_CHANNEL, 1)).unwrap();
        server
            .send(&application(CLIENT_NETWORK_CHANNEL, 2))
            .unwrap();
        server
            .send(&application(CLIENT_NETWORK_CHANNEL, 3))
            .unwrap();
        server.send(&ping(8).encode()).unwrap();
        // An open bundle neither runs a registered handler nor publishes.
        std::thread::sleep(Duration::from_millis(200));
        assert!(events.take_turn().is_empty(), "an open bundle was polled");
        assert!(
            network.calls().is_empty(),
            "a bundled handler ran before the closing delimiter"
        );
        assert!(
            main.calls().is_empty(),
            "a bundled MAIN handler ran on the network thread"
        );
        server.send(&delimiter).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while events.stats().queued_items == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        // No `Event::RawPayload` was published on its own: the closed bundle
        // is the only receipt, and it carries the payload in packet order.
        let turn = events.take_turn();
        assert_eq!(
            turn.len(),
            1,
            "an application payload was published outside its bundle"
        );
        let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
        let Event::Bundle(bundle) = event else {
            panic!("a closed bundle must stay one polled unit");
        };
        assert_eq!(bundle.len(), 3, "the bundle lost or gained an event");
        assert!(
            matches!(&bundle[0], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
        );
        assert!(
            matches!(&bundle[1], Event::RawPayload(incoming) if incoming.id.0 == CLIENT_MAIN_CHANNEL),
            "the registered payload is not owned by the bundle"
        );
        assert!(
            matches!(&bundle[2], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 8 }))
        );
        // The NETWORK handlers ran in bundle order, inside the group.
        assert_eq!(network.calls(), vec![2, 3]);
        // A MAIN handler executes only when the game applies the payload.
        assert!(main.calls().is_empty());
        assert!(
            events.take_turn().is_empty(),
            "the payload was also published separately"
        );
        writer.lock().unwrap().take().unwrap().shutdown();
        assert!(thread.join().unwrap().is_err());
        std::fs::remove_dir_all(root).unwrap();
    });
}

/// The disconnect screen's title reads how far the connection got (#20899): an address
/// that never opens ends in `ConnectScreen`'s connect thread, a login kick in
/// `ClientHandshakePacketListenerImpl.onDisconnect`, and a kick in configuration, after
/// `handleLoginFinished`, in `ClientCommonPacketListenerImpl`.
#[test]
fn a_session_reports_how_far_it_got_before_it_ended() {
    let (root, data) = empty_item_data("reached");
    let ended = |session: &Session| loop {
        let receipt = session
            .events
            .recv_timeout_owned(Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("the session did not end"));
        if let Event::Disconnected { .. } = receipt.into_parts().0 {
            break session.reached();
        }
    };
    let lang = Arc::new(Language::new());
    let unparsable = Session::connect(
        "",
        "Probe",
        None,
        cfg::ClientInformation::new(2),
        lang.clone(),
        Arc::clone(&data),
    );
    assert_eq!(ended(&unparsable), Reached::Connecting);
    let login = |finish: bool| {
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let session = Session::connect_local(
            client,
            "Probe",
            None,
            cfg::ClientInformation::new(2),
            lang.clone(),
            Arc::clone(&data),
        );
        let mut server = Connection::local(server);
        server.recv().unwrap(); // the handshake
        server.recv().unwrap(); // the login hello
        if finish {
            send_probe_login_finished(&mut server);
            server.recv().unwrap(); // LoginAcknowledged
            server
                .send(
                    &cfg::Clientbound::Disconnect(cfg::Disconnect {
                        reason: Tag::String("Not now".into()),
                    })
                    .encode(),
                )
                .unwrap();
        } else {
            server
                .send(
                    &login::Clientbound::Disconnect(login::Disconnect {
                        reason_json: r#"{"text":"Not white-listed"}"#.into(),
                    })
                    .encode(),
                )
                .unwrap();
        }
        let reached = ended(&session);
        drop(server);
        reached
    };
    assert_eq!(login(false), Reached::Login);
    assert_eq!(login(true), Reached::LoggedIn);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn stale_play_epoch_drops_send_and_current_epoch_proceeds() {
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    let (_, writer) = Connection::local(client).split();
    let (_, events) = event_channel();
    let session = local_test_session(writer, events, "Player");
    let mut server = Connection::local(server);
    let tick_end = play::Serverbound::ClientTickEnd(Empty);
    let stale_ping =
        play::Serverbound::PingRequest(horizon_protocol::packets::status::Ping { time: 99 });

    // Initial epoch 0 matches on both sides: send proceeds.
    session.send(tick_end.clone());
    let (id, bytes) = server.recv().unwrap();
    assert_eq!(play::Serverbound::decode(id, &bytes).unwrap(), tick_end);

    // Network thread advanced play_epoch to 1; game thread has not yet processed Reconfigured.
    session.play_epoch.store(1, Ordering::Release);
    session.send(stale_ping);

    // Once game thread updates client_play_epoch to 1, sends proceed and stale_ping was dropped.
    session.set_client_play_epoch(1);
    session.send(tick_end.clone());
    let (id, bytes) = server.recv().unwrap();
    assert_eq!(play::Serverbound::decode(id, &bytes).unwrap(), tick_end);
}

#[test]
fn lookahead_defers_keepalive_inside_open_bundle_and_preserves_stream_order() {
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    let (mut reader, writer) = Connection::local(client).split();
    let shared_writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
    let recorder: RecorderSlot = Arc::new(Mutex::new(None));
    let (send, recv) = event_channel_with_capacity(ping_charge());
    let (mut server_reader, mut server_writer) = Connection::local(server).split();
    server_reader.set_read_timeout(Some(WAIT)).unwrap();

    // One ping fills the queue. Keep the consumer alive until the waiting ping is published.
    assert!(send.send_waiting(Event::Packet(Box::new(ping(1)))).is_ok());
    for packet in [
        play::Clientbound::BundleDelimiter(Empty),
        keepalive(77),
        ping(99),
        play::Clientbound::BundleDelimiter(Empty),
        keepalive(88),
    ] {
        server_writer.send(&packet.encode()).unwrap();
    }

    let waiter = std::thread::spawn(move || {
        let mut lookahead = KeepAliveLookahead::new();
        let lang = Language::default();
        assert!(
            lookahead
                .wait_for_room(
                    &mut reader,
                    &shared_writer,
                    &recorder,
                    &send,
                    &lang,
                    Event::Packet(Box::new(ping(2))),
                    |r| refusal(r, &lang),
                )
                .is_ok()
        );
        lookahead
    });

    // Only the KeepAlive after the closing delimiter may be answered. Its reply also
    // proves the whole bundle was read under pressure, so it is safe to release credit.
    let (id, body) = server_reader.recv().expect("no reply outside the bundle");
    assert_eq!(
        play::Serverbound::decode(id, &body).unwrap(),
        play::Serverbound::KeepAlive(cfg::KeepAlive { id: 88 })
    );
    assert_eq!(recv.take_turn().len(), 1);
    let mut lookahead = waiter.join().unwrap();
    assert_eq!(recv.take_turn().len(), 1);

    use horizon_protocol::ids::play::clientbound::{BUNDLE_DELIMITER, KEEP_ALIVE, PING};
    let mut ids = Vec::new();
    while let Some((id, _, answered)) = lookahead.pop_front() {
        ids.push((id, answered));
    }
    assert_eq!(
        ids,
        [
            (BUNDLE_DELIMITER, false),
            (KEEP_ALIVE, false),
            (PING, false),
            (BUNDLE_DELIMITER, false),
            (KEEP_ALIVE, true),
        ]
    );
    assert!(server_reader.recv().is_err(), "unexpected second reply");
}
