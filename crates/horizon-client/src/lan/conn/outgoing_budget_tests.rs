use super::*;
use horizon_protocol::connection::Framing;
fn sender(framing: Framing) -> PlayerSender {
    let pending = Arc::default();
    let outbox =
        io_pool::Outbox::new(Arc::clone(&pending), !matches!(framing, Framing::Memory)).unwrap();
    PlayerSender {
        payload_transport: Transport::empty(),
        hidden_cauldron_kind: None,
        undrained: Arc::default(),
        pending,
        held: Arc::default(),
        staging: Arc::default(),
        late: Arc::default(),
        taken: Arc::default(),
        framing,
        to: To::Pool(
            outbox,
            Arc::new(KeepAliveWatch {
                start: Instant::now(),
                alive: Arc::new(AtomicI64::new(-1)),
            }),
        ),
        wire: None,
        datapack_offer: None,
        data_map_generation: Arc::default(),
        announced: Arc::default(),
        viewed_levels: Default::default(),
        menu_extra_rev: 0,
        chunk_holds: None,
        packet_counts: Arc::default(),
        connect: None,
        older_client: None,
        info: Arc::default(),
    }
}
#[test]
fn a_plugin_message_framed_ahead_takes_the_older_clients_id() {
    use horizon_protocol::{State, ids};
    let mut s = sender(Framing::Memory);
    let play = vec![
        ids::play::clientbound::CUSTOM_PAYLOAD as u8,
        3,
        b'a',
        b':',
        b'b',
        7,
    ];
    let config = vec![
        ids::configuration::clientbound::CUSTOM_PAYLOAD as u8,
        3,
        b'a',
        b':',
        b'b',
    ];
    // A 26.3 client takes the body as it is.
    assert_eq!(
        s.body_for_client(State::Play, play.clone()),
        Some(play.clone())
    );
    // Nor is it renumbered for one a proxy in front translates for: the proxy does that.
    s.info = Arc::new(ConnectionInfo {
        behind_proxy: Some(horizon_protocol::adapter::ServerVersion::V1_21_4),
        ..Default::default()
    });
    assert_eq!(
        s.body_for_client(State::Play, play.clone()),
        Some(play.clone())
    );
    // 1.21.4: custom_payload is 25 in play, still 1 in configuration.
    s.older_client = Some(horizon_protocol::adapter::ServerVersion::V1_21_4);
    let down = s.body_for_client(State::Play, play.clone()).unwrap();
    assert_eq!((down[0], &down[1..]), (25, &play[1..]));
    assert_eq!(
        s.body_for_client(State::Configuration, config.clone()),
        Some(config)
    );
}
/// The client's own number, whether this connection translates for it or the proxy in front does.
#[test]
fn a_client_keeps_its_own_protocol_number() {
    use horizon_protocol::adapter::ServerVersion;
    let mut s = sender(Framing::Memory);
    assert_eq!(s.client_protocol(), 779, "26.4.1, the pinned release");
    s.older_client = Some(ServerVersion::V1_21_4);
    assert_eq!(s.client_protocol(), 769);
    s.older_client = None;
    s.info = Arc::new(ConnectionInfo {
        behind_proxy: Some(ServerVersion::V1_21_1),
        ..Default::default()
    });
    assert_eq!(s.client_protocol(), 767);
}
/// A mod's payload published while a watched packet waits for its ruling goes out behind the
/// packets sent before it and ahead of the ones sent after it, never between them and the ruling.
#[test]
fn a_payload_published_while_staging_keeps_its_place_in_the_order() {
    let (sender, queued) = PlayerSender::payload_executor_test_sender(Transport::empty());
    let _watch = crate::lan::outgoing_watch::test_lock();
    crate::lan::outgoing_watch::watch(&[120], true);
    sender.send(vec![120, 1]);
    sender.send(vec![3]);
    crate::lan::outgoing_watch::watch(&[120], false);
    assert!(sender.staging());
    let id = PayloadId("test:raw".into());
    let payload = sender.prepare_payload(vec![77, 88], &id).unwrap();
    payload.publish().unwrap();
    // Nothing, the payload included, is queued before the ruling.
    assert!(queued().is_empty());
    let staged = sender.take_staged();
    assert_eq!(staged.len(), 2);
    sender.send(vec![4]);
    sender.release_ruled(staged.into_iter().map(|body| (body, Ruling::Keep)));
    let out = queued();
    assert_eq!(out.len(), 4);
    assert_eq!((&out[0], &out[1]), (&vec![120, 1], &vec![3]));
    assert_eq!(out[3], vec![4]);
    assert!(out[2].ends_with(&[77, 88]), "the payload is third: {out:?}");
    assert!(!sender.staging());
}
/// A payload published behind a held multi-packet run goes out behind the whole run, not
/// inside it: publishing counts held bodies, taking the run unpacks it into packets, and
/// the payload's place is remapped to packets as it is taken.
#[test]
fn a_payload_published_behind_a_held_run_stays_behind_the_whole_run() {
    let (sender, queued) = PlayerSender::payload_executor_test_sender(Transport::empty());
    let _watch = crate::lan::outgoing_watch::test_lock();
    crate::lan::outgoing_watch::watch(&[120], true);
    // The watched packet starts staging; the run behind it is held whole.
    sender.send(vec![120, 1]);
    crate::lan::outgoing_watch::watch(&[120], false);
    assert!(sender.staging());
    let mut buf = crate::lan::body::RunBuf::default();
    for packet in [vec![10, 1], vec![11, 2], vec![12, 3]] {
        buf.push(&packet);
    }
    let buf = Arc::new(buf);
    sender.send_many([crate::lan::body::Run::new(&buf, 0, 3).into_body()]);
    assert_eq!(
        sender.held_bodies().len(),
        2,
        "the watched packet and the whole run"
    );
    let id = PayloadId("test:raw".into());
    sender
        .prepare_payload(vec![77, 88], &id)
        .unwrap()
        .publish()
        .unwrap();
    assert!(queued().is_empty());
    let staged = sender.take_staged();
    assert_eq!(
        staged
            .iter()
            .map(|b| b.clone().into_vec())
            .collect::<Vec<_>>(),
        [vec![120, 1], vec![10, 1], vec![11, 2], vec![12, 3]],
        "the run is taken as its packets"
    );
    sender.release_ruled(staged.into_iter().map(|body| (body, Ruling::Keep)));
    let out = queued();
    assert_eq!(out.len(), 5, "{out:?}");
    assert_eq!(out[0], vec![120, 1]);
    assert_eq!(out[1], vec![10, 1]);
    assert_eq!(out[2], vec![11, 2]);
    assert_eq!(out[3], vec![12, 3]);
    assert!(
        out[4].ends_with(&[77, 88]),
        "the payload is behind the whole run: {out:?}"
    );
    assert!(!sender.staging());
}
/// A held run whose packets do not fit the budget when taken is dropped whole instead of
/// handed out uncharged: a ruling cancelling one of its packets would otherwise refund
/// a charge that was never taken and wrap `pending`.
#[test]
fn a_run_that_does_not_fit_when_taken_is_dropped_uncharged() {
    let s = sender(Framing::Network(None));
    let _hold = Holding::start();
    let mut buf = crate::lan::body::RunBuf::default();
    for i in 0..20u8 {
        buf.push(&[10 + i, i]);
    }
    let buf = Arc::new(buf);
    s.send_many([crate::lan::body::Run::new(&buf, 0, 20).into_body()]);
    let run_cost = io_pool::charge(s.held_bodies()[0].retained());
    s.pending.store(io_pool::MAX_PENDING, Ordering::Relaxed);
    let staged = s.take_staged();
    assert!(
        staged.is_empty(),
        "the unpacked packets were not handed out"
    );
    assert_eq!(
        s.pending.load(Ordering::Relaxed),
        io_pool::MAX_PENDING - run_cost,
        "only the run's own charge was handed back"
    );
    assert!(
        !outbox(&s).alive(),
        "the failed reservation closed the connection"
    );
}
#[test]
fn empty_prepared_journal_records_are_bounded_and_fully_refunded() {
    let s = sender(Framing::Memory);
    let id = PayloadId("test:raw".into());
    let cost = io_pool::charge(0) + 512;
    let mut permits = Vec::new();
    for _ in 0..io_pool::MAX_PENDING / cost {
        permits.push(s.prepare_payload(Vec::new(), &id).unwrap());
    }
    assert_eq!(s.pending.load(Ordering::Relaxed), permits.len() * cost);
    assert!(s.pending.load(Ordering::Relaxed) <= io_pool::MAX_PENDING);
    assert!(matches!(
        s.prepare_payload(Vec::new(), &id),
        Err(PayloadSendError::Backpressure)
    ));
    drop(permits.pop());
    assert_eq!(s.pending.load(Ordering::Relaxed), permits.len() * cost);
    let replacement = s.prepare_payload(Vec::new(), &id).unwrap();
    drop(replacement);
    drop(permits);
    assert_eq!(s.pending.load(Ordering::Relaxed), 0);
}
#[test]
fn prepared_reservations_refund_and_share_capacity() {
    let s = sender(Framing::Memory);
    let id = PayloadId("test:raw".into());
    let body = Vec::with_capacity(io_pool::MAX_PENDING - 4096);
    let p = s.prepare_payload(body, &id).unwrap();
    assert!(s.pending.load(Ordering::Relaxed) > io_pool::MAX_PENDING - 4096);
    assert!(matches!(
        s.prepare_payload(vec![0; 8192], &id),
        Err(PayloadSendError::Backpressure)
    ));
    drop(p);
    assert_eq!(s.pending.load(Ordering::Relaxed), 0);
    let p = s.prepare_payload(vec![0; 9 << 20], &id).unwrap();
    s.close();
    assert!(matches!(p.publish(), Err(PayloadSendError::Disconnected)));
    assert_eq!(s.pending.load(Ordering::Relaxed), 0);
}
#[test]
fn prepare_does_not_deliver_and_publish_reuses_compressed_contents() {
    let s = sender(Framing::Network(Some(32)));
    let id = PayloadId("test:raw".into());
    let body = vec![42; 10000];
    let expected = Framing::Network(Some(32)).contents(&body).unwrap();
    let p = s.prepare_payload(body, &id).unwrap();
    let To::Pool(outbox, _) = &s.to else {
        unreachable!()
    };
    assert!(outbox.queued_contents().is_empty());
    assert_eq!(p.bytes.as_ref().unwrap(), &expected);
    p.publish().unwrap();
    assert_eq!(outbox.queued_contents(), [expected]);
    let before = s.pending.load(Ordering::Relaxed);
    let hold = Holding::start();
    s.send(Vec::with_capacity(20000));
    assert_eq!(
        s.pending.load(Ordering::Relaxed),
        before + io_pool::charge(20000)
    );
    drop(hold);
    s.flush();
    let reserved = s.prepare_payload(vec![1; 400], &id).unwrap();
    assert!(s.pending.load(Ordering::Relaxed) > before + 20000);
    drop(reserved);
}
#[test]
fn network_refuses_before_queueing_and_empty_messages_cost_space() {
    let s = sender(Framing::Network(None));
    assert!(matches!(
        s.prepare_payload(vec![0; 1 << 21], &PayloadId("test:raw".into())),
        Err(PayloadSendError::FrameTooLarge { .. })
    ));
    assert_eq!(s.pending.load(Ordering::Relaxed), 0);
    let _hold = Holding::start();
    for _ in 0..(io_pool::MAX_PENDING / io_pool::charge(0) + 10) {
        s.send(Vec::new());
    }
    assert!(s.pending.load(Ordering::Relaxed) <= io_pool::MAX_PENDING);
    assert!(s.held().len() < io_pool::MAX_PENDING / std::mem::size_of::<Vec<u8>>());
}
fn outbox(s: &PlayerSender) -> &Arc<io_pool::Outbox> {
    let To::Pool(outbox, _) = &s.to else {
        unreachable!()
    };
    outbox
}
// A first view may exceed the network limit just as a mod syncs its attachments (#28432).
#[test]
fn a_memory_first_view_leaves_room_for_prepared_payloads_and_bundles() {
    let s = sender(Framing::Memory);
    let id = PayloadId("test:raw".into());
    s.send(Vec::with_capacity(io_pool::MAX_PENDING));
    let backlog = s.pending.load(Ordering::Relaxed);
    assert!(backlog > io_pool::MAX_PENDING);

    s.prepare_payload(vec![1], &id).unwrap().publish().unwrap();
    s.prepare_bundle(vec![(vec![2], id)])
        .unwrap()
        .publish()
        .unwrap();
    assert!(outbox(&s).alive());
    assert_eq!(outbox(&s).queued(), 5); // first view, payload and delimited bundle
    assert!(s.pending.load(Ordering::Relaxed) > backlog);
}
#[test]
fn dropping_an_unpublished_memory_bundle_restores_payload_capacity() {
    let s = sender(Framing::Memory);
    let id = PayloadId("test:raw".into());
    let prepare = || {
        let body = Vec::with_capacity(io_pool::MAX_PENDING - 4096);
        s.prepare_bundle(vec![(body, id.clone())]).unwrap()
    };
    let first = prepare();
    assert!(matches!(
        s.prepare_payload(vec![0; 8192], &id),
        Err(PayloadSendError::Backpressure)
    ));
    drop(first);
    // A leaked payload reservation would reject the next bundle even if the total is zero.
    drop(prepare());
    assert_eq!(s.queued(), (0, 0));
}
#[test]
fn a_queued_memory_bundle_holds_payload_capacity_until_drained() {
    let s = sender(Framing::Memory);
    let id = PayloadId("test:raw".into());
    let body = Vec::with_capacity(io_pool::MAX_PENDING - 4096);
    s.prepare_bundle(vec![(body, id.clone())])
        .unwrap()
        .publish()
        .unwrap();
    assert!(matches!(
        s.prepare_payload(vec![0; 8192], &id),
        Err(PayloadSendError::Backpressure)
    ));
    drop(outbox(&s).take(true));
    assert_eq!(s.pending.load(Ordering::Relaxed), 0);
    s.prepare_payload(vec![0; 8192], &id).unwrap();
}
#[test]
fn network_payloads_and_bundles_share_the_ordinary_packet_limit() {
    let s = sender(Framing::Network(None));
    let id = PayloadId("test:raw".into());
    s.pending.store(io_pool::MAX_PENDING, Ordering::Relaxed);
    assert!(matches!(
        s.prepare_payload(vec![1], &id),
        Err(PayloadSendError::Backpressure)
    ));
    assert!(matches!(
        s.prepare_bundle(vec![(vec![2], id)]),
        Err(PayloadSendError::Backpressure)
    ));
    assert_eq!(s.pending.load(Ordering::Relaxed), io_pool::MAX_PENDING);
}
// The integrated server's own player: a reopened world sends its whole first view at once,
// more than the network budget, and the player must stay (#12849, #18313).
#[test]
fn a_memory_connection_stays_open_past_the_budget_on_send() {
    let s = sender(Framing::Memory);
    s.send(Vec::with_capacity(io_pool::MAX_PENDING));
    s.send(vec![1, 2, 3]);
    assert!(outbox(&s).alive(), "send closed the connection");
    assert_eq!(outbox(&s).queued(), 2);
}
#[test]
fn a_memory_connection_stays_open_past_the_budget_on_send_many() {
    let s = sender(Framing::Memory);
    let half = io_pool::MAX_PENDING / 2;
    s.send_many([Vec::with_capacity(half), Vec::with_capacity(half)]);
    assert!(outbox(&s).alive(), "send_many closed the connection");
    {
        let _hold = Holding::start();
        s.send_many([Vec::with_capacity(half), vec![1, 2, 3]]);
    }
    s.flush();
    assert!(outbox(&s).alive(), "a held send_many closed the connection");
    assert_eq!(outbox(&s).queued(), 4);
}
#[test]
fn a_memory_connection_past_the_budget_still_gets_its_disconnect() {
    let s = sender(Framing::Memory);
    // A first view's burst already queued.
    s.pending.store(io_pool::MAX_PENDING, Ordering::Relaxed);
    let reason = translatable("disconnect.closed", &[]);
    s.disconnect(reason.clone());
    let expected = play::Clientbound::Disconnect(cfg::Disconnect { reason }).encode();
    assert_eq!(
        outbox(&s).queued_contents().last(),
        Some(&expected),
        "the disconnect was dropped"
    );
}
/// A network client that reads slowly keeps the budget: past it, it is closed.
#[test]
fn a_network_connection_still_closes_past_the_budget() {
    let s = sender(Framing::Network(None));
    s.send(Vec::with_capacity(io_pool::MAX_PENDING));
    assert!(!outbox(&s).alive());
    assert_eq!(outbox(&s).queued(), 0);
}
/// A held `send_many` holds the same bodies (a shared one still the one shared copy), in the same order and at
/// the same charge, with the sum reserved at once.
#[test]
fn a_held_send_many_holds_the_same_bodies_at_the_same_charge_in_bulk() {
    let shared = Body::shared(vec![7, 1, 2]);
    let s = sender(Framing::Network(None));
    let _hold = Holding::start();
    s.send_many([
        Body::from(vec![1u8, 2]),
        shared.clone(),
        Body::from(Vec::<u8>::with_capacity(64)),
    ]);
    s.send_many([shared.clone()]);
    s.send_many(Vec::<Body>::new());
    let held = s.held_bodies();
    assert_eq!(held.len(), 4);
    assert_eq!(
        s.pending.load(Ordering::Relaxed),
        io_pool::charge(2) + io_pool::charge(3) + io_pool::charge(64) + io_pool::charge(3)
    );
    assert!(outbox(&s).alive());
    let (Body::Shared(original), Body::Shared(kept)) = (&shared, &held[3]) else {
        panic!("the shared body stays shared");
    };
    assert!(Arc::ptr_eq(original, kept), "the one shared copy");
}
/// Past the budget a held `send_many` closes the connection at the same body as body by body: the bodies
/// before it stay held and charged, the rest are dropped.
#[test]
fn a_held_send_many_past_the_budget_closes_at_the_same_body_in_bulk() {
    let s = sender(Framing::Network(None));
    // Room for two of the bodies below, not three.
    s.pending.store(
        io_pool::MAX_PENDING - 2 * io_pool::charge(100) - 1,
        Ordering::Relaxed,
    );
    let _hold = Holding::start();
    s.send_many((0..5u8).map(|i| {
        let mut body = Vec::with_capacity(100);
        body.push(i);
        body
    }));
    assert_eq!(s.held_bodies(), [vec![0u8], vec![1]]);
    assert_eq!(s.pending.load(Ordering::Relaxed), io_pool::MAX_PENDING - 1);
    assert!(!outbox(&s).alive(), "past the budget the connection closes");
}

/// A held `send_many` with a body of a watched id starts staging, as one body at a time does; one
/// without does not.
#[test]
fn a_held_send_many_of_a_watched_id_stages_in_bulk() {
    let _watch = crate::lan::outgoing_watch::test_lock();
    let run = |bodies: &[Vec<u8>]| {
        let s = sender(Framing::Network(None));
        let _hold = Holding::start();
        s.send_many(bodies.iter().cloned());
        (s.staging(), s.held_bodies())
    };
    let watched = [vec![1u8], vec![119, 5], vec![3]];
    let plain = [vec![1u8], vec![118, 5], vec![3]];
    crate::lan::outgoing_watch::watch_for("send-many-test", &[119], true);
    let (staged, held) = run(&watched);
    let (unstaged, _) = run(&plain);
    crate::lan::outgoing_watch::watch_for("send-many-test", &[119], false);
    assert!(staged, "a watched body stages");
    assert!(!unstaged, "nothing watched, nothing staged");
    assert_eq!(held, watched);
}
