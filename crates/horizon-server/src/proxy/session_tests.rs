use super::*;

#[test]
fn the_client_follows_the_game_through_configuration_and_back() {
    use ids::{configuration::serverbound as cfg, play::serverbound as play};
    let mut phase = Phase::Config;
    for (id, expected) in [
        (cfg::CLIENT_INFORMATION, Phase::Config),
        (cfg::FINISH_CONFIGURATION, Phase::Play),
        (play::KEEP_ALIVE, Phase::Play),
        // 3 means FinishConfiguration only in configuration: in play it is another packet.
        (cfg::FINISH_CONFIGURATION, Phase::Play),
        (play::CONFIGURATION_ACKNOWLEDGED, Phase::Config),
        // 16 is ConfigurationAcknowledged only in play.
        (play::CONFIGURATION_ACKNOWLEDGED, Phase::Config),
    ] {
        phase = next_phase(phase, id);
        assert_eq!(phase, expected, "after packet {id}");
    }
}

#[test]
fn only_a_shutdown_kick_in_the_clients_own_state_is_a_stop() {
    let kick = translated_payload("multiplayer.disconnect.server_shutdown");
    assert!(is_shutdown_kick(
        Phase::Play,
        ids::play::clientbound::DISCONNECT,
        &kick
    ));
    assert!(is_shutdown_kick(
        Phase::Config,
        ids::configuration::clientbound::DISCONNECT,
        &kick
    ));
    // A ban is a kick the player must see.
    let ban = translated_payload("multiplayer.disconnect.banned");
    assert!(!is_shutdown_kick(
        Phase::Play,
        ids::play::clientbound::DISCONNECT,
        &ban
    ));
    // The same words in another packet (chat) are not a kick.
    assert!(!is_shutdown_kick(
        Phase::Play,
        ids::play::clientbound::SYSTEM_CHAT,
        &kick
    ));
    let mut literal = Writer::new();
    literal.nbt(&super::super::wire::Tag::String(SHUTDOWN_KEY.into()));
    assert!(!is_shutdown_kick(
        Phase::Play,
        ids::play::clientbound::DISCONNECT,
        &literal.data
    ));
}

fn session_named(proxy: &super::super::Proxy, name: &str) -> Arc<Session> {
    proxy
        .inner
        .snapshot()
        .into_iter()
        .find(|s| s.name == name)
        .unwrap()
}

#[test]
fn a_busy_writer_does_not_stop_the_keep_alives_of_the_other_sessions() {
    use super::super::join_tests::{FakeGame, join, proxy_for, temp_dir};
    let dir = temp_dir("busy-writer");
    let secret = super::super::secret(&dir).unwrap();
    let game = FakeGame::start(&secret);
    let (proxy, port) = proxy_for(&game, &dir);
    proxy.game_up();
    let mut first = join(port, "Slow", &[]);
    let mut second = join(port, "Other", &[]);
    let (slow, other) = (
        session_named(&proxy, "Slow"),
        session_named(&proxy, "Other"),
    );
    proxy.game_stopping();
    for s in [&slow, &other] {
        while !s.lock().held {
            thread::sleep(Duration::from_millis(10));
        }
    }
    // Both players answer StartConfiguration, so that they are kept alive.
    for (client, session) in [(&mut first, &slow), (&mut second, &other)] {
        client
            .reader
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        while client.recv().unwrap().0 != ids::play::clientbound::START_CONFIGURATION {}
        client
            .send(&body(
                ids::play::serverbound::CONFIGURATION_ACKNOWLEDGED,
                &[],
            ))
            .unwrap();
        while session.lock().pending_ack {
            thread::sleep(Duration::from_millis(10));
        }
    }
    // A send to the first player is under way.
    let busy = slow.client();
    let (done, finished) = std::sync::mpsc::channel();
    let (ticking, other_ticking) = (slow.clone(), other.clone());
    thread::spawn(move || {
        let later = Instant::now() + Duration::from_secs(60);
        ticking.tick(later, Duration::from_secs(3600));
        other_ticking.tick(later, Duration::from_secs(3600));
        let _ = done.send(());
    });
    let ticked = finished.recv_timeout(Duration::from_secs(2));
    assert!(ticked.is_ok(), "tick waited for a writer that is busy");
    // The other player still hears the keep-alive, though the first one's writer is held.
    loop {
        let (id, _) = second.recv().unwrap();
        if id == ids::configuration::clientbound::KEEP_ALIVE {
            break;
        }
    }
    // The first player's keep-alive waits on its own thread and goes out once the writer is free.
    drop(busy);
    loop {
        let (id, _) = first.recv().unwrap();
        if id == ids::configuration::clientbound::KEEP_ALIVE {
            break;
        }
    }
}

/// Sends packets to `session` from another thread until one fails. A client that reads nothing
/// fills the socket's buffers, and the send under way then stalls. The packets stay well under the
/// frame limit, and are random bytes: the connection compresses, and a repetitive payload would
/// shrink to nothing.
fn send_until_stalled(
    session: &Arc<Session>,
) -> thread::JoinHandle<Result<(), super::super::wire::Error>> {
    use super::super::join_tests::ECHOED;
    let mut x = 1u32;
    let payload: Vec<u8> = (0..256 * 1024)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .collect();
    let sender = session.clone();
    thread::spawn(move || {
        for _ in 0..2_000 {
            sender.client().send(&body(ECHOED, &payload))?;
        }
        Ok(())
    })
}

/// Cuts the stalled send of `sent` and returns how long it took to fail, given what the socket's own
/// write timeout (`SEND_DEADLINE`) would take.
fn cut_and_time(
    session: &Arc<Session>,
    sent: thread::JoinHandle<Result<(), super::super::wire::Error>>,
) -> Duration {
    let started = Instant::now();
    // The deadline is well under the socket's write timeout, so the cut comes first.
    while !session.sending_longer_than(Duration::from_millis(200)) {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the send never stalled"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let cut = Instant::now();
    session.cut_slow_send(Instant::now(), Duration::from_millis(200));
    while !sent.is_finished() {
        assert!(
            cut.elapsed() < Duration::from_secs(10),
            "the send was not cut"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let took = cut.elapsed();
    assert!(sent.join().unwrap().is_err());
    took
}

#[test]
fn a_send_the_client_does_not_take_is_cut_at_the_deadline() {
    use super::super::join_tests::{FakeGame, join, proxy_for, temp_dir};
    let dir = temp_dir("slow-reader");
    let secret = super::super::secret(&dir).unwrap();
    let game = FakeGame::start(&secret);
    let (proxy, port) = proxy_for(&game, &dir);
    proxy.game_up();
    // Kept open and never read: the socket's buffers fill and the send stalls. A reader that
    // drips keeps each write under the socket's own timeout the same way; only the deadline
    // on the whole send ends either.
    let client = join(port, "Drip", &[]);
    let session = session_named(&proxy, "Drip");
    let sent = send_until_stalled(&session);
    let took = cut_and_time(&session, sent);
    assert!(took < Duration::from_millis(1500), "cut after {took:?}");
    assert!(session.lock().ended);
    drop(client);
}

#[test]
fn a_stalled_disconnect_is_cut_though_the_session_is_already_marked_ended() {
    use super::super::join_tests::{FakeGame, free_port, join, temp_dir};
    let dir = temp_dir("slow-disconnect");
    let secret = super::super::secret(&dir).unwrap();
    let game = FakeGame::start(&secret);
    let logs = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let captured = logs.clone();
    let mut config = horizon_server_launch::config::Config::default();
    config.server.online_mode = false;
    config.server.bind = "127.0.0.1".into();
    config.server.port = free_port();
    config.proxy.game_port = game.port;
    let port = config.server.port;
    let proxy = super::super::start(&dir, &config, move |level, line| {
        captured
            .lock()
            .unwrap()
            .push((level.to_owned(), line.to_owned()));
    })
    .unwrap();
    proxy.game_up();
    let client = join(port, "Stall", &[]);
    let session = session_named(&proxy, "Stall");
    // `disconnect_if` marks the session ended before it sends the kick.
    Session::mark_ended(&mut session.lock());
    let sent = send_until_stalled(&session);
    let took = cut_and_time(&session, sent);
    assert!(took < Duration::from_millis(1500), "cut after {took:?}");
    let entries = logs.lock().unwrap();
    assert!(
        !entries
            .iter()
            .any(|(level, line)| level == "WARN" && line.contains("client send stalled")),
        "already-ended session should not log slow-send WARN: {entries:?}"
    );
    drop(client);
    game.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn post_login_raises_client_write_timeout_above_pre_login_limit() {
    use super::super::join_tests::{FakeGame, join, proxy_for, temp_dir};
    let dir = temp_dir("post-login-write-timeout");
    let secret = super::super::secret(&dir).unwrap();
    let game = FakeGame::start(&secret);
    let (proxy, port) = proxy_for(&game, &dir);
    proxy.game_up();
    let client = join(port, "Steve", &[]);
    let session = session_named(&proxy, "Steve");
    let timeout = session
        .client()
        .inner
        .write_timeout()
        .unwrap()
        .expect("post-login client write timeout should be set");
    assert!(
        timeout > super::super::CLIENT_WRITE_TIMEOUT,
        "expected post-login write timeout > {:?}, got {timeout:?}",
        super::super::CLIENT_WRITE_TIMEOUT
    );
    assert!(
        timeout >= SEND_DEADLINE,
        "expected post-login write timeout >= {SEND_DEADLINE:?}, got {timeout:?}"
    );
    drop(client);
    game.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slow_send_cut_logs_warn_without_raw_ip() {
    use super::super::join_tests::{FakeGame, free_port, join, temp_dir};
    let dir = temp_dir("slow-send-warn");
    let secret = super::super::secret(&dir).unwrap();
    let game = FakeGame::start(&secret);
    let logs = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let captured = logs.clone();
    let mut config = horizon_server_launch::config::Config::default();
    config.server.online_mode = false;
    config.server.bind = "127.0.0.1".into();
    config.server.port = free_port();
    config.proxy.game_port = game.port;
    let port = config.server.port;
    let proxy = super::super::start(&dir, &config, move |level, line| {
        captured
            .lock()
            .unwrap()
            .push((level.to_owned(), line.to_owned()));
    })
    .unwrap();
    proxy.game_up();
    let client = join(port, "Drip", &[]);
    let session = session_named(&proxy, "Drip");
    let sent = send_until_stalled(&session);
    let took = cut_and_time(&session, sent);
    assert!(took < Duration::from_millis(1500), "cut after {took:?}");
    let entries = logs.lock().unwrap();
    let warns: Vec<&str> = entries
        .iter()
        .filter(|(level, _)| level == "WARN")
        .map(|(_, line)| line.as_str())
        .collect();
    assert!(
        warns
            .iter()
            .any(|line| line.contains("Drip") && line.contains("client send stalled")),
        "expected slow-send WARN log, got {warns:?}"
    );
    assert!(
        warns.iter().all(|line| !line.contains("127.0.0.1")),
        "WARN log should not leak raw IP: {warns:?}"
    );
    drop(client);
    game.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn client_write_failure_in_read_game_logs_warn() {
    use super::super::join_tests::{ECHO, FakeGame, free_port, join, temp_dir};
    let dir = temp_dir("read-game-write-warn");
    let secret = super::super::secret(&dir).unwrap();
    let game = FakeGame::start(&secret);
    let (warn_tx, warn_rx) = std::sync::mpsc::channel::<String>();
    let warn_tx = Mutex::new(warn_tx);
    let mut config = horizon_server_launch::config::Config::default();
    config.server.online_mode = false;
    config.server.bind = "127.0.0.1".into();
    config.server.port = free_port();
    config.proxy.game_port = game.port;
    let port = config.server.port;
    let proxy = super::super::start(&dir, &config, move |level, line| {
        if level == "WARN" {
            let _ = warn_tx.lock().unwrap().send(line.to_owned());
        }
    })
    .unwrap();
    proxy.game_up();
    let mut client = join(port, "Lag", &[]);
    let session = session_named(&proxy, "Lag");
    // Swap the session's client writer for a detached one while keeping the client's TCP
    // socket open: `read_client` stays alive to forward one small ECHO packet, and `read_game`
    // hits a deterministic client write failure immediately without flooding loopback.
    let dummy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dummy_stream = std::net::TcpStream::connect(dummy.local_addr().unwrap()).unwrap();
    let (_, _, broken_writer) = Connection::from_stream(dummy_stream).unwrap().detach();
    session.client().inner = broken_writer;
    client.send(&body(ECHO, b"ping")).unwrap();
    let line = warn_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("expected read_game write-failure WARN log");
    assert!(
        line.contains("Lag") && line.contains("failed to write packet to client"),
        "unexpected WARN log: {line:?}"
    );
    assert!(
        !line.contains("127.0.0.1"),
        "WARN log should not leak raw IP: {line:?}"
    );
    assert!(session.lock().ended);
    drop(client);
    game.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Fills `session`'s TCP send buffer with random bytes using a short temporary write timeout,
/// then restores `SEND_DEADLINE` so the next write is guaranteed to block on a full socket.
fn fill_send_buffer(session: &Arc<Session>) {
    use super::super::join_tests::ECHOED;
    let mut x = 1u32;
    let payload: Vec<u8> = (0..256 * 1024)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .collect();
    let mut client = session.client();
    client
        .inner
        .set_write_timeout(Some(Duration::from_millis(10)))
        .unwrap();
    let big = body(ECHOED, &payload);
    for _ in 0..2_000 {
        if client.inner.send(&big).is_err() {
            break;
        }
    }
    let small = body(ECHOED, &[1; 32]);
    for _ in 0..1_024 {
        if client.inner.send(&small).is_err() {
            break;
        }
    }
    client.inner.set_write_timeout(Some(SEND_DEADLINE)).unwrap();
}

#[test]
fn disconnect_if_does_not_stall_for_post_login_timeout_when_client_stops_reading() {
    use super::super::join_tests::{FakeGame, join, proxy_for, temp_dir};
    let dir = temp_dir("disconnect-bounded-timeout");
    let secret = super::super::secret(&dir).unwrap();
    let game = FakeGame::start(&secret);
    let (proxy, port) = proxy_for(&game, &dir);
    proxy.game_up();
    let client = join(port, "Stalled", &[]);
    let session = session_named(&proxy, "Stalled");
    fill_send_buffer(&session);
    let reason = translated("horizon.proxy.stopped", "The server was stopped");
    let started = Instant::now();
    session.disconnect(&reason);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(6),
        "disconnect stalled for {elapsed:?} (expected <= {:?} bounded write)",
        super::super::CLIENT_WRITE_TIMEOUT
    );
    assert_eq!(
        session.client().inner.write_timeout().unwrap(),
        Some(super::super::CLIENT_WRITE_TIMEOUT)
    );
    assert!(session.lock().ended);
    drop(client);
    game.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stopping_and_release_all_do_not_stall_behind_a_blocked_client_writer() {
    use super::super::join_tests::{FakeGame, join, proxy_for, temp_dir};
    let dir = temp_dir("stopping-release-bounded");
    let secret = super::super::secret(&dir).unwrap();
    let game = FakeGame::start(&secret);
    let (proxy, port) = proxy_for(&game, &dir);
    proxy.game_up();
    let stalled_client = join(port, "Stalled", &[]);
    let mut healthy_client = join(port, "Healthy", &[]);
    healthy_client
        .reader
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let stalled = session_named(&proxy, "Stalled");
    let healthy = session_named(&proxy, "Healthy");
    // Occupy `Stalled`'s writer lock in a 30s-timeout send to simulate `read_game` mid-write.
    let sent = send_until_stalled(&stalled);
    let wait_stall = Instant::now();
    while !stalled.sending_longer_than(Duration::from_millis(100)) {
        assert!(
            wait_stall.elapsed() < Duration::from_secs(30),
            "stalled send never blocked"
        );
        thread::sleep(Duration::from_millis(20));
    }

    let stop_started = Instant::now();
    proxy.game_stopping();
    let stop_elapsed = stop_started.elapsed();
    assert!(
        stop_elapsed < Duration::from_secs(6),
        "game_stopping stalled for {stop_elapsed:?}"
    );
    assert_eq!(
        healthy_client.recv().unwrap().0,
        ids::play::clientbound::START_CONFIGURATION
    );
    assert_eq!(
        healthy.client().inner.write_timeout().unwrap(),
        Some(SEND_DEADLINE)
    );

    let release_started = Instant::now();
    proxy.game_exited(true);
    let release_elapsed = release_started.elapsed();
    assert!(
        release_elapsed < Duration::from_secs(6),
        "game_exited(true) stalled for {release_elapsed:?}"
    );
    assert_eq!(
        healthy_client.recv().unwrap().0,
        ids::configuration::clientbound::DISCONNECT
    );
    assert!(stalled.lock().ended);
    assert!(sent.join().unwrap().is_err());
    drop(stalled_client);
    drop(healthy_client);
    game.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_client_forwards_play_packets_while_client_writer_is_blocked() {
    use super::super::join_tests::{FakeGame, join, proxy_for, temp_dir};
    let dir = temp_dir("read-client-no-hol-block");
    let secret = super::super::secret(&dir).unwrap();
    let game = FakeGame::start(&secret);
    let (proxy, port) = proxy_for(&game, &dir);
    proxy.game_up();
    let mut client = join(port, "Congested", &[]);
    let session = session_named(&proxy, "Congested");
    let sent = send_until_stalled(&session);
    let wait_stall = Instant::now();
    while !session.sending_longer_than(Duration::from_millis(100)) {
        assert!(
            wait_stall.elapsed() < Duration::from_secs(30),
            "stalled send never blocked"
        );
        thread::sleep(Duration::from_millis(20));
    }

    // Send a clientbound-independent Play packet (Pong) while `read_game` / `send_until_stalled`
    // holds `session.client()` on a full TCP send buffer.
    let pong_payload = 42i32.to_be_bytes();
    client
        .send(&body(ids::play::serverbound::PONG, &pong_payload))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let arrived = loop {
        if game
            .seen
            .lock()
            .unwrap()
            .play
            .iter()
            .any(|(id, p)| *id == ids::play::serverbound::PONG && p == &pong_payload)
        {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert!(
        arrived,
        "client Play packet stalled behind blocked outbound client writer"
    );
    session.force_close();
    assert!(sent.join().unwrap().is_err());
    drop(client);
    game.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

fn translated_payload(key: &str) -> Vec<u8> {
    let mut w = Writer::new();
    w.nbt(&super::super::wire::Tag::compound(vec![(
        "translate",
        super::super::wire::Tag::String(super::super::wire::JavaString::from(key)),
    )]));
    w.data
}
