use super::*;
use crate::mobs::world::with_test_world;
use std::sync::Arc;

/// The sounds `do_hurt_target` raises for `kind` on a blow at `target` that
/// landed, with `silent` set on the attacker; `None` without the extracted data.
fn attack_sounds(kind: &str, target: Who, silent: bool) -> Option<Vec<(&'static str, f32, f32)>> {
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
        do_hurt_target(&mut m, target, &mut cx);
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
/// all); the axolotl and the panda sit next to it as the control. The game
/// plays an axolotl's bite of a mob (`mob_hits_mob`), so it is not raised here.
#[test]
#[ignore = "daily"]
fn a_dolphins_blow_plays_its_attack_sound() {
    let Some(dolphin) = attack_sounds("minecraft:dolphin", Who::Mob(2), false) else {
        return;
    };
    assert_eq!(dolphin, vec![("entity.dolphin.attack", 1.0, 1.0)]);
    for (kind, target, sound) in [
        ("minecraft:axolotl", Who::Player, "entity.axolotl.attack"),
        ("minecraft:panda", Who::Mob(2), "entity.panda.bite"),
    ] {
        assert_eq!(
            attack_sounds(kind, target, false),
            Some(vec![(sound, 1.0, 1.0)]),
            "{kind}"
        );
    }
    assert_eq!(
        attack_sounds("minecraft:axolotl", Who::Mob(2), false),
        Some(vec![])
    );
    // Entity.playSound skips a silent entity, so neither attack sound plays.
    for kind in ["minecraft:dolphin", "minecraft:axolotl", "minecraft:panda"] {
        for target in [Who::Mob(2), Who::Player] {
            assert_eq!(attack_sounds(kind, target, true), Some(vec![]), "{kind}");
        }
    }
}
