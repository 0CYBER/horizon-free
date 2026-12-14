//! horizon-rust/horizon#20683: a guest's move collides with what vanilla's server replays it
//! against in `handlePlayerPositionChange`, beyond the blocks: the entities that
//! `canBeCollidedWith` a player and the world border's walls.
use super::*;
use crate::lan::pullback::Cause;
use horizon_core::geometry::{Aabb, Vec3};

/// A stone floor with its top at y 5, over x and z 10 to 30.
fn floor(fixture: &crate::test_fixtures::Vanilla) -> World {
    let assets = &fixture.assets;
    let mut scene = World::test_scene(assets, &fixture.render, 2).unwrap();
    let stone = assets.registry.default_state("minecraft:stone").unwrap();
    for x in 10..=30 {
        for z in 10..=30 {
            scene.set(x, 4, z, stone).unwrap();
        }
    }
    scene
}

/// [`Hub::collide`] for the guest standing at (20.5, 5, 20.5) and moving to `to`.
fn collide(
    fixture: &crate::test_fixtures::Vanilla,
    colliders: &[Aabb],
    border: &crate::worldborder::WorldBorder,
    to: [f64; 3],
) -> (bool, Option<Cause>) {
    let mut world = floor(fixture);
    let (mut hub, _rx) = hub_with_a_guest();
    hub.entity_colliders = colliders.to_vec();
    hub.guests.update(0, |g| {
        (g.position, g.on_ground) = ([20.5, 5.0, 20.5], true);
    });
    let mut next_entity = 2;
    let ctx = TickCtx {
        sea_level: 63,
        world: &mut world,
        entities: &[],
        next_entity: &mut next_entity,
        spawn: [20.5, 5.0, 20.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: "minecraft:overworld",
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 1.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: Some(&fixture.collision),
        border,
        streaming: None,
    };
    let (wrongly, refusal, _) = hub.collide(0, to, &ctx);
    (wrongly, refusal)
}

#[test]
#[ignore = "daily"]
fn a_guest_walking_into_a_shulker_is_sent_back() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let border = crate::worldborder::WorldBorder::default();
    // A shulker on the floor east of the guest, its west face at x 21.5.
    let shulker = Aabb::new(Vec3::new(21.5, 5.0, 20.0), Vec3::new(22.5, 6.0, 21.0));
    // The body (0.6 wide) stops 0.1 short of x 21.3: within moved wrongly's 0.25, but the
    // target's box enters the shulker the old box was clear of.
    let into = [21.3, 5.0, 20.5];
    assert_eq!(collide(fixture, &[], &border, into), (false, None));
    assert_eq!(
        collide(fixture, &[shulker], &border, into),
        (false, Some(Cause::Entity))
    );
    // Through it: the replayed move stops at the shulker, far from the target.
    let through = [22.9, 5.0, 20.5];
    assert_eq!(
        collide(fixture, &[shulker], &border, through),
        (true, Some(Cause::MovedWrongly))
    );
}

#[test]
#[ignore = "daily"]
fn a_guest_walking_through_the_world_border_is_sent_back() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let open = crate::worldborder::WorldBorder::default();
    // x from 1 to 21: the guest's body ends 0.2 short of the border's east wall.
    let mut border = crate::worldborder::WorldBorder::default();
    border.set_center([11.0, 20.0]);
    border.set_size(20.0);
    let out = [21.5, 5.0, 20.5];
    assert_eq!(collide(fixture, &[], &open, out), (false, None));
    // The replayed move stops at the wall, 0.8 from the target.
    assert_eq!(
        collide(fixture, &[], &border, out),
        (true, Some(Cause::MovedWrongly))
    );
}
