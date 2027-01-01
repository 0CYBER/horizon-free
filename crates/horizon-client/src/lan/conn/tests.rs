use super::io_pool::Verdict;

include!("../profession_join_tests.rs");

/// A body too long for a frame is refused, not framed small, even under a compression
/// threshold above `MAX_FRAME`: nothing is written and the cipher does not move on.
#[test]
fn a_body_too_long_for_a_frame_is_refused_under_a_high_threshold() {
    use horizon_protocol::frame::MAX_FRAME;
    let writer = || {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let mut c = Connection::from_stream(stream).unwrap();
        c.set_compression(i32::MAX);
        c.enable_encryption(&[5; 16]);
        let (_, writer) = c.split();
        (listener, writer)
    };
    let ((_a, mut refused), (_b, mut fresh)) = (writer(), writer());
    let long = vec![1u8; MAX_FRAME];
    let mut out = Vec::new();
    assert!(frame_body(&mut refused, &long, &mut out, true).is_err());
    let mut tally = (0, 0);
    assert!(frame_body_tallied(&mut refused, &long, &mut out, &mut tally, true).is_err());
    assert!(out.is_empty());
    assert_eq!(tally, (0, 0));
    // One byte shorter still fits.
    let mut framed = Vec::new();
    frame_body(&mut writer().1, &long[1..], &mut framed, true).unwrap();
    assert!(!framed.is_empty());
    let (mut after, mut want) = (Vec::new(), Vec::new());
    frame_body(&mut refused, &[1, 2, 3], &mut after, true).unwrap();
    frame_body(&mut fresh, &[1, 2, 3], &mut want, true).unwrap();
    assert_eq!(after, want);
}

/// A float, double or short in a component (a translate `with` argument) is a JSON number.
#[test]
fn component_json_keeps_numeric_arguments() {
    use horizon_core::nbt::Tag;
    let with = Tag::List(vec![
        Tag::Float(2.5f32.to_bits()),
        Tag::Double(1.0f64.to_bits()),
        Tag::Short(7),
    ]);
    let tag = Tag::compound([("translate", Tag::String("k".into())), ("with", with)]);
    assert_eq!(
        component_json(&tag),
        r#"{"translate":"k","with":[2.5,1,7]}"#
    );
}

/// Bodies shared between players reach each of them as the same bytes, in the order
/// they were sent among the player's own.
#[test]
fn shared_bodies_reach_every_player_in_order() {
    let shared: Vec<Body> = [vec![1, 2, 3], vec![4]]
        .into_iter()
        .map(Body::shared)
        .collect();
    let players: Vec<_> = (0..2)
        .map(|_| {
            let (tx, rx) = std::sync::mpsc::channel();
            (PlayerSender::new(tx, Arc::default()), rx)
        })
        .collect();
    {
        let _holding = Holding::start();
        for (i, (sender, _)) in players.iter().enumerate() {
            sender.send(vec![9, i as u8]);
            sender.send_many(shared.iter().cloned());
            sender.send_many([vec![8]]);
        }
        flush_all(players.iter().map(|(sender, _)| sender));
    }
    for (i, (_, rx)) in players.iter().enumerate() {
        let Ok(Out::Packets(bodies)) = rx.try_recv() else {
            panic!("expected the held packets");
        };
        assert_eq!(bodies, [vec![9, i as u8], vec![1, 2, 3], vec![4], vec![8]]);
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn undrained_packets_stop_at_twice_the_inbox() {
    let u = Undrained::default();
    // Up to the cap, counted; one more is refused and counts nothing.
    for _ in 0..Undrained::MAX_PACKETS {
        assert!(u.handed(3));
    }
    assert!(!u.handed(3));
    // The hub taking one gives its place back.
    u.taken(3);
    assert!(u.handed(3));
    // Bytes too: a few large packets reach the byte cap long before the count.
    let big = Undrained::default();
    let size = Undrained::MAX_BYTES / 4;
    for _ in 0..4 {
        assert!(big.handed(size));
    }
    assert!(!big.handed(1));
    big.taken(size);
    assert!(big.handed(size));
}
use super::*;

/// The profile's wire limits: a list past one is refused whole, so the login's own
/// properties are sent, and the 16th property is still taken.
#[test]
fn a_modded_login_profile_keeps_the_profiles_wire_limits() {
    let property = |name: &str, value: &str, signature: Option<&str>| {
        mod_api::ProfileProperty::new(name.into(), value.into(), signature.map(str::to_owned))
    };
    assert_eq!(
        login_profile_properties(vec![property("textures", "e30=", Some("s"))]),
        Some(vec![login::Property {
            name: "textures".into(),
            value: "e30=".into(),
            signature: Some("s".into()),
        }])
    );
    assert_eq!(login_profile_properties(Vec::new()), Some(Vec::new()));
    assert!(
        login_profile_properties(
            (0..16)
                .map(|i| property(&format!("p{i}"), "v", None))
                .collect()
        )
        .is_some(),
        "the sixteenth property is allowed"
    );
    assert!(
        login_profile_properties(
            (0..17)
                .map(|i| property(&format!("p{i}"), "v", None))
                .collect()
        )
        .is_none(),
        "a seventeenth property is not"
    );
    assert!(login_profile_properties(vec![property("", "v", None)]).is_none());
    assert!(
        login_profile_properties(vec![property(&"\u{1F600}".repeat(33), "v", None)]).is_none(),
        "an astral character counts two UTF-16 units: 33 are over 64"
    );
    assert!(login_profile_properties(vec![property("n", &"v".repeat(32768), None)]).is_none());
    assert!(login_profile_properties(vec![property("n", "v", Some(&"s".repeat(1025)))]).is_none());
}

/// A mod's login-profile edit is what the login success sends, with the login's own uuid and
/// name; a list past the profile limits falls back to the login's own properties.
#[test]
fn a_modded_login_profile_reaches_the_login_success() {
    use mod_api::{Hooks, ModEntry, ProfileProperty};

    // The library's test adapter installs process-wide, once; it must dispatch this hook.
    crate::native_client_hooks::test_hooks::install();

    #[derive(Default)]
    struct Skin;
    #[mod_api::__subscriptions]
    impl Hooks for Skin {
        fn player_login_profile(&self, event: &mut mod_api::PlayerLoginProfileEvent<'_>) {
            event.properties.retain(|p| p.name != "textures");
            event.properties.push(ProfileProperty::new(
                "textures".into(),
                "new".into(),
                Some("signed".into()),
            ));
        }
    }

    #[derive(Default)]
    struct TooMany;
    #[mod_api::__subscriptions]
    impl Hooks for TooMany {
        fn player_login_profile(&self, event: &mut mod_api::PlayerLoginProfileEvent<'_>) {
            *event.properties = (0..17)
                .map(|i| ProfileProperty::new(format!("p{i}"), "v".into(), None))
                .collect();
        }
    }

    let lan = crate::lan::Lan::start_with(
        Arc::new(SyncData::empty()),
        crate::lan::NetConfig {
            listen: false,
            ..crate::lan::NetConfig::loopback(0, "Mods".into(), 8)
        },
    )
    .unwrap();

    let login = |mods: mod_platform::Mods| {
        mod_platform::testing::with_mods(mods, || {
            let (client, server) = horizon_protocol::connection::Pipe::pair();
            let shared = lan.shared.clone();
            let serve = mod_platform::testing::inherit_mods(move |_: &()| {
                let _ = super::serve_local(server, shared);
            });
            let worker =
                horizon_guest_stack::spawn("mod-login".into(), move || serve(&())).unwrap();
            let profile = login_profile(&mut Connection::local(client), "Alex");
            worker.join().unwrap();
            profile
        })
    };

    let profile = login(vec![ModEntry::new("skin", Box::new(Skin))].into());
    assert_eq!(profile.uuid, offline_uuid("Alex"));
    assert_eq!(profile.name, "Alex");
    assert_eq!(
        profile.properties,
        vec![login::Property {
            name: "textures".into(),
            value: "new".into(),
            signature: Some("signed".into()),
        }]
    );

    let profile = login(vec![ModEntry::new("too-many", Box::new(TooMany))].into());
    assert_eq!(profile.uuid, offline_uuid("Alex"));
    assert_eq!(profile.name, "Alex");
    assert!(
        profile.properties.is_empty(),
        "a list past the limits keeps the login's own properties"
    );
}

/// A mod hears a Login Start's address, name, protocol and host, and its refusal reaches
/// the client with its reason as the very first packet: an online server has asked for no
/// encryption, and so for no Mojang lookup.
#[test]
fn a_refused_login_start_disconnects_before_encryption() {
    use mod_api::{Flow, Hooks, ModEntry, PlayerLoginStartEvent};

    crate::native_client_hooks::test_hooks::install();

    type Seen = Arc<std::sync::Mutex<Vec<(String, String, i32, String)>>>;
    struct Gate(Seen);
    #[mod_api::__subscriptions]
    impl Hooks for Gate {
        fn player_login_start(&self, event: &mut PlayerLoginStartEvent<'_>) -> Flow {
            self.0.lock().unwrap().push((
                event.address.to_owned(),
                event.name.to_owned(),
                event.protocol,
                event.host.to_owned(),
            ));
            *event.reason = Some(mod_api::Text::literal("No bots"));
            Flow::Cancel
        }
    }

    let lan = crate::lan::Lan::start_with(
        Arc::new(SyncData::empty()),
        crate::lan::NetConfig {
            listen: false,
            online: Some(Arc::new(crate::lan::OnlineMode::generate(false).unwrap())),
            ..crate::lan::NetConfig::loopback(0, "Mods".into(), 8)
        },
    )
    .unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let seen = Seen::default();
    let mods: mod_platform::Mods = vec![ModEntry::new("gate", Box::new(Gate(seen.clone())))].into();
    let reply = mod_platform::testing::with_mods(mods, || {
        let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, peer) = listener.accept().unwrap();
        let shared = lan.shared.clone();
        let serve = mod_platform::testing::inherit_mods(move |server: &std::net::TcpStream| {
            let c = Connection::from_stream(server.try_clone().unwrap()).unwrap();
            let _ = super::serve_connection(c, peer, shared, None);
        });
        let worker = horizon_guest_stack::spawn("mod-gate".into(), move || serve(&server)).unwrap();
        let mut c = Connection::from_stream(client).unwrap();
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: PROTOCOL_VERSION,
                host: "play.example\0proxy".into(),
                port: 25565,
                intent: handshake::LOGIN,
            })
            .encode(),
        )
        .unwrap();
        c.send(
            &login::Serverbound::Hello(login::ServerHello {
                name: "Bot_1".into(),
                uuid: 0,
            })
            .encode(),
        )
        .unwrap();
        let (id, payload) = c.recv().unwrap();
        worker.join().unwrap();
        login::Clientbound::decode(id, &payload).unwrap()
    });
    match reply {
        login::Clientbound::Disconnect(d) => assert_eq!(d.reason_json, "\"No bots\""),
        other => panic!("expected a disconnect, got {other:?}"),
    }
    assert_eq!(
        *seen.lock().unwrap(),
        vec![(
            "127.0.0.1".to_owned(),
            "Bot_1".to_owned(),
            PROTOCOL_VERSION,
            "play.example".to_owned()
        )]
    );
}

/// arismoko/horizon#3209: a client may announce its channels while the server waits on a configuration
/// task (here the code of conduct). With no typed declaration the wait reads packets
/// itself; the list must still be kept.
#[test]
fn channels_announced_during_a_configuration_wait_are_kept() {
    use horizon_protocol::connection::Pipe;
    use horizon_protocol::packets::custom_payload::CustomPayload;
    let (client, server) = Pipe::pair();
    let mut client = Connection::local(client);
    let mut server = Connection::local(server);
    for packet in [
        cfg::Serverbound::CustomPayload(CustomPayload {
            channel: "minecraft:register".into(),
            data: b"voicechat:secret\0bungeecord:main".to_vec(),
        }),
        cfg::Serverbound::CustomPayload(CustomPayload {
            channel: "minecraft:unregister".into(),
            data: b"bungeecord:main".to_vec(),
        }),
        cfg::Serverbound::AcceptCodeOfConduct(horizon_protocol::packets::Empty),
    ] {
        client.send(&packet.encode()).unwrap();
    }
    let transport = Transport::empty();
    let (events, _receiver) = super::super::event_channel_with_capacity(1 << 20);
    let mut io = ConfigIo::new(&mut server, transport.clone(), events).unwrap();
    assert!(io.sender.is_none(), "the wait reads packets itself");
    let mut negotiation =
        horizon_protocol::payload_negotiation::Negotiation::new(transport.local.manifest.clone());
    let mut info = ClientInformation::new(10);
    accept_code_of_conduct(
        &mut io,
        "Be kind.",
        &mut info,
        &transport,
        &mut negotiation,
        PROMPT_LIMIT,
    )
    .unwrap();
    let announced = io.channels.announced.as_ref().map(|list| list.list());
    assert_eq!(announced, Some(vec!["voicechat:secret".to_owned()]));
}

/// handleSelectKnownPacks once the packs were answered finishes a task that is not current,
/// which drops the connection: a configuration wait does not decode such lists forever.
#[test]
fn known_packs_sent_again_during_a_configuration_wait_disconnect() {
    use horizon_protocol::connection::Pipe;
    let (client, server) = Pipe::pair();
    let mut client = Connection::local(client);
    let mut server = Connection::local(server);
    let again = cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks { packs: vec![] });
    client.send(&again.encode()).unwrap();
    let transport = Transport::empty();
    let (events, _receiver) = super::super::event_channel_with_capacity(1 << 20);
    let mut io = ConfigIo::new(&mut server, transport.clone(), events).unwrap();
    let mut negotiation =
        horizon_protocol::payload_negotiation::Negotiation::new(transport.local.manifest.clone());
    let mut info = ClientInformation::new(10);
    let result = accept_code_of_conduct(
        &mut io,
        "Be kind.",
        &mut info,
        &transport,
        &mut negotiation,
        PROMPT_LIMIT,
    );
    assert!(
        result
            .as_ref()
            .is_err_and(|error| error.contains(UNEXPECTED_TASK)),
        "{result:?}"
    );
}

/// A client that keeps the connection alive but never answers a prompt (here the code of
/// conduct) is closed at the prompt's limit, however often it sends.
#[test]
fn a_prompt_never_answered_ends_at_its_limit() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut client = Connection::from_stream(TcpStream::connect(address).unwrap()).unwrap();
        let pong = cfg::Serverbound::Pong(cfg::Ping { id: 1 }).encode();
        while client.send(&pong).is_ok() {
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let (stream, _) = listener.accept().unwrap();
    let mut server = Connection::from_stream(stream).unwrap();
    server.reader.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
    let transport = Transport::empty();
    let (events, _receiver) = super::super::event_channel_with_capacity(1 << 20);
    let mut io = ConfigIo::new(&mut server, transport.clone(), events).unwrap();
    let mut negotiation =
        horizon_protocol::payload_negotiation::Negotiation::new(transport.local.manifest.clone());
    let mut info = ClientInformation::new(10);
    let (done, result) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let start = Instant::now();
            let answer = accept_code_of_conduct(
                &mut io,
                "Be kind.",
                &mut info,
                &transport,
                &mut negotiation,
                Duration::from_millis(300),
            );
            let _ = done.send((answer, start.elapsed()));
        });
        let (answer, took) = result
            .recv_timeout(Duration::from_secs(5))
            .expect("the prompt was still waiting after 5 s");
        assert_eq!(
            answer.unwrap_err(),
            horizon_protocol::Error::timed_out().to_string()
        );
        assert!(took < Duration::from_secs(2), "{took:?}");
    });
}

/// The queue can pick up a frame just as the server pauses for its own work.
/// Force that ordering without having to win a race with a second thread.
#[cfg(windows)]
#[test]
fn a_queued_write_stays_bounded_during_a_configuration_pause() {
    for (encrypted, normal) in [(false, 30), (true, 30), (false, 3)] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut peer = Connection::from_stream(
            std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap(),
        )
        .unwrap();
        let mut server = Connection::from_stream(listener.accept().unwrap().0).unwrap();
        peer.reader
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        if encrypted {
            peer.enable_encryption(&[7; 16]);
            server.enable_encryption(&[7; 16]);
        }
        let normal = Duration::from_secs(normal);
        server.writer.set_write_timeout(Some(normal)).unwrap();
        let mut watch = ConfigurationWatch::start(&server, Duration::from_secs(10)).unwrap();
        watch.limit_writes(&mut server).unwrap();
        let mut writer = server.writer.take();
        for (value, prompt, maximum) in [(1, None, 10), (2, Some(Duration::from_secs(2)), 2)] {
            watch.pause(prompt);
            writer.send(&[0, value]).unwrap();
            assert_eq!(peer.recv().unwrap(), (0, vec![value]));
            let applied = writer.write_timeout().unwrap().unwrap();
            assert!(applied <= normal.min(Duration::from_secs(maximum)));
            watch.resume();
        }
        server.writer = writer;
        assert!(!watch.finish());
        server.writer.clear_write_limit().unwrap();
        assert_eq!(server.writer.write_timeout().unwrap(), Some(normal));
        server.send(&[0, 3]).unwrap();
        assert_eq!(peer.recv().unwrap(), (0, vec![3]));
    }
}

/// A configuration deadline that passed while the configuring thread worked, before the watch
/// thread woke to it, fires at the next phase change or at the stop: the connection closes
/// and the login counts as timed out. The watch here has no thread, so only those checks can
/// fire it.
#[test]
fn a_passed_configuration_deadline_fires_before_a_phase_change() {
    use std::io::Read;
    let passed = |listener: &std::net::TcpListener| {
        let peer = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let server = Connection::from_stream(stream).unwrap();
        let state = WatchState {
            deadline: Some(Instant::now()),
            ..WatchState::default()
        };
        let watch = ConfigurationWatch {
            shared: Some(std::sync::Arc::new((
                std::sync::Mutex::new(state),
                std::sync::Condvar::new(),
            ))),
            thread: None,
            left: Duration::from_secs(60),
            since: None,
            closer: Some(server.reader.closer().unwrap()),
        };
        (peer, server, watch)
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    // A prompt's pause, then the stop.
    let (mut peer, _server, mut watch) = passed(&listener);
    watch.pause(Some(Duration::from_secs(60)));
    let fired = watch.finish();
    let read = peer.read(&mut [0; 16]).map_err(|e| e.kind());
    assert!(fired, "the pause replaced a deadline that had passed");
    assert_eq!(read, Ok(0), "the connection stayed open");
    // The stop alone.
    let (_peer, _server, watch) = passed(&listener);
    assert!(watch.finish(), "the stop missed a deadline that had passed");
}

/// The resource pack prompt: the player's answer within the prompt's limit; once the client
/// reports progress, the download and load within a limit of their own, counted from that
/// first report, which a later report doesn't renew. A client that never answers ends at the
/// prompt's limit.
#[test]
fn a_resource_pack_gets_its_answer_then_its_download_limit() {
    for progress in [false, true] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut client = Connection::from_stream(TcpStream::connect(address).unwrap()).unwrap();
            let report = |action| {
                cfg::Serverbound::ResourcePack(cfg::ResourcePackResponse { id: 7, action }).encode()
            };
            if progress {
                let _ = client.send(&report(3));
            }
            let pong = cfg::Serverbound::Pong(cfg::Ping { id: 1 }).encode();
            let mut sent = 0;
            while client.send(&pong).is_ok() {
                sent += 1;
                if progress && sent == 25 {
                    let _ = client.send(&report(4));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let (stream, _) = listener.accept().unwrap();
        let mut server = Connection::from_stream(stream).unwrap();
        server.reader.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
        let transport = Transport::empty();
        let (events, _receiver) = super::super::event_channel_with_capacity(1 << 20);
        let mut io = ConfigIo::new(&mut server, transport.clone(), events).unwrap();
        let mut negotiation = horizon_protocol::payload_negotiation::Negotiation::new(
            transport.local.manifest.clone(),
        );
        let mut info = ClientInformation::new(10);
        let pack = crate::server::properties::ResourcePackInfo {
            id: 7,
            url: "http://pack.invalid/pack.zip".into(),
            hash: String::new(),
            required: true,
            prompt: None,
        };
        let limits = ConfigurationLimits {
            automatic: Duration::from_secs(5),
            prompt: Duration::from_millis(300),
            pack_load: Duration::from_millis(900),
        };
        let (done, result) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let start = Instant::now();
                let answer = offer_pack(
                    &mut io,
                    &pack,
                    &mut info,
                    &transport,
                    &mut negotiation,
                    limits,
                );
                let _ = done.send((answer, start.elapsed()));
            });
            let (answer, took) = result
                .recv_timeout(Duration::from_secs(5))
                .expect("the pack was still waiting after 5 s");
            assert_eq!(
                answer.unwrap_err(),
                horizon_protocol::Error::timed_out().to_string()
            );
            if progress {
                assert!(
                    took >= Duration::from_millis(800) && took < Duration::from_millis(1300),
                    "the download's own limit, from the first report: {took:?}"
                );
            } else {
                assert!(
                    took < Duration::from_millis(800),
                    "the answer's limit: {took:?}"
                );
            }
        });
    }
}

/// A client that keeps sending packets but never finishes a configuration step it completes
/// by itself runs out of the steps' allowance, however often it sends.
#[test]
fn a_trickle_of_packets_does_not_stretch_the_configuration_steps() {
    const INTERVAL: Duration = Duration::from_millis(20);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut client = Connection::from_stream(TcpStream::connect(address).unwrap()).unwrap();
        let pong = cfg::Serverbound::Pong(cfg::Ping { id: 1 }).encode();
        while client.send(&pong).is_ok() {
            std::thread::sleep(INTERVAL);
        }
    });
    let (stream, _) = listener.accept().unwrap();
    let mut server = Connection::from_stream(stream).unwrap();
    server.reader.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
    let (events, _receiver) = super::super::event_channel_with_capacity(1 << 20);
    let mut io = ConfigIo::new(&mut server, Transport::empty(), events).unwrap();
    let allowance = Duration::from_millis(300);
    let mut left = allowance;
    let start = Instant::now();
    let mut read = 0;
    let ended = loop {
        let before = left;
        let packet = recv_within(&mut io, &mut left);
        assert!(start.elapsed() < Duration::from_secs(5), "never ran out");
        match packet {
            Ok(_) => {
                read += 1;
                assert!(left <= before, "a packet renewed the allowance");
            }
            Err(ended) => {
                assert!(before < allowance, "successful reads spent no time");
                break ended;
            }
        }
    };
    assert!(read > 1, "the packets were read: {read}");
    assert_eq!(ended, horizon_protocol::Error::timed_out().to_string());
    // The socket timer and the measured waits need not agree to the
    // nanosecond. There shouldn't be another packet's wait left, though.
    assert!(left < INTERVAL, "timed out with {left:?} still available");
    // Check the zero case directly while packets keep coming.
    let mut exhausted = Duration::ZERO;
    let again = recv_within(&mut io, &mut exhausted).unwrap_err();
    assert_eq!(again, horizon_protocol::Error::timed_out().to_string());
}

#[test]
fn mod_refusal_translates_on_the_client_and_names_every_difference() {
    use horizon_protocol::mod_list::{Difference, VersionDifference};
    let difference = Difference {
        missing: (0..9).map(|i| format!("missing_{i} 1.0")).collect(),
        extra: vec!["extra 2.0".into()],
        changed: vec![VersionDifference {
            id: "changed".into(),
            server: "3.0".into(),
            client: "2.9".into(),
        }],
    };
    let reason = crate::lan::data::component_nbt(&mod_mismatch(&difference).component());
    let french = crate::lang::Language::load(&[], "fr_fr");
    let text = horizon_protocol::text::plain(&reason, french.map());
    assert!(text.starts_with("Vos mods ne correspondent"));
    assert!(text.contains("changed (serveur 3.0, votre version 2.9)"));
    assert!(text.contains("extra 2.0"));
    let vanilla = horizon_protocol::text::plain(&reason, &Default::default());
    assert!(vanilla.starts_with("Your mods don't match"));
    for name in &difference.missing {
        assert!(text.contains(name));
        assert!(vanilla.contains(name));
    }
}

/// A 26.2 client (protocol 776) compresses from `login_compression` (id 3) on and reads
/// `login_finished` (id 2) as 26.2 lays it out: the profile and the session id, nothing after
/// (`ClientboundLoginFinishedPacket` of 26.2; 26.4 added an options byte and moved compression
/// after the acknowledgement).
#[test]
fn an_older_client_is_compressed_from_setup_on_and_sent_its_own_login_finished() {
    use std::io::{Read, Write};
    let lan = crate::lan::Lan::start_with(
        Arc::new(SyncData::empty()),
        crate::lan::NetConfig {
            listen: false,
            accept_older_clients: true,
            compression_threshold: 256,
            ..crate::lan::NetConfig::loopback(0, "Older clients".into(), 8)
        },
    )
    .unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, peer) = listener.accept().unwrap();
    let shared = lan.shared.clone();
    let worker = std::thread::spawn(move || {
        let c = Connection::from_stream(server).unwrap();
        let _ = super::serve_connection(c, peer, shared, None);
    });
    let frame = |body: Vec<u8>| {
        let mut w = horizon_protocol::buf::Writer::new();
        w.varint(body.len() as i32);
        w.bytes(&body);
        w.data
    };
    let mut handshake = horizon_protocol::buf::Writer::new();
    handshake.varint(0);
    handshake.varint(776);
    handshake.string("127.0.0.1");
    handshake.u16(25565);
    handshake.varint(2);
    let mut hello = horizon_protocol::buf::Writer::new();
    hello.varint(0);
    hello.string("Old");
    hello.uuid(offline_uuid("Old"));
    client.write_all(&frame(handshake.data)).unwrap();
    client.write_all(&frame(hello.data)).unwrap();
    let mut read_frame = || {
        let mut length = 0usize;
        for shift in (0..35).step_by(7) {
            let mut byte = [0u8];
            client.read_exact(&mut byte).unwrap();
            length |= usize::from(byte[0] & 0x7f) << shift;
            if byte[0] & 0x80 == 0 {
                break;
            }
        }
        let mut body = vec![0; length];
        client.read_exact(&mut body).unwrap();
        body
    };
    // Uncompressed: id 3 and the threshold 256 as a VarInt.
    assert_eq!(read_frame(), [3, 0x80, 0x02]);
    // Compressed framing: data length 0 (under the threshold, sent as is), then the packet.
    let mut expected = horizon_protocol::buf::Writer::new();
    expected.varint(0);
    expected.varint(2);
    expected.uuid(offline_uuid("Old"));
    expected.string("Old");
    expected.varint(0);
    expected.uuid(lan.shared.session_id());
    assert_eq!(read_frame(), expected.data);
    drop(client);
    worker.join().unwrap();
}

/// Having tables for Horizon to join an old server does not make the reverse direction supported.
#[test]
fn nbt_item_clients_are_refused_even_when_older_clients_are_enabled() {
    let config = crate::lan::NetConfig {
        announce: false,
        listen: false,
        accept_older_clients: true,
        ..crate::lan::NetConfig::loopback(0, "Older clients".into(), 8)
    };
    let lan =
        crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config).unwrap();
    for protocol in [764, 765] {
        let mut c = Connection::local(lan.connect_local().unwrap());
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol,
                host: "127.0.0.1".into(),
                port: 0,
                intent: handshake::LOGIN,
            })
            .encode(),
        )
        .unwrap();
        // If this regresses to accepting an unsupported version, its hello produces a login
        // response instead of leaving the test waiting for one the server has not sent yet.
        let _ = c.send(
            &login::Serverbound::Hello(login::ServerHello {
                name: "Old".into(),
                uuid: offline_uuid("Old"),
            })
            .encode(),
        );
        let (id, payload) = c.recv().unwrap();
        let login::Clientbound::Disconnect(reason) =
            login::Clientbound::decode(id, &payload).unwrap()
        else {
            panic!("protocol {protocol} was allowed into the reverse adapter")
        };
        assert!(
            reason
                .reason_json
                .contains("multiplayer.disconnect.incompatible"),
            "protocol {protocol}: {}",
            reason.reason_json
        );
    }
}

/// Logs in through `c` and answers the `LoginFinished` profile.
fn login_profile(c: &mut Connection, name: &str) -> login::GameProfile {
    login_forwarded(c, name, &[]).profile
}

/// [`login_profile`], answering a server that asks for a proxy's forwarding with `forwarded`.
fn login_forwarded(c: &mut Connection, name: &str, forwarded: &[u8]) -> login::LoginFinished {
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
            name: name.into(),
            uuid: offline_uuid(name),
        })
        .encode(),
    )
    .unwrap();
    loop {
        let (id, payload) = c.recv().unwrap();
        match login::Clientbound::decode(id, &payload).unwrap() {
            login::Clientbound::CustomQuery(q) => c
                .send(
                    &login::Serverbound::CustomQueryAnswer(login::CustomQueryAnswer {
                        transaction: q.transaction,
                        payload: Some(forwarded.to_vec()),
                    })
                    .encode(),
                )
                .unwrap(),
            login::Clientbound::SetupCompression(_) => {}
            login::Clientbound::LoginFinished(p) => return p,
            other => panic!("unexpected login packet {other:?}"),
        }
    }
}

/// Behind a proxy that translates, the connection states the game's own protocol whatever the client is
/// on. The release the proxy forwards decides whether the code of conduct is asked for: 1.21.9 (773)
/// added the packet, so a 1.21.8 client (772) could never answer and would hold its place until the
/// prompt runs out. The connection itself keeps the game's packet ids.
#[test]
fn the_code_of_conduct_is_not_asked_of_an_older_client_behind_a_proxy() {
    const SECRET: &[u8] = b"secret";
    let config = crate::lan::NetConfig {
        announce: false,
        listen: false,
        // Off here and on in the proxy, which reads it only when it starts: the release still counts.
        accept_older_clients: false,
        compression_threshold: -1,
        forwarding_secret: Some(SECRET.to_vec()),
        code_of_conducts: vec![("en_us".into(), "Be kind".into())],
        ..crate::lan::NetConfig::loopback(0, "Proxied".into(), 8)
    };
    let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
    for (name, protocol, asked) in [
        ("Current", None, true),
        ("Newer", Some("773"), true),
        ("Older", Some("772"), false),
    ] {
        let mut w = horizon_protocol::buf::Writer::new();
        w.varint(1);
        w.string("203.0.113.9");
        w.uuid(offline_uuid(name));
        w.string(name);
        w.varint(i32::from(protocol.is_some()));
        if let Some(protocol) = protocol {
            w.string("horizon:client_protocol");
            w.string(protocol);
            w.bool(false);
        }
        let mut forwarded = forwarding::hmac_sha256(SECRET, &w.data).to_vec();
        forwarded.extend_from_slice(&w.data);

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, peer) = listener.accept().unwrap();
        let shared = lan.shared.clone();
        let worker = std::thread::spawn(move || {
            let c = Connection::from_stream(server).unwrap();
            let _ = super::serve_connection(c, peer, shared, None);
        });
        let mut c = Connection::from_stream(stream).unwrap();
        c.reader
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let profile = login_forwarded(&mut c, name, &forwarded).profile;
        assert!(profile.properties.is_empty(), "{:?}", profile.properties);
        c.send(&login::Serverbound::LoginAcknowledged(horizon_protocol::packets::Empty).encode())
            .unwrap();
        let got = loop {
            let (id, payload) = c.recv().unwrap();
            match cfg::Clientbound::decode(id, &payload).unwrap() {
                cfg::Clientbound::SelectKnownPacks(p) => c
                    .send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                    .unwrap(),
                cfg::Clientbound::CodeOfConduct(_) => break true,
                cfg::Clientbound::FinishConfiguration(_) => break false,
                cfg::Clientbound::Disconnect(d) => panic!("{name}: {:?}", d.reason),
                _ => {}
            }
        };
        assert_eq!(got, asked, "{name}");
        drop(c);
        worker.join().unwrap();
    }
}

/// A login by transfer: `Ok` once the profile is told, the reason's JSON when it is turned away.
fn transfer_login(mut c: Connection, name: &str) -> Result<(), String> {
    c.send(
        &handshake::Serverbound::Intention(handshake::Intention {
            protocol: horizon_protocol::PROTOCOL_VERSION,
            host: "127.0.0.1".into(),
            port: 0,
            intent: handshake::TRANSFER,
        })
        .encode(),
    )
    .unwrap();
    // A server that does not accept transfers turns one away at the handshake and closes
    // (ServerHandshakePacketListenerImpl.handleIntention), so the hello may find the connection
    // gone: its disconnect is still there to read.
    let _ = c.send(
        &login::Serverbound::Hello(login::ServerHello {
            name: name.into(),
            uuid: offline_uuid(name),
        })
        .encode(),
    );
    loop {
        let (id, payload) = c.recv().unwrap();
        match login::Clientbound::decode(id, &payload).unwrap() {
            login::Clientbound::SetupCompression(_) => {}
            login::Clientbound::LoginFinished(_) => return Ok(()),
            login::Clientbound::Disconnect(d) => return Err(d.reason_json),
            other => panic!("unexpected login packet {other:?}"),
        }
    }
}

/// `serversettings/accept_transfers/set` changes what the next transfer finds, with no restart:
/// a server that does not accept transfers turns one away, and takes it once it does.
#[test]
fn accepting_transfers_can_be_turned_on_and_off_live() {
    let config = crate::lan::NetConfig {
        announce: false,
        listen: false,
        accepts_transfers: false,
        ..crate::lan::NetConfig::loopback(0, "Transfers".into(), 8)
    };
    let lan =
        crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config).unwrap();
    let refused = transfer_login(Connection::local(lan.connect_local().unwrap()), "Alex")
        .expect_err("a transfer is turned away while transfers are off");
    assert!(
        refused.contains("multiplayer.disconnect.transfers_disabled"),
        "{refused}"
    );
    lan.shared.set_accepts_transfers(true);
    transfer_login(Connection::local(lan.connect_local().unwrap()), "Alex")
        .expect("a transfer is taken once transfers are on");
    lan.shared.set_accepts_transfers(false);
    // The player of the last login is still here: a second profile tries.
    let again = transfer_login(Connection::local(lan.connect_local().unwrap()), "Steve")
        .expect_err("and turned away again once they are off");
    assert!(
        again.contains("multiplayer.disconnect.transfers_disabled"),
        "{again}"
    );
}

fn owner_connection(motd: &str) -> (crate::lan::Lan, Connection) {
    let config = crate::lan::NetConfig {
        announce: false,
        listen: false,
        ..crate::lan::NetConfig::lan(0, motd.into(), 8)
    };
    let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
    let mut c = Connection::local(lan.connect_local().unwrap());
    c.reader
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    login_profile(&mut c, "Owner");
    c.send(&login::Serverbound::LoginAcknowledged(horizon_protocol::packets::Empty).encode())
        .unwrap();
    (lan, c)
}

#[test]
fn an_empty_server_checks_a_horizon_clients_extra_mods() {
    use horizon_protocol::mod_list::{self, Entry, Side};
    let (_lan, mut c) = owner_connection("Owner - World");
    let mut brand = horizon_protocol::buf::Writer::new();
    brand.string("horizon");
    c.send(
        &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: "minecraft:brand".into(),
            data: brand.data,
        })
        .encode(),
    )
    .unwrap();
    c.send(
        &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: mod_list::CHANNEL.into(),
            data: mod_list::encode(&[Entry {
                id: "shared_extra".into(),
                version: "2.0".into(),
                side: Side::Both,
            }]),
        })
        .encode(),
    )
    .unwrap();
    loop {
        let (id, payload) = c.recv().unwrap();
        match cfg::Clientbound::decode(id, &payload).unwrap() {
            cfg::Clientbound::CustomPayload(p)
                if p.channel == horizon_protocol::payload_negotiation::CHANNEL =>
            {
                use horizon_protocol::payload_negotiation::{CHANNEL, Control, Manifest};
                if Control::decode(&p.data).unwrap() == Control::Query {
                    c.send(
                        &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                            channel: CHANNEL.into(),
                            data: Control::Offer(Manifest::default()).encode().unwrap(),
                        })
                        .encode(),
                    )
                    .unwrap();
                }
            }
            cfg::Clientbound::SelectKnownPacks(p) => c
                .send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                .unwrap(),
            cfg::Clientbound::Disconnect(d) => {
                assert!(
                    horizon_protocol::text::plain(&d.reason, &Default::default())
                        .contains("shared_extra 2.0")
                );
                break;
            }
            cfg::Clientbound::FinishConfiguration(_) => panic!("extra mod was accepted"),
            _ => {}
        }
    }
}

/// Vanilla's `minecraft:mod_list` is a diagnostic mirror, never a gate: an
/// empty send (what a vanilla client sends), a populated one and malformed
/// ones are logged or ignored, and configuration finishes either way.
#[test]
fn vanilla_mod_list_never_blocks_configuration() {
    use horizon_protocol::mod_list::{self, VanillaEntry};

    let oversized = {
        let mut w = horizon_protocol::buf::Writer::new();
        w.varint(mod_list::VANILLA_MAX_ENTRIES as i32 + 1);
        w.data
    };
    for payload in [
        vec![0],
        mod_list::encode_vanilla(&[VanillaEntry {
            id: "example:ruby".into(),
            properties: vec![("version".into(), "1.0".into())],
        }]),
        oversized,
        vec![0xFF],
    ] {
        let (_lan, mut c) = owner_connection("Owner - World");
        let mut brand = horizon_protocol::buf::Writer::new();
        brand.string("vanilla");
        c.send(
            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "minecraft:brand".into(),
                data: brand.data,
            })
            .encode(),
        )
        .unwrap();
        c.send(
            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: mod_list::VANILLA_CHANNEL.into(),
                data: payload,
            })
            .encode(),
        )
        .unwrap();
        loop {
            let (id, payload) = c.recv().unwrap();
            match cfg::Clientbound::decode(id, &payload).unwrap() {
                cfg::Clientbound::CustomPayload(p)
                    if p.channel == horizon_protocol::payload_negotiation::CHANNEL =>
                {
                    use horizon_protocol::payload_negotiation::{CHANNEL, Control, Manifest};
                    if Control::decode(&p.data).unwrap() == Control::Query {
                        c.send(
                            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                                channel: CHANNEL.into(),
                                data: Control::Offer(Manifest::default()).encode().unwrap(),
                            })
                            .encode(),
                        )
                        .unwrap();
                    }
                }
                cfg::Clientbound::SelectKnownPacks(p) => c
                    .send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                    .unwrap(),
                cfg::Clientbound::FinishConfiguration(_) => break,
                cfg::Clientbound::Disconnect(d) => panic!(
                    "vanilla mod list blocked configuration: {}",
                    horizon_protocol::text::plain(&d.reason, &Default::default())
                ),
                _ => {}
            }
        }
    }
}

#[test]
fn vanilla_mod_list_summary_escapes_control_values() {
    use horizon_protocol::mod_list::VanillaEntry;

    let summary = vanilla_mod_list_summary(&[VanillaEntry {
        id: "example:ruby".into(),
        properties: vec![("version".into(), "1.0\n[forged]".into())],
    }]);
    assert_eq!(summary, r#"example:ruby{version=1.0\n[forged]}"#);
    assert!(!summary.contains('\n'));
}

include!("tests/config_and_play.rs");
