/// The screen's styled component reads as the logged reason does: a number argument
/// stays a number, and a mixed list's wrapped string is not dropped.
#[test]
fn a_styled_disconnect_reason_reads_as_the_plain_one() {
    let text = |s: &str| Tag::String(s.into());
    let tag = Tag::compound([
        ("translate", text("test.wait")),
        ("fallback", text("Wait %s seconds")),
        ("with", Tag::List(vec![Tag::Byte(5)])),
        (
            "extra",
            Tag::List(vec![Tag::compound([("", text(", Alex"))])]),
        ),
    ]);
    let reason = Reason::tag(&tag, &Language::default());
    let json = reason.server_component.unwrap();
    let shown = crate::text::Text::from(serde_json::from_str::<serde_json::Value>(&json).unwrap());
    assert_eq!(shown.plain(), "Wait 5 seconds, Alex");
    assert_eq!(reason.text, shown.plain());
}

#[test]
fn lost_connections_read_like_vanillas_disconnect_reasons() {
    let lang = disconnect_language();
    let lost = |e| connection_lost(e, &lang).text;
    assert_eq!(lost(horizon_protocol::Error::timed_out()), "Timed out");
    assert_eq!(
        lost(horizon_protocol::Error::end_of_stream()),
        "End of stream"
    );
    assert_eq!(
        lost(horizon_protocol::Error::new("Bad VarInt")),
        "Internal Exception: Bad VarInt"
    );
    // createDisconnectionInfo: only the exception leaves a report (#20925).
    let exception = |e| connection_lost(e, &lang).exception;
    assert_eq!(exception(horizon_protocol::Error::timed_out()), None);
    assert_eq!(exception(horizon_protocol::Error::end_of_stream()), None);
    assert_eq!(
        exception(horizon_protocol::Error::new("Bad VarInt")).as_deref(),
        Some("Bad VarInt")
    );
}

#[test]
fn an_address_with_no_host_reads_unknown_host_in_the_players_language() {
    let mut lang = disconnect_language();
    lang.insert("disconnect.unknownHost".into(), "Hôte inconnu".into());
    let unknown = horizon_protocol::Error::unknown_host(
        "mc.example.invalid",
        Some(&"Name or service not known"),
    );
    let reason = connect_failed(&unknown, &lang);
    assert_eq!(reason.text, "Hôte inconnu");
    assert_eq!(reason.key.as_deref(), Some("disconnect.unknownHost"));
    let refused = horizon_protocol::Error::new("Connection refused: os error 111");
    let reason = connect_failed(&refused, &lang);
    assert_eq!(reason.text, "Connection refused: os error 111");
    assert_eq!(reason.key, None);
}

/// arismoko/horizon#3716: a client asked about viewed levels answers in configuration, before its
/// acknowledgement, that it views two levels besides its own.
#[test]
fn configuration_answers_the_viewed_levels_query_with_its_cap() {
    // Configuration completes and reinstalls the process-global synced
    // looks: keep it out of the looks tests' assertions.
    let _looks = crate::mobs::pack_variants::looks_test_guard();
    let (root, data) = empty_item_data("viewed-levels");
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    let (mut reader, writer) = Connection::local(client).split();
    let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
    let client_writer = writer.clone();
    let thread = std::thread::spawn(move || {
        let (send, _events) = event_channel();
        configure(
            &mut reader,
            &client_writer,
            &Arc::new(AtomicBool::new(true)),
            &Language::new(),
            &send,
            &Cookies::default(),
            &data,
            &crate::raw_payloads::Transport::empty(),
            true,
        )
    });
    let mut server = Connection::local(server);
    for packet in [
        cfg::Clientbound::CustomPayload(cfg::CustomPayload {
            channel: "horizon:levels".into(),
            data: horizon_protocol::viewed_levels::query(),
        }),
        cfg::Clientbound::FinishConfiguration(Empty),
    ] {
        server.send(&packet.encode()).unwrap();
    }
    for expected in [
        cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: "horizon:levels".into(),
            data: horizon_protocol::viewed_levels::answer(2),
        }),
        cfg::Serverbound::FinishConfiguration(Empty),
    ] {
        let (id, body) = server.recv().unwrap();
        assert_eq!(cfg::Serverbound::decode(id, &body).unwrap(), expected);
    }
    assert!(thread.join().unwrap().is_ok());
    drop(writer);
    std::fs::remove_dir_all(root).unwrap();
}

/// arismoko/horizon#3384: a client asked which `horizon:menu_extra` layout it reads answers its revision
/// in configuration, and keeps it for play (a server that never asked serves the legacy layout).
#[test]
fn configuration_answers_the_menu_extra_revision_query() {
    // Configuration completes and reinstalls the process-global synced
    // looks: keep it out of the looks tests' assertions.
    let _looks = crate::mobs::pack_variants::looks_test_guard();
    let (root, data) = empty_item_data("menu-extra-revision");
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    let (mut reader, writer) = Connection::local(client).split();
    let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
    let client_writer = writer.clone();
    let thread = std::thread::spawn(move || {
        let (send, _events) = event_channel();
        configure(
            &mut reader,
            &client_writer,
            &Arc::new(AtomicBool::new(true)),
            &Language::new(),
            &send,
            &Cookies::default(),
            &data,
            &crate::raw_payloads::Transport::empty(),
            true,
        )
    });
    let mut server = Connection::local(server);
    for packet in [
        cfg::Clientbound::CustomPayload(cfg::CustomPayload {
            channel: "horizon:menu_extra".into(),
            data: horizon_protocol::menu_extra::query(),
        }),
        cfg::Clientbound::FinishConfiguration(Empty),
    ] {
        server.send(&packet.encode()).unwrap();
    }
    for expected in [
        cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: "horizon:menu_extra".into(),
            data: horizon_protocol::menu_extra::answer(),
        }),
        cfg::Serverbound::FinishConfiguration(Empty),
    ] {
        let (id, body) = server.recv().unwrap();
        assert_eq!(cfg::Serverbound::decode(id, &body).unwrap(), expected);
    }
    // A failure reads as 0 and fails the assertion below.
    let revision = thread
        .join()
        .unwrap()
        .map(|registries| registries.menu_extra_revision)
        .unwrap_or(0);
    drop(writer);
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(revision, horizon_protocol::menu_extra::REVISION);
}

#[test]
fn configuration_answers_the_content_identity_challenge() {
    // Configuration completes and reinstalls the process-global synced
    // looks: keep it out of the looks tests' assertions.
    let _looks = crate::mobs::pack_variants::looks_test_guard();
    let root =
        std::env::temp_dir().join(format!("horizon-content-identity-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("facts.json"),
        br#"{"states":[["minecraft:stone",false,false,"Block{minecraft:stone}",{"id":"minecraft:stone"}]]}"#,
    )
    .unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let data = crate::test_resources::item_data(&root, DataLoadOrigin::ClientPreload).unwrap();
    let expected = crate::content_identity::identity(&root, data.defaults()).unwrap();
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    let (mut reader, writer) = Connection::local(client).split();
    let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
    // Keep the connection owner alive until the peer receives the queued
    // finish ACK, as a real Session does when configure returns to play.
    let client_writer = writer.clone();
    let thread = std::thread::spawn(move || {
        let (send, _events) = event_channel();
        configure(
            &mut reader,
            &client_writer,
            &Arc::new(AtomicBool::new(true)),
            &Language::new(),
            &send,
            &Cookies::default(),
            &data,
            &crate::raw_payloads::Transport::empty(),
            true,
        )
    });
    let mut server = Connection::local(server);
    server
        .send(
            &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: crate::content_identity::CHANNEL.into(),
                data: vec![],
            })
            .encode(),
        )
        .unwrap();
    server
        .send(&cfg::Clientbound::Ping(cfg::Ping { id: 17 }).encode())
        .unwrap();
    let (id, body) = server.recv().unwrap();
    assert_eq!(
        cfg::Serverbound::decode(id, &body).unwrap(),
        cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: crate::content_identity::CHANNEL.into(),
            data: expected.to_vec(),
        })
    );
    let (id, body) = server.recv().unwrap();
    assert_eq!(
        cfg::Serverbound::decode(id, &body).unwrap(),
        cfg::Serverbound::Pong(cfg::Ping { id: 17 })
    );
    server
        .send(&cfg::Clientbound::FinishConfiguration(Empty).encode())
        .unwrap();
    let (id, body) = server.recv().unwrap();
    assert_eq!(
        cfg::Serverbound::decode(id, &body).unwrap(),
        cfg::Serverbound::FinishConfiguration(Empty)
    );
    assert!(thread.join().unwrap().is_ok());
    drop(writer);
    std::fs::remove_dir_all(
        std::env::temp_dir().join(format!("horizon-content-identity-{}", std::process::id())),
    )
    .unwrap();
}

#[test]
fn disconnect_and_drop_do_not_wait_for_a_stalled_reader() {
    // A reader can remain stalled after Windows socket shutdown. It must
    // not delay either an explicit leave or Session's Drop on the UI thread.
    for explicit_disconnect in [true, false] {
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        let (_reader, writer) = Connection::local(client).split();
        let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
        let (_send, events) = event_channel();
        let (release, stalled) = channel();
        let (finished, completed) = channel();
        let thread = std::thread::spawn(move || {
            let _ = stalled.recv_timeout(std::time::Duration::from_secs(3));
            let _ = finished.send(());
        });
        let mut session = Session {
            events,
            payload_events: event_channel().0,
            payloads: crate::raw_payloads::Transport::empty(),
            writer: writer.clone(),
            configuring: Arc::new(AtomicBool::new(false)),
            play_epoch: Arc::new(AtomicU64::new(0)),
            client_play_epoch: Arc::new(AtomicU64::new(0)),
            thread: Some(thread),
            address: "local".into(),
            name: "TestPlayer".into(),
            counters: Arc::new(Mutex::new(None)),
            cookies: Cookies::default(),
            debug: false,
            far: Arc::default(),
            recorder: Arc::new(Mutex::new(None)),
            serial: next_serial(),
            reached: Arc::default(),
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        let started = std::time::Instant::now();
        if explicit_disconnect {
            session.disconnect();
            session.disconnect(); // Repeated cleanup is harmless.
        }
        drop(session);
        let elapsed = started.elapsed();
        let reader_still_pending = completed.try_recv().is_err();
        // Always release the synthetic reader before asserting, even if
        // a future regression restores the blocking join.
        let _ = release.send(());
        if reader_still_pending {
            completed
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap();
        }
        assert!(
            writer.lock().unwrap().is_none(),
            "connection was not closed"
        );
        assert!(
            reader_still_pending,
            "disconnect waited for the stalled reader"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "disconnect took {elapsed:?}"
        );
    }
}

#[test]
fn export_fences_order_local_play_traffic_in_both_directions() {
    // The session completes configuration against the LAN server and
    // reinstalls the process-global synced looks: keep it out of the
    // looks tests' assertions.
    let _looks = crate::mobs::pack_variants::looks_test_guard();
    use crate::lan::{Lan, NetConfig, NetEvent, data::SyncData};
    use horizon_protocol::packets::play::{Clientbound as C, Serverbound as S};
    use std::time::Instant;

    let (root, data) = empty_item_data("export-fence");
    let lan = Lan::start_with(
        Arc::new(SyncData::empty()),
        NetConfig {
            singleplayer_profile: Some(("Owner".into(), offline_uuid("Owner"))),
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Export".into(), 2)
        },
    )
    .unwrap();
    let session = Session::connect_local(
        lan.connect_local().unwrap(),
        "Owner",
        None,
        cfg::ClientInformation::new(2),
        Arc::new(Language::new()),
        data,
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let joined = loop {
        if let Some(joined) =
            lan.poll()
                .into_iter()
                .find_map(|receipt| match receipt.into_parts().0 {
                    NetEvent::Joined(joined) => Some(joined),
                    _ => None,
                })
        {
            break joined;
        }
        assert!(Instant::now() < deadline, "local fixture did not join");
        std::thread::yield_now();
    };
    let receive = || loop {
        if let Ok(receipt) = session.events.recv_timeout_owned(Duration::from_secs(2)) {
            match receipt.into_parts().0 {
                Event::Packet(packet) => break *packet,
                Event::Disconnected { reason, .. } => panic!("{reason}"),
                _ => {}
            }
        } else {
            panic!("local play packet did not arrive");
        }
    };

    let movement = S::MovePlayerPos(play::MovePlayerPos {
        x: 4.0,
        y: 65.0,
        z: 7.0,
        flags: 1,
    });
    let input_fence = 43_u64.to_be_bytes().to_vec();
    session.send(movement.clone());
    session.send(S::Unknown(EXPORT_FENCE, input_fence.clone()));
    assert_eq!(receive(), C::Unknown(EXPORT_FENCE, input_fence));
    assert!(lan.poll().into_iter().any(|receipt| matches!(
        receipt.into_parts().0, NetEvent::Packet(conn, packet, _)
            if conn == joined.conn && *packet == movement
    )));

    let time = C::SetTime(play::SetTime {
        game_time: 121,
        clocks: Vec::new(),
    });
    let output_fence = C::Unknown(EXPORT_FENCE, 44_u64.to_be_bytes().to_vec());
    joined.sender.send(time.encode());
    joined.sender.send(output_fence.encode());
    assert_eq!(receive(), time);
    assert_eq!(receive(), output_fence);

    drop(session);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn pings_wait_behind_teleports_but_keepalives_do_not_wait_for_the_game() {
    let (root, data) = empty_item_data("pings");
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    let (mut reader, writer) = Connection::local(client).split();
    let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
    let (send, events) = event_channel();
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
            &crate::raw_payloads::Transport::empty(),
        )
    });
    let mut server = Connection::local(server);
    let teleport = play::Clientbound::PlayerPosition(play::PlayerPosition {
        teleport: 42,
        position: [10.0, 64.0, 10.0],
        delta: [0.0; 3],
        yaw: 90.0,
        pitch: 0.0,
        relatives: 0,
    });
    server.send(&teleport.encode()).unwrap();
    server
        .send(&play::Clientbound::Ping(cfg::Ping { id: 7 }).encode())
        .unwrap();
    // A reply to this proves the receive loop has passed the ping. The
    // old implementation instead replies with Pong before this keepalive.
    server
        .send(&play::Clientbound::KeepAlive(cfg::KeepAlive { id: 9 }).encode())
        .unwrap();
    let (id, body) = server.recv().unwrap();
    assert_eq!(
        play::Serverbound::decode(id, &body).unwrap(),
        play::Serverbound::KeepAlive(cfg::KeepAlive { id: 9 })
    );
    let timeout = Duration::from_secs(5);
    let (event, _teleport_credit) = events.recv_timeout_owned(timeout).unwrap().into_parts();
    assert!(matches!(event, Event::Packet(p) if *p == teleport));
    let (event, _ping_credit) = events.recv_timeout_owned(timeout).unwrap().into_parts();
    assert!(
        matches!(event, Event::Packet(p) if *p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
    );
    writer.lock().unwrap().take().unwrap().shutdown();
    assert!(thread.join().unwrap().is_err());
    std::fs::remove_dir_all(root).unwrap();
}

/// #18380: the play loop over a pipe, handing its packets to an incoming queue.
struct PlayLoop {
    events: ingress::Consumer<Event>,
    /// The server's end, which gives up on a read after [`WAIT`].
    server: Connection,
    writer: Arc<Mutex<Option<QueuedWriter>>>,
    configuring: Arc<AtomicBool>,
    /// How the loop ended, once it has.
    ended: std::sync::mpsc::Receiver<Result<Reason, Reason>>,
    /// What `configuring` read on this loop's thread each time a reconfiguration's
    /// acknowledgement was about to be queued.
    phase_at_acknowledgement: std::sync::mpsc::Receiver<bool>,
    root: PathBuf,
}

/// How long a test waits for anything, so a missed wakeup fails instead of hanging.
const WAIT: Duration = Duration::from_secs(5);

impl PlayLoop {
    fn start(name: &str, budget: usize) -> Self {
        let (root, data) = empty_item_data(name);
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (mut reader, writer) = Connection::local(client).split();
        let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
        let configuring = Arc::new(AtomicBool::new(false));
        let (send, events) = ingress::channel(budget, Event::ingress_charge).unwrap();
        let (thread_writer, thread_configuring) = (writer.clone(), configuring.clone());
        let (done, ended) = channel();
        let (probe, phase_at_acknowledgement) = channel();
        std::thread::spawn(move || {
            PHASE_PROBE.set(Some(probe));
            let _ = done.send(receive_play(
                &mut reader,
                &thread_writer,
                &thread_configuring,
                &Arc::new(AtomicU64::new(0)),
                &Language::new(),
                &send,
                &Cookies::default(),
                &crate::lod_net::Inbox::default(),
                &data,
                &Arc::new(Mutex::new(None)),
                &crate::raw_payloads::Transport::empty(),
            ));
        });
        let server = Connection::local(server);
        server.reader.set_read_timeout(Some(WAIT)).unwrap();
        Self {
            events,
            server,
            writer,
            configuring,
            ended,
            phase_at_acknowledgement,
            root,
        }
    }
    fn send(&mut self, packet: play::Clientbound) {
        self.server.send(&packet.encode()).unwrap();
    }
    fn reply(&mut self) -> play::Serverbound {
        let (id, body) = self.server.recv().expect("no reply in time");
        play::Serverbound::decode(id, &body).unwrap()
    }
    fn configuration_reply(&mut self) -> cfg::Serverbound {
        let (id, body) = self.server.recv().expect("no reply in time");
        cfg::Serverbound::decode(id, &body).unwrap()
    }
    fn running(&self) -> bool {
        matches!(
            self.ended.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        )
    }
    /// The reason the loop ended with, as its text and key: `Ok` from the server,
    /// `Err` from this side.
    fn end(self) -> Result<(String, Option<String>), (String, Option<String>)> {
        let ended = self.ended.recv_timeout(WAIT).expect("the loop never ended");
        std::fs::remove_dir_all(&self.root).unwrap();
        let parts = |reason: Reason| (reason.text, reason.key);
        ended.map(parts).map_err(parts)
    }
    fn shut(self) -> Result<(String, Option<String>), (String, Option<String>)> {
        if let Some(writer) = self.writer.lock().unwrap().take() {
            writer.shutdown();
        }
        self.end()
    }
}

thread_local! {
    /// Set only on a [`PlayLoop`]'s own thread: where it hears what `configuring`
    /// read as a reconfiguration's acknowledgement was about to be queued.
    static PHASE_PROBE: std::cell::RefCell<Option<std::sync::mpsc::Sender<bool>>> =
        const { std::cell::RefCell::new(None) };
}

/// Called under the writer lock, right before the acknowledgement is queued.
pub(super) fn observe_phase_at_acknowledgement(configuring: &AtomicBool) {
    PHASE_PROBE.with_borrow(|probe| {
        if let Some(probe) = probe {
            let _ = probe.send(configuring.load(Ordering::Acquire));
        }
    });
}

fn ping(id: i32) -> play::Clientbound {
    play::Clientbound::Ping(cfg::Ping { id })
}

fn keepalive(id: i64) -> play::Clientbound {
    play::Clientbound::KeepAlive(cfg::KeepAlive { id })
}

/// The bytes one queued ping holds in the incoming queue.
fn ping_charge() -> usize {
    Event::Packet(Box::new(ping(0))).ingress_charge()
        + horizon_mod_runtime::byte_channel::message_overhead::<Event>()
}

/// #18380: a game that stalls (a shader pack compiling) while a world's first view
/// streams in fills its incoming queue. The connection waits for it instead of ending.
#[test]
fn a_full_incoming_queue_waits_for_a_slow_game_instead_of_disconnecting() {
    let mut play = PlayLoop::start("ingress-stall", 2 * ping_charge());
    for id in 0..20 {
        play.send(ping(id));
    }
    for id in 0..20 {
        let (event, credit) = play.events.recv_timeout_owned(WAIT).unwrap().into_parts();
        assert!(matches!(event, Event::Packet(p) if *p == ping(id)));
        // The game holds each packet's charge for a while, as its backlog does.
        std::thread::sleep(Duration::from_millis(10));
        drop(credit);
    }
    play.send(keepalive(9));
    assert_eq!(
        play.reply(),
        play::Serverbound::KeepAlive(cfg::KeepAlive { id: 9 })
    );
    assert!(play.running());
    assert!(play.shut().is_err());
}

/// #18380: what main dropped under pressure (a pack pop) is still dropped, not waited
/// for, so keepalives behind it are answered while the game is stalled.
#[test]
fn a_full_queue_still_answers_keepalives_behind_a_best_effort_event() {
    let mut play = PlayLoop::start("ingress-best-effort", ping_charge());
    play.send(ping(1));
    play.send(play::Clientbound::ResourcePackPop(cfg::ResourcePackPop {
        id: None,
    }));
    play.send(keepalive(9));
    assert_eq!(
        play.reply(),
        play::Serverbound::KeepAlive(cfg::KeepAlive { id: 9 })
    );
    assert!(play.running());
    assert!(play.shut().is_err());
}

/// #25267: when the ingress queue is full and a gameplay packet waits for room,
/// keepalives queued behind it are still answered promptly and packet order is kept.
#[test]
fn a_full_queue_still_answers_keepalives_behind_a_waiting_event() {
    let mut play = PlayLoop::start("ingress-keepalive-backpressure", ping_charge());
    play.send(ping(1));
    play.send(ping(2));
    play.send(ping(3));
    play.send(keepalive(9));
    assert_eq!(
        play.reply(),
        play::Serverbound::KeepAlive(cfg::KeepAlive { id: 9 })
    );
    assert!(play.running());
    for id in [1, 2, 3] {
        let (event, credit) = play.events.recv_timeout_owned(WAIT).unwrap().into_parts();
        assert!(matches!(event, Event::Packet(p) if *p == ping(id)));
        drop(credit);
    }
    assert!(play.shut().is_err());
}

/// #25270: an EOF seen during lookahead must not drop the waiting event or a
/// server Disconnect queued before FIN.
#[test]
fn a_read_error_during_lookahead_drains_queued_events_and_disconnect_reason() {
    let mut play = PlayLoop::start("ingress-lookahead-eof", ping_charge());
    play.send(ping(1));
    play.send(ping(2));
    play.send(play::Clientbound::Disconnect(cfg::Disconnect {
        reason: Tag::String("bye".into()),
    }));
    // Give lookahead time to read Disconnect, then close the peer so the next
    // lookahead read hits EOF while ping(1) still holds the ingress budget.
    std::thread::sleep(Duration::from_millis(100));
    let (closed_client, _closed_server) = horizon_protocol::connection::Pipe::pair();
    drop(std::mem::replace(
        &mut play.server,
        Connection::local(closed_client),
    ));
    std::thread::sleep(Duration::from_millis(100));
    for id in [1, 2] {
        let (event, credit) = play.events.recv_timeout_owned(WAIT).unwrap().into_parts();
        assert!(matches!(event, Event::Packet(p) if *p == ping(id)));
        drop(credit);
    }
    assert_eq!(play.end(), Ok(("bye".to_owned(), None)));
}

/// #18380: a reconfiguration turns the game's answers to configuration only once the
/// acknowledgement is queued, or an answer to a play packet the game still holds
/// reaches a server that reads it as play. And a stalled game doesn't hold up
/// configuration: its keepalives are answered while the queue is still full.
#[test]
fn a_reconfiguration_is_acknowledged_first_and_answered_while_the_game_stalls() {
    let mut play = PlayLoop::start("ingress-reconfigure", ping_charge());
    play.send(ping(1));
    play.send(play::Clientbound::StartConfiguration(Empty));
    assert_eq!(
        play.reply(),
        play::Serverbound::ConfigurationAcknowledged(Empty)
    );
    // The acknowledgement is on the wire, so the probe before it has reported.
    let seen: Vec<bool> = play.phase_at_acknowledgement.try_iter().collect();
    assert_eq!(
        seen,
        [false],
        "configuring turned before the acknowledgement"
    );
    // The loop turns `configuring` after the acknowledgement is queued, so the
    // store can land just after the reply reaches this side: wait for it instead
    // of racing it (a loaded machine runs the two out of order).
    let deadline = std::time::Instant::now() + WAIT;
    while !play.configuring.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        play.configuring.load(Ordering::Acquire),
        "configuring never turned after the acknowledgement"
    );
    play.server
        .send(&cfg::Clientbound::ResetChat(Empty).encode())
        .unwrap();
    play.server
        .send(&cfg::Clientbound::KeepAlive(cfg::KeepAlive { id: 5 }).encode())
        .unwrap();
    assert_eq!(
        play.configuration_reply(),
        cfg::Serverbound::KeepAlive(cfg::KeepAlive { id: 5 })
    );
    assert!(play.running());
    let (event, credit) = play.events.recv_timeout_owned(WAIT).unwrap().into_parts();
    assert!(matches!(event, Event::Packet(p) if *p == ping(1)));
    drop(credit);
    let (event, _credit) = play.events.recv_timeout_owned(WAIT).unwrap().into_parts();
    assert!(matches!(event, Event::Reconfiguring));
    assert!(play.shut().is_err());
}

/// #26733: behind a proxy, a server that never asked for the chunk cache must not write to
/// the store of the one before it, whatever hash it names.
#[test]
fn a_server_that_does_not_ask_leaves_the_last_ones_chunks_alone() {
    use horizon_protocol::{
        chunk::{ChunkData, LightData},
        chunk_ref::{self, Message},
    };
    let _looks = crate::mobs::pack_variants::looks_test_guard();
    fn next(play: &mut PlayLoop) -> play::Clientbound {
        loop {
            let (event, _credit) = play.events.recv_timeout_owned(WAIT).unwrap().into_parts();
            if let Event::Packet(packet) = event {
                return *packet;
            }
        }
    }
    /// Configured again, by a server that asks for `world`'s chunks or does not ask: the answer.
    fn configured(play: &mut PlayLoop, world: Option<u64>) -> Option<Vec<u32>> {
        play.send(play::Clientbound::StartConfiguration(Empty));
        assert_eq!(
            play.reply(),
            play::Serverbound::ConfigurationAcknowledged(Empty)
        );
        let held = world.map(|world| {
            let query = cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: chunk_ref::CHANNEL.into(),
                data: chunk_ref::query(world),
            });
            play.server.send(&query.encode()).unwrap();
            match play.configuration_reply() {
                cfg::Serverbound::CustomPayload(p) => chunk_ref::read_answer(&p.data).unwrap(),
                other => panic!("{other:?}"),
            }
        });
        play.server
            .send(&cfg::Clientbound::FinishConfiguration(Empty).encode())
            .unwrap();
        assert_eq!(
            play.configuration_reply(),
            cfg::Serverbound::FinishConfiguration(Empty)
        );
        // Taken as the game takes them: the queue holds one `Reconfiguring` at a time.
        loop {
            let (event, _credit) = play.events.recv_timeout_owned(WAIT).unwrap().into_parts();
            if matches!(event, Event::Reconfigured(..)) {
                return held;
            }
        }
    }
    let terrain = |byte: u8| {
        play::Clientbound::LevelChunkWithLight(play::LevelChunkWithLight {
            x: 3,
            z: -4,
            chunk: ChunkData {
                heightmaps: Vec::new(),
                buffer: vec![byte; 64],
                block_entities: Vec::new(),
            },
            light: LightData {
                sky_mask: Vec::new(),
                block_mask: Vec::new(),
                empty_sky_mask: Vec::new(),
                empty_block_mask: Vec::new(),
                sky: Vec::new(),
                block: Vec::new(),
            },
        })
    };
    let message = |m: Message| {
        play::Clientbound::CustomPayload(cfg::CustomPayload {
            channel: chunk_ref::CHANNEL.into(),
            data: chunk_ref::encode(&m),
        })
    };
    let at = chunk_ref::Chunk {
        x: 3,
        z: -4,
        hash: 77,
    };
    // The payload after the one-byte packet id.
    let payload = terrain(1).encode()[1..].to_vec();
    let tags = chunk_ref::tags_range(&payload).unwrap();
    let digest = crate::chunk_store::digest(&payload[..tags.start], &payload[tags.end..]);
    let reference = message(Message::Reference(
        at,
        digest,
        payload[tags.clone()].to_vec(),
    ));

    let mut play = PlayLoop::start("chunk-cache-proxy", 1 << 24);
    assert_eq!(configured(&mut play, Some(5)), Some(Vec::new()));
    play.send(message(Message::Store(at, tags.clone())));
    play.send(terrain(1));
    assert_eq!(next(&mut play), terrain(1));
    play.send(reference.clone());
    assert_eq!(next(&mut play), terrain(1));

    // Another server of the proxy, with other terrain at the same place.
    configured(&mut play, None);
    play.send(message(Message::Store(at, tags)));
    play.send(terrain(2));
    assert_eq!(next(&mut play), terrain(2));

    // Back, once the closed store's writer has written the chunk.
    let deadline = std::time::Instant::now() + WAIT;
    while configured(&mut play, Some(5)) != Some(vec![77]) {
        assert!(std::time::Instant::now() < deadline, "never written");
        std::thread::sleep(Duration::from_millis(5));
    }
    play.send(reference);
    assert_eq!(next(&mut play), terrain(1));
    assert!(play.shut().is_err());
    let _ = std::fs::remove_dir_all(crate::chunk_store::root().unwrap());
}

/// #18380: waiting for room ends when the game drops its end, and a packet that could
/// never fit is refused with that reason instead of a bare "Disconnected".
#[test]
fn a_waiting_connection_ends_on_a_closed_queue_or_a_packet_larger_than_it() {
    let mut play = PlayLoop::start("ingress-closed", ping_charge());
    play.send(ping(1));
    play.send(ping(2));
    std::thread::sleep(Duration::from_millis(200));
    assert!(play.running(), "the full queue ended the connection");
    drop(std::mem::replace(&mut play.events, event_channel().1));
    assert_eq!(play.end(), Err(("Disconnected".to_owned(), None)));

    let mut play = PlayLoop::start("ingress-oversize", ping_charge() - 1);
    play.send(ping(1));
    let Err((text, key)) = play.end() else {
        panic!("a packet larger than the queue was taken");
    };
    assert_eq!(
        key.as_deref(),
        Some("horizon.multiplayer.incoming_too_large")
    );
    // A permanent refusal: the next attempt would hit it again.
    assert!(!crate::reconnect::allowed(&text, key.as_deref(), false));
}

fn local_test_session(
    writer: horizon_protocol::connection::ConnWriter,
    events: ingress::Consumer<Event>,
    name: &str,
) -> Session {
    Session {
        events,
        payload_events: event_channel().0,
        payloads: crate::raw_payloads::Transport::empty(),
        writer: Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap()))),
        configuring: Arc::new(AtomicBool::new(false)),
        play_epoch: Arc::new(AtomicU64::new(0)),
        client_play_epoch: Arc::new(AtomicU64::new(0)),
        thread: None,
        address: "local".into(),
        name: name.into(),
        counters: Arc::new(Mutex::new(None)),
        cookies: Cookies::default(),
        debug: false,
        far: Arc::default(),
        recorder: Arc::new(Mutex::new(None)),
        serial: next_serial(),
        reached: Arc::default(),
        cancelled: Arc::new(AtomicBool::new(false)),
    }
}

#[test]
fn local_send_rejects_unknown_oversize_payload_before_writing() {
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    let (_, writer) = Connection::local(client).split();
    let (_, events) = event_channel();
    let session = local_test_session(writer, events, "Player");
    let mut server = Connection::local(server);
    let payload = |size| {
        play::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: "test:opaque".into(),
            data: vec![0x83; size],
        })
    };
    assert!(session.try_send(payload(32_767)));
    let (id, bytes) = server.recv().unwrap();
    assert_eq!(
        play::Serverbound::decode(id, &bytes).unwrap(),
        payload(32_767)
    );
    assert!(!session.try_send(payload(32_768)));
    session.send(play::Serverbound::ClientTickEnd(Empty));
    let (id, bytes) = server.recv().unwrap();
    assert_eq!(
        play::Serverbound::decode(id, &bytes).unwrap(),
        play::Serverbound::ClientTickEnd(Empty)
    );
}

#[test]
fn a_closed_play_writer_refuses_packets_before_session_cleanup() {
    let (client, _server) = horizon_protocol::connection::Pipe::pair();
    let (_, writer) = Connection::local(client).split();
    let (_, events) = event_channel();
    let session = local_test_session(writer, events, "Player");
    // A queue failure shuts down the writer before the reader removes it.
    session.writer.lock().unwrap().as_ref().unwrap().shutdown();
    assert!(!session.try_send(play::Serverbound::ClientTickEnd(Empty)));
}

#[test]
fn play_packets_wait_out_a_reconfiguration() {
    let (root, data) = empty_item_data("reconfiguration");
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    let (mut reader, writer) = Connection::local(client).split();
    let (send, events) = event_channel();
    let session = local_test_session(writer, events, "Player");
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
    let tick_end = play::Serverbound::ClientTickEnd(Empty);
    server
        .send(&play::Clientbound::StartConfiguration(Empty).encode())
        .unwrap();
    let (id, body) = server.recv().unwrap();
    assert_eq!(
        play::Serverbound::decode(id, &body).unwrap(),
        play::Serverbound::ConfigurationAcknowledged(Empty)
    );
    // The game thread still ticks the old level: nothing of it goes out.
    session.send(tick_end.clone());
    session.accept_code_of_conduct();
    let (id, body) = server.recv().unwrap();
    assert_eq!(
        cfg::Serverbound::decode(id, &body).unwrap(),
        cfg::Serverbound::AcceptCodeOfConduct(Empty)
    );
    server
        .send(&cfg::Clientbound::FinishConfiguration(Empty).encode())
        .unwrap();
    let (id, body) = server.recv().unwrap();
    assert_eq!(
        cfg::Serverbound::decode(id, &body).unwrap(),
        cfg::Serverbound::FinishConfiguration(Empty)
    );
    // Before the game thread processes Event::Reconfigured, stale-epoch sends are still dropped.
    // A delayed answer to the configuration screen must also stay off the wire.
    session.accept_code_of_conduct();
    session.send(tick_end.clone());
    let deadline = std::time::Instant::now() + WAIT;
    let mut reconfigured_epoch = None;
    while std::time::Instant::now() < deadline {
        for receipt in session.poll() {
            let (event, _credit) = receipt.into_parts();
            if let Event::Reconfigured(epoch, _) = event {
                reconfigured_epoch = Some(epoch);
            }
        }
        if reconfigured_epoch.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    session.set_client_play_epoch(reconfigured_epoch.expect("expected Event::Reconfigured"));
    // Back in play with the new epoch acknowledged, the game's packets flow again.
    session.send(tick_end.clone());
    let (id, body) = server.recv().unwrap();
    assert_eq!(play::Serverbound::decode(id, &body).unwrap(), tick_end);
    drop(session);
    assert!(thread.join().unwrap().is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn stored_cookies_are_capped_by_count_and_bytes() {
    let cookies = Cookies::default();
    for i in 0..MAX_COOKIES {
        store_cookie(&cookies, format!("proxy:k{i}"), vec![1]).unwrap();
    }
    assert!(store_cookie(&cookies, "proxy:extra".into(), vec![1]).is_err());
    assert_eq!(cookies.lock().unwrap().len(), MAX_COOKIES);
    // Replacing a kept key still works at the cap.
    store_cookie(&cookies, "proxy:k0".into(), vec![2, 3]).unwrap();

    let cookies = Cookies::default();
    assert!(store_cookie(&cookies, "proxy:big".into(), vec![0; MAX_COOKIE_BYTES]).is_err());
    assert!(cookies.lock().unwrap().is_empty());
}

#[test]
fn play_answers_cookie_requests_from_stored_cookies_and_follows_transfers() {
    let (root, data) = empty_item_data("cookies");
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    let (mut reader, writer) = Connection::local(client).split();
    let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
    let (send, events) = event_channel();
    let cookies = Cookies::default();
    let (thread_writer, thread_cookies) = (writer.clone(), cookies.clone());
    let thread = std::thread::spawn(move || {
        receive_play(
            &mut reader,
            &thread_writer,
            &Arc::new(AtomicBool::new(false)),
            &Arc::new(AtomicU64::new(0)),
            &Language::new(),
            &send,
            &thread_cookies,
            &crate::lod_net::Inbox::default(),
            &data,
            &Arc::new(Mutex::new(None)),
            &crate::raw_payloads::Transport::empty(),
        )
    });
    let mut server = Connection::local(server);
    let ask = |server: &mut Connection, key: &str| {
        let request = play::Clientbound::CookieRequest(cfg::CookieRequest { key: key.into() });
        server.send(&request.encode()).unwrap();
        let (id, body) = server.recv().unwrap();
        play::Serverbound::decode(id, &body).unwrap()
    };
    // handleRequestCookie answers an unknown key with no payload.
    assert_eq!(
        ask(&mut server, "proxy:session"),
        play::Serverbound::CookieResponse(cfg::CookieResponse {
            key: "proxy:session".into(),
            payload: None,
        })
    );
    let store = play::Clientbound::StoreCookie(cfg::StoreCookie {
        key: "proxy:session".into(),
        payload: vec![1, 2, 3],
    });
    server.send(&store.encode()).unwrap();
    assert_eq!(
        ask(&mut server, "proxy:session"),
        play::Serverbound::CookieResponse(cfg::CookieResponse {
            key: "proxy:session".into(),
            payload: Some(vec![1, 2, 3]),
        })
    );
    let transfer = play::Clientbound::Transfer(cfg::Transfer {
        host: "example.net".into(),
        port: 25566,
        properties: Vec::new(),
    });
    server.send(&transfer.encode()).unwrap();
    assert!(thread.join().unwrap().is_ok());
    let turn: Vec<_> = events
        .take_turn()
        .into_iter()
        .map(ingress::OwnedReceipt::into_parts)
        .collect();
    assert!(matches!(
        turn.last(),
        Some((Event::Transfer { host, port: 25566 }, _credit)) if host == "example.net"
    ));
    // The stored cookie stays for the next connection (TransferState).
    assert_eq!(
        cookies.lock().unwrap().get("proxy:session"),
        Some(&vec![1, 2, 3])
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn server_brand_payload_is_decoded_and_invalid_or_unrelated_payloads_are_ignored() {
    let (send, events) = event_channel();
    let mut writer = horizon_protocol::buf::Writer::new();
    writer.string("vanilla");
    let mut payload = cfg::CustomPayload {
        channel: "minecraft:brand".into(),
        data: writer.data,
    };
    receive_brand(&payload, &send);
    let (event, _credit) = events.try_recv_owned().unwrap().into_parts();
    assert!(matches!(event, Event::Brand(brand) if brand == "vanilla"));
    payload.channel = "example:other".into();
    receive_brand(&payload, &send);
    assert!(events.try_recv_owned().is_err());
    payload.channel = "minecraft:brand".into();
    payload.data = vec![0xff];
    receive_brand(&payload, &send);
    assert!(events.try_recv_owned().is_err());
}
