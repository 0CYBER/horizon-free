use horizon_protocol::payload_negotiation::{CHANNEL, Control, Manifest};

#[test]
fn a_lan_join_takes_only_an_ip_and_a_port() {
    use super::lan_target;
    assert_eq!(
        lan_target("192.168.1.10:25565"),
        Some(("192.168.1.10".to_owned(), 25565))
    );
    assert_eq!(
        lan_target("[fe80::1]:25566"),
        Some(("fe80::1".to_owned(), 25566))
    );
    for refused in [
        "192.168.1.10:",
        "10.0.0.2:x",
        "10.0.0.2:0",
        "10.0.0.2:80:evil.example",
        "10.0.0.2:evil.example:80",
        "evil.example:25565",
        "localhost:25565",
        "",
    ] {
        assert_eq!(lan_target(refused), None, "{refused}");
    }
}

/// The login connection and its intention, already read. Older-server detection pings on a
/// second connection, which may arrive first: it is dropped, leaving the release unknown.
fn accept_login(
    listener: &std::net::TcpListener,
    timeout: Duration,
) -> (Connection, handshake::Intention) {
    loop {
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(timeout)).unwrap();
        let mut server = Connection::from_stream(stream).unwrap();
        let (id, body) = server.recv().unwrap();
        let handshake::Serverbound::Intention(packet) =
            handshake::Serverbound::decode(id, &body).unwrap()
        else {
            panic!("expected a handshake")
        };
        if packet.intent == handshake::LOGIN {
            return (server, packet);
        }
    }
}

/// The server was updated since the server list pinged it, and answers no ping now.
#[test]
fn a_stale_remembered_release_costs_one_retry_as_the_current_one() {
    let (root, data) = empty_item_data("stale-release");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    server_version::remember(
        &address,
        &serde_json::json!({"version": {"protocol": 777, "name": "26.3"}}),
        true,
    );
    let session = Session::connect(
        &address,
        "Probe",
        None,
        cfg::ClientInformation::new(8),
        Arc::new(Language::new()),
        data,
    );
    // Every login is refused, and its protocol noted.
    let (send, protocols) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        loop {
            let (mut server, intention) = accept_login(&listener, Duration::from_secs(60));
            server
                .send(
                    &login::Clientbound::Disconnect(login::Disconnect {
                        reason_json: r#"{"translate":"multiplayer.disconnect.incompatible"}"#
                            .into(),
                    })
                    .encode(),
                )
                .unwrap();
            send.send(intention.protocol).unwrap();
        }
    });
    let next = || protocols.recv_timeout(Duration::from_secs(20)).ok();
    assert_eq!((next(), next()), (Some(777), Some(PROTOCOL_VERSION)));
    drop(session);
    let _ = std::fs::remove_dir_all(root);
}

fn send_probe_login_finished(server: &mut Connection) {
    server
        .send(
            &login::Clientbound::LoginFinished(login::LoginFinished {
                profile: login::GameProfile {
                    uuid: 1,
                    name: "Probe".into(),
                    properties: vec![],
                },
                session: 1,
                options: 0,
            })
            .encode(),
        )
        .unwrap();
}

/// Reads a login's profile from `server` and finishes the login, without a session check.
fn finish_login(server: &mut Connection) {
    server.recv().unwrap(); // login profile
    send_probe_login_finished(server);
    let (id, body) = server.recv().unwrap();
    assert!(matches!(
        login::Serverbound::decode(id, &body).unwrap(),
        login::Serverbound::LoginAcknowledged(_)
    ));
}

fn probe_account() -> Arc<AuthSession> {
    let json =
        r#"{"name":"Probe","uuid":"00000000000000000000000000000001","access_token":"none"}"#;
    Arc::new(AuthSession::parse(json).unwrap())
}

#[test]
fn client_connect_pre_prevents_an_authenticated_login_while_loading() {
    struct Stop;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Stop {
        fn client_connect_pre(
            &self,
            _: &dyn mod_api::ClientHost,
            _: &mut mod_api::ClientConnectPreEvent<'_>,
        ) -> mod_api::Flow {
            mod_api::Flow::Cancel
        }
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let account = probe_account();
    let mods = vec![mod_api::ModEntry::new("stop", Box::new(Stop))];
    mod_platform::testing::with_mods(mods.into(), || {
        early_login::start(&address, account.clone(), Language::new);
        assert!(early_login::take(&address, Some(&account)).is_none());
    });
}

/// `--server`: the login made while the game loads is the one the connection plays on.
#[test]
fn a_connection_goes_on_with_the_login_made_while_loading() {
    let (root, data) = empty_item_data("early-login");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    early_login::start(&address, probe_account(), Language::new);
    let (mut server, _) = accept_login(&listener, Duration::from_secs(60));
    finish_login(&mut server);
    // Only now is the game loaded. Its first configuration packet comes on the same socket.
    let session = Session::connect(
        &address,
        "Probe",
        Some(probe_account()),
        cfg::ClientInformation::new(8),
        Arc::new(Language::new()),
        data,
    );
    let (id, body) = server.recv().unwrap();
    assert!(matches!(
        cfg::Serverbound::decode(id, &body).unwrap(),
        cfg::Serverbound::CustomPayload(p) if p.channel == "minecraft:brand"
    ));
    assert_eq!(session.reached(), Reached::LoggedIn);
    drop(session);
    let _ = std::fs::remove_dir_all(root);
}

/// Loading outlasted what a server waits for an answer: the held login is closed, and the
/// connection makes its own.
#[test]
fn a_login_held_too_long_is_closed_and_made_again() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let early = early_login::start_held(&address, probe_account(), Duration::from_millis(1));
    let (mut server, _) = accept_login(&listener, Duration::from_secs(60));
    finish_login(&mut server);
    assert!(server.recv().is_err(), "the held connection stays open");
    let (send, _events) = event_channel();
    let reached = AtomicU8::new(Reached::Connecting as u8);
    let outcome = early.wait(&send, &Mutex::new(None), &reached, &AtomicBool::new(false));
    assert!(outcome.is_none());
    assert_eq!(
        Reached::from_u8(reached.load(Ordering::Acquire)),
        Reached::Connecting
    );
}

#[test]
fn connection_id_shorthand_is_replayed_in_the_intention_host() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let probe = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut c = Connection::from_stream(stream).unwrap();
        let (id, payload) = c.recv().unwrap();
        handshake::Serverbound::decode(id, &payload).unwrap()
    });
    let _ = super::ping(&format!("panel@127.0.0.1:{port}"), Duration::from_secs(2));
    let handshake::Serverbound::Intention(intention) = probe.join().unwrap() else {
        panic!("expected an intention handshake");
    };
    assert_eq!(intention.host, "127.0.0.1?_id=panel");
    assert_eq!(intention.port, port);
    assert_eq!(intention.intent, handshake::STATUS);
}

#[test]
fn a_refused_address_stays_out_of_the_logged_reason() {
    // The text is in the player's language and holds what they typed; the key says which
    // refusal it is.
    let shown = "Ungültige Serveradresse: my-smp.example.com:99999";
    let key = Some("horizon.multiplayer.invalid_address");
    assert_eq!(
        logged_reason(shown, key),
        "Invalid server address: <server>"
    );
    assert_eq!(logged_reason("Timed out", None), "Timed out");
}

#[test]
fn older_servers_are_on_unless_the_variable_is_zero() {
    use std::ffi::OsStr;
    assert!(super::older_servers_setting(None));
    assert!(super::older_servers_setting(Some(OsStr::new("1"))));
    assert!(!super::older_servers_setting(Some(OsStr::new("0"))));
}

#[test]
fn a_restarting_older_server_is_known_by_its_release_name() {
    use horizon_protocol::adapter::ServerVersion;
    let ping = super::pinged_version;
    // horizon-server's proxy while its 26.3 game restarts, asked by this client.
    assert_eq!(
        ping(PROTOCOL_VERSION, Some("26.3")),
        Some(ServerVersion::V26_3)
    );
    assert_eq!(ping(777, Some("26.3")), Some(ServerVersion::V26_3));
    for name in [Some("26.4.1"), None] {
        assert_eq!(ping(PROTOCOL_VERSION, name), Some(ServerVersion::Current));
    }
    assert_eq!(ping(99999, Some("26.3")), None);
}

/// A proxy that echoes the client's protocol still names the releases it takes.
#[test]
fn a_proxy_naming_a_release_range_is_joined_as_its_newest_release() {
    use horizon_protocol::adapter::ServerVersion;
    let ping = |name| super::pinged_version(PROTOCOL_VERSION, Some(name));
    for (name, version) in [
        ("Velocity-CTD 1.21-26.3", ServerVersion::V26_3),
        ("Velocity 1.7.2-26.3", ServerVersion::V26_3),
        ("1.21 - 26.2", ServerVersion::V26_2),
        ("1.8-1.21.11", ServerVersion::V1_21_11),
        // Takes this release, or names none that Horizon knows.
        ("Velocity 1.7.2-26.4.1", ServerVersion::Current),
        ("Velocity 1.7.2-99.9", ServerVersion::Current),
        ("Paper-26.3", ServerVersion::Current),
        ("Velocity 1.21-", ServerVersion::Current),
        ("-26.3", ServerVersion::Current),
    ] {
        assert_eq!(ping(name), Some(version), "{name}");
    }
    // A server that states an older protocol is believed over its name.
    assert_eq!(
        super::pinged_version(776, Some("Velocity 1.7.2-26.3")),
        Some(ServerVersion::V26_2)
    );
}

#[test]
fn pinned_server_protocol_is_used_only_when_known() {
    use horizon_protocol::adapter::ServerVersion;
    assert!(matches!(
        super::pinned_older_server(Some("776")),
        Some(Some(ServerVersion::V26_2))
    ));
    assert!(matches!(
        super::pinned_older_server(Some(" 776 ")),
        Some(Some(ServerVersion::V26_2))
    ));
    assert!(super::pinned_older_server(None).is_none());
    assert!(super::pinned_older_server(Some("abc")).is_none());
    assert!(super::pinned_older_server(Some("99999")).is_none());
}

#[test]
fn legacy_player_position_fallback_decodes_34_byte_payload_and_rejects_short() {
    let mut w = horizon_protocol::buf::Writer::new();
    w.f64(10.5);
    w.f64(64.0);
    w.f64(-22.25);
    w.f32(90.0);
    w.f32(-15.0);
    w.u8(0b0000_0101); // relative X and Z
    w.varint(42);
    assert_eq!(w.data.len(), 34);

    let pos = super::decode_legacy_player_position(&w.data).expect("34B 1.21.1 payload");
    assert_eq!(pos.position, [10.5, 64.0, -22.25]);
    assert_eq!(pos.delta, [0.0; 3]);
    assert_eq!(pos.yaw, 90.0);
    assert_eq!(pos.pitch, -15.0);
    assert_eq!(pos.teleport, 42);
    assert_eq!(pos.relatives, 0b0000_0101 | ((0b0000_0101 & 7) << 5));

    assert!(super::decode_legacy_player_position(&[0u8; 10]).is_none());
    let mut extra = w.data.clone();
    extra.push(0);
    assert!(super::decode_legacy_player_position(&extra).is_none());

    // Coordinates whose IEEE-754 bytes start with >=0x80 (e.g. negative x) fail 26.3's
    // leading VarInt decode with "VarInt too big", not "needed "; legacy fallback must
    // still decode them when the negotiated server version is not Current.
    let mut neg = horizon_protocol::buf::Writer::new();
    neg.f64(-125_356.538_201_987_74);
    neg.f64(64.0);
    neg.f64(0.0);
    neg.f32(0.0);
    neg.f32(0.0);
    neg.u8(0);
    neg.varint(1);
    assert_eq!(neg.data.len(), 34);
    assert!(
        play::Clientbound::decode_with_payload_codecs(
            horizon_protocol::ids::play::clientbound::PLAYER_POSITION,
            &neg.data,
            &Default::default(),
        )
        .is_err()
    );
    let neg_pos = super::decode_legacy_player_position(&neg.data).expect("negative x legacy 34B");
    assert_eq!(neg_pos.position[0], -125_356.538_201_987_74);
}

use super::*;
use horizon_world::native_load_context::DataLoadOrigin;

#[test]
fn session_join_retries_only_temporary_failures() {
    let lang: Language = [(
        "disconnect.loginFailedInfo".to_owned(),
        "Failed to log in: %s".to_owned(),
    )]
    .into_iter()
    .collect();
    for (status, body, message, retry) in [
        (429, "", "Status: 429", true),
        (403, "", "Status: 403", false),
        (
            403,
            r#"{"errorMessage":"Request refused"}"#,
            "Request refused",
            false,
        ),
    ] {
        let error = crate::auth::JoinError::from_response(status, body);
        let reason = Reason::login_failure(error, &lang);
        assert_eq!(reason.text, format!("Failed to log in: {message}"));
        assert_eq!(
            crate::reconnect::allowed(&reason.text, reason.key.as_deref(), false),
            retry,
            "{status} {body}",
        );
    }
    let unavailable = Reason::login_failure(crate::auth::JoinError::Unavailable, &lang);
    assert!(crate::reconnect::allowed(
        &unavailable.text,
        unavailable.key.as_deref(),
        false,
    ));
}

#[test]
fn rate_limit_waits_follow_the_header_then_give_up() {
    let secs = |s: u64| Some(Duration::from_secs(s));
    // The header's ask stands, clamped at both ends.
    assert_eq!(next_rate_limit_wait(secs(30), 0), secs(30));
    assert_eq!(
        next_rate_limit_wait(secs(30), RATE_LIMIT_MAX_WAITS - 1),
        secs(30)
    );
    assert_eq!(
        next_rate_limit_wait(secs(0), 0),
        Some(RATE_LIMIT_MIN_WAIT),
        "a zero ask still waits a moment instead of spinning"
    );
    assert_eq!(
        next_rate_limit_wait(secs(9999), 0),
        Some(crate::auth::MAX_RETRY_AFTER)
    );
    // No readable header: the bounded back-off.
    assert_eq!(next_rate_limit_wait(None, 0), secs(5));
    assert_eq!(next_rate_limit_wait(None, 1), secs(10));
    assert_eq!(next_rate_limit_wait(None, 2), secs(20));
    // The waits used up: the 429 disconnect stands.
    assert_eq!(next_rate_limit_wait(secs(30), RATE_LIMIT_MAX_WAITS), None);
    assert_eq!(next_rate_limit_wait(None, RATE_LIMIT_MAX_WAITS), None);
    assert_eq!(next_rate_limit_wait(None, 99), None);
}

#[test]
fn a_rate_limit_wait_ends_at_once_when_cancelled() {
    let cancelled = AtomicBool::new(false);
    let mut slept = Duration::ZERO;
    let mut calls = 0;
    let mut progress = Vec::new();
    let result = wait_cancellable(
        Duration::from_secs(30),
        &cancelled,
        |chunk| {
            slept += chunk;
            calls += 1;
            if calls == 3 {
                cancelled.store(true, Ordering::Relaxed);
            }
        },
        |remaining| progress.push(remaining),
    );
    assert_eq!(result, Err(()));
    assert_eq!(
        slept,
        Duration::from_millis(300),
        "three polls, not the wait"
    );
    assert_eq!(progress.first(), Some(&Duration::from_secs(30)));
    assert!(
        progress.windows(2).all(|w| w[0] > w[1]),
        "the countdown decreases: {progress:?}"
    );
}

#[test]
fn a_rate_limit_wait_runs_to_the_end_without_a_cancel() {
    let cancelled = AtomicBool::new(false);
    let delay = Duration::from_millis(350);
    let mut slept = Duration::ZERO;
    let mut progress = Vec::new();
    let result = wait_cancellable(
        delay,
        &cancelled,
        |chunk| slept += chunk,
        |remaining| progress.push(remaining),
    );
    assert_eq!(result, Ok(()));
    assert_eq!(slept, delay);
    assert_eq!(
        progress,
        [
            Duration::from_millis(350),
            Duration::from_millis(250),
            Duration::from_millis(150),
            Duration::from_millis(50),
        ]
    );
}

#[test]
fn a_cancelled_rate_limit_wait_never_sleeps_and_reports_aborted() {
    let lang: Language = [(
        "connect.aborted".to_owned(),
        "Connection aborted".to_owned(),
    )]
    .into_iter()
    .collect();
    let (send, _events) = event_channel();
    let cancelled = AtomicBool::new(true);
    // wait_out_rate_limit sleeps for real, so a pre-set cancel must
    // return before any sleep (and before any status) instead.
    let reason =
        wait_out_rate_limit(&lang, &send, Duration::from_secs(30), &cancelled).unwrap_err();
    assert_eq!(reason.key.as_deref(), Some("connect.aborted"));
    assert_eq!(reason.text, "Connection aborted");
    let mut slept = false;
    assert_eq!(
        wait_cancellable(
            Duration::from_secs(30),
            &cancelled,
            |_| slept = true,
            |_| {}
        ),
        Err(())
    );
    assert!(!slept, "a cancel already standing sleeps nothing");
}

fn empty_item_data(name: &str) -> (PathBuf, Arc<ItemData>) {
    let root = std::env::temp_dir().join(format!("horizon-net-data-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let data = crate::test_resources::item_data(&root, DataLoadOrigin::ClientPreload).unwrap();
    (root, data)
}

/// A Horizon-branded server's configuration: the brand, then `negotiation` on
/// `horizon:payloads`, then FinishConfiguration. Returns the client's result, its
/// transport (with the engine's declarations) and the pieces to receive play payloads.
fn configure_with_horizon_server(
    name: &str,
    negotiation: &[Vec<u8>],
) -> (
    Result<Dynamic, Reason>,
    crate::raw_payloads::Endpoint,
    ingress::Producer<Event>,
) {
    let payloads =
        crate::raw_payloads::Transport::capture(crate::raw_payloads::Side::Client).unwrap();
    configure_on(name, &payloads, true, negotiation)
}

/// One configuration pass of `payloads`' connection: `initial` for the first, else a
/// reconfiguration from play.
fn configure_on(
    name: &str,
    payloads: &Arc<crate::raw_payloads::Transport>,
    initial: bool,
    negotiation: &[Vec<u8>],
) -> (
    Result<Dynamic, Reason>,
    crate::raw_payloads::Endpoint,
    ingress::Producer<Event>,
) {
    configure_announced(name, payloads, initial, None, negotiation, &[])
}

/// [`configure_on`] with a server that names its `build` before negotiating, as one
/// does since crate::build_mismatch, and sends `registries`.
fn configure_announced(
    name: &str,
    payloads: &Arc<crate::raw_payloads::Transport>,
    initial: bool,
    build: Option<&str>,
    negotiation: &[Vec<u8>],
    registries: &[cfg::RegistryData],
) -> (
    Result<Dynamic, Reason>,
    crate::raw_payloads::Endpoint,
    ingress::Producer<Event>,
) {
    let (root, data) = empty_item_data(name);
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    let (mut reader, writer) = Connection::local(client).split();
    reader
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
    let configuring = Arc::new(AtomicBool::new(true));
    let payloads = payloads.clone();
    let (send, _events) = event_channel();
    let thread = std::thread::spawn({
        let (writer, configuring, payloads, send) = (
            writer.clone(),
            configuring.clone(),
            payloads.clone(),
            send.clone(),
        );
        move || {
            configure(
                &mut reader,
                &writer,
                &configuring,
                &Language::new(),
                &send,
                &Cookies::default(),
                &data,
                &payloads,
                initial,
            )
        }
    });
    let mut server = Connection::local(server);
    let mut brand = horizon_protocol::buf::Writer::new();
    brand.string("horizon");
    let custom = |channel: &str, data: Vec<u8>| {
        cfg::Clientbound::CustomPayload(cfg::CustomPayload {
            channel: channel.into(),
            data,
        })
        .encode()
    };
    server.send(&custom("minecraft:brand", brand.data)).unwrap();
    if let Some(build) = build {
        server
            .send(&custom(
                crate::build_mismatch::CHANNEL,
                crate::build_mismatch::encode(build),
            ))
            .unwrap();
    }
    // The client may already have refused and hung up: later sends can fail.
    for control in negotiation {
        let _ = server.send(&custom(
            horizon_protocol::payload_negotiation::CHANNEL,
            control.clone(),
        ));
    }
    for registry in registries {
        let _ = server.send(&cfg::Clientbound::RegistryData(registry.clone()).encode());
    }
    let _ = server.send(&cfg::Clientbound::FinishConfiguration(Empty).encode());
    let result = thread.join().unwrap();
    std::fs::remove_dir_all(root).unwrap();
    let endpoint =
        crate::raw_payloads::Endpoint::client(writer, configuring, payloads, send.clone());
    (result, endpoint, send)
}

fn attachment_sync() -> cfg::CustomPayload {
    cfg::CustomPayload {
        channel: horizon_protocol::attachment_sync::CHANNEL.into(),
        data: vec![0],
    }
}

/// #17892: a Horizon server from before the negotiation never sends on horizon:payloads.
#[test]
fn a_horizon_server_that_never_negotiates_is_joined_with_nothing_negotiated() {
    // Finishing configuration reinstalls the process-global synced looks
    // (on the configure thread): keep it out of the looks tests' assertions.
    let _looks = crate::mobs::pack_variants::looks_test_guard();
    let (result, endpoint, send) = configure_with_horizon_server("raw-protocol-silent", &[]);
    if let Err(error) = result {
        panic!("older Horizon server refused: {}", error.text);
    }
    let epoch = endpoint.transport().epoch().unwrap();
    assert!(epoch.peer.silent());
    // Attachment sync is clientbound: this client must not receive it.
    assert!(!epoch.peer.engine_receives(
        horizon_protocol::payload_negotiation::Phase::Play,
        horizon_protocol::attachment_sync::CHANNEL
    ));
    // Such a server still sends attachment sync to Horizon-branded clients: skipped.
    for _ in 0..2 {
        assert!(matches!(
            receive_application(
                &endpoint,
                horizon_protocol::payload_negotiation::Phase::Play,
                attachment_sync(),
                &send,
                None,
            ),
            Ok(None)
        ));
    }
}

/// The fallback is for the first configuration only: a negotiated connection whose
/// server sends the brand again on reconfiguration and then nothing is refused.
#[test]
fn a_negotiated_connection_that_reconfigures_silently_is_refused() {
    // The first configuration completes and reinstalls the process-global
    // synced looks: keep it out of the looks tests' assertions.
    let _looks = crate::mobs::pack_variants::looks_test_guard();
    let payloads =
        crate::raw_payloads::Transport::capture(crate::raw_payloads::Side::Client).unwrap();
    let (result, ..) = configure_on(
        "raw-protocol-reconfigure-first",
        &payloads,
        true,
        &[Control::Offer(Manifest::default()).encode().unwrap()],
    );
    if let Err(error) = result {
        panic!("current Horizon server refused: {}", error.text);
    }
    let (result, ..) = configure_on("raw-protocol-reconfigure-silent", &payloads, false, &[]);
    assert!(result.err().unwrap().text.contains("missing response"));
}

/// #27794: a limbo behind a proxy sends whole numbers in the smallest tag that holds them,
/// which vanilla reads as numbers; then the lobby configures the connection again, with
/// vanilla's own tags. Each configuration is read as its own server sent it.
#[test]
fn two_configurations_in_a_row_read_numbers_of_any_tag() {
    use crate::lan::data::world::Definitions;
    let _looks = crate::mobs::pack_variants::looks_test_guard();
    let double = |v: f64| Tag::Double(v.to_bits());
    let one = |registry: &str, id: &str, data: Tag| cfg::RegistryData {
        registry: format!("minecraft:{registry}"),
        entries: vec![cfg::RegistryEntry {
            id: id.into(),
            data: Some(data),
        }],
    };
    // The last keyframe's ticks, and the tags for a small, a middling and a zero number.
    let server = |timeline: &str, small: Tag, middling: Tag, zero: Tag| {
        let key = |ticks: &Tag, value: f64| {
            Tag::compound([("ticks", ticks.clone()), ("value", double(value))])
        };
        let track = Tag::compound([(
            "keyframes",
            Tag::List(vec![key(&zero, 0.25), key(&small, 0.5)]),
        )]);
        // Attributes that hold a number and a boolean, both sent as 0 and 1.
        let either = Tag::compound([(
            "keyframes",
            Tag::List(vec![Tag::compound([
                ("ticks", zero.clone()),
                ("value", zero.clone()),
            ])]),
        )]);
        vec![
            one(
                "world_clock",
                "minecraft:overworld",
                Tag::Compound(Default::default()),
            ),
            one(
                "timeline",
                timeline,
                Tag::compound([
                    ("clock", Tag::String("minecraft:overworld".into())),
                    ("period_ticks", middling.clone()),
                    (
                        "time_markers",
                        Tag::compound([("minecraft:wake_up_from_sleep", zero.clone())]),
                    ),
                    (
                        "tracks",
                        Tag::compound([
                            ("minecraft:visual/star_brightness", track),
                            ("minecraft:gameplay/sky_light_level", either.clone()),
                            ("minecraft:gameplay/creaking_active", either),
                        ]),
                    ),
                ]),
            ),
            one(
                "dimension_type",
                "minecraft:overworld",
                Tag::compound([
                    ("min_y", zero.clone()),
                    ("height", middling.clone()),
                    ("logical_height", middling),
                    ("ambient_light", zero.clone()),
                    ("monster_spawn_block_light_limit", zero),
                    ("has_skylight", Tag::Byte(0)),
                    ("has_ceiling", Tag::Byte(1)),
                ]),
            ),
        ]
    };
    let payloads =
        crate::raw_payloads::Transport::capture(crate::raw_payloads::Side::Client).unwrap();
    let offer = [Control::Offer(Manifest::default()).encode().unwrap()];
    for (initial, timeline, small, sent) in [
        (
            true,
            "limbo:day",
            92,
            server("limbo:day", Tag::Byte(92), Tag::Short(256), Tag::Byte(0)),
        ),
        (
            false,
            "minecraft:day",
            93,
            server("minecraft:day", Tag::Int(93), Tag::Int(256), Tag::Int(0)),
        ),
    ] {
        let (result, ..) = configure_announced(
            "two-configurations",
            &payloads,
            initial,
            None,
            &offer,
            &sent,
        );
        let registries = result.unwrap_or_else(|error| panic!("{timeline}: {}", error.text));
        let definitions = Definitions::received(&registries).unwrap();
        assert_eq!(
            definitions.timelines.keys().collect::<Vec<_>>(),
            [timeline],
            "only this configuration's entries"
        );
        let day = &definitions.timelines[timeline];
        assert_eq!(day.tracks.len(), 3);
        let stars = |t: &&horizon_world::environment_timeline::Track| {
            t.attribute.id == "visual/star_brightness"
        };
        let track = day.tracks.iter().find(stars).unwrap();
        let ticks: Vec<i32> = track.keyframe_ticks().collect();
        assert_eq!(ticks, [0, small]);
        let dimension = registries.dimension(0);
        assert_eq!((dimension.min_y, dimension.height), (0, 256));
        assert!(!dimension.has_skylight && dimension.has_ceiling);
        let (_, json) = registries.dimension_json(0).unwrap();
        assert_eq!(json["monster_spawn_block_light_limit"], 0);
        assert_eq!(json["has_skylight"], false);
    }
}

/// A Horizon server of another build that can't negotiate: the refusal names both builds, and
/// one that never named its build is older. Never retried.
#[test]
fn a_failed_negotiation_names_both_builds() {
    use horizon_protocol::payload_negotiation::RAW_PROTOCOL;
    let this = crate::build_mismatch::this_build();
    for (server, shown) in [
        (
            Some("Nightly 2000-01-01 · 0000000"),
            "Horizon Nightly 2000-01-01 · 0000000",
        ),
        (None, "an older Horizon build"),
    ] {
        let payloads =
            crate::raw_payloads::Transport::capture(crate::raw_payloads::Side::Client).unwrap();
        let (result, ..) = configure_announced(
            "build-mismatch",
            &payloads,
            true,
            server,
            &[vec![0, RAW_PROTOCOL + 1]],
            &[],
        );
        let error = result.err().unwrap();
        assert!(
            error.text.starts_with(&format!(
                "This server runs {shown}; your game is Horizon {this}."
            )),
            "{}",
            error.text
        );
        if server.is_none() {
            assert!(
                error
                    .text
                    .contains("The server needs updating to match your game.")
            );
        }
        assert!(error.text.contains("protocol version"));
        assert!(!crate::reconnect::allowed(
            &error.text,
            error.key.as_deref(),
            false
        ));
    }
}

/// #27627: a server without a mod's payload says nothing about its build.
#[test]
fn a_server_without_a_mod_is_refused_by_naming_the_mod() {
    use horizon_protocol::payload_negotiation::{Flow, RegistrationPhase};
    let mut builder = Manifest::builder();
    builder
        .register(
            RegistrationPhase::Play,
            "smart_inventory:action",
            Flow::ToServer,
            "1",
            false,
        )
        .unwrap();
    let local = crate::raw_payloads::Local::for_manifest(builder.finish().unwrap());
    let payloads = crate::raw_payloads::Transport::new(local, crate::raw_payloads::Side::Client);
    let (result, ..) = configure_announced("missing-mod", &payloads, true, None, &[], &[]);
    let error = result.err().unwrap();
    assert_eq!(
        error.text.lines().next(),
        Some(
            "This server doesn't have the mod smart_inventory, and the mod only works if the server has it too. Turn the mod off to join."
        )
    );
    assert!(
        error
            .text
            .contains("incompatible payload smart_inventory:action")
    );
    assert!(!crate::reconnect::allowed(
        &error.text,
        error.key.as_deref(),
        false
    ));
}

#[test]
fn a_horizon_server_that_answers_keeps_every_check() {
    // The answering server completes configuration and reinstalls the
    // process-global synced looks: keep it out of the looks tests.
    let _looks = crate::mobs::pack_variants::looks_test_guard();
    use horizon_protocol::payload_negotiation::RAW_PROTOCOL;
    let (result, ..) =
        configure_with_horizon_server("raw-protocol-wrong-version", &[vec![0, RAW_PROTOCOL + 1]]);
    assert!(result.err().unwrap().text.contains("protocol version"));
    // A Query without its Offer is an answer that never finished.
    let (result, ..) = configure_with_horizon_server(
        "raw-protocol-query-only",
        &[Control::Query.encode().unwrap()],
    );
    assert!(result.err().unwrap().text.contains("missing response"));
    // A server that offered without attachment sync and sends it anyway is refused.
    let (result, endpoint, send) = configure_with_horizon_server(
        "raw-protocol-answered",
        &[Control::Offer(Manifest::default()).encode().unwrap()],
    );
    if let Err(error) = result {
        panic!("current Horizon server refused: {}", error.text);
    }
    assert!(!endpoint.transport().epoch().unwrap().peer.silent());
    let Err(error) = receive_application(
        &endpoint,
        horizon_protocol::payload_negotiation::Phase::Play,
        attachment_sync(),
        &send,
        None,
    ) else {
        panic!("unnegotiated payload admitted from a server that answered");
    };
    assert!(error.text.contains("UnsupportedPeer"));
}

include!("tests/configure.rs");

#[test]
#[ignore = "daily"]
fn direct_login_preserves_hostname_and_negotiates_brand() {
    let (root, data) = empty_item_data("brand");
    for (server_brand, expects_offer) in [
        (b"\x07vanilla".as_slice(), false),
        (b"\x12vanilla (Velocity)", false),
        (b"\x07horizon", true),
        (b"\x12horizon (Velocity)", true),
        (b"\x05Paper", false),
        (b"\xff", false),
    ] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let session = Session::connect(
            &format!("localhost:{port}"),
            "Probe",
            None,
            cfg::ClientInformation::new(8),
            Arc::new(Language::new()),
            Arc::clone(&data),
        );
        let (mut server, packet) = accept_login(&listener, Duration::from_secs(5));
        assert_eq!((packet.host.as_str(), packet.port), ("localhost", port));
        finish_login(&mut server);
        // handleLoginFinished: the brand, then vanilla's mod list, then the information.
        let (id, body) = server.recv().unwrap();
        assert_eq!(
            cfg::Serverbound::decode(id, &body).unwrap(),
            cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "minecraft:brand".into(),
                data: b"\x07vanilla".to_vec(),
            })
        );
        let (id, body) = server.recv().unwrap();
        assert_eq!(
            cfg::Serverbound::decode(id, &body).unwrap(),
            cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: horizon_protocol::mod_list::VANILLA_CHANNEL.into(),
                data: vec![0],
            })
        );
        let (id, body) = server.recv().unwrap();
        assert!(matches!(
            cfg::Serverbound::decode(id, &body).unwrap(),
            cfg::Serverbound::ClientInformation(_)
        ));
        server
            .send(
                &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                    channel: "minecraft:brand".into(),
                    data: server_brand.to_vec(),
                })
                .encode(),
            )
            .unwrap();
        if server_brand == b"\xff" {
            // A registered brand uses its own string codec: malformed
            // bytes fail the session rather than continuing negotiation.
            assert!(server.recv().unwrap_err().is_end_of_stream());
            drop(server);
            drop(session);
            continue;
        }
        if expects_offer {
            server
                .send(
                    &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                        channel: CHANNEL.into(),
                        data: Control::Query.encode().unwrap(),
                    })
                    .encode(),
                )
                .unwrap();
        }
        server
            .send(
                &cfg::Clientbound::SelectKnownPacks(cfg::SelectKnownPacks { packs: vec![] })
                    .encode(),
            )
            .unwrap();
        if expects_offer {
            let (id, body) = server.recv().unwrap();
            assert_eq!(
                cfg::Serverbound::decode(id, &body).unwrap(),
                cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                    channel: crate::build_mismatch::CHANNEL.into(),
                    data: crate::build_mismatch::encode(&crate::build_mismatch::this_build()),
                })
            );
            let (id, body) = server.recv().unwrap();
            assert_eq!(
                cfg::Serverbound::decode(id, &body).unwrap(),
                cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                    channel: CHANNEL.into(),
                    data: Control::Query.encode().unwrap(),
                })
            );
            server
                .send(
                    &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                        channel: CHANNEL.into(),
                        data: Control::Offer(Manifest::default()).encode().unwrap(),
                    })
                    .encode(),
                )
                .unwrap();
            let (id, body) = server.recv().unwrap();
            assert_eq!(
                cfg::Serverbound::decode(id, &body).unwrap(),
                cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                    channel: "minecraft:brand".into(),
                    data: b"\x07horizon".to_vec(),
                })
            );
        }
        // Wait for the pack reply without pinning unrelated extension payloads.
        // The negotiated brand must not be announced a second time.
        let mut saw_protocol_offer = false;
        loop {
            let (id, body) = server.recv().unwrap();
            match cfg::Serverbound::decode(id, &body).unwrap() {
                cfg::Serverbound::SelectKnownPacks(_) => break,
                cfg::Serverbound::CustomPayload(p) => {
                    assert_ne!(p.channel, "minecraft:brand");
                    if p.channel == horizon_protocol::payload_negotiation::CHANNEL {
                        // A client with no mods offers the engine's declarations.
                        let local =
                            crate::raw_payloads::Local::capture(crate::raw_payloads::Side::Client)
                                .unwrap();
                        assert!(!local.has_mod_declarations());
                        assert_eq!(
                            Control::decode(&p.data).unwrap(),
                            Control::Offer(local.manifest.clone())
                        );
                        assert!(!saw_protocol_offer, "duplicate protocol offer");
                        saw_protocol_offer = true;
                    }
                }
                packet => panic!("unexpected configuration reply: {packet:?}"),
            }
        }
        assert_eq!(saw_protocol_offer, expects_offer, "{server_brand:?}");
        drop(server);
        drop(session);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn legacy_ping_request_is_the_1_6_ping_host_packet() {
    let bytes = legacy_ping_request("a.b", 25565);
    assert_eq!(&bytes[..3], &[254, 1, 250]);
    // "MC|PingHost": 11 chars.
    assert_eq!(&bytes[3..5], &[0, 11]);
    let after = 5 + 22;
    // payload: 127, string (2 + 6 bytes), port.
    assert_eq!(&bytes[after..after + 2], &[0, 1 + 2 + 6 + 4]);
    assert_eq!(bytes[after + 2], 127);
    assert_eq!(&bytes[after + 3..after + 5], &[0, 3]);
    assert_eq!(&bytes[bytes.len() - 4..], &25565i32.to_be_bytes());
}

#[test]
fn legacy_status_is_split_on_nul_after_the_section_one_marker() {
    let status =
        parse_legacy_status("\u{a7}1\x00127\x001.6.4\x00A \u{a7}aserver\x003\x0020").unwrap();
    assert_eq!(
        status,
        LegacyStatus {
            protocol: 127,
            version: "1.6.4".into(),
            motd: "A \u{a7}aserver".into(),
            players: 3,
            max_players: 20,
        }
    );
    // Unparsable counts are -1, a wrong marker is no status.
    let status = parse_legacy_status("\u{a7}1\x00x\x00v\x00m\x00?\x00?").unwrap();
    assert_eq!(
        (status.protocol, status.players, status.max_players),
        (0, -1, -1)
    );
    assert!(parse_legacy_status("kick\x00127\x00v\x00m\x001\x002").is_none());
}

/// The en_us text of the disconnect reasons.
fn disconnect_language() -> Language {
    [
        ("disconnect.timeout", "Timed out"),
        ("disconnect.endOfStream", "End of stream"),
        ("disconnect.genericReason", "%s"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect()
}

#[test]
fn export_disconnect_uses_control_credit_when_gameplay_fills_the_budget() {
    let packet_charge = horizon_mod_runtime::byte_channel::message_overhead::<Event>() + 1;
    let (send, events) = ingress::channel(packet_charge, |_: &Event| 1).unwrap();
    send.send(Event::Packet(Box::new(play::Clientbound::Unknown(
        1,
        Vec::new(),
    ))))
    .unwrap();
    let held = events.try_recv_owned().unwrap();
    assert_eq!(events.stats().reserved_bytes, packet_charge);

    let reader = std::thread::spawn(move || {
        publish_disconnect(&send, Reason::plain("test close"), true);
    });
    let disconnect = events.recv_timeout_owned(Duration::from_secs(1));
    drop(held);
    reader.join().unwrap();
    assert!(matches!(
        disconnect.unwrap().into_parts().0,
        Event::Disconnected { reason, from_server: true, .. } if reason == "test close"
    ));
}

#[test]
#[ignore = "daily"]
fn a_server_that_stops_answering_times_out() {
    // The server accepts and then sends nothing, like a frozen server
    // or a network gone without a reset.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let held = std::thread::spawn(move || listener.accept().map(|(stream, _)| stream));
    let (c, _, _) = connect_tcp("127.0.0.1", port, true, Duration::from_millis(300)).unwrap();
    let _server = held.join().unwrap().unwrap();
    let (mut reader, writer) = c.split();
    let (root, data) = empty_item_data("timeout");
    let (done, result) = channel();
    std::thread::spawn(move || {
        let (send, _events) = event_channel();
        let _ = done.send(receive_play(
            &mut reader,
            &Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap()))),
            &Arc::new(AtomicBool::new(false)),
            &Arc::new(AtomicU64::new(0)),
            &disconnect_language(),
            &send,
            &Cookies::default(),
            &crate::lod_net::Inbox::default(),
            &data,
            &Arc::new(Mutex::new(None)),
            &crate::raw_payloads::Transport::empty(),
        ));
    });
    let ended = result
        .recv_timeout(Duration::from_secs(10))
        .expect("the connection never timed out");
    assert_eq!(
        ended.map(|r| r.text).map_err(|r| r.text),
        Err("Timed out".to_owned())
    );
    std::fs::remove_dir_all(root).unwrap();
}

include!("tests/play_loop.rs");

/// No account never joins; the signed-in rule is compared with the real
/// client login listener by test_lan_auth_parity.py.
#[test]
#[ignore = "daily"]
fn lan_login_continues_after_authentication_failure() {
    let (root, data) = empty_item_data("lan-auth");
    for lan in [true, false] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let worker = std::thread::spawn(move || {
            // Generous: a debug build's key generation on a busy CI runner takes seconds. A pass
            // never waits for these.
            let (mut server, _) = accept_login(&listener, Duration::from_secs(60));
            server.recv().unwrap(); // profile
            let key = horizon_protocol::crypto::KeyExchange::generate().unwrap();
            let public_der = key.public_key_der();
            let salt = 42i64;
            server
                .send(
                    &login::Clientbound::Key(login::Key {
                        salt,
                        server_id: "server".into(),
                        public_key: public_der.to_vec(),
                        should_authenticate: true,
                    })
                    .encode(),
                )
                .unwrap();
            let Ok((id, body)) = server.recv() else {
                return false;
            };
            let login::Serverbound::Key(reply) = login::Serverbound::decode(id, &body).unwrap()
            else {
                panic!("client did not send its key")
            };
            let client_key =
                horizon_protocol::crypto::public_key_from_der(&reply.client_key).unwrap();
            let shared = key.agree(&client_key).unwrap();
            let session = horizon_protocol::crypto::SessionKeys::derive(
                &shared,
                horizon_protocol::crypto::SessionInfo {
                    protocol: horizon_protocol::PROTOCOL_VERSION,
                    salt,
                    authentication_requested: true,
                },
                horizon_protocol::crypto::Peer {
                    name: "server",
                    key_der: &public_der,
                },
                horizon_protocol::crypto::Peer {
                    name: "Tester",
                    key_der: &reply.client_key,
                },
            );
            assert_eq!(session.integrity_digest(), reply.signature);
            server
                .send(
                    &login::Clientbound::ApplyOptions(login::ApplyOptions {
                        options: horizon_protocol::crypto::OPTION_ENCRYPTION,
                    })
                    .encode(),
                )
                .unwrap();
            let (id, body) = server.recv().unwrap();
            assert!(matches!(
                login::Serverbound::decode(id, &body).unwrap(),
                login::Serverbound::OptionsApplied(_)
            ));
            let (inbound, outbound) = session.stream_keys(horizon_protocol::crypto::Side::A);
            let (server_to_client, client_to_server) = session.iv_pair();
            server.enable_encryption_keys(
                (&inbound, &client_to_server),
                (&outbound, &server_to_client),
            );
            server
                .send(
                    &login::Clientbound::Disconnect(login::Disconnect {
                        reason_json: r#"{"text":"LAN fixture accepted"}"#.into(),
                    })
                    .encode(),
                )
                .unwrap();
            true
        });
        let address = format!("127.0.0.1:{port}");
        let connect = if lan {
            Session::connect_lan
        } else {
            Session::connect
        };
        // The session's language carries Horizon's bundled strings
        // (`load_language`), so the keyed refusal resolves.
        let lang: Language = [(
            "horizon.multiplayer.not_signed_in".to_owned(),
            NOT_SIGNED_IN.to_owned(),
        )]
        .into_iter()
        .collect();
        let session = connect(
            &address,
            "Tester",
            None,
            cfg::ClientInformation::new(8),
            Arc::new(lang),
            Arc::clone(&data),
        );
        let (reason, _credit) = loop {
            let (event, credit) = session
                .events
                .recv_timeout_owned(Duration::from_secs(60))
                .unwrap()
                .into_parts();
            if let Event::Disconnected { reason, .. } = event {
                break (reason, credit);
            }
        };
        // Without an account nothing joins, LAN or not.
        let sent_key = worker.join().unwrap();
        assert!(!sent_key, "lan {lan}: joined without an account");
        assert_eq!(reason, NOT_SIGNED_IN);
        // A signed-in account whose join the session service rejects:
        // the case vanilla's listener is run with.
        let goes_on = continues_after_failed_join(lan, true);
        assert_eq!(goes_on, lan);
        println!(
            "lan_auth={}:{}:{}",
            if lan { "LAN" } else { "OTHER" },
            goes_on,
            !goes_on
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

include!("tests/bundles.rs");
