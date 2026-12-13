//! #21117: a hurting projectile in a chunk that is gone is discarded on
//! the server (`AbstractHurtingProjectile.tick`), not frozen outside the
//! ticking area until the chunk returns.
use super::*;
use horizon_client::{chunk::Chunk, projectiles::Projectile};
use std::sync::Arc;

fn fireball(at: Vec3, velocity: Vec3) -> Projectile {
    let mut p = Projectile::new(ProjectileKind::SmallFireball, at, None);
    p.velocity = velocity;
    p
}

/// A fireball spawned in a loaded chunk ticks on; one in a chunk that was
/// never loaded is discarded by the same pass.
#[test]
#[ignore = "daily"]
fn a_fireball_in_a_gone_chunk_is_discarded_not_frozen() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.spawn_mob_projectile(fireball(Vec3::new(0.5, 64.0, 0.5), Vec3::new(0.1, 0.0, 0.0)));
        let loaded_id = game.creatures.projectiles.last().unwrap().id;
        game.spawn_mob_projectile(fireball(
            Vec3::new(1000.5, 64.0, 1000.5),
            Vec3::new(0.1, 0.0, 0.0),
        ));
        let gone_id = game.creatures.projectiles.last().unwrap().id;

        game.tick_projectiles_now().unwrap();

        let ids: Vec<u32> = game.creatures.projectiles.iter().map(|p| p.id).collect();
        assert!(ids.contains(&loaded_id), "the loaded fireball ticked on: {ids:?}");
        assert!(!ids.contains(&gone_id), "the chunkless fireball was discarded: {ids:?}");
    });
}