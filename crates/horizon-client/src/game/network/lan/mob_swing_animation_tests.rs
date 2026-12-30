//! `ClientboundSwingAnimationPacket` carries the animation the swing started
//! with (`LivingEntity.swing`), not the default: a mob's spear thrust reaches
//! the players around as a STAB of the spear's 19 ticks, not a 6-tick whack.
use super::super::mob_swing_sync_tests::{guest_at, swings};
use crate::game::native_machines::tests::server_game;
use horizon_client::{
    first_person::{Hand, SwingAnimation},
    spear::Kinetic,
};

#[test]
#[ignore = "daily"]
fn a_mobs_spear_thrust_reaches_guests_as_a_stab() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command("difficulty normal"));
    assert!(game.run_command("summon zombie 8.5 80 8.5 {NoAI:1b,PersistenceRequired:1b}"));
    let id = game.mobs[0].id;
    let rx = guest_at(&mut game, [8.5, 80.0, 8.5]);
    let animation = Kinetic::of("minecraft:iron_spear")
        .expect("an iron spear")
        .attack_animation();
    game.mobs[0].swing_hand_modified(false, animation);
    game.lan_flush_effects();
    let sent = swings(&rx);
    assert!(
        sent.iter()
            .any(|p| p.id == id as i32 && p.kind == 2 && p.duration == 19),
        "the spear's STAB: {sent:?}"
    );
}

/// Idle mobs leave no entry in the per-level animation state (absence is their
/// default), while hurt, death and a new swing after an idle tick still reach guests.
#[test]
#[ignore = "daily"]
fn idle_mobs_keep_no_state_and_swing_after_an_idle_tick() {
    use horizon_protocol::packets::play::Clientbound;

    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command("difficulty normal"));
    assert!(game.run_command("summon zombie 8.5 80 8.5 {NoAI:1b,PersistenceRequired:1b}"));
    let id = game.mobs[0].id;
    let rx = guest_at(&mut game, [8.5, 80.0, 8.5]);
    let packets = |rx: &std::sync::mpsc::Receiver<horizon_client::lan::Out>| -> Vec<Clientbound> {
        rx.try_iter()
            .flat_map(|out| match out {
                horizon_client::lan::Out::Packet(body) => vec![body],
                horizon_client::lan::Out::Packets(bodies) => bodies,
                horizon_client::lan::Out::Disconnect(_) => panic!("unexpected disconnect"),
            })
            .map(|body| {
                let mut reader = horizon_protocol::buf::Reader::new(&body);
                let packet_id = reader.varint().unwrap();
                Clientbound::decode(packet_id, reader.rest()).unwrap()
            })
            .collect()
    };
    let state = |game: &crate::game::Game<'_>| {
        game.lan
            .as_ref()
            .unwrap()
            .mob_state
            .get(&game.dim)
            .and_then(|states| states.get(&id))
            .copied()
    };

    // `entity_event` sends to tracking players and the entity itself; this guest is
    // the zombie's connection here, so death events come through without a full tracker.
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(1, |g| g.entity_id = id as i32)
        .unwrap();
    let _ = packets(&rx);
    game.lan_flush_effects();
    assert!(
        state(&game).is_none(),
        "idle mob has no animation state entry"
    );
    assert!(packets(&rx).is_empty());

    // Hurt: state stays while hurt_time is nonzero and one DamageEvent goes out.
    game.mobs[0].last_damage = Some((horizon_client::mobs::Damage::fall(), 0));
    game.mobs[0].hurt_time = 10;
    game.lan_flush_effects();
    assert_eq!(state(&game), Some((10, false, None)));
    let hurt = packets(&rx);
    assert_eq!(
        hurt.iter()
            .filter(|p| matches!(p, Clientbound::DamageEvent(e) if e.id == id as i32))
            .count(),
        1,
        "one hurt packet: {hurt:?}"
    );
    game.lan_flush_effects();
    assert!(
        packets(&rx)
            .iter()
            .all(|p| !matches!(p, Clientbound::DamageEvent(e) if e.id == id as i32)),
        "the hurt packet is not repeated"
    );
    game.mobs[0].hurt_time = 0;
    game.lan_flush_effects();
    assert!(
        state(&game).is_none(),
        "hurt time back to zero clears the entry"
    );
    let _ = packets(&rx);

    // Swing after an idle tick: one SwingAnimation, kept while active.
    game.mobs[0].swing_hand_modified(false, SwingAnimation::DEFAULT);
    game.lan_flush_effects();
    let swing = packets(&rx);
    assert_eq!(
        swing
            .iter()
            .filter(|p| matches!(p, Clientbound::SwingAnimation(p) if p.id == id as i32))
            .count(),
        1,
        "the swing after idle reaches the guest once: {swing:?}"
    );
    assert!(state(&game).is_some_and(|s| s.2.is_some()));
    game.lan_flush_effects();
    assert!(
        packets(&rx)
            .iter()
            .all(|p| !matches!(p, Clientbound::SwingAnimation(p) if p.id == id as i32)),
        "the swing is not repeated"
    );
    game.mobs[0].ai.swinging = false;
    game.lan_flush_effects();
    assert!(state(&game).is_none(), "an ended swing leaves no entry");
    let _ = packets(&rx);

    // Death without hurt or swing: one death event, recorded once and not repeated.
    game.mobs[0].health = 0.0;
    game.lan_flush_effects();
    let dead = packets(&rx);
    assert_eq!(
        dead.iter()
            .filter(
                |p| matches!(p, Clientbound::EntityEvent(e) if e.id == id as i32 && e.event == 3)
            )
            .count(),
        1,
        "one death event: {dead:?}"
    );
    assert_eq!(state(&game), Some((0, true, None)));
    game.lan_flush_effects();
    assert!(
        packets(&rx).iter().all(
            |p| !matches!(p, Clientbound::EntityEvent(e) if e.id == id as i32 && e.event == 3)
        ),
        "the death event is not repeated"
    );
    assert_eq!(state(&game), Some((0, true, None)));
}

/// `LivingEntity.swing` of the integrated host player sends to the tracking
/// players too: a guest beside the host sees the host's swing, and the
/// flush sends it once.
#[test]
#[ignore = "daily"]
fn a_hosts_swing_reaches_guests() {
    use horizon_client::{
        first_person::SwingAnimation,
        lan::{Joined, PlayerSender, guest::Guest},
        motion::PlayerMotion,
    };
    use horizon_core::geometry::Vec3;
    use std::sync::{Arc, atomic::AtomicI32, mpsc};
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    // The guest who watches, then the owner entry the host window plays as.
    let rx = guest_at(&mut game, [8.5, 80.0, 8.5]);
    let (tx, owner_rx) = mpsc::channel();
    let mut owner = Guest::new(
        Joined {
            conn: 2,
            uuid: 99,
            name: "Host".into(),
            properties: Vec::new(),
            info: horizon_protocol::packets::configuration::ClientInformation::new(2),
            brand: String::new(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:1".parse().unwrap(),
            expected: false,
        },
        42,
        [8.5, 80.0, 8.5],
        2,
    );
    owner.dimension = "minecraft:overworld".into();
    owner.placed = true;
    owner.loaded = true;
    let host = game.lan.as_mut().unwrap();
    host.hub.singleplayer_owner = Some(99);
    host.hub.guests.push(owner);
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 80.0, 8.5)).unwrap());
    game.swing_hand(Hand::Main, SwingAnimation::DEFAULT);
    game.lan_swings();
    let sent = swings(&rx);
    assert_eq!(sent.len(), 1, "the host's swing, once: {sent:?}");
    assert_eq!(
        (sent[0].id, sent[0].hand, sent[0].kind, sent[0].duration),
        (42, 0, 1, 6),
        "the owner's main-hand whack: {sent:?}"
    );
    assert!(
        swings(&owner_rx).is_empty(),
        "the host already swung locally"
    );
    game.lan_swings();
    assert!(
        swings(&rx).is_empty(),
        "a flush with no new swing sends none"
    );
}
