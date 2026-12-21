use super::*;

/// `ForceUnmount` in the dig activity: a warden forced aboard (`/ride`,
/// a summon's `Passengers`) gets off so that it can dig. It was stubbed
/// out, and such a warden stayed aboard for good (#8833).
#[test]
#[ignore = "daily"]
fn a_warden_forced_aboard_gets_off_to_dig() {
    let ran = crate::mobs::world::with_test_world(&[], |w, _| {
        let at = horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5);
        let mut m = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), at, 0.0);
        warden::register(&mut m);
        let (mut fixture, mut events) = (crate::health::TestLevel::new(0), Vec::new());
        let mut b = B::ForceUnmount(Timed::new(60, 60));
        {
            let mut cx = Bx {
                w,
                level: &mut fixture.level(),
                events: &mut events,
                now: 100,
            };
            assert!(!b.try_start(&mut m, &mut cx), "nothing to get off");
            m.extra.mount = Some(7);
            m.extra.passenger = true;
            assert!(b.try_start(&mut m, &mut cx));
        }
        assert_eq!(m.extra.mount, None);
        assert!(!m.extra.passenger);
        assert!(matches!(
            events[..],
            [MobEvent::EjectPassengers { mob: 1, .. }]
        ));
    });
    assert!(ran, "vanilla data is missing");
}

/// `Sensor.isEntityTargetable` scales the follow range by the target's
/// visibility: a bare invisible zombie at 10 blocks is beyond a warden's
/// 2-block floor (16 * 0.07), and the zombie its `ATTACK_TARGET` memory
/// holds ignores invisibility testing.
#[test]
#[ignore = "daily"]
fn brain_sensors_scale_the_range_by_a_mobs_visibility() {
    use crate::mobs::Species;
    use std::sync::Arc;
    let items = crate::items::Items::empty();
    for (name, x, invisible, current, expected) in [
        ("a visible zombie at 10 blocks", 10.5, false, false, true),
        (
            "a bare invisible zombie at 10 blocks (16 * 0.07, floored to 2)",
            10.5,
            true,
            false,
            false,
        ),
        (
            "the invisible zombie at 1.5 blocks, inside the floor",
            2.0,
            true,
            false,
            true,
        ),
        (
            "the invisible zombie at 10 blocks as the attack target",
            10.5,
            true,
            true,
            true,
        ),
    ] {
        let mut zombie_kind = crate::mobs::sensor_scan_tests::kind();
        Arc::make_mut(&mut zombie_kind).species = Species::Zombie;
        let mut zombie = Mob::new(2, zombie_kind, Vec3::new(x, 64.0, 0.5), 0.0);
        zombie.invisible = invisible;
        let others = [zombie.seen(None, &items)];
        let ran = crate::mobs::world::with_test_world(&others, |w, _| {
            let mut w = w.clone();
            w.others = &others;
            let mut warden_kind = crate::mobs::sensor_scan_tests::kind();
            Arc::make_mut(&mut warden_kind).species = Species::Warden;
            let mut m = Mob::new(1, warden_kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.attrs.follow_range = 16.0;
            warden::register(&mut m);
            if current {
                mem(&mut m).attack_target.set(Who::Mob(2));
            }
            assert_eq!(targetable(&mut m, &w, Who::Mob(2)), expected, "{name}");
        });
        assert!(ran, "vanilla data is missing");
    }
}
