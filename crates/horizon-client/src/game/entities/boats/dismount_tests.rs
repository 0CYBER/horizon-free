//! `AbstractBoat.getDismountLocationForPassenger` in a real level: the spot
//! ahead of the rider stands on the block's collision top (#20813).
use super::*;
use horizon_client::{motion::PlayerMotion, pose::Pose};

/// A boat on stone beside a bottom slab: the rider facing the slab gets out
/// on its top at y 64.5, not at its bottom.
#[test]
#[ignore = "daily"]
fn getting_out_of_a_boat_facing_a_slab_stands_on_the_slab() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let slab = registry.default_state("minecraft:stone_slab").unwrap();
        for x in 6..=11 {
            for z in 6..=10 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
        game.world.set(9, 64, 8, slab).unwrap();
        game.boats
            .push(Boat::new(12, "oak".into(), Vec3::new(8.5, 64.0, 8.5), 0.0));
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.5, 8.5)).unwrap());
        game.riding = Some(12);
        // Facing east, toward the slab.
        game.yaw = -90.0;
        game.dismount(0);
        assert_eq!(game.riding, None);
        let p = game.player.as_ref().unwrap();
        assert_eq!(p.position.y, 64.5, "{:?}", p.position);
        assert!((p.position.x - 9.772_27).abs() < 1.0e-4, "{:?}", p.position);
        assert_eq!(p.pose, Pose::Standing);
    });
}
