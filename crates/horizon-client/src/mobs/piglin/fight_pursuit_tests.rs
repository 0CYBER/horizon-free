use super::*;
use crate::mobs::world::{test_player, with_built_test_world};
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn melee_piglins_resume_pursuit_when_they_land_against_a_wall() {
    assert!(
        with_built_test_world(
            &[],
            |world, registry| {
                let stone = registry.default_state("minecraft:stone").unwrap();
                for x in -1..=0 {
                    for z in -1..=0 {
                        world
                            .chunks
                            .insert((x, z), Arc::new(crate::chunk::Chunk::empty(x, z)));
                    }
                }
                for x in -4..=6 {
                    for z in -4..=4 {
                        world.set(x, 63, z, stone).unwrap();
                    }
                }
                for y in 64..=66 {
                    world.set(4, y, 0, stone).unwrap();
                }
                world.set(1, 64, 0, stone).unwrap();
                world.set(0, 64, 0, stone).unwrap();
                world.set(0, 65, 0, stone).unwrap();
            },
            |w, types| {
                let mut w = w.clone();
                w.player = Some(test_player(Vec3::new(0.5, 66.0, 0.5)));
                for id in ["minecraft:piglin", "minecraft:piglin_brute"] {
                    let mut m = Mob::new(
                        1,
                        Arc::new(types.types[id].clone()),
                        Vec3::new(3.699_999_9, 64.0, 0.5),
                        0.0,
                    );
                    m.extra.set_main_hand(Some("minecraft:golden_sword".into()));
                    m.ai.target = Some(Who::Player);
                    let mut level = crate::health::TestLevel::new(0);
                    let mut events = Vec::new();
                    let mut goals = std::mem::take(&mut m.ai.goals);
                    for on_ground in [false, false, true] {
                        m.on_ground = on_ground;
                        w.game_time += 1;
                        let mut cx = Cx {
                            w: &w,
                            level: &mut level.level(),
                            events: &mut events,
                        };
                        goals.tick(&mut m, &mut cx);
                        if !on_ground {
                            assert!(m.ai.nav.is_done(), "{id}: no ground path while airborne");
                        }
                    }
                    let path = m.ai.nav.path.as_ref().expect("pursuit resumes on landing");
                    assert!(
                        path.reached,
                        "{id}: the two steps reach the elevated player"
                    );
                    assert_eq!(path.target, [0, 66, 0]);
                }
            },
        ),
        "vanilla data is missing"
    );
}
