use super::*;
use crate::mobs::world::with_test_world;
use std::sync::Arc;

/// The sounds `do_hurt_target` raises for `kind` on a blow that landed,
/// with `silent` set on the attacker; `None` without the extracted data.
fn attack_sounds(kind: &str, silent: bool) -> Option<Vec<(&'static str, f32, f32)>> {
    let mut heard = Vec::new();
    let ran = with_test_world(&[], |w, types| {
        let mut m = Mob::new(
            1,
            Arc::new(types.types[kind].clone()),
            Vec3::new(0.5, 64.0, 0.5),
            0.0,
        );
        m.silent = silent;
        let (mut test_level, mut events) = (crate::health::TestLevel::new(0), Vec::new());
        let mut cx = Cx {
            w,
            level: &mut test_level.level(),
            events: &mut events,
        };
        do_hurt_target(&mut m, Who::Mob(2), &mut cx);
        heard = events
            .iter()
            .filter_map(|e| match e {
                MobEvent::Sound(s, _, volume, pitch) => Some((*s, *volume, *pitch)),
                _ => None,
            })
            .collect();
    });
    if !ran {
        return None;
    }
    Some(heard)
}

/// `Mob.doHurtTarget` ends with `playAttackSound`, which `Dolphin`,
/// `Axolotl` and `Panda` override with their own bite at volume 1 and
/// pitch 1. Without the dolphin arm its bite is silent (no sound event at
/// all); the axolotl and the panda sit next to it as the control.
#[test]
#[ignore = "daily"]
fn a_dolphins_blow_plays_its_attack_sound() {
    let Some(dolphin) = attack_sounds("minecraft:dolphin", false) else {
        return;
    };
    assert_eq!(dolphin, vec![("entity.dolphin.attack", 1.0, 1.0)]);
    for (kind, sound) in [
        ("minecraft:axolotl", "entity.axolotl.attack"),
        ("minecraft:panda", "entity.panda.bite"),
    ] {
        assert_eq!(
            attack_sounds(kind, false),
            Some(vec![(sound, 1.0, 1.0)]),
            "{kind}"
        );
    }
    // Entity.playSound skips a silent entity, so neither attack sound plays.
    for kind in ["minecraft:dolphin", "minecraft:axolotl", "minecraft:panda"] {
        assert_eq!(attack_sounds(kind, true), Some(vec![]), "{kind}");
    }
}
