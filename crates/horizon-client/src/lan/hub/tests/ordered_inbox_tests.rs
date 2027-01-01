//! Ordered Hub/action-stream tests. No prepared resources or game process.
use super::*;

fn with_input_context<T>(run: impl FnOnce(&mut TickCtx<'_>) -> T) -> T {
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let mut next_entity = 2;
    let border = crate::worldborder::WorldBorder::default();
    run(&mut TickCtx {
        sea_level: 63,
        world: &mut world,
        entities: &[],
        next_entity: &mut next_entity,
        spawn: [0.5, 64.0, 0.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: "minecraft:overworld",
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 1.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: None,
        border: &border,
        streaming: None,
    })
}

fn publish_packet(hub: &Hub, packet: S) {
    let guest = &hub.guests[0];
    assert!(guest.sender.undrained.handed(0));
    hub.lan
        .shared
        .events
        .send(NetEvent::Packet(guest.conn, Box::new(packet), 0))
        .unwrap();
}

#[test]
fn provider_credit_survives_poll_inbox_and_derived_action_segment() {
    let (mut hub, _out) = hub_with_a_guest();
    let provider = hub.lan.shared.events.clone();
    publish_packet(&hub, S::Punch(horizon_protocol::packets::Empty));
    let reserved = provider.stats().reserved_bytes;
    assert!(reserved > 0);
    with_input_context(|ctx| {
        drop(hub.poll(ctx));
        assert_eq!(provider.stats().queued_items, 0);
        assert_eq!(provider.stats().reserved_bytes, reserved);
        let events = hub.drain_packets(ctx);
        assert!(events.iter().any(
            |e| matches!(e, HostEvent::Packet(_, packet) if matches!(&**packet, S::Punch(_)))
        ));
        assert!(hub.guests[0].inbox.is_empty());
        assert_eq!(provider.stats().reserved_bytes, reserved);
        drop(events); // Game finished or discarded the complete segment.
        assert_eq!(provider.stats().reserved_bytes, 0);
    });
}

#[test]
fn leaving_physical_guest_keeps_then_discards_its_queued_input_credit() {
    let (mut hub, _out) = hub_with_a_guest();
    let provider = hub.lan.shared.events.clone();
    publish_packet(&hub, S::Punch(horizon_protocol::packets::Empty));
    let conn = hub.guests[0].conn;
    let uuid = hub.guests[0].uuid;
    provider
        .send(NetEvent::Left(conn, "test departure".into()))
        .unwrap();
    with_input_context(|ctx| {
        let events = hub.poll(ctx);
        assert!(hub.guests.is_empty());
        assert!(hub.player_logout_pending(uuid));
        assert!(provider.stats().reserved_bytes > 0);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, HostEvent::Left(g) if g.conn == conn && g.inbox.len() == 1))
        );
        drop(events);
        assert!(!hub.player_logout_pending(uuid));
        assert_eq!(provider.stats().reserved_bytes, 0);
    });
}

/// A region hub checks timeouts on every own poll: its `ticks` can jump with the
/// coordinator's copy, so gating on a multiple of 20 there could skip keep-alives.
/// It still never times out the singleplayer owner.
#[test]
fn region_hub_kicks_timed_out_guests_but_not_the_singleplayer_owner() {
    let region_with = |owner: Option<u128>| {
        let (mut hub, _out) = hub_with_a_guest();
        hub.guests.update(0, |g| {
            g.sender = crate::lan::PlayerSender::timed_out_for_test()
        });
        hub.singleplayer_owner = owner;
        let mut region = hub.region_shell();
        region.guests.push(hub.guests.remove(0));
        // Not a multiple of 20: the coordinator's counter can jump past the period.
        region.ticks = 1_234;
        region
    };

    let mut silent = region_with(None);
    with_input_context(|ctx| drop(silent.poll_region(ctx)));
    assert!(
        !silent.guests[0].left_reason.is_empty(),
        "a silent connection is kicked on the region's poll"
    );
    let events = with_input_context(|ctx| silent.poll_region(ctx));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, HostEvent::Kicked { conn: 1, .. })),
        "the kick is reported to the region game"
    );

    let mut owner = region_with(Some(1));
    with_input_context(|ctx| drop(owner.poll_region(ctx)));
    assert!(
        owner.guests[0].left_reason.is_empty(),
        "the singleplayer owner is never timed out"
    );
}

/// A timeout kick queued by a region's poll is delivered when its guest lands back on the
/// server or merges into another region: the successor hub must inherit the pending notice.
#[test]
fn pending_kick_notice_moves_with_a_timed_out_guest_to_the_successor_hub() {
    for merge in [false, true] {
        let (mut hub, _out) = hub_with_a_guest();
        hub.guests.update(0, |g| {
            g.sender = crate::lan::PlayerSender::timed_out_for_test()
        });
        let mut region = hub.region_shell();
        region.guests.push(hub.guests.remove(0));
        with_input_context(|ctx| drop(region.poll_region(ctx)));
        assert!(
            !region.guests[0].left_reason.is_empty(),
            "the region's poll queued the timeout kick"
        );
        let mut successor = if merge {
            let mut peer = hub.region_shell();
            peer.take_peer_guests(&mut region);
            peer
        } else {
            hub.take_guests_back(&mut region);
            hub
        };
        let events = with_input_context(|ctx| successor.poll(ctx));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, HostEvent::Kicked { conn: 1, .. })),
            "the successor hub delivers the queued kick (merge={merge})"
        );
    }
}

/// Packets held for a player away in a resident region reach its hub in order and none is dropped, a command
/// among them while a native mod is loaded: the mod's hooks run in the region (`AwayInbox`), and nothing waits for
/// the server's thread.
#[test]
fn an_away_players_packets_reach_their_region_in_order_with_a_native_mod_loaded() {
    let (mut hub, _out) = hub_with_a_guest();
    let conn = hub.guests[0].conn;
    hub.away.insert(conn);
    hub.mods_loaded = true;
    publish_packet(&hub, S::PlayerLoaded(horizon_protocol::packets::Empty));
    publish_packet(
        &hub,
        S::ChatCommand(horizon_protocol::packets::play::ChatCommand {
            command: "fill 0 0 0 1 1 1 stone".to_owned(),
        }),
    );
    publish_packet(&hub, S::ClientTickEnd(horizon_protocol::packets::Empty));
    with_input_context(|ctx| drop(hub.poll(ctx)));
    let mut region = hub.region_shell();
    region.guests.push(hub.guests.remove(0));
    with_input_context(|ctx| drop(region.poll_region(ctx)));
    let inbox: Vec<_> = region.guests[0].inbox.iter().collect();
    assert!(matches!(
        inbox.as_slice(),
        [
            InboxItem::Packet(S::PlayerLoaded(_), _),
            InboxItem::Packet(S::ChatCommand(_), _),
            InboxItem::Packet(S::ClientTickEnd(_), _),
        ]
    ));
    assert_eq!(hub.away_inbox.peek(conn, |events| events.len()), 0);
}

fn say(text: &str) -> S {
    S::Chat(horizon_protocol::packets::play::Chat {
        message: text.to_owned(),
        timestamp: 0,
        salt: 0,
        signature: None,
        last_seen: horizon_protocol::packets::play::LastSeenUpdate {
            offset: 0,
            acknowledged: [0; 3],
            checksum: 0,
        },
    })
}

/// A line the mods let through (the SMP's case: `ChatSubmitted`, then `broadcast_chat`) reaches the players in other
/// regions too, except the receivers a mod hid it from.
#[test]
fn a_line_broadcast_after_the_mods_in_a_region_reaches_the_other_regions() {
    let (hub, _out) = hub_with_a_guest();
    let hidden_uuid = hub.guests[0].uuid;
    let mut region = hub.region_shell();
    let message = chat::ChatMessage {
        sender: 7,
        index: 0,
        signature: None,
        content: "hello".to_owned(),
        timestamp: 0,
        salt: 0,
        last_seen: Vec::new(),
        unsigned_content: None,
    };
    let bound = horizon_protocol::packets::play::ChatTypeBound {
        chat_type: horizon_protocol::packets::play::ChatTypeHolder::Registry(0),
        name: crate::lan::data::component_nbt(&crate::text::Text::literal("a").component()),
        target: None,
    };
    region.broadcast_chat(
        &message,
        &bound,
        "<a> hello".to_owned(),
        &[hidden_uuid],
        &mut Vec::new(),
    );
    assert_eq!(region.region_chat_out.len(), 1);
    let (mut other, other_out) = hub_with_a_guest();
    other.deliver_chat(&region.region_chat_out[0]);
    assert_eq!(
        other.guests[0].chat_index, 0,
        "the hidden receiver is sent nothing"
    );
    region.region_chat_out[0].hidden.clear();
    other.deliver_chat(&region.region_chat_out[0]);
    assert_eq!(other.guests[0].chat_index, 1);
    drop(other_out);
}

/// A chat line of a player away in a region is handled by the region and is no reason to bring every region
/// home; a command still is. The line is kept for the server's thread to carry to the other players.
#[test]
fn a_line_said_in_a_region_stays_there_and_is_kept_for_the_others() {
    let (mut hub, _out) = hub_with_a_guest();
    let conn = hub.guests[0].conn;
    hub.away.insert(conn);
    publish_packet(&hub, say("hello"));
    with_input_context(|ctx| drop(hub.poll(ctx)));
    let mut region = hub.region_shell();
    region.guests.push(hub.guests.remove(0));
    with_input_context(|ctx| {
        drop(region.poll_region(ctx));
        drop(region.drain_packets(ctx));
    });
    assert_eq!(hub.away_inbox.held(conn), 0);
    assert_eq!(region.region_chat_out.len(), 1);
    assert_eq!(region.region_chat_out[0].message.content, "hello");
    // Players elsewhere are sent it by `deliver_chat`, numbered for their own connection.
    let (mut other, other_out) = hub_with_a_guest();
    other.deliver_chat(&region.region_chat_out[0]);
    assert_eq!(other.guests[0].chat_index, 1);
    drop(other_out);

    // A region shares the host's legacy guard for text_allowed queries.
    struct Words;
    impl horizon_server_files::chat_guard::ChatGuard for Words {
        fn matches(&self, text: &str) -> bool {
            text.contains("badword")
        }
        fn muted(&self, _: u128, _: i64) -> Option<&horizon_server_files::chat_guard::Mute> {
            None
        }
        fn mutes(&self, _: i64) -> Vec<&horizon_server_files::chat_guard::Mute> {
            Vec::new()
        }
        fn mute(&mut self, _: u128, _: &str, _: Option<i64>, _: &str, _: Option<String>) {}
        fn strike(
            &mut self,
            _: u128,
            _: &str,
            _: i64,
        ) -> (u32, horizon_server_files::chat_guard::Action) {
            (1, horizon_server_files::chat_guard::Action::Refused)
        }
        fn unmute(&mut self, _: &str) -> Option<String> {
            None
        }
        fn log(
            &mut self,
            _: i64,
            _: &str,
            _: u128,
            _: horizon_server_files::chat_guard::Place,
            _: u32,
            _: horizon_server_files::chat_guard::Action,
            _: &str,
        ) -> Result<(), String> {
            Ok(())
        }
    }
    let (mut hub, _out) = hub_with_a_guest();
    hub.set_chat_filter(Some(Box::new(Words)));
    assert!(hub.region_handles(&say("hello")));
    assert!(hub.region_handles(&say("a badword here")));
    let mut region = hub.region_shell();
    region.copy_region_settings(&hub);
    assert!(std::sync::Arc::ptr_eq(
        region.chat_filter.as_ref().unwrap(),
        hub.chat_filter.as_ref().unwrap()
    ));
    assert!(region.chat_filter_matches("a badword here"));

    // The dedicated matcher can replace the old guard, including on an existing region.
    hub.set_word_list(Some(std::sync::Arc::new(|text| text.contains("otherword"))));
    region.copy_region_settings(&hub);
    assert!(!region.chat_filter_matches("a badword here"));
    assert!(region.chat_filter_matches("otherword"));
    hub.set_chat_filter(None);
    region.copy_region_settings(&hub);
    assert!(!region.chat_filter_matches("otherword"));

    // A command is the player's region's too: the server's hub holds it for the region.
    let (mut hub, _out) = hub_with_a_guest();
    let conn = hub.guests[0].conn;
    hub.away.insert(conn);
    publish_packet(
        &hub,
        S::ChatCommand(horizon_protocol::packets::play::ChatCommand {
            command: "list".to_owned(),
        }),
    );
    with_input_context(|ctx| drop(hub.poll(ctx)));
    assert_eq!(hub.away_inbox.held(conn), 1);
}

/// The timer's balance is given a player's own time since it was last ticked, by whichever hub ticks it: a player
/// lent to a resident region is given its time there by the region's hub, whose clock had not run for it.
#[test]
fn the_timer_gives_a_lent_player_its_time_in_the_region() {
    let (mut hub, _out) = hub_with_a_guest();
    hub.set_anticheat(horizon_anticheat::Config::default());
    hub.anticheat_tick(20.0);
    let mut region = hub.region_shell();
    region.guests.push(hub.guests.remove(0));
    for _ in 0..2 {
        std::thread::sleep(std::time::Duration::from_millis(150));
        region.anticheat_tick(20.0);
    }
    let ms = region.guests[0].anticheat.timer.ms;
    assert!(ms >= 300.0, "300 ms passed, the balance was given {ms:.0}");
}

#[test]
fn derived_action_replies_wait_for_the_next_frozen_receiving_turn() {
    let (mut hub, _out) = hub_with_a_guest();
    let provider = hub.lan.shared.events.clone();
    publish_packet(&hub, S::Punch(horizon_protocol::packets::Empty));
    with_input_context(|ctx| {
        drop(hub.poll(ctx));
        let events = hub.drain_packets(ctx);
        for event in events {
            if matches!(event, HostEvent::Packet(_, _)) {
                publish_packet(&hub, S::Punch(horizon_protocol::packets::Empty));
            }
        }
        assert_eq!(provider.stats().queued_items, 1);
        assert!(hub.guests[0].inbox.is_empty());
        drop(hub.drain_packets(ctx)); // No new receiving turn, no feedback drain.
        assert_eq!(provider.stats().queued_items, 1);
        drop(hub.poll(ctx));
        drop(hub.drain_packets(ctx));
        assert_eq!(provider.stats().reserved_bytes, 0);
    });
}

fn raw_hub(
    transport: Arc<crate::raw_payloads::Transport>,
) -> (Hub, std::sync::mpsc::Receiver<crate::lan::Out>) {
    let (mut hub, _old_output) = hub_with_a_guest();
    let (tx, out) = std::sync::mpsc::channel();
    let sender =
        crate::lan::PlayerSender::new_with_payload_transport(tx, Arc::default(), transport);
    hub.guests.update(0, |g| {
        g.sender = sender;
        g.loaded = true;
        g.load_timeout = 0;
    });
    (hub, out)
}

fn publish_raw(hub: &Hub, bytes: Vec<u8>) {
    let guest = &hub.guests[0];
    let delivery =
        crate::raw_payloads::test_support::delivery(guest.conn, guest.sender.clone(), bytes);
    hub.lan
        .shared
        .events
        .send(NetEvent::RawPayload(delivery))
        .unwrap();
}

fn rotation(yaw: f32) -> S {
    S::MovePlayerRot(play::MovePlayerRot {
        yaw,
        pitch: 0.0,
        flags: 1,
    })
}

/// #24560: a held drop key sends several drops a tick, and they all come
/// before the move the client sends for that tick. Every one of them is handed
/// to the game in the same tick, as vanilla handles every packet of the tick in
/// order; only the move waits for the next one.
#[test]
fn every_drop_before_a_move_is_handled_in_its_tick() {
    let (mut hub, _out) = hub_with_a_guest();
    hub.guests.update(0, |g| g.load_timeout = 0);
    let toss = || {
        S::PlayerAction(play::PlayerAction {
            action: 5,
            pos: [0; 3],
            direction: 0,
            sequence: 0,
        })
    };
    for _ in 0..3 {
        publish_packet(&hub, toss());
    }
    publish_packet(&hub, rotation(10.0));
    with_input_context(|ctx| {
        drop(hub.poll(ctx));
        let handled: Vec<S> = hub
            .drain_packets(ctx)
            .into_iter()
            .filter_map(|event| match event {
                HostEvent::Packet(_, packet) => Some(*packet),
                _ => None,
            })
            .collect();
        assert_eq!(
            handled
                .iter()
                .filter(|p| matches!(p, S::PlayerAction(a) if a.action == 5))
                .count(),
            3,
            "every drop before the move was handed over: {handled:?}"
        );
        assert_eq!(hub.guests[0].yaw, 0.0, "the move waits for the next tick");
        drop(hub.poll(ctx));
        drop(hub.drain_packets(ctx));
        assert_eq!(hub.guests[0].yaw, 10.0, "the move runs in the next tick");
    });
}

#[test]
fn raw_boundary_orders_earlier_actions_callback_effect_and_later_movement() {
    crate::raw_payloads::test_support::with_peer(|transport| {
        let (mut hub, _out) = raw_hub(transport.clone());
        let provider = hub.lan.shared.events.clone();
        publish_packet(&hub, rotation(10.0));
        publish_packet(&hub, S::Punch(horizon_protocol::packets::Empty));
        publish_raw(&hub, vec![7]);
        publish_packet(&hub, rotation(30.0));
        with_input_context(|ctx| {
            drop(hub.poll(ctx));
            let tick = hub.ticks;
            let events = hub.drain_packets(ctx);
            assert!(hub.packets_paused());
            assert_eq!(
                hub.guests[0].yaw, 10.0,
                "later rotation must not apply before the callback"
            );
            let mut trace = Vec::new();
            for event in events {
                match event {
                    HostEvent::Packet(_, packet) if matches!(&*packet, S::Punch(_)) => {
                        trace.push("earlier action")
                    }
                    HostEvent::RawPayload(delivery) => {
                        assert_eq!(delivery.conn, Some(hub.guests[0].conn));
                        assert!(Arc::ptr_eq(delivery.endpoint.transport(), &transport));
                        assert!(delivery.incoming.epoch.active());
                        assert_eq!(
                            delivery.incoming.id.0,
                            crate::raw_payloads::test_support::CHANNEL
                        );
                        trace.push("raw boundary");
                        // This is the Game-owned action-stream boundary, not an
                        // invented IPayloadContext. The prepared-data Game test
                        // exercises the registered handler/root transaction itself.
                        hub.guests.update(0, |g| {
                            g.yaw = 20.0;
                        });
                        assert_eq!(hub.guests[0].yaw, 20.0);
                        trace.push("callback effect");
                        // A reply arriving during the callback cannot be read by resume.
                        publish_packet(&hub, rotation(99.0));
                    }
                    _ => {}
                }
            }
            assert_eq!(trace, ["earlier action", "raw boundary", "callback effect"]);
            drop(hub.drain_packets(ctx));
            assert!(!hub.packets_paused());
            assert_eq!(hub.guests[0].yaw, 30.0);
            assert_eq!(hub.ticks, tick, "resume must not poll or run maintenance");
            assert_eq!(provider.stats().queued_items, 1);
            drop(hub.poll(ctx));
            drop(hub.drain_packets(ctx));
            assert_eq!(hub.guests[0].yaw, 99.0);
            assert_eq!(provider.stats().reserved_bytes, 0);
        });
    });
}

#[test]
fn raw_resume_initializes_guest_and_ticks_floating_only_once() {
    crate::raw_payloads::test_support::with_peer(|transport| {
        let (mut hub, _out) = raw_hub(transport);
        hub.guests.update(0, |g| {
            g.load_timeout = 7;
            g.client_is_floating = true;
            g.above_ground_ticks = 0;
        });
        publish_raw(&hub, vec![1]);
        publish_raw(&hub, vec![2]);
        with_input_context(|ctx| {
            drop(hub.poll(ctx));
            for expected_paused in [true, true, false] {
                drop(hub.drain_packets(ctx));
                assert_eq!(hub.packets_paused(), expected_paused);
                assert_eq!(hub.guests[0].load_timeout, 6);
                assert_eq!(
                    hub.guests[0].above_ground_ticks,
                    i32::from(!expected_paused)
                );
            }
        });
    });
}

#[test]
fn frozen_movement_does_not_discard_registered_raw_or_consume_later_movement() {
    crate::raw_payloads::test_support::with_peer(|transport| {
        let (mut hub, _out) = raw_hub(transport);
        hub.guests.update(0, |g| {
            g.held = true;
            g.placed = false;
        });
        publish_packet(&hub, rotation(10.0));
        publish_raw(&hub, vec![1]);
        publish_packet(&hub, rotation(30.0));
        with_input_context(|ctx| {
            let before = hub.guests[0].yaw;
            drop(hub.poll(ctx));
            let events = hub.drain_packets(ctx);
            assert!(events.iter().any(|e| matches!(e, HostEvent::RawPayload(_))));
            assert_eq!(hub.guests[0].yaw, before);
            assert_eq!(
                hub.guests[0].inbox.len(),
                1,
                "filter must not cross raw boundary"
            );
            drop(events);
            drop(hub.drain_packets(ctx));
            assert!(hub.guests[0].inbox.is_empty());
            assert_eq!(hub.guests[0].yaw, before);
        });
    });
}

#[test]
fn cancelled_epoch_and_left_physical_connection_never_yield_raw_callbacks() {
    crate::raw_payloads::test_support::with_peer(|transport| {
        let (mut hub, _out) = raw_hub(transport.clone());
        let provider = hub.lan.shared.events.clone();
        publish_raw(&hub, vec![1]);
        transport.close();
        with_input_context(|ctx| {
            drop(hub.poll(ctx));
            let events = hub.drain_packets(ctx);
            assert!(!events.iter().any(|e| matches!(e, HostEvent::RawPayload(_))));
            drop(events);
            assert_eq!(provider.stats().reserved_bytes, 0);
        });
    });
    crate::raw_payloads::test_support::with_peer(|transport| {
        let (mut hub, _out) = raw_hub(transport);
        let provider = hub.lan.shared.events.clone();
        let conn = hub.guests[0].conn;
        publish_raw(&hub, vec![1]);
        provider
            .send(NetEvent::Left(conn, "left physical incarnation".into()))
            .unwrap();
        with_input_context(|ctx| {
            let events = hub.poll(ctx);
            assert!(!events.iter().any(|e| matches!(e, HostEvent::RawPayload(_))));
            drop(events);
            assert_eq!(provider.stats().reserved_bytes, 0);
            drop(hub.drain_packets(ctx));
            assert!(!hub.packets_paused());
        });
    });
}

#[test]
fn large_private_raw_and_thousands_of_tiny_records_use_byte_credit_not_wire_caps() {
    crate::raw_payloads::test_support::with_peer(|transport| {
        let (mut hub, _out) = raw_hub(transport.clone());
        let provider = hub.lan.shared.events.clone();
        publish_raw(&hub, vec![0; 9 << 20]);
        for _ in 0..2000 {
            publish_raw(&hub, vec![1]);
        }
        let reserved = provider.stats().reserved_bytes;
        assert!(transport.reserve_ingress(8 << 20).is_err());
        with_input_context(|ctx| {
            drop(hub.poll(ctx));
            assert_eq!(provider.stats().reserved_bytes, reserved);
            assert_eq!(hub.guests[0].inbox.len(), 2001);
            let first = hub.drain_packets(ctx);
            assert_eq!(
                provider.stats().reserved_bytes,
                reserved,
                "dequeue must not refund either credit"
            );
            assert!(transport.reserve_ingress(8 << 20).is_err());
            assert_eq!(
                first
                    .iter()
                    .filter(|e| matches!(e, HostEvent::RawPayload(_)))
                    .count(),
                1
            );
            drop(first);
            let mut callbacks = 1;
            while hub.packets_paused() {
                let events = hub.drain_packets(ctx);
                callbacks += events
                    .iter()
                    .filter(|e| matches!(e, HostEvent::RawPayload(_)))
                    .count();
                drop(events);
            }
            assert_eq!(callbacks, 2001);
            assert_eq!(provider.stats().reserved_bytes, 0);
            drop(
                transport
                    .reserve_ingress(9 << 20)
                    .expect("physical credit refunded after consumption"),
            );
        });
    });
}

#[test]
fn raw_disconnect_rejects_later_input_before_left_notification_is_polled() {
    crate::raw_payloads::test_support::with_peer(|transport| {
        let (mut hub, _out) = raw_hub(transport.clone());
        let provider = hub.lan.shared.events.clone();
        publish_packet(&hub, rotation(10.0));
        publish_raw(&hub, vec![1]);
        publish_packet(&hub, rotation(30.0));
        publish_packet(&hub, S::Punch(horizon_protocol::packets::Empty));
        with_input_context(|ctx| {
            drop(hub.poll(ctx));
            let first = hub.drain_packets(ctx);
            assert!(hub.packets_paused());
            assert_eq!(hub.guests[0].yaw, 10.0);
            let mut disconnected = false;
            for event in first {
                if let HostEvent::RawPayload(delivery) = event {
                    // The real endpoint path closes Transport immediately. This
                    // fixture does not invent an early NetEvent::Left for Hub.
                    delivery
                        .endpoint
                        .disconnect(mod_api::Text::literal("test raw disconnect"));
                    disconnected = true;
                }
            }
            assert!(disconnected && transport.closed());
            assert!(
                hub.guests[0].left_reason.is_empty(),
                "Left has not been polled"
            );
            assert_eq!(hub.guests[0].inbox.len(), 2);
            assert!(provider.stats().reserved_bytes > 0);
            let resumed = hub.drain_packets(ctx);
            assert!(
                !resumed.iter().any(|event| matches!(
                    event,
                    HostEvent::Packet(_, _) | HostEvent::RawPayload(_)
                ))
            );
            drop(resumed);
            assert!(!hub.packets_paused());
            assert_eq!(hub.guests[0].yaw, 10.0, "later movement must not apply");
            assert!(hub.guests[0].inbox.is_empty());
            assert_eq!(
                provider.stats().reserved_bytes,
                0,
                "discarded input must refund all generic credits"
            );
        });
    });
}

#[test]
fn raw_never_overtakes_deferred_movement_and_cannot_reset_its_next_tick_deferral() {
    for raw_before_move in [false, true] {
        crate::raw_payloads::test_support::with_peer(|transport| {
            let (mut hub, _out) = raw_hub(transport);
            publish_packet(&hub, S::Attack(play::Attack { id: 7 }));
            publish_packet(&hub, S::Punch(horizon_protocol::packets::Empty));
            if raw_before_move {
                publish_raw(&hub, vec![1]);
            }
            publish_packet(&hub, rotation(10.0));
            if !raw_before_move {
                publish_raw(&hub, vec![1]);
            }
            with_input_context(|ctx| {
                drop(hub.poll(ctx));
                let first = hub.drain_packets(ctx);
                assert_eq!(
                    hub.guests[0].yaw, 0.0,
                    "action must defer subsequent movement"
                );
                assert!(first.iter().any(|e| matches!(e, HostEvent::Packet(_, packet) if matches!(&**packet, S::Attack(_)))));
                let raw_count = first
                    .iter()
                    .filter(|e| matches!(e, HostEvent::RawPayload(_)))
                    .count();
                assert_eq!(
                    raw_count,
                    usize::from(raw_before_move),
                    "raw cannot overtake a prior deferred move"
                );
                drop(first);
                if raw_before_move {
                    assert!(hub.packets_paused());
                    drop(hub.drain_packets(ctx));
                    assert_eq!(
                        hub.guests[0].yaw, 0.0,
                        "raw resume must retain the action's next-tick movement hold"
                    );
                }
                assert!(!hub.packets_paused());
                assert!(!hub.guests[0].inbox.is_empty());
                // Only the next receiving/tick turn may apply the deferred move.
                drop(hub.poll(ctx));
                let second = hub.drain_packets(ctx);
                assert_eq!(hub.guests[0].yaw, 10.0);
                assert_eq!(
                    second
                        .iter()
                        .filter(|e| matches!(e, HostEvent::RawPayload(_)))
                        .count(),
                    usize::from(!raw_before_move)
                );
                drop(second);
                if hub.packets_paused() {
                    drop(hub.drain_packets(ctx));
                }
                assert!(!hub.packets_paused());
                assert!(hub.guests[0].inbox.is_empty());
                assert_eq!(hub.lan.shared.events.stats().reserved_bytes, 0);
            });
        });
    }
}

#[test]
fn busy_raw_root_does_not_block_another_connections_same_pass() {
    crate::raw_payloads::test_support::with_peer(|transport| {
        let (mut hub, _out) = raw_hub(transport);
        let (mut other, _other_out) = hub_with_a_guest();
        let mut guest = other.guests.remove(0);
        guest.conn = 99;
        guest.uuid = 99;
        guest.loaded = true;
        guest.load_timeout = 0;
        hub.guests.push(guest);
        publish_raw(&hub, vec![1]);
        publish_packet(&hub, rotation(30.0));
        assert!(hub.guests[1].sender.undrained.handed(0));
        hub.lan
            .shared
            .events
            .send(NetEvent::Packet(99, Box::new(rotation(60.0)), 0))
            .unwrap();
        with_input_context(|ctx| {
            drop(hub.poll(ctx));
            for event in hub.drain_packets(ctx) {
                if let HostEvent::RawPayload(delivery) = event {
                    hub.defer_raw_payload(delivery);
                }
            }
            drop(hub.drain_packets(ctx));
            assert_eq!(hub.guests[1].yaw, 60.0);
            assert_ne!(hub.guests[0].yaw, 30.0);
            assert!(!hub.packets_paused());
            drop(hub.poll(ctx));
            let retry = hub.drain_packets(ctx);
            assert_eq!(
                retry
                    .iter()
                    .filter(|e| matches!(e, HostEvent::RawPayload(_)))
                    .count(),
                1
            );
            drop(retry);
            drop(hub.drain_packets(ctx));
            assert_eq!(hub.guests[0].yaw, 30.0);
        });
    });
}

#[test]
fn busy_raw_root_keeps_the_head_and_yields_until_the_next_receiving_turn() {
    crate::raw_payloads::test_support::with_peer(|transport| {
        let (mut hub, _out) = raw_hub(transport);
        publish_raw(&hub, vec![1]);
        publish_packet(&hub, rotation(30.0));
        publish_raw(&hub, vec![2]);
        with_input_context(|ctx| {
            drop(hub.poll(ctx));
            let mut first = None;
            for event in hub.drain_packets(ctx) {
                if let HostEvent::RawPayload(delivery) = event {
                    first = Some(delivery);
                }
            }
            let first = first.unwrap();
            let credit = Arc::downgrade(&first.incoming.lease);
            hub.defer_raw_payload(first);
            assert!(
                hub.drain_packets(ctx).is_empty(),
                "Busy must yield, not spin the frozen pass"
            );
            assert_ne!(hub.guests[0].yaw, 30.0);
            assert!(credit.upgrade().is_some());
            drop(hub.poll(ctx));
            let retried: Vec<_> = hub
                .drain_packets(ctx)
                .into_iter()
                .filter_map(|event| {
                    if let HostEvent::RawPayload(delivery) = event {
                        Some(delivery)
                    } else {
                        None
                    }
                })
                .collect();
            assert_eq!(retried.len(), 1);
            let crate::raw_payloads::Body::Payload(bytes) = &retried[0].incoming.body else {
                panic!("expected original payload")
            };
            assert_eq!(bytes.0, [1]);
            assert_ne!(
                hub.guests[0].yaw, 30.0,
                "later movement waits for the retried root to finish"
            );
            drop(retried);
            let next: Vec<_> = hub
                .drain_packets(ctx)
                .into_iter()
                .filter_map(|event| {
                    if let HostEvent::RawPayload(delivery) = event {
                        Some(delivery)
                    } else {
                        None
                    }
                })
                .collect();
            assert_eq!(hub.guests[0].yaw, 30.0);
            assert_eq!(next.len(), 1);
            let crate::raw_payloads::Body::Payload(bytes) = &next[0].incoming.body else {
                panic!("expected second payload")
            };
            assert_eq!(bytes.0, [2]);
            assert!(credit.upgrade().is_none());
        });
    });
}

/// A player's violation levels and timer balance are their own: they go with them when a region hands them to
/// another region's hub, and a change of the server's settings reaches a region's anticheat.
#[test]
fn a_players_anticheat_state_follows_them_across_hubs() {
    use horizon_anticheat::Check;
    let (mut hub, _out) = hub_with_a_guest();
    hub.set_anticheat(horizon_anticheat::Config::default());
    hub.anticheat.as_mut().unwrap().set_test_clock_ms(5_000.0);
    let config = hub.anticheat.as_ref().unwrap().config.clone();
    let mut first = hub.region_shell();
    first.copy_region_settings(&hub);
    first.guests.push(hub.guests.remove(0));
    let now = first.anticheat.as_ref().unwrap().now_ms(0);
    first.guests.update(0, |g| {
        g.anticheat.flag_at(&config, Check::Ground, 3.0, now);
        g.anticheat.timer.ms = 123.0;
    });
    // Handed to the hub of another region.
    let mut second = hub.region_shell();
    second.copy_region_settings(&hub);
    let guest = first.guests.take_rows().pop().unwrap();
    second.guests.push(guest);
    let g = &second.guests[0];
    let now = second.anticheat.as_ref().unwrap().now_ms(0);
    assert_eq!(now, 5_000.0);
    assert_eq!(g.anticheat.vl_at(&config, Check::Ground, now), 3.0);
    assert_eq!(g.anticheat.timer.ms, 123.0);
    // The server's settings changed: the region's hub takes them at its next start.
    let mut changed = config.clone();
    changed.log = "logs/changed.log".to_owned();
    hub.set_anticheat(changed.clone());
    second.copy_region_settings(&hub);
    assert_eq!(second.anticheat.as_ref().unwrap().config, changed);
}

/// A reused region shell updated for another dimension's host hub picks up that host's
/// `encoder.mod_level` so `block_entity_update_tag` receives the new dimension's `LevelRef`.
#[test]
fn copy_region_settings_updates_reused_shell_encoder_mod_level() {
    use std::sync::Mutex;

    static SEEN: Mutex<Option<([i32; 3], mod_api::LevelRef)>> = Mutex::new(None);
    fn record(
        pos: [i32; 3],
        level: mod_api::LevelRef,
        _: &crate::containers::ModBlockEntity,
    ) -> Option<horizon_core::nbt::Compound> {
        *SEEN.lock().unwrap() = Some((pos, level));
        Some(horizon_core::nbt::Compound::new())
    }

    let overworld = mod_api::LevelRef::new(
        mod_api::WorldEpoch::new(1),
        mod_api::DimensionKey::OVERWORLD,
    );
    let nether = mod_api::LevelRef::new(mod_api::WorldEpoch::new(1), mod_api::DimensionKey::NETHER);

    let (mut ow_hub, _ow_out) = hub_with_a_guest();
    ow_hub.encoder.mod_level = overworld;
    ow_hub.encoder.mod_update_tag = Some(record);

    // Spare region shell initially detached for an Overworld region.
    let mut shell = ow_hub.region_shell();
    assert_eq!(shell.encoder.mod_level, overworld);

    // Reused for a Nether region (`lend_region` re-dimensions and copies region settings).
    let (mut nether_hub, _nether_out) = hub_with_a_guest();
    nether_hub.set_dimension("minecraft:the_nether");
    nether_hub.encoder.mod_level = nether;
    shell.set_dimension(&nether_hub.config.dimension.clone());
    shell.copy_region_settings(&nether_hub);
    assert_eq!(shell.encoder.mod_level, nether);

    let entity =
        crate::containers::BlockEntity::Mod(Box::new(crate::containers::ModBlockEntity::new(
            "test:holder".into(),
            crate::containers::ModBlockEntityFields::default(),
        )));
    *SEEN.lock().unwrap() = None;
    assert!(shell.encoder.update_tag((4, 64, -2), 0, &entity).is_some());
    assert_eq!(*SEEN.lock().unwrap(), Some(([4, 64, -2], nether)));
}

/// Unsigned `/say`, `/me`, and console/source chat reach players in other regions via the shared
/// roster while honoring `chat_recipient` hidden lists and client `chat_visibility`.
#[test]
fn unsigned_command_and_source_chat_reach_remote_regions_and_honor_hidden() {
    use crate::lan::Out;
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::atomic::AtomicI32;

    let (mut server, server_out) = hub_with_a_guest();
    let remote_uuid = server.guests[0].uuid;
    server.publish_roster();

    let mut region = server.region_shell();
    let (sender_tx, _sender_rx) = std::sync::mpsc::channel();
    let mut sender = Guest::new(
        Joined {
            conn: 99,
            uuid: 999,
            name: "Alice".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(sender_tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        200,
        [0.0, 64.0, 0.0],
        2,
    );
    sender.placed = true;
    sender.loaded = true;
    region.guests.push(sender);
    region.publish_roster();

    let disguised_texts = |rx: &std::sync::mpsc::Receiver<Out>| -> Vec<String> {
        let mut out = Vec::new();
        for item in rx.try_iter() {
            let bodies = match item {
                Out::Packet(b) => vec![b],
                Out::Packets(bs) => bs,
                Out::Disconnect(_) => continue,
            };
            for body in bodies {
                let mut reader = horizon_protocol::buf::Reader::new(&body);
                let id = reader.varint().unwrap();
                if let C::DisguisedChat(p) = C::decode(id, reader.rest()).unwrap() {
                    out.push(horizon_protocol::text::plain(
                        &p.message,
                        &Default::default(),
                    ));
                }
            }
        }
        out
    };

    // Unsigned `/say` from region reaches remote player on server hub.
    region.broadcast_command_chat(
        0,
        "say_command",
        None,
        &crate::text::Text::literal("hello all"),
        false,
        &[],
        &mut Vec::new(),
    );
    assert_eq!(disguised_texts(&server_out), vec!["hello all"]);

    // Unsigned `/me` hidden by `chat_recipient` does NOT reach the hidden remote player.
    region.broadcast_command_chat(
        0,
        "emote_command",
        None,
        &crate::text::Text::literal("secret emote"),
        false,
        &[remote_uuid],
        &mut Vec::new(),
    );
    assert!(disguised_texts(&server_out).is_empty());

    // Source chat (console `/say`) reaches remote players.
    let bound = region.bind_chat_type(
        "say_command",
        horizon_protocol::text::literal("Server"),
        None,
    );
    region.broadcast_source_chat(
        &bound,
        horizon_protocol::text::literal("console hi"),
        None,
        &[],
    );
    assert_eq!(disguised_texts(&server_out), vec!["console hi"]);

    // Remote player with chat hidden (`chat_visibility != 0`) is skipped.
    server.guests.update(0, |g| g.info.chat_visibility = 2);
    server.publish_roster();
    region.broadcast_command_chat(
        0,
        "say_command",
        None,
        &crate::text::Text::literal("filtered"),
        false,
        &[],
        &mut Vec::new(),
    );
    assert!(disguised_texts(&server_out).is_empty());
}

/// `Hub::broadcast_system_all` (`ServerHost::broadcast`) delivers system chat to remote-region
/// players even when the caller's hub has no local guests (e.g. global tick / console).
#[test]
fn broadcast_system_all_reaches_remote_region_guests_with_empty_local_hub() {
    use crate::lan::Out;

    let (region_a, out_a) = hub_with_a_guest();
    region_a.publish_roster();

    // Global hub has zero local guests, sharing the same roster.
    let global = region_a.region_shell();
    assert!(global.guests.is_empty());
    global.broadcast_system_all(&C::SystemChat(play::SystemChat {
        content: horizon_protocol::text::literal("Server restart in 5m"),
        overlay: false,
    }));

    let mut texts = Vec::new();
    for item in out_a.try_iter() {
        let bodies = match item {
            Out::Packet(b) => vec![b],
            Out::Packets(bs) => bs,
            Out::Disconnect(_) => continue,
        };
        for body in bodies {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let id = reader.varint().unwrap();
            if let C::SystemChat(p) = C::decode(id, reader.rest()).unwrap() {
                texts.push(horizon_protocol::text::plain(
                    &p.content,
                    &Default::default(),
                ));
            }
        }
    }
    assert_eq!(texts, vec!["Server restart in 5m"]);
}

/// `Hub::say` (console `/say`) delivers disguised chat to remote-region guests even when the
/// server hub has zero local guests, while honoring client `chat_visibility`.
#[test]
fn hub_say_reaches_remote_region_guests_with_empty_local_hub() {
    use crate::lan::Out;

    let (mut region_a, out_a) = hub_with_a_guest();
    region_a.publish_roster();

    // Global server hub has zero local guests, sharing the same roster.
    let global = region_a.region_shell();
    assert!(global.guests.is_empty());
    global.say("Server", "hello across regions");

    let mut messages = Vec::new();
    for item in out_a.try_iter() {
        let bodies = match item {
            Out::Packet(b) => vec![b],
            Out::Packets(bs) => bs,
            Out::Disconnect(_) => continue,
        };
        for body in bodies {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let id = reader.varint().unwrap();
            if let C::DisguisedChat(p) = C::decode(id, reader.rest()).unwrap() {
                messages.push((
                    horizon_protocol::text::plain(&p.chat_type.name, &Default::default()),
                    horizon_protocol::text::plain(&p.message, &Default::default()),
                ));
            }
        }
    }
    assert_eq!(
        messages,
        vec![("Server".to_owned(), "hello across regions".to_owned())]
    );

    // Remote player with chat hidden (`chat_visibility != 0`) is skipped.
    region_a.guests.update(0, |g| g.info.chat_visibility = 2);
    region_a.publish_roster();
    global.say("Server", "hidden line");
    assert!(out_a.try_iter().next().is_none());
}

/// `Hub::refresh_permissions` immediately republishes changed operator permissions to the shared
/// roster so server-thread permission checks (`online_level` / `operator_level` / async mod
/// replies) observe the updated level without waiting for the 601-tick roster refresh.
#[test]
fn refresh_permissions_updates_shared_roster_for_remote_regions() {
    let (mut region_a, _out_a) = hub_with_a_guest();
    let uuid = region_a.guests[0].uuid;
    region_a.guests.update(0, |g| g.permission = 0);
    region_a.publish_roster();

    let global = region_a.region_shell();
    assert_eq!(global.far_player(uuid).unwrap().permission, 0);

    region_a.ops.insert(uuid, 4);
    region_a.refresh_permissions();
    assert_eq!(
        global.far_player(uuid).unwrap().permission,
        4,
        "shared roster must reflect the refreshed op level immediately"
    );

    region_a.ops.remove(&uuid);
    region_a.refresh_permissions();
    assert_eq!(
        global.far_player(uuid).unwrap().permission,
        0,
        "shared roster must reflect deop immediately"
    );
}

fn raws(events: &[HostEvent]) -> Vec<u8> {
    (events.iter())
        .filter_map(|event| match event {
            HostEvent::RawPayload(delivery) => match &delivery.incoming.body {
                crate::raw_payloads::Body::Payload(bytes) => Some(bytes.0[0]),
                crate::raw_payloads::Body::Work(_) => None,
            },
            _ => None,
        })
        .collect()
}

/// The guest each message in `events` is for was busy.
fn refuse(hub: &mut Hub, events: Vec<HostEvent>) {
    for event in events {
        if let HostEvent::RawPayload(delivery) = event {
            hub.defer_raw_payload(delivery);
        }
    }
}

/// Several of one player's messages can wait in the inbox: one put back for a busy guest keeps
/// the ones behind it waiting, over ticks, until it has run.
#[test]
fn a_message_behind_a_busy_one_never_overtakes_it() {
    crate::raw_payloads::test_support::with_peer(|transport| {
        let (mut hub, _out) = raw_hub(transport);
        (1..=3).for_each(|n| publish_raw(&hub, vec![n]));
        with_input_context(|ctx| {
            for _ in 0..3 {
                drop(hub.poll(ctx));
                let events = hub.drain_packets(ctx);
                assert_eq!(raws(&events), [1]);
                refuse(&mut hub, events);
                assert_eq!(raws(&hub.drain_packets(ctx)), [0; 0], "2 waits");
            }
            drop(hub.poll(ctx));
            for n in 1..=3 {
                assert_eq!(raws(&hub.drain_packets(ctx)), [n]);
            }
        });
    });
}

/// A player handed to another region takes the message a busy guest refused along, before the
/// later ones, and a region tries it again at each of its own ticks.
#[test]
fn a_busy_message_goes_with_its_player_into_another_region() {
    crate::raw_payloads::test_support::with_peer(|transport| {
        let (mut hub, _out) = raw_hub(transport);
        let conn = hub.guests[0].conn;
        (1..=2).for_each(|n| publish_raw(&hub, vec![n]));
        with_input_context(|ctx| {
            drop(hub.poll(ctx));
            let events = hub.drain_packets(ctx);
            assert_eq!(raws(&events), [1]);
            refuse(&mut hub, events);
            drop(hub.drain_packets(ctx));
            let mut region = hub.region_shell();
            region.guests.extend(hub.hand_guests(&[conn]));
            for _ in 0..2 {
                assert_eq!(raws(&region.poll_region(ctx)), [0; 0]);
                let events = region.drain_packets(ctx);
                assert_eq!(raws(&events), [1], "2 waits");
                refuse(&mut region, events);
                assert_eq!(raws(&region.drain_packets(ctx)), [0; 0]);
            }
            drop(region.poll_region(ctx));
            for n in 1..=2 {
                assert_eq!(raws(&region.drain_packets(ctx)), [n]);
            }
            assert_eq!(raws(&hub.poll(ctx)), [0; 0], "the old hub kept nothing");
        });
    });
}
