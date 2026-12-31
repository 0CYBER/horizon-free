use super::*;
use crate::mobs::world::with_test_world;
use std::sync::Arc;

fn mob(id: u32, species: Species, category: &str) -> Mob {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.species = species;
    kind.category = category.into();
    Mob::new(id, Arc::new(kind), Vec3::ZERO, 0.0)
}

/// `IronGolem.doPush`: a monster that is not a creeper and bumps the golem
/// becomes its target one time in 20, and the draw is made for those alone,
/// so a creeper or an animal leaves the golem's random alone.
#[test]
#[ignore = "daily"]
fn an_iron_golem_targets_the_monster_that_bumps_it() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    // CI has no prepared 26.3 data, so a world that does not build skips
    // the whole check rather than asserting the data exists.
    let mut hits = |victim: Mob| -> Option<u32> {
        let seen = victim.seen(None, &crate::items::Items::empty());
        let mut hits = 0;
        let ran = with_test_world(&[seen], |w, _| {
            let mut golem = mob(1, Species::IronGolem, "monster");
            for _ in 0..400 {
                let mut events = Vec::new();
                push_entities(&mut golem, w, level, &mut events);
                if golem.ai.target.is_some() {
                    hits += 1;
                    golem.ai.target = None;
                }
            }
        });
        ran.then_some(hits)
    };
    let Some(zombie) = hits(mob(2, Species::Zombie, "monster")) else {
        return;
    };
    assert!(
        zombie > 0,
        "a zombie that bumps the golem is taken as its target"
    );
    assert_eq!(
        hits(mob(3, Species::Creeper, "monster")),
        Some(0),
        "IronGolem.doPush never targets a creeper"
    );
    assert_eq!(
        hits(mob(4, Species::Cow, "creature")),
        Some(0),
        "a pushed animal is not an Enemy"
    );
}
/// #7309: a mob's melee hit is its attack damage attribute plus the
/// `attack_damage` modifier of the held item (`Mob.doHurtTarget`), for
/// every mob that holds a weapon. The modifiers are vanilla's, from the
/// items' components in the data reports (iron axe 8, iron sword 5,
/// diamond sword 6, stone sword 4, golden axe 6, trident 8, bow none).
#[test]
#[ignore = "daily"]
fn a_held_weapon_adds_its_attack_damage_to_the_melee_hit() {
    // (mob, main hand, the item's attack_damage modifier)
    let cases: [(&str, Option<&str>, f32); 9] = [
        ("minecraft:vindicator", Some("minecraft:iron_axe"), 8.0),
        ("minecraft:vindicator", None, 0.0),
        ("minecraft:zombie", Some("minecraft:iron_sword"), 5.0),
        ("minecraft:zombie", Some("minecraft:diamond_sword"), 6.0),
        ("minecraft:zombie", None, 0.0),
        (
            "minecraft:wither_skeleton",
            Some("minecraft:stone_sword"),
            4.0,
        ),
        ("minecraft:skeleton", Some("minecraft:bow"), 0.0),
        ("minecraft:piglin_brute", Some("minecraft:golden_axe"), 6.0),
        ("minecraft:drowned", Some("minecraft:trident"), 8.0),
    ];
    let mut got = Vec::new();
    let ran = with_test_world(&[], |w, types| {
        for (kind, hand, _) in cases {
            let mut m = Mob::new(
                1,
                Arc::new(types.types[kind].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            m.extra.set_main_hand(hand.map(Arc::from));
            let (mut test_level, mut events) = (crate::health::TestLevel::new(0), Vec::new());
            let mut cx = Cx {
                w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            do_hurt_target(&mut m, Who::Player, &mut cx);
            got.push((
                m.attrs.attack_damage,
                events.iter().find_map(|e| match e {
                    MobEvent::AttackPlayer(amount, ..)
                    | MobEvent::AttackPlayerWithEffect { amount, .. } => Some(*amount),
                    _ => None,
                }),
            ));
        }
    });
    if !ran {
        return;
    }
    for ((kind, hand, modifier), (base, hit)) in cases.iter().zip(got) {
        assert_eq!(hit, Some(base + modifier), "{kind} holding {hand:?}");
    }
}
