//! #20758: `VillageSiege.trySpawn` finalizes its zombie where `new Zombie`
//! stands, the world origin, so it rolls against the origin's local
//! difficulty, not the siege spot's.
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::chunk::Chunk;
use horizon_core::random::{LegacyRandom, LevelRandom, RandomSource};
use horizon_world::food::Difficulty;
use std::sync::Arc;

/// `Mob.finalizeSpawn`'s follow-range and left-handed draws, then
/// `Zombie.finalizeSpawn`'s loot-pickup roll (`0.55 * special`) and, after
/// the baby roll, its door-breaking roll (`special * 0.1`).
fn zombie_rolls(seed: i64, special: f32) -> (bool, bool) {
    let mut r = LegacyRandom::new(seed);
    r.triangle(0.0, 0.114_850_000_000_000_01);
    r.next_float();
    let loot = r.next_float() < 0.55 * special;
    r.next_float();
    let doors = r.next_float() < special * 0.1;
    (loot, doors)
}

#[test]
#[ignore = "daily"]
fn siege_zombie_rolls_at_the_origins_difficulty() {
    with_game(|game| {
        game.world.health_rules.difficulty = Difficulty::Hard;
        game.world.day_time = 3_600_000;
        // An old village chunk far from 0,0; the origin chunk isn't loaded.
        let village = (40, 40);
        game.world.chunks.remove(&(0, 0));
        game.world
            .chunks
            .insert(village, Arc::new(Chunk::empty(village.0, village.1)));
        game.world.inhabited.insert(village, 3_600_000);
        let at = [648.5, 64.0, 648.5];
        let origin = game.local_difficulty([0.0, 0.0, 0.0]).special();
        let spot = game.local_difficulty(at).special();
        assert_eq!((origin, spot), (0.5, 1.0));
        // A seed whose rolls tell the two difficulties apart.
        let seed = (0..1000_i64)
            .find(|&s| zombie_rolls(s, origin) != zombie_rolls(s, spot))
            .unwrap();
        game.world.random = LevelRandom::for_level(LegacyRandom::new(seed));

        let id = game.spawn_siege_zombie(at).expect("the zombie joins");

        let m = game.mobs.iter().find(|m| m.id == id).unwrap();
        assert_eq!(
            (m.extra.pick_up_loot, m.extra.can_break_doors),
            zombie_rolls(seed, origin)
        );
        assert_eq!([m.position.x, m.position.y, m.position.z], at);
        assert_eq!(m.previous, m.position);
    });
}
