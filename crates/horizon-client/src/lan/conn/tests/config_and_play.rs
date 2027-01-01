#[test]
fn horizon_client_raw_protocol_admission_at_known_packs() {
    for mode in [0, 1, 2] {
        let wrong_version = mode == 1;
        let compatible = mode == 2;
        let (_lan, mut c) = owner_connection("test");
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
        // A client that negotiates names its build first; one from before never does.
        let client_build = "Nightly 2000-01-01 · 0000000";
        if wrong_version {
            for (channel, data) in [
                (
                    crate::build_mismatch::CHANNEL,
                    crate::build_mismatch::encode(client_build),
                ),
                (
                    horizon_protocol::payload_negotiation::CHANNEL,
                    vec![0, horizon_protocol::payload_negotiation::RAW_PROTOCOL + 1],
                ),
            ] {
                c.send(
                    &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: channel.into(),
                        data,
                    })
                    .encode(),
                )
                .unwrap();
            }
        }
        loop {
            let (id, payload) = c.recv().unwrap();
            match cfg::Clientbound::decode(id, &payload).unwrap() {
                cfg::Clientbound::CustomPayload(p)
                    if compatible
                        && p.channel == horizon_protocol::payload_negotiation::CHANNEL =>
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
                cfg::Clientbound::SelectKnownPacks(p) => {
                    let _ = c.send(&cfg::Serverbound::SelectKnownPacks(p).encode());
                }
                cfg::Clientbound::Disconnect(d) => {
                    assert!(!compatible, "compatible empty Horizon peer refused");
                    let text = horizon_protocol::text::plain(&d.reason, &Default::default());
                    assert!(text.contains(if wrong_version {
                        "protocol version"
                    } else {
                        "missing response"
                    }));
                    // The reason says which builds met, and that an older client updates.
                    let server = crate::build_mismatch::this_build();
                    assert!(
                        text.starts_with(&format!("This server runs Horizon {server}; ")),
                        "{text}"
                    );
                    if wrong_version {
                        assert!(text.contains(&format!("your game is Horizon {client_build}.")));
                    } else {
                        assert!(text.contains(
                            "your game is an older Horizon build. Update your game to join."
                        ));
                    }
                    break;
                }
                cfg::Clientbound::FinishConfiguration(_) => {
                    assert!(compatible, "old Horizon client admitted");
                    c.send(
                        &cfg::Serverbound::FinishConfiguration(horizon_protocol::packets::Empty)
                            .encode(),
                    )
                    .unwrap();
                    break;
                }
                _ => {}
            }
        }
    }
}

#[test]
fn raw_payload_peer_admission_over_memory_configuration() {
    use horizon_protocol::payload_negotiation::{
        CHANNEL, Control, Flow, Manifest, RegistrationPhase,
    };
    for optional in [true, false] {
        let (lan, mut c) = owner_connection("test");
        let mut builder = Manifest::builder();
        for n in 0..500 {
            builder
                .register(
                    RegistrationPhase::Play,
                    &format!("example:payload_{n:04}_with_long_name"),
                    Flow::ToServer,
                    "version_long_enough_for_large_offer",
                    optional,
                )
                .unwrap();
        }
        let offer = Control::Offer(builder.finish().unwrap()).encode().unwrap();
        assert!(offer.len() > 32_767);
        // A query followed by an offer crosses the server's known-pack request.
        for data in [Control::Query.encode().unwrap(), offer] {
            c.send(
                &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                    channel: CHANNEL.into(),
                    data,
                })
                .encode(),
            )
            .unwrap();
        }
        let mut saw_offer = false;
        loop {
            let (id, payload) = c.recv().unwrap();
            match cfg::Clientbound::decode_with_payload_codecs(
                id,
                &payload,
                &lan.shared.payload_local.codecs,
            )
            .unwrap()
            {
                cfg::Clientbound::CustomPayload(p) if p.channel == CHANNEL => {
                    if matches!(Control::decode(&p.data).unwrap(), Control::Offer(_)) {
                        saw_offer = true;
                    }
                }
                cfg::Clientbound::SelectKnownPacks(p) => {
                    // A required unmatched Offer is refused as soon as it is read.
                    // The disconnect can close the peer before this crossed ACK;
                    // still read and assert that named refusal below.
                    let sent = c.send(&cfg::Serverbound::SelectKnownPacks(p).encode());
                    if optional {
                        sent.unwrap();
                    }
                }
                cfg::Clientbound::Disconnect(d) => {
                    assert!(!optional);
                    assert!(
                        horizon_protocol::text::plain(&d.reason, &Default::default())
                            .contains("example:payload_")
                    );
                    break;
                }
                cfg::Clientbound::FinishConfiguration(_) => {
                    assert!(optional && saw_offer);
                    c.send(
                        &cfg::Serverbound::FinishConfiguration(horizon_protocol::packets::Empty)
                            .encode(),
                    )
                    .unwrap();
                    break;
                }
                _ => {}
            }
        }
    }
}

#[test]
fn vanilla_configuration_does_not_disclose_horizon_mods() {
    let (_lan, mut c) = owner_connection("Owner - World");
    let mut data = horizon_protocol::buf::Writer::new();
    data.string("vanilla");
    c.send(
        &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: "minecraft:brand".into(),
            data: data.data,
        })
        .encode(),
    )
    .unwrap();
    loop {
        let (id, payload) = c.recv().unwrap();
        match cfg::Clientbound::decode(id, &payload).unwrap() {
            cfg::Clientbound::CustomPayload(p) => {
                assert_ne!(p.channel, horizon_protocol::mod_list::CHANNEL);
            }
            cfg::Clientbound::SelectKnownPacks(p) => {
                c.send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                    .unwrap();
            }
            cfg::Clientbound::Disconnect(d) => panic!("unexpected refusal: {:?}", d.reason),
            cfg::Clientbound::FinishConfiguration(_) => {
                c.send(
                    &cfg::Serverbound::FinishConfiguration(horizon_protocol::packets::Empty)
                        .encode(),
                )
                .unwrap();
                break;
            }
            _ => {}
        }
    }
}

/// `PlayerRef::client_brand` documents an empty brand for a client that sent none, which a
/// mod needs to tell it from a vanilla one.
#[test]
fn a_client_that_sends_no_brand_joins_with_none() {
    let (lan, mut c) = owner_connection("Owner - World");
    loop {
        let (id, payload) = c.recv().unwrap();
        match cfg::Clientbound::decode(id, &payload).unwrap() {
            cfg::Clientbound::SelectKnownPacks(p) => {
                c.send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                    .unwrap();
            }
            cfg::Clientbound::FinishConfiguration(_) => break,
            _ => {}
        }
    }
    c.send(&cfg::Serverbound::FinishConfiguration(horizon_protocol::packets::Empty).encode())
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let brand = loop {
        let joined = lan
            .poll()
            .into_iter()
            .find_map(|receipt| match receipt.into_parts() {
                (crate::lan::NetEvent::Joined(joined), _) => Some(joined.brand),
                _ => None,
            });
        if let Some(brand) = joined {
            break brand;
        }
        assert!(std::time::Instant::now() < deadline, "no join");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(brand, "");
}

#[test]
fn a_malformed_mod_list_gets_a_disconnect_reason() {
    use horizon_protocol::mod_list;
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
    let mut malformed = mod_list::encode(&[]);
    malformed.push(0); // Trailing bytes: the list is refused whole, not read as empty.
    c.send(
        &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: mod_list::CHANNEL.into(),
            data: malformed,
        })
        .encode(),
    )
    .unwrap();
    loop {
        let (id, payload) = c.recv().unwrap();
        match cfg::Clientbound::decode(id, &payload).unwrap() {
            // The server may refuse the list and close before these replies land, so a
            // failed reply send is not the test's concern: the Disconnect below is.
            cfg::Clientbound::SelectKnownPacks(p) => {
                let _ = c.send(&cfg::Serverbound::SelectKnownPacks(p).encode());
            }
            cfg::Clientbound::Disconnect(d) => {
                let text = horizon_protocol::text::plain(&d.reason, &Default::default());
                assert!(text.contains("couldn't be read"));
                assert!(text.contains("trailing bytes"));
                break;
            }
            cfg::Clientbound::FinishConfiguration(_) => panic!("malformed list was accepted"),
            _ => {}
        }
    }
}

#[test]
fn payloads_and_suggestions_past_vanillas_limits_are_malformed() {
    let payload = |len: usize| {
        play::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: "a:b".into(),
            data: vec![0; len],
        })
    };
    let decode = |packet: play::Serverbound| {
        let encoded = packet.encode();
        play::Serverbound::decode(
            horizon_protocol::ids::play::serverbound::CUSTOM_PAYLOAD,
            &encoded[1..],
        )
    };
    assert!(decode(payload(32_767)).is_ok());
    assert!(decode(payload(32_768)).is_err());
    let config = |len: usize| {
        cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: "a:b".into(),
            data: vec![0; len],
        })
        .encode()
    };
    // The body after the packet's one-byte VarInt id.
    let id = horizon_protocol::ids::configuration::serverbound::CUSTOM_PAYLOAD;
    assert!(cfg::Serverbound::decode(id, &config(32_767)[1..]).is_ok());
    assert!(cfg::Serverbound::decode(id, &config(32_768)[1..]).is_err());
    let suggestion = |len: usize| {
        let mut w = horizon_protocol::buf::Writer::new();
        w.varint(7);
        w.string(&"a".repeat(len));
        play::Serverbound::Unknown(COMMAND_SUGGESTION, w.data)
    };
    assert!(checked_play(suggestion(32500)).is_ok());
    assert!(checked_play(suggestion(32501)).is_err());
}

#[test]
fn prompts_become_the_components_vanilla_sends() {
    let tag = |json: &str| {
        let tag = component_tag(&crate::server::json::parse(json, true).unwrap());
        component_json(&tag)
    };
    assert_eq!(tag(r#"{"text":"Hi"}"#), r#""Hi""#);
    assert_eq!(tag(r#""Hi""#), r#""Hi""#);
    assert_eq!(
        tag(r#"["Hi ",{"text":"there","bold":true}]"#),
        r#"{"text":"Hi ","extra":[{"text":"there","bold":true}]}"#
    );
    assert_eq!(
        tag(r#"{"translate":"a","with":["b",{"text":"c","color":"red"}]}"#),
        r#"{"translate":"a","with":["b",{"text":"c","color":"red"}]}"#
    );
}

/// The owner's login never waits on the profile fetch, even one that
/// never answers, and carries no properties.
#[test]
fn the_owners_login_never_waits_on_the_profile_fetch() {
    let (_hold, never) = channel::<()>();
    let config = crate::lan::NetConfig {
        announce: false,
        listen: false,
        owner_profile: Some(Arc::new(crate::lan::OwnerProfile::new(move || {
            let _ = never.recv();
            Vec::new()
        }))),
        ..crate::lan::NetConfig::loopback(0, "Owner - World".into(), 8)
    };
    let lan =
        crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config).unwrap();
    let start = Instant::now();
    let owner = login_profile(
        &mut Connection::local(lan.connect_local().unwrap()),
        "Owner",
    );
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(owner.uuid, offline_uuid("Owner"));
    assert!(owner.properties.is_empty());
}

/// `ServerLoginPacketListenerImpl.handleHello`: the integrated server's own player
/// logs in as `getSingleplayerProfile`'s UUID, not the offline one its name makes;
/// anyone else through memory keeps the offline profile.
#[test]
fn the_integrated_owners_login_is_the_singleplayer_profile() {
    let owner_uuid = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdefu128;
    let config = crate::lan::NetConfig {
        announce: false,
        listen: false,
        singleplayer_profile: Some(("Owner".into(), owner_uuid)),
        ..crate::lan::NetConfig::loopback(0, "Owner - World".into(), 8)
    };
    let lan =
        crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config).unwrap();
    let owner = login_profile(
        &mut Connection::local(lan.connect_local().unwrap()),
        "Owner",
    );
    assert_eq!(owner.uuid, owner_uuid);
    let guest = login_profile(&mut Connection::local(lan.connect_local().unwrap()), "Alex");
    assert_eq!(guest.uuid, offline_uuid("Alex"));
}

/// `ServerConnectionListener.getSessionId`: every login is sent the server's session, which
/// is no player's UUID.
#[test]
fn every_login_is_sent_the_same_server_session() {
    let config = crate::lan::NetConfig {
        announce: false,
        listen: false,
        ..crate::lan::NetConfig::loopback(0, "Session".into(), 8)
    };
    let lan =
        crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config).unwrap();
    let [alex, steve] = ["Alex", "Steve"].map(|name| {
        login_forwarded(
            &mut Connection::local(lan.connect_local().unwrap()),
            name,
            &[],
        )
    });
    assert_eq!(alex.session, steve.session);
    assert!(![alex.profile.uuid, steve.profile.uuid].contains(&alex.session));
}

/// Logs "Alex" in over memory up to `LoginFinished`; returns the server (kept alive by the
/// caller), the connection and the lines the server's log writes (en_us's text for the one key
/// the refusals use).
fn alex_logged_in() -> (crate::lan::Lan, Connection, Arc<Mutex<Vec<String>>>) {
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let into = lines.clone();
    let mut lang = horizon_protocol::text::Language::new();
    lang.insert(
        "multiplayer.disconnect.unexpected_query_response".into(),
        "Unexpected custom data from client".into(),
    );
    let config = crate::lan::NetConfig {
        announce: false,
        listen: false,
        log: Some(crate::lan::NetLog {
            write: Arc::new(move |_, _, line| into.lock().unwrap().push(line.to_owned())),
            lang: Arc::new(lang),
            log_ips: false,
        }),
        ..crate::lan::NetConfig::loopback(0, "Stray packets".into(), 8)
    };
    let lan =
        crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config).unwrap();
    let mut c = Connection::local(lan.connect_local().unwrap());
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
            name: "Alex".into(),
            uuid: offline_uuid("Alex"),
        })
        .encode(),
    )
    .unwrap();
    loop {
        let (id, payload) = c.recv().unwrap();
        match login::Clientbound::decode(id, &payload).unwrap() {
            login::Clientbound::SetupCompression(_) => {}
            login::Clientbound::LoginFinished(_) => break,
            other => panic!("unexpected login packet {other:?}"),
        }
    }
    (lan, c, lines)
}

/// `alex_logged_in`, then sends `stray` if there is one and `LoginAcknowledged` (so a server
/// that lets the stray packet pass goes on to configuration instead of waiting for the next
/// packet), and returns the server's next packet with the lines its log has written so far.
fn login_with_stray_packet(
    stray: Option<login::Serverbound>,
) -> ((i32, Vec<u8>), Arc<Mutex<Vec<String>>>) {
    let (_lan, mut c, lines) = alex_logged_in();
    if let Some(stray) = stray {
        c.send(&stray.encode()).unwrap();
    }
    // A server that has already refused the login may have closed the connection.
    let _ = c.send(&login::Serverbound::LoginAcknowledged(Empty).encode());
    (c.recv().unwrap(), lines)
}

/// `ServerCommonPacketListenerImpl.handleCookieResponse` in the configuration state: this
/// server sends no cookie request there, so an answer is unexpected and ends the connection
/// with a configuration disconnect, before the player joins. `after` is the clientbound
/// packet the client waits for before it sends the cookie response (it answers the known packs
/// on the way).
fn assert_cookie_refused_in_configuration(after: i32) {
    use horizon_protocol::ids::configuration::clientbound::{DISCONNECT, SELECT_KNOWN_PACKS};
    let (_lan, mut c, lines) = alex_logged_in();
    c.send(&login::Serverbound::LoginAcknowledged(Empty).encode())
        .unwrap();
    loop {
        let (id, payload) = c.recv().unwrap();
        if id == after {
            break;
        }
        assert_ne!(id, DISCONNECT, "refused before the cookie response");
        // Like a vanilla client: the known packs offered are the ones it knows.
        if id == SELECT_KNOWN_PACKS {
            let cfg::Clientbound::SelectKnownPacks(offer) =
                cfg::Clientbound::decode(id, &payload).unwrap()
            else {
                panic!("not the known packs")
            };
            c.send(&cfg::Serverbound::SelectKnownPacks(offer).encode())
                .unwrap();
        }
    }
    c.send(
        &cfg::Serverbound::CookieResponse(cfg::CookieResponse {
            key: "horizon:test".into(),
            payload: None,
        })
        .encode(),
    )
    .unwrap();
    loop {
        let (id, payload) = c.recv().expect("the server closed without a disconnect");
        if id != DISCONNECT {
            continue;
        }
        let cfg::Clientbound::Disconnect(reason) = cfg::Clientbound::decode(id, &payload).unwrap()
        else {
            panic!("not a configuration disconnect")
        };
        assert_eq!(
            format!("{:?}", reason.reason),
            format!(
                "{:?}",
                translatable("multiplayer.disconnect.unexpected_query_response", &[])
            ),
        );
        break;
    }
    let user = "Alex (<ip address withheld>)";
    let expected = [
        format!("Disconnecting {user}: Unexpected custom data from client"),
        format!("{user} lost connection: Unexpected custom data from client"),
    ];
    let until = Instant::now() + Duration::from_secs(10);
    while lines.lock().unwrap().len() < expected.len() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(*lines.lock().unwrap(), expected);
}

#[test]
fn a_configuration_cookie_response_before_the_known_packs_disconnects_the_client() {
    use horizon_protocol::ids::configuration::clientbound::SELECT_KNOWN_PACKS;
    assert_cookie_refused_in_configuration(SELECT_KNOWN_PACKS);
}

#[test]
fn a_configuration_cookie_response_while_it_finishes_disconnects_the_client() {
    use horizon_protocol::ids::configuration::clientbound::FINISH_CONFIGURATION;
    assert_cookie_refused_in_configuration(FINISH_CONFIGURATION);
}

/// `ServerLoginPacketListenerImpl.handleCustomQueryPacket` and `handleCookieResponse`: this
/// server sends no login query and no cookie request, so an answer to either is unexpected and
/// ends the login with `ServerCommonPacketListenerImpl.DISCONNECT_UNEXPECTED_QUERY`, before
/// configuration starts.
fn assert_unexpected_query_refused(stray: login::Serverbound) {
    use horizon_protocol::ids::login::clientbound::LOGIN_DISCONNECT;
    let ((id, payload), lines) = login_with_stray_packet(Some(stray));
    assert_eq!(
        id, LOGIN_DISCONNECT,
        "the login went on: the server sent packet {id}"
    );
    let login::Clientbound::Disconnect(reason) = login::Clientbound::decode(id, &payload).unwrap()
    else {
        panic!("not a login disconnect")
    };
    assert_eq!(
        reason.reason_json,
        r#"{"translate":"multiplayer.disconnect.unexpected_query_response"}"#
    );
    // The refusal is logged as vanilla's `disconnect` does, then the loss of the connection.
    let user = "Alex (<ip address withheld>)";
    let expected = [
        format!("Disconnecting {user}: Unexpected custom data from client"),
        format!("{user} lost connection: Unexpected custom data from client"),
    ];
    let until = Instant::now() + Duration::from_secs(10);
    while lines.lock().unwrap().len() < expected.len() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(*lines.lock().unwrap(), expected);
}

#[test]
fn a_login_query_answer_nobody_asked_for_disconnects_the_client() {
    assert_unexpected_query_refused(login::Serverbound::CustomQueryAnswer(
        login::CustomQueryAnswer {
            transaction: 1,
            payload: Some(vec![1, 2, 3]),
        },
    ));
}

#[test]
fn a_login_cookie_response_nobody_asked_for_disconnects_the_client() {
    assert_unexpected_query_refused(login::Serverbound::CookieResponse(login::CookieResponse {
        key: "horizon:test".into(),
        payload: None,
    }));
}

/// The same login with nothing stray goes on to configuration: its first packet is the brand.
#[test]
fn a_login_with_nothing_stray_reaches_configuration() {
    use horizon_protocol::ids::configuration::clientbound::CUSTOM_PAYLOAD;
    let ((id, _), _) = login_with_stray_packet(None);
    assert_eq!(id, CUSTOM_PAYLOAD);
}

fn unpack(out: Out) -> Vec<Vec<u8>> {
    match out {
        Out::Packet(body) => vec![body],
        Out::Packets(bodies) => bodies,
        Out::Disconnect(_) => vec![b"disconnect".to_vec()],
    }
}

fn bodies(rx: &std::sync::mpsc::Receiver<Out>) -> Vec<Vec<Vec<u8>>> {
    rx.try_iter().map(unpack).collect()
}

#[test]
fn packets_sent_after_a_posted_tick_follow_it() {
    let (tx, rx) = channel();
    let (tx2, rx2) = channel();
    let sender = PlayerSender::new(tx, Arc::default());
    let other = PlayerSender::new(tx2, Arc::default());
    for round in 0..50u8 {
        let holding = Holding::start();
        sender.send(vec![round, 1]);
        sender.send(vec![round, 2]);
        other.send(vec![round]);
        drop(holding);
        flush_all([&sender, &other]);
        sender.send(vec![round, 3]);
        let next = || unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap());
        assert_eq!(next(), [vec![round, 1], vec![round, 2]]);
        assert_eq!(next(), [vec![round, 3]]);
        let got = unpack(rx2.recv_timeout(Duration::from_secs(10)).unwrap());
        assert_eq!(got, [vec![round]]);
    }
    let holding = Holding::start();
    sender.send(vec![9]);
    drop(holding);
    flush_all([&sender]);
    sender.disconnect(horizon_core::nbt::Tag::Byte(0));
    let next = || unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap());
    assert_eq!(next(), [vec![9]]);
    assert_eq!(next(), [b"disconnect".to_vec()]);
    // Nothing sent twice.
    assert!(rx.try_recv().is_err());
}

#[test]
fn staged_packets_wait_for_the_ruling_and_keep_their_order() {
    let (tx, rx) = channel();
    let sender = PlayerSender::new(tx, Arc::default());
    let _watch = crate::lan::outgoing_watch::test_lock();
    crate::lan::outgoing_watch::watch(&[120], true);
    // Packet 1 is not watched and goes out at once; 120 is, and 3 and 4 wait behind it.
    for body in [vec![1u8], vec![120, 2], vec![3], vec![4]] {
        sender.send(body);
    }
    crate::lan::outgoing_watch::watch(&[120], false);
    assert_eq!(
        unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap()),
        [vec![1]]
    );
    assert!(sender.staging());
    // Neither the tick's flush nor another flush hands over a packet nobody ruled on.
    flush_all([&sender]);
    sender.flush();
    assert!(rx.try_recv().is_err());
    let staged = sender.take_staged();
    assert_eq!(staged.len(), 3);
    // A packet a mod sends while ruling goes behind the ruled ones.
    sender.send(vec![9]);
    let rulings = [
        Ruling::Cancel,
        Ruling::Replace(vec![3, 7, 7, 7]),
        Ruling::Keep,
    ];
    sender.release_ruled(staged.into_iter().zip(rulings));
    let got = unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap());
    assert_eq!(got, [vec![3, 7, 7, 7], vec![4], vec![9]]);
    assert!(rx.try_recv().is_err());
    assert!(!sender.staging(), "the ruling ended it");
    // Packets go out as before.
    sender.send(vec![5]);
    assert_eq!(
        unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap()),
        [vec![5]]
    );
}

/// A packet sent while a mod's hook runs is marked, so the mod's `server_packet` can tell its
/// own sends from the server's; one sent outside any hook is not.
#[test]
fn staged_packets_say_whether_a_mod_sent_them() {
    let (tx, _rx) = channel();
    let sender = PlayerSender::new(tx, Arc::default());
    let _watch = crate::lan::outgoing_watch::test_lock();
    crate::lan::outgoing_watch::watch(&[121], true);
    sender.send(vec![121, 1]);
    {
        let _hook =
            mod_platform::content::crash::enter_native_mod(mod_api::content::crash::ModCall {
                id: "marks",
                hook: "test",
                part: None,
            });
        sender.send(vec![2]);
        sender.send_many([vec![3u8], vec![4]]);
    }
    sender.send(vec![5]);
    crate::lan::outgoing_watch::watch(&[121], false);
    let marks: Vec<bool> = sender.take_staged().iter().map(Body::is_from_mod).collect();
    assert_eq!(marks, [false, true, true, true, false]);
    // The mark does not change the bytes.
    assert_eq!(Body::from(vec![7]).marked(true), vec![7u8]);
    assert!(!Body::shared(vec![7]).marked(false).is_from_mod());
}

/// A watched id inside a `send_many` batch starts staging like a lone send: the whole batch
/// waits for the ruling in order. A batch without watched ids goes out untouched.
#[test]
fn send_many_stages_watched_packets_in_order() {
    let (tx, rx) = channel();
    let sender = PlayerSender::new(tx, Arc::default());
    let _watch = crate::lan::outgoing_watch::test_lock();
    crate::lan::outgoing_watch::watch(&[125], true);
    let next = || unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap());
    {
        let _holding = Holding::start();
        // No watched id: nothing is staged.
        sender.send_many([vec![7u8], vec![8]]);
        sender.send_many(Vec::<Vec<u8>>::new());
    }
    flush_all([&sender]);
    assert_eq!(next(), [vec![7], vec![8]]);
    assert!(!sender.staging());
    {
        let _holding = Holding::start();
        // The watched id sits in the middle; the packets before and after it wait too.
        sender.send_many([vec![1u8], vec![125, 9], vec![2], vec![126, 3]]);
    }
    flush_all([&sender]);
    assert!(sender.staging());
    assert!(rx.try_recv().is_err());
    let staged = sender.take_staged();
    assert_eq!(
        staged.iter().map(|b| b.to_vec()).collect::<Vec<_>>(),
        [vec![1u8], vec![125, 9], vec![2], vec![126, 3]]
    );
    sender.release_ruled(staged.into_iter().map(|b| (b, Ruling::Keep)));
    assert_eq!(next(), [vec![1], vec![125, 9], vec![2], vec![126, 3]]);
    assert!(!sender.staging());
    // The connection sends batches as before once nothing is watched.
    crate::lan::outgoing_watch::watch(&[125], false);
    {
        let _holding = Holding::start();
        sender.send_many([vec![4u8], vec![125, 5]]);
    }
    flush_all([&sender]);
    assert_eq!(next(), [vec![4], vec![125, 5]]);
}

#[test]
fn a_disconnect_hands_over_staged_packets_first() {
    let (tx, rx) = channel();
    let sender = PlayerSender::new(tx, Arc::default());
    sender.set_staging(true);
    sender.send(vec![6]);
    assert!(rx.try_recv().is_err());
    sender.disconnect(horizon_core::nbt::Tag::Byte(0));
    let next = || unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap());
    assert_eq!(next(), [vec![6]]);
    assert_eq!(next(), [b"disconnect".to_vec()]);
}

#[test]
fn shared_frames_are_the_frames_compressed_here() {
    use horizon_protocol::frame;
    let frames = SharedFrames::new(usize::MAX);
    let a: Vec<u8> = (0..40_000u32).map(|i| (i * 7 % 13) as u8).collect();
    let mut b = a.clone();
    b[20_000] ^= 1;
    for (body, threshold) in [(&a, 256), (&b, 256), (&a, 256), (&a, 64), (&b, 256)] {
        let shared = frames.contents(body, threshold, true).unwrap();
        assert_eq!(*shared, *frame::contents(body, Some(threshold)).unwrap());
    }
    // One frame per body and threshold.
    assert_eq!(frames.frames.lock().unwrap().frames.len(), 3);
}

/// Senders asking for the same body at once share one compression: they
/// all get the frame the first made.
#[test]
fn a_body_compressed_now_is_not_compressed_again() {
    let frames = SharedFrames::new(usize::MAX);
    let body: Vec<u8> = (0..400_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let start = std::sync::Barrier::new(8);
    let made: Vec<Arc<[u8]>> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    frames.contents(&body, 256, true).unwrap()
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert!(made.iter().all(|m| Arc::ptr_eq(m, &made[0])));
    let cache = frames.frames.lock().unwrap();
    assert_eq!(cache.frames.len(), 1);
    assert_eq!(cache.bytes, made[0].len());
}

/// With the policy in charge, a frame nobody asks for goes after its time, the idle one
/// short, and the frame is the same bytes as one made on its own.
#[test]
fn adaptive_shared_frames_age_out_what_nobody_asks_for() {
    let mut frames = SharedFrames::new(usize::MAX);
    frames.adaptive = true;
    let want = SharedFrames::new(usize::MAX)
        .contents(&[3; 9000], 256, true)
        .unwrap();
    assert_eq!(frames.contents(&[3; 9000], 256, true).unwrap(), want);
    frames.contents(&[4; 9000], 256, true).unwrap();
    {
        let mut cache = frames.cache();
        assert_eq!(cache.frames.len(), 2);
        // A day without being asked for.
        for entry in cache.frames.values_mut() {
            entry.made = entry.made.wrapping_sub(86_400_000);
            entry.asked = entry.made;
        }
        frames.evict(&mut cache);
        assert!(cache.frames.is_empty() && cache.order.is_empty());
        assert_eq!(cache.bytes, 0);
    }
    // Made again when asked again.
    assert_eq!(frames.contents(&[3; 9000], 256, true).unwrap(), want);
}

#[test]
fn shared_frames_keep_the_newest_within_their_limit() {
    let first = SharedFrames::new(0)
        .contents(&[1; 9000], 256, true)
        .unwrap()
        .len();
    let frames = SharedFrames::new(first * 2);
    for n in 0..5u8 {
        frames.contents(&[n; 9000], 256, true).unwrap();
    }
    let cache = frames.frames.lock().unwrap();
    assert!((1..=2).contains(&cache.frames.len()));
    assert_eq!(cache.order.len(), cache.frames.len());
    assert_eq!(
        cache.bytes,
        cache
            .frames
            .values()
            .map(|f| f.frame.get().unwrap().as_ref().unwrap().len())
            .sum::<usize>()
    );
    assert!(cache.bytes <= first * 2);
}

#[test]
fn held_packets_go_together_and_in_order() {
    let (tx, rx) = channel();
    let sender = PlayerSender::new(tx, Arc::default());
    sender.send(vec![1]);
    assert_eq!(bodies(&rx), [vec![vec![1]]]);
    let holding = Holding::start();
    sender.send(vec![2]);
    sender.send(vec![3]);
    assert!(bodies(&rx).is_empty());
    drop(holding);
    // A packet sent after the tick still follows the held ones.
    sender.send(vec![4]);
    assert_eq!(bodies(&rx), [vec![vec![2], vec![3]], vec![vec![4]]]);
    let holding = Holding::start();
    sender.send(vec![5]);
    sender.disconnect(horizon_core::nbt::Tag::Byte(0));
    drop(holding);
    sender.flush();
    assert_eq!(bodies(&rx), [vec![vec![5]], vec![b"disconnect".to_vec()]]);
    assert_eq!(
        sender.pending.load(Ordering::Relaxed),
        5 + 10 * std::mem::size_of::<io_pool::Queued>()
    );
}

/// `handleUseItemOn` and `handleUseItem`: `ackBlockChangesUpTo(sequence)` throws on a negative
/// sequence before the handler does anything, and the server only logs it, so such a packet
/// does nothing and its sender stays. One with a sequence of 0 or more goes on to the hub.
#[test]
fn a_use_with_a_negative_sequence_is_dropped_before_the_hub() {
    use horizon_protocol::ids::play::serverbound::{USE_ITEM, USE_ITEM_ON};
    let config = crate::lan::NetConfig {
        announce: false,
        listen: false,
        ..crate::lan::NetConfig::loopback(0, "Sequence".into(), 8)
    };
    let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
    let mut c = test_play_conn(&lan, 1, 2, None);
    // The bodies after the packets' one-byte VarInt ids.
    let packets = |sequence: i32| {
        [
            (
                USE_ITEM,
                play::Serverbound::UseItem(play::UseItem {
                    hand: 0,
                    sequence,
                    yaw: 0.0,
                    pitch: 0.0,
                })
                .encode(),
            ),
            (
                USE_ITEM_ON,
                play::Serverbound::UseItemOn(play::UseItemOn {
                    hand: 0,
                    pos: [0, 64, 0],
                    face: 1,
                    cursor: [0.5, 1.0, 0.5],
                    inside: false,
                    world_border: false,
                    sequence,
                })
                .encode(),
            ),
        ]
    };
    let forwarded = |lan: &crate::lan::Lan| {
        let events = lan.poll();
        events
            .into_iter()
            .map(|receipt| receipt.into_parts().0)
            .filter(|e| matches!(e, crate::lan::NetEvent::Packet(..)))
            .count()
    };
    for sequence in [-1, i32::MIN] {
        for (id, packet) in packets(sequence) {
            assert!(matches!(c.packet(id, packet[1..].to_vec()), Verdict::Go));
        }
    }
    assert_eq!(forwarded(&lan), 0, "a negative sequence reached the hub");
    for sequence in [0, 7] {
        for (id, packet) in packets(sequence) {
            assert!(matches!(c.packet(id, packet[1..].to_vec()), Verdict::Go));
        }
    }
    assert_eq!(forwarded(&lan), 4);
}

/// A Horizon client's far terrain requests are answered on its connection's thread: they
/// never reach the hub, and past the limits they disconnect the player.
#[test]
fn far_terrain_requests_are_answered_on_the_connection_not_the_tick() {
    use horizon_protocol::ids::play::serverbound::CUSTOM_PAYLOAD;
    #[derive(Default)]
    struct Tap(Mutex<Vec<Vec<u8>>>);
    impl crate::lod_net::Wire for Tap {
        fn send(&self, data: Vec<u8>) {
            self.0.lock().unwrap().push(data);
        }
        fn backlog(&self) -> usize {
            0
        }
    }
    let config = crate::lan::NetConfig {
        announce: false,
        listen: false,
        ..crate::lan::NetConfig::loopback(0, "Far".into(), 8)
    };
    let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
    let service = crate::lod_net::Service::with_workers(64, Vec::new(), 1);
    let tap = Arc::new(Tap::default());
    let seat = service.front().seat(1, tap.clone());
    // A level with no far terrain, so that a request is refused on the spot.
    seat.settle([0.0; 3], "minecraft:overworld", None, None);
    let mut c = PlayConn {
        far: Some(seat),
        ..test_play_conn(&lan, 1, 2, None)
    };
    let lod = |data: Vec<u8>| {
        let packet = play::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: crate::lod_net::CHANNEL.into(),
            data,
        })
        .encode();
        // The body after the packet's one-byte VarInt id.
        assert_eq!(packet[0] as i32, CUSTOM_PAYLOAD);
        packet[1..].to_vec()
    };
    let ask = crate::lod_net::Request {
        id: 41,
        x: 0,
        z: 0,
        stride: 1,
        approximate: false,
    };
    assert!(matches!(
        c.packet(CUSTOM_PAYLOAD, lod(ask.encode())),
        Verdict::Go
    ));
    assert_eq!(*tap.0.lock().unwrap(), [crate::lod_net::refusal(41)]);
    assert_eq!(
        lan.poll()
            .into_iter()
            .map(|receipt| receipt.into_parts().0)
            .filter(|e| matches!(e, crate::lan::NetEvent::Packet(..)))
            .count(),
        0,
        "a far terrain request reached the hub"
    );
    // Requests it never sends, over and over: disconnected.
    let verdicts: Vec<bool> = (0..crate::lod_net::STRIKES)
        .map(|_| {
            matches!(
                c.packet(CUSTOM_PAYLOAD, lod(b"junk".to_vec())),
                Verdict::Kick(..)
            )
        })
        .collect();
    assert_eq!(verdicts.iter().filter(|kicked| **kicked).count(), 1);
    assert!(verdicts[crate::lod_net::STRIKES as usize - 1]);
}

/// A far terrain kick's hook reason keeps its text with no log
/// (`NetConfig::lan`'s default, `Hub::english`'s fallback) and with one
/// (the log's language), as the old `Hub::kick` path gave it.
#[test]
fn a_far_terrain_kick_keeps_its_reason_with_and_without_a_log() {
    let key = "multiplayer.disconnect.invalid_packet";
    // Without a log: the fallback renders the key itself, not "".
    let lan = crate::lan::Lan::start_with(
        Arc::new(SyncData::empty()),
        crate::lan::NetConfig {
            announce: false,
            listen: false,
            ..crate::lan::NetConfig::loopback(0, "Far".into(), 8)
        },
    )
    .unwrap();
    let (reason, text) = far_terrain_exceeded(&lan.shared, "Alex");
    assert_eq!(text, key);
    assert_eq!(
        horizon_protocol::text::plain(&reason, &Default::default()),
        key
    );
    // With a log: the log's language renders it, and the line is written.
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let into = lines.clone();
    let mut lang = horizon_protocol::text::Language::new();
    lang.insert(key.into(), "Invalid packet (test)".into());
    let lan = crate::lan::Lan::start_with(
        Arc::new(SyncData::empty()),
        crate::lan::NetConfig {
            announce: false,
            listen: false,
            log: Some(crate::lan::NetLog {
                write: Arc::new(move |_, _, line| into.lock().unwrap().push(line.to_owned())),
                lang: Arc::new(lang),
                log_ips: false,
            }),
            ..crate::lan::NetConfig::loopback(0, "Far".into(), 8)
        },
    )
    .unwrap();
    let (reason, text) = far_terrain_exceeded(&lan.shared, "Alex");
    assert_eq!(text, "Invalid packet (test)");
    assert_eq!(
        horizon_protocol::text::plain(&reason, &Default::default()),
        key
    );
    assert_eq!(
        *lines.lock().unwrap(),
        ["Alex broke the far terrain limits"]
    );
}

/// A client that answers no keep-alive is timed out 30 s after the last
/// one it answered was sent (or after joining).
#[test]
fn a_silent_client_times_out() {
    let ago = |s| Instant::now().checked_sub(Duration::from_secs(s)).unwrap();
    let watch = |start, answered| KeepAliveWatch {
        start,
        alive: Arc::new(AtomicI64::new(answered)),
    };
    assert!(!watch(ago(29), -1).timed_out());
    assert!(watch(ago(31), -1).timed_out());
    // Answered the keep-alive sent 15 s in: fine until 45 s.
    assert!(!watch(ago(44), 15_000).timed_out());
    assert!(watch(ago(46), 15_000).timed_out());
}

#[test]
fn a_rate_over_the_limit_kicks() {
    let t0 = Instant::now();
    let second = Duration::from_secs(1);
    // Off at 0 (and below).
    assert!(PacketRate::new(0, t0).is_none());
    assert!(PacketRate::new(-1, t0).is_none());
    let mut rate = PacketRate::new(10, t0).unwrap();
    // 15 packets inside the first second average 3.75 at the tick.
    for _ in 0..15 {
        assert_eq!(rate.received(t0), None);
    }
    assert_eq!(rate.received(t0 + second), None);
    // 50 a second averages 12.5: over a limit of 10 at the first tick.
    let mut rate = PacketRate::new(10, t0).unwrap();
    for _ in 0..50 {
        rate.received(t0);
    }
    assert_eq!(rate.received(t0 + second), Some(12.5));
}

#[test]
fn an_idle_gap_decays_without_a_loop() {
    let t0 = Instant::now();
    let mut rate = PacketRate {
        limit: 100.0,
        received: 0,
        average: 40.0,
        next: t0,
    };
    // Ten seconds later: one tick (0 packets: 40 * 0.75 = 30), then ten
    // more packetless decays — ~1.69 — with `next` past now.
    assert_eq!(rate.received(t0 + Duration::from_secs(10)), None);
    assert!(rate.average > 1.5 && rate.average < 2.0, "{}", rate.average);
    assert!(rate.next > t0 + Duration::from_secs(10));
}

/// `ServerCommonPacketListenerImpl.handleKeepAlive`: an answer to the
/// pending keep-alive with its id counts (and times the round trip); any
/// other answer, or one with nothing pending, disconnects the player with
/// `disconnect.timeout`, unless they are the singleplayer owner. A refused
/// answer must not count as "alive" either.
#[test]
fn a_keep_alive_that_is_not_the_pending_one_disconnects_all_but_the_owner() {
    use horizon_protocol::ids::play::serverbound::KEEP_ALIVE;
    let config = crate::lan::NetConfig {
        announce: false,
        listen: false,
        singleplayer_profile: Some(("Owner".to_owned(), 1)),
        ..crate::lan::NetConfig::loopback(0, "KeepAlive".into(), 8)
    };
    let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
    let conn = |uuid: u128, pending: Option<i64>| test_play_conn(&lan, 1, uuid, pending);
    let answer = |c: &mut PlayConn, id: i64| c.packet(KEEP_ALIVE, id.to_be_bytes().to_vec());
    // The pending one: accepted.
    let mut c = conn(2, Some(7));
    assert!(matches!(answer(&mut c, 7), Verdict::Go));
    assert!(c.sent_at.is_none());
    assert_eq!(c.watch.alive.load(Ordering::Relaxed), 7);
    // Another id while one is pending: kicked, and not counted as alive.
    let mut c = conn(2, Some(7));
    assert!(matches!(answer(&mut c, 8), Verdict::Kick(..)));
    assert_eq!(c.watch.alive.load(Ordering::Relaxed), -1);
    assert!(c.sent_at.is_some());
    // Nothing pending: kicked.
    let mut c = conn(2, None);
    assert!(matches!(answer(&mut c, 7), Verdict::Kick(..)));
    // The singleplayer owner is never disconnected for it, nor counted alive.
    let mut c = conn(1, Some(7));
    assert!(matches!(answer(&mut c, 8), Verdict::Go));
    assert_eq!(c.watch.alive.load(Ordering::Relaxed), -1);
    // keepConnectionAlive: a due keep-alive goes to another player, never to the owner.
    let mut c = conn(2, None);
    assert!(c.payload_tick(Instant::now()).is_some());
    assert!(c.sent_at.is_some());
    let mut c = conn(1, None);
    assert!(c.payload_tick(Instant::now()).is_none());
    assert!(c.sent_at.is_none());
}

/// `ServerCommonPacketListenerImpl.handleCookieResponse`: the server asks for no cookie, so a
/// response is always unexpected and disconnects with `DISCONNECT_UNEXPECTED_QUERY`, for the
/// singleplayer owner too (unlike a keep-alive).
#[test]
fn a_cookie_response_in_play_disconnects_the_player() {
    use horizon_protocol::ids::play::serverbound::{CLIENT_TICK_END, COOKIE_RESPONSE};
    let config = crate::lan::NetConfig {
        announce: false,
        listen: false,
        singleplayer_profile: Some(("Owner".to_owned(), 1)),
        ..crate::lan::NetConfig::loopback(0, "Cookie".into(), 8)
    };
    let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
    let conn = |uuid: u128| test_play_conn(&lan, 1, uuid, None);
    // The body after the packet's one-byte VarInt id.
    let response = play::Serverbound::CookieResponse(cfg::CookieResponse {
        key: "minecraft:test".into(),
        payload: None,
    })
    .encode();
    let expected = play::Clientbound::Disconnect(cfg::Disconnect {
        reason: translatable("multiplayer.disconnect.unexpected_query_response", &[]),
    })
    .encode();
    for uuid in [2, 1] {
        match conn(uuid).packet(COOKIE_RESPONSE, response[1..].to_vec()) {
            Verdict::Kick(text, body) => {
                assert_eq!(text, "Unexpected custom data from client");
                assert_eq!(body, expected);
            }
            _ => panic!("the cookie response of player {uuid} did not disconnect them"),
        }
    }
    // A packet the player may send still goes through.
    assert!(matches!(
        conn(2).packet(CLIENT_TICK_END, Vec::new()),
        Verdict::Go
    ));
}
