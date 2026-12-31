use horizon_protocol::{
    connection::Connection,
    crypto::offline_uuid,
    packets::{Empty, configuration as cfg, handshake, login, status},
};

#[test]
#[ignore = "daily"]
fn a_local_server_accepts_only_the_requested_loopback_address() {
    let lan = super::Lan::start_with(
        std::sync::Arc::new(super::data::SyncData::empty()),
        super::NetConfig::loopback(0, "Local test".into(), 1),
    )
    .unwrap();
    let local = std::net::TcpStream::connect(("127.0.0.1", lan.port)).unwrap();
    let other = "127.0.0.2".parse::<std::net::IpAddr>().unwrap();
    assert!(
        std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::new(other, lan.port),
            std::time::Duration::from_millis(500),
        )
        .is_err()
    );
    drop(local);
}

/// `HttpUtil.getAvailablePort`: when binding port 0 fails the fallback is
/// 25564, not the server's usual 25565; a successful bind returns the
/// bound port itself.
#[test]
#[ignore = "daily"]
fn a_failed_port_bind_falls_back_to_25564() {
    assert_eq!(super::available_port_on("256.256.256.256"), 25564);
    assert_eq!(
        super::available_port_from(Err(std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            "controlled bind failure",
        ))),
        25564,
    );
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let expected = listener.local_addr().unwrap().port();
    assert_ne!(expected, 0);
    assert_eq!(super::available_port_from(Ok(listener)), expected);
}

/// `HttpUtil.isPortAvailable`: a port a listener holds is unavailable,
/// and free again once the listener drops.
#[test]
#[ignore = "daily"]
fn a_held_port_is_unavailable_and_a_freed_port_available() {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    assert!(!super::port_available(port));
    assert!(!super::wildcard_port_available(port));
    drop(listener);
    assert!(super::port_available(port));
    assert!(super::wildcard_port_available(port));
    if let Ok(ipv6) = TcpListener::bind("[::1]:0") {
        assert!(!super::wildcard_port_available(
            ipv6.local_addr().unwrap().port()
        ));
    }
}

use super::conn::MEMORY_ADDRESS;
use super::*;
use std::io::Read;

#[test]
#[ignore = "daily"]
fn actor_ids_never_wrap() {
    let config = NetConfig {
        announce: false,
        ..NetConfig::lan(0, "ids".into(), 1)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    lan.shared.next.store(u32::MAX - 1, Ordering::Relaxed);
    assert_eq!(lan.shared.next_id(), Some(u32::MAX - 1));
    assert_eq!(lan.shared.next_id(), None);
    assert_eq!(lan.shared.next_id(), None);
}

/// Sockets that never say a word each hold a connection thread until their read times out: past
/// the player limit and [`SPARE_CONNECTIONS`], a new one is closed at once instead of taking one
/// more thread, and the room comes back as they go.
#[test]
#[ignore = "daily"]
fn a_flood_of_silent_sockets_is_turned_away() {
    let config = NetConfig {
        announce: false,
        ..NetConfig::loopback(0, "Flood".into(), 1)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let address = (std::net::Ipv4Addr::LOCALHOST, lan.port);
    let most = 1 + SPARE_CONNECTIONS;
    let held: Vec<TcpStream> = (0..most)
        .map(|_| TcpStream::connect(address).unwrap())
        .collect();
    let deadline = Instant::now() + Duration::from_secs(10);
    while lan.shared.connections.load(Ordering::Acquire) < most {
        assert!(
            Instant::now() < deadline,
            "the held sockets were not all accepted"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut late = TcpStream::connect(address).unwrap();
    late.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut byte = [0u8; 1];
    assert!(
        match late.read(&mut byte) {
            Ok(n) => n == 0,
            Err(e) => !matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ),
        },
        "the socket past the limit should be closed"
    );
    assert_eq!(lan.shared.connections.load(Ordering::Acquire), most);
    drop(held);
    while lan.shared.connections.load(Ordering::Acquire) > 0 {
        assert!(
            Instant::now() < deadline,
            "the closed sockets' threads did not end"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A mod hears every accepted socket's IP before a byte is read: a refused one is closed with
/// no reply and holds no place, the next one is served.
#[test]
fn a_refused_connection_is_closed_without_a_reply() {
    use mod_api::{Flow, Hooks, ModEntry};

    crate::native_client_hooks::test_hooks::install();

    type Seen = Arc<std::sync::Mutex<Vec<(String, bool)>>>;
    struct First(Seen);
    #[mod_api::__subscriptions]
    impl Hooks for First {
        fn connection_accepted(&self, event: &mut mod_api::ConnectionAcceptedEvent<'_>) -> Flow {
            let mut seen = self.0.lock().unwrap();
            // A wasm listener's call is refused on a thread without the guest stack.
            let guest_stack = horizon_guest_stack::check_current().is_ok();
            seen.push((event.address.to_owned(), guest_stack));
            if seen.len() == 1 {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }

    let lan = Lan::start_with(
        Arc::new(data::SyncData::empty()),
        NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Accept".into(), 8)
        },
    )
    .unwrap();
    let listener = Lan::bind(Some(std::net::Ipv4Addr::LOCALHOST.into()), 0).unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Seen::default();
    let mods: mod_platform::Mods =
        vec![ModEntry::new("first", Box::new(First(seen.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopped) = (lan.shared.clone(), stop.clone());
        // Move the bound listener as in listen_on. A clone can block in accept on Windows.
        let accept = mod_platform::testing::inherit_mods(move |_: &()| {
            accept_loop(listener, shared, &stopped);
        });
        let worker = spawn_accept(move || accept(&())).unwrap();
        // The legacy ping's one byte, which an accepted connection answers.
        let ping = || {
            let mut socket = TcpStream::connect(address).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let _ = std::io::Write::write_all(&mut socket, &[0xFE]);
            let mut reply = Vec::new();
            let _ = socket.read_to_end(&mut reply);
            reply
        };
        assert_eq!(ping(), Vec::<u8>::new(), "refused: closed without a reply");
        assert_eq!(ping().first(), Some(&0xFF), "the next one is answered");
        stop.store(true, Ordering::Relaxed);
        worker.join().unwrap();
    });
    let heard = ("127.0.0.1".to_owned(), true);
    assert_eq!(*seen.lock().unwrap(), vec![heard.clone(), heard]);
}

/// Once a stop waits for a proxy, no login takes a place, an op's neither.
#[test]
fn a_server_that_refuses_logins_takes_no_one_in() {
    let config = NetConfig {
        announce: false,
        listen: false,
        bypasses_limit: Some(Arc::new(|_| true)),
        ..NetConfig::loopback(0, "Stopping".into(), 8)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    assert!(lan.shared.try_admit(MEMORY_ADDRESS, 1, "Player").is_none());
    lan.shared.mark_joined(1);
    lan.shared.mark_joined(1);
    lan.shared.refuse_logins();
    assert_eq!(
        lan.shared.try_admit(MEMORY_ADDRESS, 2, "Late"),
        Some(translatable("multiplayer.disconnect.server_shutdown", &[]))
    );
    assert_eq!(lan.shared.online(), 1);
}

/// Two logins waiting for one profile's old session to go: when it goes, one of them takes
/// the place and the other waits on, until that one goes too.
#[test]
fn two_logins_as_one_profile_never_both_hold_a_place() {
    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "Twice".into(), 8)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let shared = lan.shared.clone();
    assert!(shared.try_admit(MEMORY_ADDRESS, 7, "Twin").is_none());
    // The old session is playing, so a duplicate login kicks it and waits (vanilla's
    // login stage); a merely configuring holder would refuse them instead.
    shared.mark_playing(7);
    let (done, finished) = std::sync::mpsc::channel();
    for _ in 0..2 {
        let (shared, done) = (shared.clone(), done.clone());
        std::thread::spawn(move || done.send(shared.try_admit(MEMORY_ADDRESS, 7, "Twin")));
    }
    // Each asks the server to kick the old session, then waits for it to go.
    for _ in 0..2 {
        let kick = lan
            .events
            .recv_timeout_owned(Duration::from_secs(5))
            .unwrap();
        assert!(matches!(kick.into_parts().0, NetEvent::Duplicate(7)));
    }
    shared.release(7);
    let first = finished.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(first, None);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(shared.online(), 1, "one place for the profile");
    assert!(finished.try_recv().is_err(), "the other login still waits");
    shared.release(7);
    let second = finished.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(second, None);
    assert_eq!(shared.online(), 1);
}

/// A login waits until its player's last session is saved, and nobody else's does. A region the watchdog let
/// go saves nothing more; who was banned meanwhile is refused, and a stop lets nobody in.
#[test]
fn a_login_waits_until_the_last_session_is_saved() {
    let banned = Arc::new(AtomicBool::new(false));
    let ban = banned.clone();
    let refusal = translatable("multiplayer.disconnect.banned", &[]);
    let reason = refusal.clone();
    let config = NetConfig {
        announce: false,
        listen: false,
        gate: Some(Arc::new(move |_, uuid, _| {
            (uuid == 5 && ban.load(Ordering::Relaxed)).then(|| reason.clone())
        })),
        ..NetConfig::loopback(0, "Leaving".into(), 8)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let login = |uuid| {
        let (shared, (done, admitted)) = (lan.shared.clone(), std::sync::mpsc::channel());
        std::thread::spawn(move || done.send(shared.try_admit(MEMORY_ADDRESS, uuid, "P")));
        admitted
    };
    let (soon, late) = (Duration::from_millis(250), Duration::from_secs(5));
    let abandoned = Arc::new(AtomicBool::new(false));
    let saving = lan.shared.hold_logout(1, None);
    let _hung = lan.shared.hold_logout(2, Some(abandoned.clone()));
    let _stopped = lan.shared.hold_logout(3, None);
    let kicked = lan.shared.hold_logout(5, None);
    let (first, second, third, fifth) = (login(1), login(2), login(3), login(5));
    let again = login(1);
    assert_eq!(login(4).recv_timeout(late), Ok(None), "another player");
    assert!(first.recv_timeout(soon).is_err() && second.recv_timeout(soon).is_err());
    assert!(again.recv_timeout(soon).is_err());
    drop(saving);
    // One of the two gets the place once they are saved; the other waits for it to be free again.
    let mut both = vec![first, again];
    let won = (0..50).find_map(|_| {
        let won = both.iter().position(|l| l.recv_timeout(soon) == Ok(None));
        won.map(|k| both.remove(k))
    });
    assert!(won.is_some(), "saved");
    assert!(both[0].recv_timeout(soon).is_err(), "not refused");
    lan.shared.release(1);
    assert_eq!(both[0].recv_timeout(late), Ok(None), "the place is free");
    abandoned.store(true, Ordering::Release);
    assert_eq!(second.recv_timeout(late), Ok(None), "its region was let go");
    banned.store(true, Ordering::Relaxed);
    drop(kicked);
    assert_eq!(fifth.recv_timeout(late), Ok(Some(refusal)), "banned");
    assert_eq!(lan.shared.online(), 3, "1, 2 and 4 hold a place");
    lan.shared.refuse_logins();
    let stopped = Some(translatable("multiplayer.disconnect.server_shutdown", &[]));
    assert_eq!(third.recv_timeout(late), Ok(stopped));
    assert!(lan.events.stats().queued_items == 0, "nobody was kicked");
}

/// Logins as one profile at the same moment, with no old session to wait for: one place each.
/// Checking for the profile and taking its place under two locks let several in at once.
#[test]
fn simultaneous_logins_as_one_profile_take_one_place() {
    const PROFILES: u128 = 64;
    const EACH: usize = 4;
    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "Burst".into(), 1000)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let start = Arc::new(std::sync::Barrier::new(PROFILES as usize * EACH));
    let (done, admitted) = std::sync::mpsc::channel();
    for uuid in 1..=PROFILES {
        for _ in 0..EACH {
            let (shared, start, done) = (lan.shared.clone(), start.clone(), done.clone());
            // The losers are refused as duplicates of the configuring winner at once.
            std::thread::spawn(move || {
                start.wait();
                if shared.try_admit(MEMORY_ADDRESS, uuid, "Burst").is_none() {
                    let _ = done.send(uuid);
                }
            });
        }
    }
    drop(done);
    let mut places = std::collections::HashMap::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while places.len() < PROFILES as usize && Instant::now() < deadline {
        if let Ok(uuid) = admitted.recv_timeout(Duration::from_millis(100)) {
            *places.entry(uuid).or_insert(0) += 1;
        }
    }
    std::thread::sleep(Duration::from_millis(200));
    while let Ok(uuid) = admitted.try_recv() {
        *places.entry(uuid).or_insert(0) += 1;
    }
    assert_eq!(places.len(), PROFILES as usize, "every profile got in");
    let twice: Vec<_> = places.iter().filter(|(_, n)| **n > 1).collect();
    assert!(
        twice.is_empty(),
        "profiles admitted more than once: {twice:?}"
    );
    assert_eq!(lan.shared.online(), PROFILES as usize);
}

/// `IntegratedPlayerList.canPlayerLogin`: a login whose name is the
/// singleplayer owner's (`IntegratedServer.isSingleplayerOwner`, ignoring
/// case) is refused with `multiplayer.disconnect.name_taken` while a player
/// of that name is online. The owner's own first login, and any other name,
/// get in; a server with no owner profile (a dedicated one) has no such rule.
#[test]
fn a_login_with_the_owners_name_is_refused_while_the_owner_is_online() {
    let owned = NetConfig {
        announce: false,
        listen: false,
        singleplayer_profile: Some(("Owner".to_owned(), 1)),
        ..NetConfig::loopback(0, "Owned".into(), 8)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), owned).unwrap();
    let taken = Some(translatable("multiplayer.disconnect.name_taken", &[]));
    assert!(lan.shared.try_admit(MEMORY_ADDRESS, 1, "Owner").is_none());
    lan.shared.mark_joined(1);
    lan.shared.mark_joined(1);
    assert_eq!(lan.shared.try_admit(MEMORY_ADDRESS, 2, "oWNER"), taken);
    assert_eq!(lan.shared.try_admit(MEMORY_ADDRESS, 1, "Owner"), taken);
    assert!(lan.shared.try_admit(MEMORY_ADDRESS, 3, "Guest").is_none());
    lan.shared.mark_joined(3);
    lan.shared.mark_joined(3);
    assert_eq!(lan.shared.online(), 2);

    let dedicated = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "Dedicated".into(), 8)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), dedicated).unwrap();
    assert!(lan.shared.try_admit(MEMORY_ADDRESS, 1, "Owner").is_none());
    lan.shared.mark_joined(1);
    lan.shared.mark_joined(1);
    assert!(lan.shared.try_admit(MEMORY_ADDRESS, 2, "oWNER").is_none());
    lan.shared.mark_joined(2);
    lan.shared.mark_joined(2);
}

/// Logins run on their own threads, and vanilla lets one profile in once
/// (`ServerConfigurationPacketListenerImpl.handleConfigurationFinished` checks
/// `getPlayer(profile.id())` just before the player spawns): logins of one profile that
/// arrive together admit exactly one of them, never two at a time (or both would load
/// the same saved inventory), and the rest are refused as duplicates at once. No kick is
/// queued against the admitted login: with no session playing yet there is nobody for a
/// `Duplicate` to kick, and the hub would disconnect the winner once it reached play.
#[test]
fn logins_of_one_profile_take_its_place_one_at_a_time() {
    const LOGINS: usize = 8;
    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "One profile".into(), 64)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let refused = Some(translatable("multiplayer.disconnect.duplicate_login", &[]));
    for _ in 0..10 {
        let start = Arc::new(std::sync::Barrier::new(LOGINS));
        let logins: Vec<_> = (0..LOGINS)
            .map(|_| {
                let (shared, start) = (lan.shared.clone(), start.clone());
                std::thread::spawn(move || {
                    start.wait();
                    let admitted = shared.try_admit(MEMORY_ADDRESS, 7, "Player");
                    (admitted, shared.online())
                })
            })
            .collect();
        let results: Vec<_> = logins
            .into_iter()
            .map(|login| login.join().unwrap())
            .collect();
        assert_eq!(
            results
                .iter()
                .filter(|(admitted, _)| admitted.is_none())
                .count(),
            1,
            "two logins of one profile were in at once: {results:?}"
        );
        for (admitted, places) in &results {
            assert_eq!(*places, 1, "one place for the profile");
            if admitted.is_some() {
                assert_eq!(*admitted, refused);
            }
        }
        while let Ok(receipt) = lan.events.try_recv_owned() {
            assert!(
                !matches!(receipt.into_parts().0, NetEvent::Duplicate(7)),
                "a concurrent login queued a kick against the admitted one"
            );
        }
        lan.shared.release(7);
    }
}

#[test]
fn hide_online_players_updates_status_response() {
    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "Status".into(), 8)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    assert!(lan.shared.try_admit(MEMORY_ADDRESS, 1, "Player").is_none());
    lan.shared.mark_joined(1);
    lan.shared.mark_joined(1);
    assert!(lan.shared.status_json().contains("\"sample\""));
    lan.shared.set_hide_online_players(true);
    // Inside the cache window the built status still lists the player;
    // past it the next ping rebuilds without the sample.
    assert!(lan.shared.status_json().contains("\"sample\""));
    lan.shared.clock.advance(STATUS_EXPIRE);
    let hidden = lan.shared.status_json();
    assert!(!hidden.contains("\"sample\""));
    assert!(!hidden.contains("Player"));
}

/// No `server-ip`: vanilla's listener (Java's `ServerSocketChannel` on no address) takes IPv6 and IPv4
/// players, and an IPv4 peer reads as its IPv4 address, not `::ffff:`.
#[test]
fn with_no_address_both_ipv4_and_ipv6_players_get_in() {
    let listener = Lan::bind(None, 0).unwrap();
    listener.set_nonblocking(false).unwrap();
    let port = listener.local_addr().unwrap().port();
    let _v4 = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let (_, peer) = listener.accept().unwrap();
    assert_eq!(super::canonical(peer).ip().to_string(), "127.0.0.1");
    // The listener is IPv4 only where the test loopback is set (the CI data run) or the dual-stack
    // socket could not be made, and an IPv6 peer is then refused as it should be.
    if listener.local_addr().unwrap().is_ipv4() || TcpListener::bind("[::1]:0").is_err() {
        eprintln!("skipped: no dual-stack listener or IPv6 loopback");
        return;
    }
    let _v6 = TcpStream::connect(("::1", port)).expect("an IPv6 player gets in");
    let (_, peer) = listener.accept().unwrap();
    assert_eq!(super::canonical(peer).ip().to_string(), "::1");
}

/// Where the dual-stack listener can't be made (no IPv6, the option refused), IPv4 alone; where IPv4
/// fails too, its error is the one reported (the start's "FAILED TO BIND TO PORT!").
#[test]
fn a_failed_dual_stack_listener_falls_back_to_ipv4() {
    let refused = |_| Err(io::Error::new(io::ErrorKind::Unsupported, "no IPv6"));
    let listener = super::bind_any(0, refused).unwrap();
    let address = listener.local_addr().unwrap();
    assert!(address.is_ipv4(), "{address}");
    let port = address.port();
    let err = super::bind_any(port, refused).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AddrInUse, "{err}");
}

fn status_lan() -> Lan {
    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "Status".into(), 8)
    };
    Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap()
}

/// With no mod listening, a status request is answered at once with vanilla's answer.
#[test]
fn a_status_request_without_a_listener_is_not_put_to_the_game() {
    let lan = status_lan();
    assert_eq!(
        lan.shared
            .status_for(775, 775, None, "play.example.org")
            .unwrap(),
        r#"{"description":"Status","players":{"max":8,"online":0},"version":{"name":"26.4.1","protocol":775}}"#
    );
    assert!(lan.shared.take_status_asks().is_empty());
}

/// `MinecraftServer` caches the built status for
/// `STATUS_EXPIRE_TIME_NANOS`: inside the window a ping repeats the
/// answer as built (sample, motd and counts), and the first ping past
/// it rebuilds from the world as it now is.
#[test]
fn a_built_status_is_reused_inside_the_expiry_window() {
    let lan = status_lan();
    assert!(lan.shared.try_admit(MEMORY_ADDRESS, 1, "Player").is_none());
    lan.shared.mark_joined(1);
    lan.shared.mark_joined(1);
    let built = lan.shared.status_json();
    assert!(built.contains("Player"), "{built}");
    assert!(built.contains(r#""online":1"#), "{built}");
    assert!(lan.shared.try_admit(MEMORY_ADDRESS, 2, "Second").is_none());
    lan.shared.mark_joined(2);
    lan.shared.mark_joined(2);
    lan.shared.set_motd("Changed".into());
    assert_eq!(lan.shared.status_json(), built);
    lan.shared.clock.advance(STATUS_EXPIRE);
    let rebuilt = lan.shared.status_json();
    assert!(rebuilt.contains("Changed"), "{rebuilt}");
    assert!(rebuilt.contains(r#""online":2"#), "{rebuilt}");
}

/// A mod hides a player in the join hooks: until those ran, a ping knows nothing of them.
#[test]
fn a_player_still_logging_in_is_in_no_status_answer() {
    let lan = status_lan();
    assert!(lan.shared.try_admit(MEMORY_ADDRESS, 7, "Staff").is_none());
    let parts = lan.shared.status_parts();
    assert_eq!((parts.online, parts.sample), (0, vec![]));
    assert_eq!(lan.shared.online(), 1, "counted against the limit");
    lan.shared.mark_joined(7);
    lan.shared.clock.advance(STATUS_EXPIRE);
    assert_eq!(lan.shared.status_parts().online, 1);
}

#[test]
fn a_status_answer_neither_counts_nor_names_a_hidden_player() {
    let lan = status_lan();
    let address = "127.0.0.1:1".parse().unwrap();
    assert!(lan.shared.try_admit(address, 7, "Staff").is_none());
    lan.shared.mark_joined(7);
    assert!(lan.shared.try_admit(address, 8, "Guest").is_none());
    lan.shared.mark_joined(8);
    assert_eq!(lan.shared.status_parts().online, 2);
    // The cached answer goes with the hide.
    lan.shared.change_names(1, 7, |n| {
        n.hidden.insert(7, hub::Hub::NODE_HIDDEN);
    });
    let parts = lan.shared.status_parts();
    assert_eq!(parts.online, 1);
    assert_eq!(parts.sample, vec![("Guest".to_owned(), 8)]);
    assert_eq!(lan.shared.online(), 2, "still counted against the limit");
}

/// The game answers a waiting request: what it writes into the parts is what goes out,
/// and the ask carries the protocol and the host the client typed.
#[test]
fn the_game_changes_a_waiting_status_answer() {
    use crate::server::json::Json;
    let lan = status_lan();
    lan.shared.set_status_hook(true);
    let shared = lan.shared.clone();
    let asker = std::thread::spawn(move || shared.status_for(5, 775, None, "mc.example.org"));
    let ask = loop {
        if let Some(ask) = lan.shared.take_status_asks().pop() {
            break ask;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(
        (ask.protocol, ask.virtual_host.as_str()),
        (5, "mc.example.org")
    );
    let mut parts = ask.parts.clone();
    assert_eq!(parts.online, 0);
    parts.description = Json::String("Hello".into());
    parts.online = 3;
    parts.max_players = 100;
    parts.sample = vec![("Alice".into(), 0x1234_5678_9abc_def0_1234_5678_9abc_def0)];
    ask.reply.send(Some(parts)).unwrap();
    assert_eq!(
        asker.join().unwrap().unwrap(),
        r#"{"description":"Hello","players":{"max":100,"online":3,"sample":[{"id":"12345678-9abc-def0-1234-56789abcdef0","name":"Alice"}]},"version":{"name":"26.4.1","protocol":775}}"#
    );
}

/// `hide_players` leaves the players part out, and a canceled ask is no answer at all.
#[test]
fn hidden_players_have_no_players_part_and_a_cancel_sends_nothing() {
    let lan = status_lan();
    let mut parts = lan.shared.status_parts();
    parts.hide_players = true;
    assert_eq!(
        lan.shared.render_status(&parts, 775),
        r#"{"description":"Status","version":{"name":"26.4.1","protocol":775}}"#
    );
    lan.shared.set_status_hook(true);
    let shared = lan.shared.clone();
    let asker = std::thread::spawn(move || shared.status_for(775, 775, None, ""));
    loop {
        if let Some(ask) = lan.shared.take_status_asks().pop() {
            ask.reply.send(None).unwrap();
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(asker.join().unwrap(), None);
}

/// An answer longer than a client reads is replaced by the plain one, and a game that does
/// not answer in time leaves the plain answer too.
#[test]
fn a_status_answer_too_long_or_too_late_is_the_plain_one() {
    use crate::server::json::Json;
    let lan = status_lan();
    let plain = lan.shared.render_status(&lan.shared.status_parts(), 775);
    lan.shared.set_status_hook(true);
    let shared = lan.shared.clone();
    let asker = std::thread::spawn(move || shared.status_for(775, 775, None, ""));
    let ask = loop {
        if let Some(ask) = lan.shared.take_status_asks().pop() {
            break ask;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let mut parts = ask.parts.clone();
    parts.description = Json::String("x".repeat(40_000));
    ask.reply.send(Some(parts)).unwrap();
    assert_eq!(asker.join().unwrap().unwrap(), plain);
    // Nobody answers: the request gives up after its wait.
    assert_eq!(lan.shared.status_for(775, 775, None, "").unwrap(), plain);
    // Past the queue's bound no request waits.
    for _ in 0..MAX_STATUS_ASKS {
        let (reply, _) = std::sync::mpsc::sync_channel(1);
        lan.shared.status_asks.lock().unwrap().push_back(StatusAsk {
            protocol: 775,
            virtual_host: String::new(),
            address: None,
            parts: lan.shared.status_parts(),
            reply,
        });
    }
    let started = std::time::Instant::now();
    assert_eq!(lan.shared.status_for(775, 775, None, "").unwrap(), plain);
    assert!(started.elapsed() < STATUS_HOOK_WAIT);
}

/// MinecraftServer.buildPlayerStatus: a player whose client turned off "Allow Server Listings"
/// is in the sample as ANONYMOUS_PLAYER_PROFILE (the nil uuid, "Anonymous Player"); turned on
/// again, as itself.
#[test]
fn a_player_who_allows_no_listing_is_an_anonymous_player_in_the_status_sample() {
    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "Status".into(), 8)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let uuid = 0x1234_5678_9abc_def0_1234_5678_9abc_def0;
    assert!(lan.shared.try_admit(MEMORY_ADDRESS, uuid, "Shy").is_none());
    lan.shared.mark_joined(uuid);
    lan.shared.mark_joined(uuid);
    lan.shared.set_listed(uuid, false);
    let status = lan.shared.status_json();
    assert!(
        status.contains(
            r#""sample":[{"id":"00000000-0000-0000-0000-000000000000","name":"Anonymous Player"}]"#
        ),
        "{status}"
    );
    assert!(!status.contains("Shy"), "{status}");
    assert!(!status.contains("12345678-9abc-def0"), "{status}");
    assert!(status.contains(r#""online":1"#), "{status}");
    lan.shared.set_listed(uuid, true);
    // The listing change reaches the answer only once the cache expires.
    lan.shared.clock.advance(STATUS_EXPIRE);
    let status = lan.shared.status_json();
    assert!(
        status.contains(r#""sample":[{"id":"12345678-9abc-def0-1234-56789abcdef0","name":"Shy"}]"#),
        "{status}"
    );
}

/// One public address takes at most [`PER_ADDRESS`] places, its own coming back as they end;
/// another address, or a local one (a proxy hands everyone over from it), still gets one.
#[test]
fn one_address_takes_at_most_its_share() {
    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "Share".into(), 20)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    // Verified logins: past the address's waiting ones (BEFORE_PLAY_PER_ADDRESS).
    let mut one: Vec<Counted> = (0..PER_ADDRESS)
        .map(|_| {
            let counted = lan.shared.count(ip("203.0.113.7")).unwrap();
            lan.shared.verified(&counted);
            counted
        })
        .collect();
    assert!(lan.shared.count(ip("203.0.113.7")).is_none());
    assert!(lan.shared.count(ip("198.51.100.2")).is_some());
    let local: Vec<Counted> = (0..PER_ADDRESS + 5)
        .map(|_| lan.shared.count(ip("127.0.0.1")).unwrap())
        .collect();
    assert!(lan.shared.count(ip("172.17.0.1")).is_some());
    one.pop();
    assert!(lan.shared.count(ip("203.0.113.7")).is_some());
    drop((one, local));
    assert!(lan.shared.by_address.lock().unwrap().is_empty());
    assert_eq!(lan.shared.connections.load(Ordering::Acquire), 0);
}

/// IPv6 addresses rotated inside one /64 share both caps, as the proxy counts them: three
/// waiting from one /64 refuse a fourth from another address of it, a verified login frees
/// the waiting place, and the /64's tenth connection is its most in all. A mapped IPv4
/// address counts as the IPv4 address, a loopback IPv6 address has no share, and every
/// place given back leaves both maps empty.
#[test]
fn ipv6_addresses_of_one_slash_64_share_their_places() {
    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, "Share64".into(), 20)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let shared = &lan.shared;
    let host = |n: usize| ip(&format!("2001:db8:1:2::{n:x}"));
    let mut held: Vec<Counted> = (0..BEFORE_PLAY_PER_ADDRESS)
        .map(|n| shared.count(host(n)).unwrap())
        .collect();
    assert!(
        shared.count(host(0xffff)).is_none(),
        "a fourth waiting in the /64"
    );
    shared.verified(&held[0]);
    let retry = shared
        .count(host(0xfffe))
        .expect("given back by the verified login");
    assert!(shared.count(host(0xfffd)).is_none());
    shared.verified(&retry);
    // The rest of the /64's places in all, each verified so none waits.
    let rest: Vec<Counted> = (0..PER_ADDRESS - BEFORE_PLAY_PER_ADDRESS - 1)
        .map(|n| {
            let counted = shared.count(host(0x100 + n)).unwrap();
            shared.verified(&counted);
            counted
        })
        .collect();
    assert!(
        shared.count(host(0x200)).is_none(),
        "the /64's share in all is full, however many addresses it rotates through"
    );
    assert!(
        shared.count(ip("2001:db8:1:3::1")).is_some(),
        "another /64 has its own"
    );
    // A mapped IPv4 address is the IPv4 address, in the dual-stack listener's form too.
    let mapped: Vec<Counted> = (0..BEFORE_PLAY_PER_ADDRESS)
        .map(|_| shared.count(ip("::ffff:203.0.113.99")).unwrap())
        .collect();
    assert!(
        shared.count(ip("203.0.113.99")).is_none(),
        "the same address"
    );
    assert!(shared.count(ip("203.0.113.100")).is_some());
    // Loopback IPv6 has no share, judged on the address itself, not its /64 key.
    let loopback: Vec<Counted> = (0..PER_ADDRESS + 2)
        .map(|_| shared.count(ip("::1")).unwrap())
        .collect();
    // One place of the /64 coming back lets one more of it in, from any of its addresses.
    held.pop();
    let back = shared
        .count(host(0x201))
        .expect("given back as its holder ended");
    drop((held, rest, retry, mapped, loopback, back));
    assert!(
        shared.by_address.lock().unwrap().is_empty(),
        "no leaked keys"
    );
    assert!(shared.reserved.lock().unwrap().is_empty(), "no leaked keys");
    assert_eq!(shared.connections.load(Ordering::Acquire), 0);
}

#[test]
fn legacy_status_requires_a_listed_connection_id_when_configured() {
    use std::io::Write;

    let config = NetConfig {
        allowed_connection_ids: vec!["panel".into()],
        ..NetConfig::loopback(0, "Allowed".into(), 20)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let timeout = Duration::from_secs(5);
    let address = format!("127.0.0.1:{}", lan.port);
    for request in [&[0xFE][..], &[0xFE, 1]] {
        let mut socket = TcpStream::connect(&address).unwrap();
        socket.set_read_timeout(Some(timeout)).unwrap();
        socket.write_all(request).unwrap();
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    }
    for suffix in ["", "?_id=wrong"] {
        assert!(crate::net::ping_legacy(&format!("{address}{suffix}"), timeout).is_err());
    }
    let reply = crate::net::ping_legacy(&format!("panel@{address}"), timeout).unwrap();
    assert_eq!(reply.motd, "Allowed");
}

/// status-contact-details: omitted from the status JSON while empty, and
/// JSON-escaped under `contact` when set.
#[test]
fn status_contact_details_omitted_when_empty_and_escaped_when_set() {
    let plain = Lan::start_with(
        Arc::new(data::SyncData::empty()),
        NetConfig::loopback(0, "Plain".into(), 20),
    )
    .unwrap();
    assert!(
        !plain.shared.status_json().contains("\"contact\""),
        "an empty contact stays out of the status JSON"
    );

    let config = NetConfig {
        status_contact_details: "say \"hi\"\nthen bye".into(),
        ..NetConfig::loopback(0, "Contacted".into(), 20)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let json = lan.shared.status_json();
    assert!(
        json.contains("\"contact\":\"say \\\"hi\\\"\\nthen bye\""),
        "contact is escaped into the status JSON: {json}"
    );

    let config = NetConfig {
        status_contact_details: "a".repeat(32_768),
        ..NetConfig::loopback(0, "Huge".into(), 20)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let json = lan.shared.status_json();
    assert!(
        !json.contains("\"contact\""),
        "an oversized contact is omitted"
    );
    assert!(
        json.encode_utf16().count() <= STATUS_ANSWER_LIMIT,
        "the answer stays within the status string limit"
    );
    assert!(
        json.contains("Huge"),
        "the rest of the answer survives: {json}"
    );
}

/// enable-legacy-status: off silences only the `0xFE` ping (modern status
/// still answers); enable-status off silences both.
#[test]
fn enable_legacy_status_gates_only_the_legacy_ping() {
    use std::io::Write;

    let timeout = Duration::from_secs(5);
    let legacy_reads_empty = |address: &str| {
        let mut socket = TcpStream::connect(address).unwrap();
        socket.set_read_timeout(Some(timeout)).unwrap();
        socket.write_all(&[0xFE, 1]).unwrap();
        socket.shutdown(std::net::Shutdown::Write).unwrap();
        let mut byte = [0];
        socket.read(&mut byte).unwrap()
    };
    let modern_status = |address: &str, port: u16| -> Result<String, String> {
        let mut c =
            Connection::connect("127.0.0.1", port, timeout).map_err(|error| error.to_string())?;
        c.reader
            .set_read_timeout(Some(timeout))
            .map_err(|error| error.to_string())?;
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: horizon_protocol::PROTOCOL_VERSION,
                host: address.into(),
                port,
                intent: handshake::STATUS,
            })
            .encode(),
        )
        .map_err(|error| error.to_string())?;
        c.send(&status::Serverbound::StatusRequest(Empty).encode())
            .map_err(|error| error.to_string())?;
        let (id, payload) = c.recv().map_err(|error| error.to_string())?;
        match status::Clientbound::decode(id, &payload) {
            Ok(status::Clientbound::StatusResponse(response)) => Ok(response.json),
            Ok(other) => Err(format!("unexpected status packet {other:?}")),
            Err(error) => Err(error.to_string()),
        }
    };

    let config = NetConfig {
        enable_legacy_status: false,
        ..NetConfig::loopback(0, "Modern".into(), 20)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let address = format!("127.0.0.1:{}", lan.port);
    assert_eq!(
        legacy_reads_empty(&address),
        0,
        "the legacy ping gets no reply"
    );
    let json = modern_status(&address, lan.port).unwrap();
    assert!(
        json.contains("Modern"),
        "modern status still answers: {json}"
    );

    let config = NetConfig {
        enable_status: false,
        ..NetConfig::loopback(0, "Quiet".into(), 20)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let address = format!("127.0.0.1:{}", lan.port);
    assert_eq!(
        legacy_reads_empty(&address),
        0,
        "the legacy ping gets no reply"
    );
    assert!(
        modern_status(&address, lan.port).is_err(),
        "modern status is silenced too"
    );
}

/// allowed-connection-ids gates status and login: a handshake without a matching
/// `_id` query closes (status) or disconnects (login), while the listed id proceeds.
#[test]
fn allowed_connection_ids_gate_status_and_login() {
    let config = NetConfig {
        announce: false,
        listen: false,
        allowed_connection_ids: vec!["panel".into()],
        ..NetConfig::loopback(0, "Allowed".into(), 20)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    let shared = &lan.shared;
    let connect = |host: &str, intent: i32, ip: &str| {
        let (client, server) = socket_pair();
        let thread =
            admit(shared, server, SocketAddr::new(ip.parse().unwrap(), 25565)).expect("served");
        let mut c = Connection::from_stream(client).unwrap();
        c.reader
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: horizon_protocol::PROTOCOL_VERSION,
                host: host.into(),
                port: 25565,
                intent,
            })
            .encode(),
        )
        .unwrap();
        (c, thread)
    };
    for (n, host) in ["play.example", "play.example?_id=wrong"]
        .into_iter()
        .enumerate()
    {
        let (mut c, thread) = connect(host, handshake::STATUS, &format!("203.0.113.{}", 60 + n));
        c.send(&status::Serverbound::StatusRequest(Empty).encode())
            .unwrap();
        assert!(c.recv().is_err(), "status for {host} must not answer");
        drop(c);
        thread.join().unwrap();
    }
    let (mut c, thread) = connect("play.example?_id=panel", handshake::STATUS, "203.0.113.62");
    c.send(&status::Serverbound::StatusRequest(Empty).encode())
        .unwrap();
    let (id, payload) = c.recv().unwrap();
    assert!(matches!(
        status::Clientbound::decode(id, &payload).unwrap(),
        status::Clientbound::StatusResponse(_)
    ));
    drop(c);
    thread.join().unwrap();
    let login_reply = |host: &str, ip: &str| {
        let (mut c, thread) = connect(host, handshake::LOGIN, ip);
        c.send(
            &login::Serverbound::Hello(login::ServerHello {
                name: "Guest".into(),
                uuid: horizon_protocol::crypto::offline_uuid("Guest"),
            })
            .encode(),
        )
        .unwrap();
        let reply = loop {
            let (id, payload) = c.recv().unwrap();
            match login::Clientbound::decode(id, &payload).unwrap() {
                // 26.4 turns compression on with LoginFinished's options, not here.
                login::Clientbound::SetupCompression(_) => {}
                other => break other,
            }
        };
        drop(c);
        thread.join().unwrap();
        reply
    };
    let wrong = login_reply("play.example?_id=wrong", "203.0.113.63");
    assert!(
        matches!(wrong, login::Clientbound::Disconnect(_)),
        "wrong _id login: {wrong:?}"
    );
    let allowed = login_reply("play.example?_id=panel", "203.0.113.64");
    assert!(
        matches!(allowed, login::Clientbound::LoginFinished(_)),
        "matching _id login: {allowed:?}"
    );
}

fn flood_lan(log_ips: bool) -> (Lan, Arc<Mutex<Vec<String>>>) {
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let into = lines.clone();
    let config = NetConfig {
        announce: false,
        listen: false,
        log: Some(NetLog {
            write: Arc::new(move |_, _, line| into.lock().unwrap().push(line.to_owned())),
            lang: Arc::new(Default::default()),
            log_ips,
        }),
        ..NetConfig::loopback(0, "Flood".into(), 20)
    };
    let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
    (lan, lines)
}

fn start_guest_login(client: TcpStream, name: &str) -> Connection {
    let mut c = Connection::from_stream(client).unwrap();
    c.reader
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    for packet in [
        handshake::Serverbound::Intention(handshake::Intention {
            protocol: horizon_protocol::PROTOCOL_VERSION,
            host: "127.0.0.1".into(),
            port: 0,
            intent: handshake::LOGIN,
        })
        .encode(),
        login::Serverbound::Hello(login::ServerHello {
            name: name.into(),
            uuid: offline_uuid(name),
        })
        .encode(),
    ] {
        c.send(&packet).unwrap();
    }
    c
}

fn login_options(c: &mut Connection) -> (u8, Option<i32>) {
    let mut threshold = None;
    let options = loop {
        let (id, body) = c.recv().unwrap();
        match login::Clientbound::decode(id, &body).unwrap() {
            login::Clientbound::SetupCompression(t) => threshold = Some(t.threshold),
            login::Clientbound::LoginFinished(done) => break done.options,
            other => panic!("unexpected login packet {other:?}"),
        }
    };
    (options, threshold)
}

fn finish_guest_login(c: &mut Connection) {
    let (options, threshold) = login_options(c);
    // LoginFinished's options turn compression on around the acknowledgement.
    horizon_protocol::login_client::apply_connection_options(
        c,
        options,
        threshold,
        None,
        &login::Serverbound::LoginAcknowledged(Empty).encode(),
    )
    .unwrap();
}

/// A connected pair of sockets: the client's end and the server's.
fn socket_pair() -> (TcpStream, TcpStream) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    (client, listener.accept().unwrap().0)
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// Sends a status handshake and request from `client` and reads the answer.
fn status_request(client: TcpStream) -> horizon_protocol::connection::Connection {
    let mut c = Connection::from_stream(client).unwrap();
    c.send(
        &handshake::Serverbound::Intention(handshake::Intention {
            protocol: horizon_protocol::PROTOCOL_VERSION,
            host: "play.example".into(),
            port: 25565,
            intent: handshake::STATUS,
        })
        .encode(),
    )
    .unwrap();
    c.send(&status::Serverbound::StatusRequest(Empty).encode())
        .unwrap();
    let (id, payload) = c.recv().unwrap();
    assert!(matches!(
        status::Clientbound::decode(id, &payload).unwrap(),
        status::Clientbound::StatusResponse(_)
    ));
    c
}

fn counted_outcome(shared: &Shared, outcome: flood::Outcome) -> usize {
    shared.tally.lock().unwrap().count(outcome)
}

/// As `conn::play` does: out of the waiting list, then handed to the game.
fn played(shared: &Shared, counted: &Counted) {
    assert!(shared.leave_waiting(counted));
    if let Some(report) = shared.reached_play(&counted.3) {
        shared.write_report(report);
    }
}

include!("tests/admission.rs");
