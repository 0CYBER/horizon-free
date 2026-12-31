use super::*;
use io_pool::Verdict;

fn lan() -> crate::lan::Lan {
    let config = crate::lan::NetConfig {
        announce: false,
        listen: false,
        ..crate::lan::NetConfig::loopback(0, "Handshake".into(), 8)
    };
    crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config).unwrap()
}

fn send_handshake(c: &mut Connection, host: &str, intent: i32) {
    c.send(
        &handshake::Serverbound::Intention(handshake::Intention {
            protocol: horizon_protocol::PROTOCOL_VERSION,
            host: host.into(),
            port: 25570,
            intent,
        })
        .encode(),
    )
    .unwrap();
}

/// A mod that refuses the handshake gets its reason to the client as a login disconnect,
/// before any login packet; the question carries what the client sent, once.
#[test]
fn a_refused_handshake_disconnects_before_the_login() {
    let lan = lan();
    lan.shared.handshake.set_listened(true);
    let mut c = Connection::local(lan.connect_local().unwrap());
    send_handshake(&mut c, "play.example\0data", handshake::LOGIN);
    let ask = loop {
        if let Some(ask) = lan.shared.handshake.take().pop() {
            break ask;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(
        (ask.host.as_str(), ask.port, ask.address),
        ("play.example\0data", 25570, None)
    );
    assert_eq!(ask.protocol, horizon_protocol::PROTOCOL_VERSION);
    let reason = crate::text::Text::literal("Bedrock key rejected").component();
    ask.answer(crate::lan::handshake_gate::Answer {
        host: "play.example".into(),
        refusal: Some(crate::lan::data::component_nbt(&reason)),
    });
    let (id, payload) = c.recv().unwrap();
    match login::Clientbound::decode(id, &payload).unwrap() {
        login::Clientbound::Disconnect(d) => {
            assert_eq!(d.reason_json, "\"Bedrock key rejected\"")
        }
        other => panic!("expected a disconnect, got {other:?}"),
    }
    assert!(lan.shared.handshake.take().is_empty(), "asked once");
}

/// A status ping is not a login: the mods are not asked.
#[test]
fn a_status_ping_is_not_asked() {
    let lan = lan();
    lan.shared.handshake.set_listened(true);
    let mut c = Connection::local(lan.connect_local().unwrap());
    send_handshake(&mut c, "play.example", handshake::STATUS);
    c.send(&status::Serverbound::StatusRequest(Empty).encode())
        .unwrap();
    let (id, payload) = c.recv().unwrap();
    assert!(matches!(
        status::Clientbound::decode(id, &payload).unwrap(),
        status::Clientbound::StatusResponse(_)
    ));
    assert!(lan.shared.handshake.take().is_empty());
}
#[test]
fn play_conn_defers_packet_on_ingress_pressure_and_flushes_when_drained() {
    use io_pool::Session;
    let lan = lan();
    // Saturate the 96 MiB ingress budget so the next packet hits `Refusal::Pressure`.
    let filler = NetEvent::Left(99, String::with_capacity((96 << 20) - 4096));
    lan.shared.events.send(filler).unwrap();

    let mut c = test_play_conn(&lan, 7, 7, None);
    let encoded = play::Serverbound::AcceptTeleportation(play::AcceptTeleportation {
        id: 42,
        x: 0.0,
        y: 0.0,
        z: 0.0,
        yaw: 0.0,
        pitch: 0.0,
    })
    .encode();
    let (id, payload) = (i32::from(encoded[0]), encoded[1..].to_vec());

    assert!(matches!(c.packet(id, payload), Verdict::Defer));
    assert!(c.deferred.is_some());
    assert!(matches!(c.flush_deferred(), Verdict::Defer));

    // Drain the ingress channel so budget is available again.
    let _ = lan.poll();
    assert!(matches!(c.flush_deferred(), Verdict::Go));
    assert!(c.deferred.is_none());
    let events = lan.poll();
    assert!(events.into_iter().any(|r| matches!(
        r.into_parts().0,
        NetEvent::Packet(7, p, _) if matches!(
            p.as_ref(),
            play::Serverbound::AcceptTeleportation(play::AcceptTeleportation { id: 42, .. })
        )
    )));
}

/// A decoded packet charged past the whole ingress budget can never be queued: it closes the
/// connection instead of being held (with its memory) until the keep-alive timeout.
#[test]
fn play_conn_closes_on_an_event_larger_than_the_ingress_budget() {
    let lan = lan();
    let mut c = test_play_conn(&lan, 9, 9, None);
    let undrained = c.undrained.clone();
    // Reserved, never written: the charge is the capacity, not touched pages.
    let huge = play::Serverbound::Unknown(999, Vec::with_capacity(96 << 20));
    assert!(undrained.handed(5));
    let event = NetEvent::Packet(9, Box::new(huge), 5);
    assert!(!lan.shared.events.fits(&event));
    let refused = lan.shared.events.send(event).unwrap_err();
    assert_eq!(refused.reason, crate::net::ingress::Refusal::Pressure);
    assert!(matches!(c.refused(refused), Verdict::Close(_)));
    assert!(c.deferred.is_none());
    assert_eq!(undrained.packets.load(Ordering::Acquire), 0);
    assert_eq!(undrained.bytes.load(Ordering::Acquire), 0);
}

#[test]
fn play_conn_left_sends_over_budget_and_releases_deferred_undrained_bytes() {
    use io_pool::Session;
    let lan = lan();
    let filler = NetEvent::Left(99, String::with_capacity((96 << 20) - 4096));
    lan.shared.events.send(filler).unwrap();

    let mut c = test_play_conn(&lan, 8, 8, None);
    let undrained = c.undrained.clone();
    let encoded = play::Serverbound::AcceptTeleportation(play::AcceptTeleportation {
        id: 1,
        x: 0.0,
        y: 0.0,
        z: 0.0,
        yaw: 0.0,
        pitch: 0.0,
    })
    .encode();
    let (id, payload) = (i32::from(encoded[0]), encoded[1..].to_vec());
    let payload_len = payload.len();

    assert!(matches!(c.packet(id, payload), Verdict::Defer));
    assert!(undrained.bytes.load(Ordering::Relaxed) >= payload_len);

    // Even while the channel is at budget, `left` must release undrained bytes and deliver `NetEvent::Left`.
    c.left("Disconnected".to_owned());
    assert_eq!(undrained.bytes.load(Ordering::Relaxed), 0);
    let events = lan.poll();
    assert!(events.into_iter().any(|r| matches!(
        r.into_parts().0,
        NetEvent::Left(8, reason) if reason == "Disconnected"
    )));
}
