use super::*;
use crate::mobs::world::with_test_world;

/// #2920: a saddled horse ridden forward, ticked on the server; with
/// `client` its rider's client moves it (`travelRidden` without
/// `canSimulateMovement`): it only turns to the rider's look and stops.
/// With `no_ai` the horse is summoned NoAI, and with `rider` nobody
/// rides it.
fn ridden(client: bool, no_ai: bool, rider: bool) -> Option<Mob> {
    let mut out = None;
    with_test_world(&[], |w, types| {
        let kind = std::sync::Arc::new(types.types["minecraft:horse"].clone());
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.set_saddle(Some(crate::items::ItemStack::new("minecraft:saddle", 1)));
        m.persistent = true;
        m.no_ai = no_ai;
        if rider {
            m.rider = Some(super::super::equine::Rider {
                forward: 1.0,
                yaw: 90.0,
                client,
                ..Default::default()
            });
        }
        let (mut test_level, mut events) = (crate::health::TestLevel::new(0), Vec::new());
        let level = &mut test_level.level();
        for _ in 0..5 {
            tick(&mut m, w, level, &mut events);
        }
        out = Some(m);
    });
    out
}

#[test]
#[ignore = "daily"]
fn the_server_leaves_a_horse_to_its_riders_client() {
    let Some(moved) = ridden(false, false, true) else {
        return;
    };
    // The host's own ride: the horse walks west and falls through the air.
    assert!(moved.position.x < 0.4, "{:?}", moved.position);
    assert!(moved.position.y < 64.0, "{:?}", moved.position);
    let held = ridden(true, false, true).unwrap();
    assert_eq!(held.position, Vec3::new(0.5, 64.0, 0.5));
    assert_eq!(held.velocity, Vec3::ZERO);
    assert_eq!(held.yaw, 90.0, "tickRidden still turns it");
}

/// #29170: a mount keeps none of its rider's input. A horse left while its rider pressed
/// sideways only coasts to a stop; it went on strafing with nobody on it.
#[test]
#[ignore = "daily"]
fn a_mount_left_while_strafing_only_coasts() {
    for no_ai in [false, true] {
        with_test_world(&[], |w, types| {
            let kind = std::sync::Arc::new(types.types["minecraft:horse"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.set_saddle(Some(crate::items::ItemStack::new("minecraft:saddle", 1)));
            m.persistent = true;
            m.no_ai = no_ai;
            m.rider = Some(super::super::equine::Rider {
                strafe: 1.0,
                ..Default::default()
            });
            let (mut test_level, mut events) = (crate::health::TestLevel::new(0), Vec::new());
            let level = &mut test_level.level();
            for _ in 0..5 {
                tick(&mut m, w, level, &mut events);
            }
            let mut speed = m.velocity.x;
            assert!(speed > 0.0, "the rider strafes it: {:?}", m.velocity);
            m.rider = None;
            for _ in 0..10 {
                tick(&mut m, w, level, &mut events);
                if no_ai {
                    assert_eq!(m.ai.xxa, 0.0);
                    continue;
                }
                // The air's drag alone, 0.91 a tick.
                assert!(
                    m.velocity.x <= speed * 0.92,
                    "{} after {speed}",
                    m.velocity.x
                );
                speed = m.velocity.x;
            }
        });
    }
}

/// NoAI skips `serverAiStep`, but a saddled mount its rider controls
/// still takes the ridden step and travels under its rider.
#[test]
#[ignore = "daily"]
fn a_no_ai_saddled_mount_turns_and_travels_under_its_rider() {
    let Some(moved) = ridden(false, true, true) else {
        return;
    };
    assert_eq!(moved.yaw, 90.0, "tickRidden still turns it");
    // The rider presses forward along yaw 90: the horse walks west.
    assert!(moved.position.x < 0.4, "{:?}", moved.position);
}

/// A NoAI mount its rider's client moves only turns and stops, waiting
/// for the client's vehicle moves; an unridden NoAI mount neither turns
/// nor travels.
#[test]
#[ignore = "daily"]
fn a_no_ai_client_moved_mount_only_turns_and_an_unridden_one_stays_put() {
    let Some(held) = ridden(true, true, true) else {
        return;
    };
    assert_eq!(held.position, Vec3::new(0.5, 64.0, 0.5));
    assert_eq!(held.velocity, Vec3::ZERO);
    assert_eq!(held.yaw, 90.0, "tickRidden still turns it");
    let Some(unridden) = ridden(false, true, false) else {
        return;
    };
    assert_eq!(unridden.position, Vec3::new(0.5, 64.0, 0.5));
    assert_eq!(unridden.velocity, Vec3::ZERO);
    assert_eq!(unridden.yaw, 0.0, "no rider to turn it");
}
