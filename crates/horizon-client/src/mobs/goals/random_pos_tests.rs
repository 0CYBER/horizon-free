use super::*;
use horizon_core::random::{EntityRandom, LegacyRandom};

/// A grass shelf: grass at y63 over the chunks around the origin, air
/// above and below, so the only standable cells near the origin are the
/// grass tops at y64.
fn grass_shelf(world: &mut crate::world::World, registry: &horizon_world::registry::BlockRegistry) {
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
    let grass = registry.default_state("minecraft:grass_block").unwrap();
    for x in -16..16 {
        for z in -16..16 {
            world.set(x, 63, z, grass).unwrap();
        }
    }
}

/// `LandRandomPos.getPos` on grass: the first valid attempt scores the
/// animal ceiling (10.0 on grass), yet all ten attempts still draw
/// their three direction ints — the spot and the RNG stream after it
/// are vanilla's.
#[test]
#[ignore = "daily"]
fn land_stroll_on_grass_draws_all_ten_attempts() {
    use crate::mobs::world::with_built_test_world;
    let mut found = 0;
    let mut ran = false;
    with_built_test_world(&[], grass_shelf, |w, types| {
        ran = true;
        let kind = Arc::new(types.types["minecraft:cow"].clone());
        for seed in 0..40_i64 {
            let mut m = Mob::with_random(
                1,
                kind.clone(),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
                EntityRandom::own(LegacyRandom::new(seed)),
            );
            // LandRandomPos's ten attempts (2h+1 = 21, 2v+1 = 15); a
            // homeless cow's `toward` draws nothing.
            let mut expected = m.random.clone();
            for _ in 0..10 {
                let _ = expected.next_int_bound(21);
                let _ = expected.next_int_bound(15);
                let _ = expected.next_int_bound(21);
            }
            let pos = m.land_random_pos(w, 10, 7);
            let probe = |r: &mut LegacyRandom| {
                (0..4)
                    .map(|_| r.next_int_bound(1 << 20).unwrap_or(0))
                    .collect::<Vec<_>>()
            };
            let draws = (probe(&mut m.random), probe(&mut expected));
            assert_eq!(
                draws.0, draws.1,
                "seed {seed}: the stroll must draw what vanilla's ten attempts draw"
            );
            if let Some(p) = pos {
                found += 1;
                assert_eq!(p[1], 64.0, "seed {seed}: a grass-top spot");
                assert_eq!(
                    w.block_name(p[0].floor() as i32, 63, p[2].floor() as i32),
                    "minecraft:grass_block",
                    "seed {seed}: over grass"
                );
            }
        }
    });
    assert!(ran, "vanilla data is missing");
    assert!(found > 0, "some seed must stroll onto the grass");
}
