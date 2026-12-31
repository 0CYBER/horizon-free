use super::*;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn natural_happy_ghast_ambient_uses_entity_position() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let ran = crate::mobs::world::with_resource_test_world(
        &root,
        &[],
        true,
        true,
        |world, _| {
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
        },
        |w, types| {
            for baby in [false, true] {
                let kind = Arc::new(types.types["minecraft:happy_ghast"].clone());
                let mut mob = Mob::new(1, kind, Vec3::new(10.5, 208.0, 10.5), 0.0);
                mob.no_ai = true;
                mob.no_gravity = true;
                mob.persistent = true;
                mob.extra.age = if baby { -24000 } else { 0 };
                let sound = super::super::happy_ghast::sounds(&mob)[0];
                let mut test_level = crate::health::TestLevel::new(0);
                let level = &mut test_level.level();
                let mut heard = false;
                // Natural scheduling: no ambient counter is forced or reset here.
                for _ in 0..1200 {
                    let mut events = Vec::new();
                    assert!(tick(&mut mob, w, level, &mut events));
                    for event in events {
                        if let MobEvent::Sound(name, at, _, _) = event
                            && name == sound
                        {
                            assert_eq!(at, [10.5, 208.0, 10.5], "baby={baby}");
                            heard = true;
                        }
                    }
                    if heard {
                        break;
                    }
                }
                assert!(heard, "no natural ambient event, baby={baby}");
            }
            // Entity.playSound plays nothing for a Silent entity.
            let kind = Arc::new(types.types["minecraft:happy_ghast"].clone());
            let mut mob = Mob::new(1, kind, Vec3::new(10.5, 208.0, 10.5), 0.0);
            mob.no_ai = true;
            mob.no_gravity = true;
            mob.persistent = true;
            mob.silent = true;
            let sound = super::super::happy_ghast::sounds(&mob)[0];
            let mut test_level = crate::health::TestLevel::new(0);
            let level = &mut test_level.level();
            for _ in 0..1200 {
                let mut events = Vec::new();
                assert!(tick(&mut mob, w, level, &mut events));
                assert!(
                    !events
                        .iter()
                        .any(|e| matches!(e, MobEvent::Sound(name, ..) if *name == sound)),
                    "a Silent happy ghast is heard"
                );
            }
        },
    );
    assert!(ran, "prepared-data callback did not run");
}
