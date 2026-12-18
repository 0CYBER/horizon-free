//! `ClientboundSwingAnimationPacket` carries the animation the swing started
//! with (`LivingEntity.swing`), not the default: a mob's spear thrust reaches
//! the players around as a STAB of the spear's 19 ticks, not a 6-tick whack.
use super::super::mob_swing_sync_tests::{guest_at, swings};
use crate::game::native_machines::tests::server_game;
use horizon_client::{first_person::Hand, spear::Kinetic};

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
