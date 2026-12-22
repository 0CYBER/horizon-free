use super::*;
use crate::mobs::world::{with_built_test_world, with_test_world};
use std::sync::Arc;

/// The block the foal's navigation path ends on after one `ai_step`, with
/// the foal at x = 0.5 on a stone floor and `others` (name, x, bred)
/// standing on the same floor.
fn target_pos(foal: (bool, bool, bool), others: &[(&str, f64, bool)]) -> Option<Option<[i32; 3]>> {
    let (bred, baby, eating) = foal;
    let mut built = None;
    with_test_world(&[], |_, types| {
        let mob = |id: u32, name: &str, at: Vec3| {
            let mut m = Mob::new(id, Arc::new(types.types[name].clone()), at, 0.0);
            m.on_ground = true;
            m
        };
        let seen: Vec<_> = others
            .iter()
            .enumerate()
            .map(|(i, (name, x, bred))| {
                let mut m = mob(i as u32 + 2, name, Vec3::new(*x, 1.0, 0.5));
                m.extra.bred = *bred;
                m.seen(None, &crate::items::Items::empty())
            })
            .collect();
        let mut foal = mob(1, "minecraft:horse", Vec3::new(0.5, 1.0, 0.5));
        foal.extra.bred = bred;
        foal.extra.age = if baby { -24_000 } else { 0 };
        foal.extra.flag = eating;
        built = Some((foal, seen));
    });
    let (mut foal, seen) = built?;
    let mut out = None;
    with_built_test_world(
        &seen,
        |world, registry| {
            // The chunks the pathfinder looks through, over a stone floor.
            for (cx, cz) in [
                (-1, -1),
                (-1, 0),
                (-1, 1),
                (0, -1),
                (0, 0),
                (0, 1),
                (1, -1),
                (1, 0),
                (1, 1),
            ] {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in -16..32 {
                for z in -16..32 {
                    world.set(x, 0, z, stone).unwrap();
                }
            }
        },
        |w, _| {
            let mut events = Vec::new();
            ai_step(&mut foal, w, &mut events);
            out = Some(foal.ai.nav.target_pos);
        },
    );
    out
}

/// `AbstractHorse.followMommy`: a bred foal that is not eating keeps a path
/// to the nearest bred `AbstractHorse` within 16 blocks while it is more
/// than two blocks away.
#[test]
#[ignore = "daily"]
fn a_bred_foal_paths_to_the_nearest_bred_horse() {
    let Some(_) = target_pos((true, true, false), &[]) else {
        return;
    };
    assert_eq!(
        target_pos((true, true, false), &[("minecraft:horse", 6.5, true)]).unwrap(),
        Some([6, 1, 0]),
        "a bred foal walks to the grown horse"
    );
    // The nearest of two, whatever the kind.
    assert_eq!(
        target_pos(
            (true, true, false),
            &[
                ("minecraft:horse", 12.5, true),
                ("minecraft:donkey", 6.5, true)
            ]
        )
        .unwrap(),
        Some([6, 1, 0]),
        "the nearer of the herd"
    );
    // `isBred`, `isBaby` and `!isEating` on the foal itself.
    assert_eq!(
        target_pos((false, true, false), &[("minecraft:horse", 6.5, true)]).unwrap(),
        None,
        "a foal that is not bred does not follow"
    );
    assert_eq!(
        target_pos((true, false, false), &[("minecraft:horse", 6.5, true)]).unwrap(),
        None,
        "an adult does not follow"
    );
    assert_eq!(
        target_pos((true, true, true), &[("minecraft:horse", 6.5, true)]).unwrap(),
        None,
        "a foal busy eating does not follow"
    );
    // `MOMMY_TARGETING`: an AbstractHorse, and bred.
    assert_eq!(
        target_pos((true, true, false), &[("minecraft:horse", 6.5, false)]).unwrap(),
        None,
        "the grown horse must be bred too"
    );
    assert_eq!(
        target_pos((true, true, false), &[("minecraft:cow", 6.5, true)]).unwrap(),
        None,
        "another kind is no mommy"
    );
    // 16 blocks of `MOMMY_TARGETING`, and more than two away.
    assert_eq!(
        target_pos((true, true, false), &[("minecraft:horse", 20.5, true)]).unwrap(),
        None,
        "out of the 16-block range"
    );
    assert_eq!(
        target_pos((true, true, false), &[("minecraft:horse", 1.5, true)]).unwrap(),
        None,
        "already at its side"
    );
}
