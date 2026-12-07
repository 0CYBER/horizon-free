//! `ThrownEgg.onHit` places each chick at the egg's hit point, then runs
//! `Entity.fudgePositionAfterSizeChange(ZERO_SIZED_DIMENSIONS)`: the chick's
//! centre may move anywhere in a chick-sized box around that point to free
//! space (`Level.findFreePosition`). With no free space it returns false and
//! the chick is not added.
use super::*;
use std::sync::Arc;

/// A stone ceiling at y = 2 over the column x, z in 0..4, and a stone cube
/// with its middle block at (8, 8, 8) surrounded on every side.
fn ceiling_and_cube(
    world: &mut crate::world::World,
    registry: &horizon_world::registry::BlockRegistry,
) {
    world
        .chunks
        .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
    let stone = registry.default_state("minecraft:stone").unwrap();
    for x in 0..4 {
        for z in 0..4 {
            world.set(x, 2, z, stone).unwrap();
        }
    }
    for x in 7..10 {
        for y in 7..10 {
            for z in 7..10 {
                world.set(x, y, z, stone).unwrap();
            }
        }
    }
}

#[test]
fn an_egg_chick_moves_out_of_the_ceiling_or_fails_with_no_room() {
    let ran = crate::mobs::world::with_built_test_world(&[], ceiling_and_cube, |w, types| {
        let kind = Arc::new(types.types["minecraft:chicken"].clone());
        let chick = |at: Vec3| {
            let mut c = Mob::new(1, kind.clone(), at, 0.0);
            c.extra.age = -24000;
            c
        };
        // An egg that struck the ceiling's underside: the chick hangs just
        // below it, its head touching the ceiling.
        let mut c = chick(Vec3::new(1.5, 2.0, 1.5));
        let (_, h, _) = c.dims();
        assert!(h > 0.0 && h < 0.7, "a baby's box: {h}");
        assert!(c.fudge_position_after_size_change(w, 0.0, 0.0));
        assert!(
            (c.position.y - (2.0 - h)).abs() < 1.0e-6,
            "{:?}",
            c.position
        );
        assert!((c.position.x - 1.5).abs() < 1.0e-9);
        assert!((c.position.z - 1.5).abs() < 1.0e-9);
        // Inside solid stone with no free spot within a chick's size.
        let at = Vec3::new(8.5, 8.5, 8.5);
        let mut c = chick(at);
        assert!(!c.fudge_position_after_size_change(w, 0.0, 0.0));
        assert_eq!(c.position, at);
    });
    let _ = ran;
}
