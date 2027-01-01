use super::*;
use crate::mobs::world::{test_player, with_test_world};
use std::sync::Arc;

/// `SulfurCube.playerPush` is `playSound(pushSound)`: volume and pitch 1 at
/// the cube's feet, nothing from a silent cube.
#[test]
#[ignore = "daily"]
fn a_pushed_cube_sounds_at_its_feet_unless_silent() {
    test_archetype_items();
    with_test_world(&[], |w, types| {
        let mut w = w.clone();
        let mut player = test_player(Vec3::new(-0.5, 64.25, 0.5));
        player.velocity = Vec3::new(1.0, 0.0, 0.0);
        w.player = Some(player);
        for silent in [false, true] {
            let kind = Arc::new(types.types["minecraft:sulfur_cube"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.25, 0.5), 0.0);
            m.silent = silent;
            m.extra.set_body(Some("minecraft:dirt".into()));
            let mut events = Vec::new();
            ai_step(&mut m, &w, &mut events);
            let heard: Vec<_> = events
                .into_iter()
                .filter_map(|e| match e {
                    MobEvent::Sound(name, at, volume, pitch) => Some((name, at, volume, pitch)),
                    _ => None,
                })
                .collect();
            let expected = [(
                "entity.sulfur_cube.regular.push",
                [0.5, 64.25, 0.5],
                1.0,
                1.0,
            )];
            assert_eq!(heard, expected[usize::from(silent)..], "silent: {silent}");
        }
    });
}
