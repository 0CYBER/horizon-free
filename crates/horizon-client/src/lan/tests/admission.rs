/// A refusal past [`BEFORE_PLAY_PER_ADDRESS`] is no strike, and in this build nothing is
/// refused for strikes: an address that would be blocked still gets in.
#[test]
fn a_cap_refusal_is_no_strike_and_strikes_refuse_nothing() {
    let (lan, _) = flood_lan(true);
    let shared = &lan.shared;
    let public = ip("203.0.113.7");
    let held: Vec<Counted> = (0..BEFORE_PLAY_PER_ADDRESS)
        .map(|_| shared.count(public).unwrap())
        .collect();
    for _ in 0..20 {
        assert!(shared.count(public).is_none());
    }
    assert_eq!(shared.flood.lock().unwrap().len(), 0, "no strike recorded");
    assert_eq!(counted_outcome(shared, flood::Outcome::CapRefused), 20);
    drop(held);
    for _ in 0..flood::STRIKES * 2 {
        let counted = shared.count(public).unwrap();
        shared.close_before_play(&counted.3, flood::Outcome::Silent);
    }
    assert_eq!(
        shared.flood.lock().unwrap().would_block(shared.clock.now()),
        1
    );
    let (client, server) = socket_pair();
    let thread = admit(shared, server, SocketAddr::new(public, 25565)).expect("served");
    drop(client);
    thread.join().unwrap();
}

/// Six joins at once from one public address: three wait, three are refused at once, and a
/// retry gets in as soon as one of the three verifies its session or plays. A private
/// address (a proxy hands everyone over from it) waits with as many as it has.
#[test]
fn six_joins_from_one_address_and_retries() {
    let (lan, _) = flood_lan(true);
    let shared = &lan.shared;
    let public = ip("203.0.113.8");
    let joins: Vec<Option<Counted>> = (0..6).map(|_| shared.count(public)).collect();
    assert!(joins[..3].iter().all(Option::is_some));
    assert!(joins[3..].iter().all(Option::is_none));
    shared.verified(joins[0].as_ref().unwrap());
    let _retry = shared.count(public).expect("after a verified session");
    assert!(shared.count(public).is_none());
    played(shared, joins[1].as_ref().unwrap());
    let _again = shared.count(public).expect("after one plays");
    assert!(shared.count(public).is_none());
    let _local: Vec<Counted> = (0..PER_ADDRESS + 2)
        .map(|_| shared.count(ip("10.0.0.5")).expect("a private address"))
        .collect();
}

/// The place among an address's waiting connections is the connection's own: held without a
/// socket noted for a full server to close (its clone failed), given back once when it ends.
#[test]
fn a_waiting_place_is_given_back_once() {
    let (lan, _) = flood_lan(true);
    let shared = &lan.shared;
    let public = ip("203.0.113.9");
    let mut held: Vec<Counted> = (0..BEFORE_PLAY_PER_ADDRESS)
        .map(|_| shared.count(public).unwrap())
        .collect();
    assert!(shared.waiting.lock().unwrap().is_empty());
    assert!(
        shared.count(public).is_none(),
        "held without a noted socket"
    );
    // Verified, then ended: given back once, not twice.
    shared.verified(&held[0]);
    held.remove(0);
    assert_eq!(shared.reserved.lock().unwrap().get(&public), Some(&2));
    held.pop();
    assert!(shared.count(public).is_some(), "given back as it ends");
    drop(held);
    assert!(shared.reserved.lock().unwrap().is_empty());
}

/// Each connection's time before play is counted once: one a full server closed is not
/// counted again as its thread ends, one that played not again as it leaves. Only a silent
/// socket is a strike.
#[test]
fn each_outcome_is_counted_once() {
    let (lan, _) = flood_lan(true);
    let shared = &lan.shared;
    let public = ip("203.0.113.10");
    let most = shared.max_players() + SPARE_CONNECTIONS;
    let (_client, server) = socket_pair();
    let evicted = shared.count(public).unwrap();
    shared.wait(&evicted, &server);
    let mut rest: Vec<Counted> = (1..most)
        .map(|_| shared.count(ip("127.0.0.1")).unwrap())
        .collect();
    shared.waiting.lock().unwrap()[0].since -= MAKE_ROOM_AFTER * 2;
    let newcomer = shared.count(ip("198.51.100.3")).expect("room made");
    shared.close_before_play(&evicted.3, flood::Outcome::LoginTimeout);
    played(shared, &newcomer);
    shared.close_before_play(&newcomer.3, flood::Outcome::Other);
    rest.drain(..4);
    for outcome in [
        flood::Outcome::LoginTimeout,
        flood::Outcome::ConfigTimeout,
        flood::Outcome::VerifyFailed,
    ] {
        let counted = shared.count(public).unwrap();
        shared.close_before_play(&counted.3, outcome);
    }
    for (outcome, n) in [
        (flood::Outcome::EvictedSilent, 1),
        (flood::Outcome::ReachedPlay, 1),
        (flood::Outcome::LoginTimeout, 1),
        (flood::Outcome::ConfigTimeout, 1),
        (flood::Outcome::VerifyFailed, 1),
        (flood::Outcome::Other, 0),
    ] {
        assert_eq!(counted_outcome(shared, outcome), n, "{outcome:?}");
    }
    assert_eq!(shared.flood.lock().unwrap().strikes(public), 0);
    drop((rest, evicted, newcomer));
}

/// The worker of a connection a full server closes wakes as its socket closes and records its
/// own end: the eviction, claimed before the close, is what is counted.
#[test]
fn an_eviction_is_counted_before_its_worker_wakes() {
    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "Race".into(), 1)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let shared = &lan.shared;
    let most = shared.max_players() + SPARE_CONNECTIONS;
    let _rest: Vec<Counted> = (1..most)
        .map(|_| shared.count(ip("127.0.0.1")).unwrap())
        .collect();
    let (_client, server) = socket_pair();
    let evicted = shared.count(ip("203.0.113.16")).unwrap();
    shared.wait(&evicted, &server);
    shared.waiting.lock().unwrap()[0].since -= MAKE_ROOM_AFTER * 2;
    let (pending, worker) = (evicted.3.clone(), lan.shared.clone());
    // The woken worker, at its earliest: right after the close.
    AFTER_CLOSE.set(Some(Box::new(move || {
        worker.close_before_play(&pending, flood::Outcome::Other);
    })));
    let _newcomer = shared.count(ip("198.51.100.3")).expect("room made");
    assert!(AFTER_CLOSE.take().is_none(), "the worker ran");
    assert_eq!(counted_outcome(shared, flood::Outcome::EvictedSilent), 1);
    assert_eq!(counted_outcome(shared, flood::Outcome::Other), 0);
}

/// A connection a full server closes gives back its place among its address's waiting ones at
/// once: a retry from the address gets in while the evicted worker still runs (it may be
/// inside the session check), and its end gives nothing back twice.
#[test]
fn an_eviction_gives_back_its_place_at_once() {
    let (lan, _) = flood_lan(true);
    let shared = &lan.shared;
    let public = ip("203.0.113.17");
    let most = shared.max_players() + SPARE_CONNECTIONS;
    let (_client, server) = socket_pair();
    let mut held: Vec<Counted> = (0..BEFORE_PLAY_PER_ADDRESS)
        .map(|_| shared.count(public).unwrap())
        .collect();
    shared.wait(&held[0], &server);
    let mut rest: Vec<Counted> = (BEFORE_PLAY_PER_ADDRESS..most)
        .map(|_| shared.count(ip("127.0.0.1")).unwrap())
        .collect();
    shared.waiting.lock().unwrap()[0].since -= MAKE_ROOM_AFTER * 2;
    let newcomer = shared.count(ip("198.51.100.4")).expect("room made");
    assert_eq!(counted_outcome(shared, flood::Outcome::EvictedSilent), 1);
    assert_eq!(shared.reserved.lock().unwrap().get(&public), Some(&2));
    // The pool has room again; the evicted worker (held[0]) still runs.
    drop(newcomer);
    rest.pop();
    let retry = shared.count(public).expect("a retry gets in");
    assert_eq!(shared.reserved.lock().unwrap().get(&public), Some(&3));
    held.remove(0);
    assert_eq!(shared.reserved.lock().unwrap().get(&public), Some(&3));
    drop(retry);
}

/// Once a minute, when anything ended before play, one line counts the outcomes (refusals
/// by limit among them), the peak of waiting connections, and at that moment the open
/// connections whose first byte wasn't seen, the public addresses by how many they have waiting and
/// those that crossed the would-block mark in the minute: no address.
#[test]
fn the_minute_report_counts_without_addresses() {
    let (lan, lines) = flood_lan(true);
    let shared = &lan.shared;
    let (_client, server) = socket_pair();
    let one = shared.count(ip("203.0.113.20")).unwrap();
    shared.wait(&one, &server);
    let _three: Vec<Counted> = (0..3)
        .map(|_| shared.count(ip("203.0.113.21")).unwrap())
        .collect();
    for _ in 0..flood::STRIKES {
        let counted = shared.count(ip("203.0.113.22")).unwrap();
        shared.close_before_play(&counted.3, flood::Outcome::Silent);
    }
    assert!(shared.count(ip("203.0.113.21")).is_none(), "cap");
    let _ten: Vec<Counted> = (0..PER_ADDRESS)
        .map(|_| {
            let counted = shared.count(ip("203.0.113.23")).unwrap();
            shared.verified(&counted);
            counted
        })
        .collect();
    assert!(shared.count(ip("203.0.113.23")).is_none(), "per address");
    let most = shared.max_players() + SPARE_CONNECTIONS;
    let fill: Vec<Counted> = (shared.connections.load(Ordering::Acquire)..most)
        .map(|_| shared.count(ip("127.0.0.1")).unwrap())
        .collect();
    assert!(shared.count(ip("203.0.113.24")).is_none(), "full");
    for counted in &fill {
        played(shared, counted);
    }
    drop(fill);
    assert!(lines.lock().unwrap().is_empty(), "within the first minute");
    shared.clock.advance(flood::REPORT_EVERY);
    let player = shared.count(ip("198.51.100.30")).unwrap();
    played(shared, &player);
    shared.clock.advance(flood::REPORT_EVERY);
    let counted = shared.count(ip("203.0.113.22")).unwrap();
    shared.close_before_play(&counted.3, flood::Outcome::Silent);
    assert_eq!(
        *lines.lock().unwrap(),
        [
            "[lan] before play last minute: timeout with first byte not seen 8, login timeout 0, \
                 configuration timeout 0, verification failed 0, verification unavailable 0, \
                 cap refused 1, per-address refused 1, full refused 1, evicted with first byte not \
                 seen 0, evicted after bytes 0, status answered 0, reached play 71, other 0; peak \
                 84 waiting; now 1 with first byte not seen, public addresses waiting with 1/2/3: \
                 1/0/1; 1 address(es) crossed the would-block mark",
            "[lan] before play last minute: timeout with first byte not seen 1, login timeout 0, \
                 configuration timeout 0, verification failed 0, verification unavailable 0, \
                 cap refused 0, per-address refused 0, full refused 0, evicted with first byte not \
                 seen 0, evicted after bytes 0, status answered 0, reached play 0, other 0; peak \
                 15 waiting; now 1 with first byte not seen, public addresses waiting with 1/2/3: \
                 2/0/1; 0 address(es) crossed the would-block mark",
        ]
    );
}

/// As on the live server: a fourth connection from one public address while three wait,
/// through the listener, is refused at once and counted as a cap refusal.
#[test]
fn a_cap_refusal_through_the_listener_is_counted() {
    let (lan, lines) = flood_lan(true);
    let public = SocketAddr::new(ip("203.0.113.25"), 40000);
    let held: Vec<_> = (0..BEFORE_PLAY_PER_ADDRESS)
        .map(|_| {
            let (client, server) = socket_pair();
            (client, admit(&lan.shared, server, public).expect("served"))
        })
        .collect();
    let (mut client, server) = socket_pair();
    assert!(admit(&lan.shared, server, public).is_none());
    assert_eq!(client.read(&mut [0u8; 1]).unwrap(), 0, "closed at once");
    assert_eq!(counted_outcome(&lan.shared, flood::Outcome::CapRefused), 1);
    assert!(
        lines
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.starts_with("Turned away 1 connection(s)")),
    );
    for (client, thread) in held {
        drop(client);
        thread.join().unwrap();
    }
}

/// An eviction says whether the connection had sent a byte.
#[test]
fn an_eviction_says_whether_a_byte_came() {
    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "Bytes".into(), 1)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let shared = &lan.shared;
    let most = shared.max_players() + SPARE_CONNECTIONS;
    let _rest: Vec<Counted> = (1..most)
        .map(|_| shared.count(ip("127.0.0.1")).unwrap())
        .collect();
    for byte in [true, false] {
        let (_client, server) = socket_pair();
        let evicted = shared.count(ip("203.0.113.26")).unwrap();
        shared.wait(&evicted, &server);
        evicted.3.first_byte.store(byte, Ordering::Release);
        shared.waiting.lock().unwrap()[0].since -= MAKE_ROOM_AFTER * 2;
        let newcomer = shared.count(ip("198.51.100.5")).expect("room made");
        drop((evicted, newcomer));
    }
    assert_eq!(counted_outcome(shared, flood::Outcome::Evicted), 1);
    assert_eq!(counted_outcome(shared, flood::Outcome::EvictedSilent), 1);
}

/// A login that leaves the waiting list but fails before the game takes the player (no id,
/// no outbox, the server closing) didn't reach play: its end counts as it is.
#[test]
fn leaving_the_waiting_list_is_not_reaching_play() {
    let (lan, _) = flood_lan(true);
    let shared = &lan.shared;
    let counted = shared.count(ip("203.0.113.28")).unwrap();
    assert!(shared.leave_waiting(&counted));
    shared.close_before_play(&counted.3, flood::Outcome::Other);
    assert_eq!(counted_outcome(shared, flood::Outcome::ReachedPlay), 0);
    assert_eq!(counted_outcome(shared, flood::Outcome::Other), 1);
}

/// Reaching play writes no report itself: one that came due is written by `conn::play` once
/// the socket is posted to the I/O pool.
#[test]
fn reaching_play_leaves_the_report_to_its_caller() {
    let (lan, lines) = flood_lan(true);
    let shared = &lan.shared;
    let first = shared.count(ip("203.0.113.29")).unwrap();
    shared.close_before_play(&first.3, flood::Outcome::Other);
    shared.clock.advance(flood::REPORT_EVERY);
    let player = shared.count(ip("198.51.100.31")).unwrap();
    assert!(shared.leave_waiting(&player));
    let report = shared.reached_play(&player.3).expect("a report came due");
    assert!(
        lines.lock().unwrap().is_empty(),
        "before the socket is posted"
    );
    shared.write_report(report);
    assert_eq!(lines.lock().unwrap().len(), 1);
}

/// A worker that panics before recording how its connection ended is still counted, and
/// gives back its place in the waiting gauge.
#[test]
fn a_worker_that_panics_is_counted() {
    let (lan, _) = flood_lan(true);
    let counted = lan.shared.count(ip("203.0.113.27")).unwrap();
    assert_eq!(lan.shared.tally.lock().unwrap().places(), 1);
    let worker = std::thread::spawn(move || {
        let _unrecorded = Unrecorded(counted.0.clone(), counted.3.clone());
        let _counted = counted;
        panic!("a worker panics");
    });
    assert!(worker.join().is_err());
    assert_eq!(counted_outcome(&lan.shared, flood::Outcome::Other), 1);
    assert_eq!(lan.shared.tally.lock().unwrap().places(), 0);
    assert!(lan.shared.reserved.lock().unwrap().is_empty());
}

/// Server-list pings, however many, are answered and never strikes.
#[test]
fn twenty_status_pings_in_a_minute_are_answered() {
    let (lan, _) = flood_lan(true);
    let public = SocketAddr::new(ip("203.0.113.11"), 40000);
    for n in 0..20 {
        let (client, server) = socket_pair();
        let thread = admit(&lan.shared, server, public).expect("a ping is served");
        let mut c = status_request(client);
        // Half ping, half leave once the list has its entry.
        if n % 2 == 0 {
            c.send(&status::Serverbound::PingRequest(status::Ping { time: n }).encode())
                .unwrap();
            c.recv().unwrap();
        }
        drop(c);
        thread.join().unwrap();
    }
    assert_eq!(
        counted_outcome(&lan.shared, flood::Outcome::StatusAnswered),
        20
    );
    assert_eq!(lan.shared.flood.lock().unwrap().strikes(public.ip()), 0);
}

/// A pinger that read its answer and then idles until the timeout closes it counts as
/// answered, not as a timeout.
#[test]
#[ignore = "daily"]
fn a_status_answer_then_silence_counts_as_answered() {
    let (lan, _) = flood_lan(true);
    let public = SocketAddr::new(ip("203.0.113.13"), 40000);
    let pingers: Vec<_> = (0..BEFORE_PLAY_PER_ADDRESS)
        .map(|_| {
            let (client, server) = socket_pair();
            let thread = admit(&lan.shared, server, public).expect("a ping is served");
            (status_request(client), thread)
        })
        .collect();
    for (c, thread) in pingers {
        thread.join().unwrap();
        drop(c);
    }
    assert_eq!(
        counted_outcome(&lan.shared, flood::Outcome::StatusAnswered),
        3
    );
    assert_eq!(
        counted_outcome(&lan.shared, flood::Outcome::LoginTimeout),
        0
    );
}

/// A socket that sent part of a handshake and then nothing is closed by the same timeout, as
/// a login timeout: it isn't silent, and no strike. With status off as with it on.
#[test]
#[ignore = "daily"]
fn a_partial_handshake_is_no_silent_socket() {
    use std::io::Write;
    let runs: Vec<_> = [true, false]
        .into_iter()
        .map(|status| {
            let (lan, _) = flood_lan(true);
            lan.shared.set_enable_status(status);
            let public = SocketAddr::new(ip("203.0.113.15"), 40000);
            let (mut client, server) = socket_pair();
            client.write_all(&[0x10]).unwrap();
            let thread = admit(&lan.shared, server, public).expect("served");
            (lan, client, thread, public)
        })
        .collect();
    for (lan, client, thread, public) in runs {
        thread.join().unwrap();
        drop(client);
        assert_eq!(
            counted_outcome(&lan.shared, flood::Outcome::LoginTimeout),
            1
        );
        assert_eq!(counted_outcome(&lan.shared, flood::Outcome::Silent), 0);
        assert_eq!(lan.shared.flood.lock().unwrap().strikes(public.ip()), 0);
    }
}

/// A minute's report that comes due as a player reaches play is written once the socket is
/// posted to the I/O pool: while the log blocks, the player's socket is already served.
#[test]
#[ignore = "daily"]
fn a_blocked_report_leaves_the_players_socket_served() {
    use std::sync::{Condvar, mpsc};
    let (blocked, writing) = mpsc::channel();
    let blocked = Mutex::new(blocked);
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let held = gate.clone();
    let config = NetConfig {
        announce: false,
        listen: false,
        log: Some(NetLog {
            write: Arc::new(move |_, _, line| {
                if line.contains("before play last minute") {
                    let _ = blocked.lock().unwrap().send(());
                    let (open, wake) = &*held;
                    let mut open = open.lock().unwrap();
                    while !*open {
                        open = wake.wait(open).unwrap();
                    }
                }
            }),
            lang: Arc::new(Default::default()),
            log_ips: true,
        }),
        ..NetConfig::loopback(0, "Flood".into(), 20)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    // Something ended and a minute went by: the next end, the player's, makes the report due.
    let first = lan.shared.count(ip("203.0.113.41")).unwrap();
    lan.shared
        .close_before_play(&first.3, flood::Outcome::Other);
    lan.shared.clock.advance(flood::REPORT_EVERY);
    let (client, server) = socket_pair();
    let thread = admit(
        &lan.shared,
        server,
        SocketAddr::new(ip("198.51.100.41"), 40000),
    )
    .expect("served");
    let mut c = start_guest_login(client, "Guest");
    finish_guest_login(&mut c);
    loop {
        let (id, body) = c.recv().unwrap();
        match cfg::Clientbound::decode(id, &body).unwrap() {
            cfg::Clientbound::SelectKnownPacks(p) => {
                c.send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                    .unwrap();
            }
            cfg::Clientbound::FinishConfiguration(_) => {
                c.send(&cfg::Serverbound::FinishConfiguration(Empty).encode())
                    .unwrap();
                break;
            }
            cfg::Clientbound::Disconnect(d) => panic!("refused: {d:?}"),
            _ => {}
        }
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let joined = 'joined: loop {
        assert!(Instant::now() < deadline, "the player never reached play");
        for receipt in lan.poll() {
            if let (NetEvent::Joined(joined), _) = receipt.into_parts() {
                break 'joined joined;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    writing
        .recv_timeout(Duration::from_secs(10))
        .expect("the report is being written");
    joined
        .sender
        .send(play::Clientbound::KeepAlive(cfg::KeepAlive { id: 41 }).encode());
    c.reader
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let served = c.recv();
    let (open, wake) = &*gate;
    *open.lock().unwrap() = true;
    wake.notify_all();
    let (id, body) = served.expect("the player's socket is served while the log blocks");
    assert!(matches!(
        play::Clientbound::decode(id, &body).unwrap(),
        play::Clientbound::KeepAlive(cfg::KeepAlive { id: 41 })
    ));
    drop((joined, c));
    thread.join().unwrap();
}

/// A socket that never sends its first byte is closed by the handshake's timeout, as a slow
/// handshake is, instead of holding its thread until a full server makes room; it counts as
/// silent, a strike against its address.
#[test]
#[ignore = "daily"]
fn a_silent_socket_times_out() {
    let (lan, _) = flood_lan(true);
    let public = SocketAddr::new(ip("203.0.113.14"), 40000);
    let (_silent, server) = socket_pair();
    let thread = admit(&lan.shared, server, public).expect("served");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !thread.is_finished() {
        assert!(
            Instant::now() < deadline,
            "the silent socket is still served"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(counted_outcome(&lan.shared, flood::Outcome::Silent), 1);
    assert_eq!(lan.shared.flood.lock().unwrap().strikes(public.ip()), 1);
}

/// An admitted login holds a player's place through configuration (a resource pack may take
/// minutes): a full server doesn't close it to make room, and it goes on configuring.
#[test]
#[ignore = "daily"]
fn a_full_server_never_closes_an_admitted_login() {
    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "Admitted".into(), 1)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let shared = &lan.shared;
    let (client, server) = socket_pair();
    let thread =
        admit(shared, server, SocketAddr::new(ip("198.51.100.42"), 40000)).expect("served");
    let most = shared.max_players() + SPARE_CONNECTIONS;
    let rest: Vec<Counted> = (1..most)
        .map(|_| shared.count(ip("127.0.0.1")).unwrap())
        .collect();
    let mut c = start_guest_login(client, "Guest");
    finish_guest_login(&mut c);
    let packs = loop {
        let (id, body) = c.recv().unwrap();
        match cfg::Clientbound::decode(id, &body).unwrap() {
            cfg::Clientbound::SelectKnownPacks(p) => break p,
            cfg::Clientbound::Disconnect(d) => panic!("refused: {d:?}"),
            _ => {}
        }
    };
    // Configuring, and long enough that a waiting connection would be closed.
    for w in shared.waiting.lock().unwrap().iter_mut() {
        w.since -= MAKE_ROOM_AFTER * 2;
    }
    assert!(
        shared.count(ip("203.0.113.42")).is_none(),
        "a full server closed an admitted login to make room"
    );
    c.send(&cfg::Serverbound::SelectKnownPacks(packs).encode())
        .unwrap();
    let (id, body) = c.recv().expect("still configuring");
    assert!(!matches!(
        cfg::Clientbound::decode(id, &body).unwrap(),
        cfg::Clientbound::Disconnect(_)
    ));
    drop((c, rest));
    thread.join().unwrap();
}

/// Stall an admitted connection by sending a 200-byte frame one byte every 20 ms.
fn assert_trickle_times_out(address: &str, name: &str, prepare: impl FnOnce(&mut Connection)) {
    use std::io::Write;
    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "Trickle".into(), 1)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let shared = &lan.shared;
    shared.configuration_limits.lock().unwrap().automatic = Duration::from_millis(500);
    let (client, server) = socket_pair();
    let mut raw = client.try_clone().unwrap();
    let thread = admit(shared, server, SocketAddr::new(ip(address), 40000)).expect("served");
    let mut c = start_guest_login(client, name);
    prepare(&mut c);
    assert_eq!(shared.online(), 1, "admitted: the place is taken");
    let trickle = std::thread::spawn(move || {
        let _ = raw.write_all(&[200, 1]);
        for _ in 0..400 {
            if raw.write_all(&[0]).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let start = Instant::now();
    while shared.online() > 0 && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        shared.online(),
        0,
        "the place is still held after {:?}",
        start.elapsed()
    );
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    thread.join().unwrap();
    drop(c);
    trickle.join().unwrap();
}

/// An admitted login whose client sends a configuration frame a byte at a time is closed at
/// the configuration limit, and its player's place is given back: a byte now and then no
/// longer keeps a stalled session in a place for good.
#[test]
fn a_login_that_trickles_bytes_is_closed_and_its_place_given_back() {
    assert_trickle_times_out("198.51.100.43", "Slow", |c| {
        finish_guest_login(c);
        loop {
            let (id, body) = c.recv().unwrap();
            if let cfg::Clientbound::SelectKnownPacks(_) =
                cfg::Clientbound::decode(id, &body).unwrap()
            {
                break;
            }
        }
    });
}

/// A login whose client stops reading in configuration (a small receive window it never
/// drains) leaves the server's writes blocked, each renewing its write timeout with any
/// progress: the configuration's deadline still closes it and gives its place back.
#[test]
fn a_login_that_stops_reading_in_configuration_loses_its_place_at_the_deadline() {
    use horizon_protocol::packets::configuration::{self, ServerLink, ServerLinkKind};
    // Half a megabyte of links, sent uncompressed before the client's first answer.
    let links = (0..32)
        .map(|n| ServerLink {
            kind: ServerLinkKind::Known(n % 9),
            link: format!("https://example.invalid/{n}/{}", "x".repeat(16_000)),
        })
        .collect();
    let config = NetConfig {
        announce: false,
        listen: false,
        compression_threshold: -1,
        server_links: links,
        ..NetConfig::loopback(0, "Stall".into(), 1)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let shared = &lan.shared;
    shared.configuration_limits.lock().unwrap().automatic = Duration::from_secs(1);
    // A small window on each side: the server's writes block once a few kilobytes wait.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
    socket.set_recv_buffer_size(4096).unwrap();
    socket
        .connect(&listener.local_addr().unwrap().into())
        .unwrap();
    let client: TcpStream = socket.into();
    let server = listener.accept().unwrap().0;
    socket2::SockRef::from(&server)
        .set_send_buffer_size(4096)
        .unwrap();
    let thread =
        admit(shared, server, SocketAddr::new(ip("198.51.100.45"), 40000)).expect("served");
    let mut c = start_guest_login(client, "Stall");
    let (options, threshold) = login_options(&mut c);
    assert_eq!(shared.online(), 1, "admitted: the place is taken");
    // It answers blind and reads nothing more: the server sends all it has, then hands its
    // writer over to play, which drains what the client never reads.
    horizon_protocol::login_client::apply_connection_options(
        &mut c,
        options,
        threshold,
        None,
        &login::Serverbound::LoginAcknowledged(Empty).encode(),
    )
    .unwrap();
    for packet in [
        configuration::Serverbound::SelectKnownPacks(configuration::SelectKnownPacks {
            packs: Vec::new(),
        })
        .encode(),
        configuration::Serverbound::FinishConfiguration(Empty).encode(),
    ] {
        c.send(&packet).unwrap();
    }
    let start = Instant::now();
    while shared.online() > 0 && start.elapsed() < Duration::from_secs(8) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let held = start.elapsed();
    drop(c);
    let _ = thread.join();
    assert!(
        held < Duration::from_secs(4),
        "a client that reads nothing held the place for {held:?} past a 1 s limit"
    );
}

/// What a client of this release downloads in configuration from a server of the real data,
/// in bytes on the wire and before compression, with the core pack known (vanilla) and with
/// none: a slow line moves it far within the 120 s configuration limit. Needs the prepared
/// resources (`HORIZON_TEST_RESOURCES`, or the checkout's `.local`); prints its numbers.
#[test]
fn the_configuration_payload_of_the_real_data() {
    use std::path::{Path, PathBuf};
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        });
    if !root.join("registries.json").exists() {
        return;
    }
    let none = &horizon_world::loot::PackOverlay::NONE;
    let sync = Arc::new(
        data::SyncData::load(
            &root,
            none,
            &horizon_world::item_defaults::read(&root).unwrap(),
            &crate::test_resources::server_sources(&root, none),
        )
        .unwrap(),
    );
    for known in [true, false] {
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Measure".into(), 1)
        };
        let lan = Lan::start_with(sync.clone(), config).unwrap();
        let (client, server) = socket_pair();
        let thread = admit(
            &lan.shared,
            server,
            SocketAddr::new(ip("198.51.100.46"), 40000),
        )
        .expect("served");
        let mut c = Connection::from_stream(client).unwrap();
        c.reader
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: horizon_protocol::PROTOCOL_VERSION,
                host: "127.0.0.1".into(),
                port: 0,
                intent: handshake::LOGIN,
            })
            .encode(),
        )
        .unwrap();
        c.send(
            &login::Serverbound::Hello(login::ServerHello {
                name: "Measure".into(),
                uuid: offline_uuid("Measure"),
            })
            .encode(),
        )
        .unwrap();
        finish_guest_login(&mut c);
        let wire = c
            .reader
            .counters
            .bytes_in
            .load(std::sync::atomic::Ordering::Relaxed);
        let (mut plain, mut packets, started) = (0usize, 0usize, Instant::now());
        loop {
            let (id, body) = c.recv().unwrap();
            plain += body.len();
            packets += 1;
            match cfg::Clientbound::decode(id, &body) {
                Ok(cfg::Clientbound::SelectKnownPacks(p)) => {
                    let packs = if known { p.packs } else { Vec::new() };
                    c.send(
                        &cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks { packs })
                            .encode(),
                    )
                    .unwrap();
                }
                Ok(cfg::Clientbound::FinishConfiguration(_)) => break,
                _ => {}
            }
        }
        let wire = c
            .reader
            .counters
            .bytes_in
            .load(std::sync::atomic::Ordering::Relaxed)
            - wire;
        println!(
            "configuration payload ({}): {wire} bytes on the wire, {plain} before compression, \
                 {packets} packets, {:?} on loopback",
            if known {
                "core pack known"
            } else {
                "no pack known"
            },
            started.elapsed()
        );
        assert!(wire < 16 << 20);
        drop(c);
        let _ = thread.join();
    }
}

/// An admitted login whose client sends its login acknowledgment a byte at a time is closed at
/// the configuration limit, and its player's place is given back: the acknowledgment is the
/// first of the steps the client completes by itself, under the same limit.
#[test]
fn a_login_that_trickles_its_acknowledgment_is_closed_and_its_place_given_back() {
    assert_trickle_times_out("198.51.100.44", "Ack", |c| {
        // Read LoginFinished but keep compression off for the raw acknowledgement.
        let _ = login_options(c);
    });
}

/// Admission and making room never interleave: a connection a full server closed first gets
/// no place, and one admitted first has left the waiting list with its place, so there is
/// nothing to close.
#[test]
fn admission_and_making_room_never_interleave() {
    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "Race".into(), 1)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let shared = &lan.shared;
    let (_client, server) = socket_pair();
    let local: IpAddr = "127.0.0.1".parse().unwrap();
    let most = shared.max_players() + SPARE_CONNECTIONS;
    let held: Vec<Counted> = (0..most).map(|_| shared.count(local).unwrap()).collect();
    let address = SocketAddr::new(local, 40000);
    shared.wait(&held[0], &server);
    shared.waiting.lock().unwrap()[0].since -= MAKE_ROOM_AFTER * 2;
    assert!(
        shared.make_room(),
        "the oldest waiting connection is closed"
    );
    assert!(
        shared
            .try_admit_counted(address, 7, "Closed", Some(&held[0]))
            .is_some(),
        "a connection closed to make room took a player's place"
    );
    assert_eq!(shared.online(), 0);
    shared.wait(&held[1], &server);
    shared.waiting.lock().unwrap()[0].since -= MAKE_ROOM_AFTER * 2;
    assert!(
        shared
            .try_admit_counted(address, 8, "First", Some(&held[1]))
            .is_none()
    );
    assert!(!shared.make_room(), "an admitted login is never closed");
    assert_eq!(shared.online(), 1);
    drop(held);
}

#[test]
#[ignore = "daily"]
fn a_full_server_closes_the_connection_that_waited_longest() {
    // With a log writer, as on a dedicated server: making room logs, and must not deadlock.
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let into = lines.clone();
    let config = NetConfig {
        announce: false,
        listen: false,
        log: Some(NetLog {
            write: Arc::new(move |_, _, line| into.lock().unwrap().push(line.to_owned())),
            lang: Arc::new(Default::default()),
            log_ips: true,
        }),
        ..NetConfig::loopback(0, "Room".into(), 1)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let shared = &lan.shared;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server_side, _) = listener.accept().unwrap();
    let ip: IpAddr = "127.0.0.1".parse().unwrap();
    let most = shared.max_players() + SPARE_CONNECTIONS;
    let mut held: Vec<Counted> = (0..most).map(|_| shared.count(ip).unwrap()).collect();
    // A player who reached the game, and a socket that never finished its login.
    let playing = shared.count(ip);
    assert!(playing.is_none(), "full");
    shared.wait(&held[1], &server_side);
    assert!(shared.count(ip).is_none(), "a fresh wait isn't closed");
    shared.waiting.lock().unwrap()[0].since -= MAKE_ROOM_AFTER * 2;
    let newcomer = shared.count(ip).expect("room made");
    let mut byte = [0u8; 1];
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!(
        client.read(&mut byte).unwrap(),
        0,
        "the waiting socket was closed"
    );
    assert!(shared.waiting.lock().unwrap().is_empty());
    assert!(shared.count(ip).is_none(), "nothing else to close");
    let logged = lines.lock().unwrap().clone();
    assert_eq!(logged.len(), 1, "one report a minute: {logged:?}");
    assert!(logged[0].contains("127.0.0.1"), "{logged:?}");
    // Its thread ends and uncounts it; an admitted connection is never closed.
    held.remove(1);
    shared.wait(&newcomer, &server_side);
    assert!(shared.leave_waiting(&newcomer));
    assert!(shared.waiting.lock().unwrap().is_empty());
    drop((held, newcomer));
    assert_eq!(shared.connections.load(Ordering::Acquire), 0);
}
