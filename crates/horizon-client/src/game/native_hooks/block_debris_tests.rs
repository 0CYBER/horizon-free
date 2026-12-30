#![cfg(test)]
use crate::game::{
    Game, execution_role::ExecutionRole, native_entity_refs::tests::with_client_game,
};
use horizon_client::{chunk::Chunk, particles::ParticleLevel};
use horizon_core::position::BlockPos;
use horizon_world::level::LevelEvent;
use mod_api::{
    AddDestroyEffectsEvent, AddHitEffectsEvent, BlockPart, ClientHost, Direction, Hooks, ModEntry,
    Registrar,
};
use std::sync::Arc;

struct Finish;
#[mod_api::horizon_part]
impl BlockPart for Finish {
    fn add_hit_effects(&self, _: &mut dyn ClientHost, event: &mut AddHitEffectsEvent<'_>) {
        let (sprite, tint) = event.material.as_ref().unwrap();
        if event.face == Direction::East {
            *event.material = Some(("fixture:missing".into(), 0));
        } else if event.pos.x == 5 && event.face == Direction::West && *tint == 0xffffff {
            *event.material = match sprite.as_str() {
                "block/glass" => Some(("block/gold_block".into(), 0xff0000)),
                "block/stone" => None,
                _ => return,
            };
        }
    }

    fn add_destroy_effects(&self, _: &mut dyn ClientHost, event: &mut AddDestroyEffectsEvent<'_>) {
        let (sprite, _) = event.material.as_ref().unwrap();
        *event.material = match sprite.as_str() {
            "block/glass" => None,
            "block/stone" => Some(("block/gold_block".into(), 0xff0000)),
            _ => return,
        };
    }
}

struct Register;
#[mod_api::__subscriptions]
impl Hooks for Register {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        for name in ["minecraft:glass", "minecraft:stone"] {
            let block = r.block_key(name);
            r.block_part(block, Finish);
        }
    }
}

// Terrain particles arrive in the pending queue. Check what actually reaches the renderer.
fn check_debris(game: &mut Game<'_>, count: usize, sprite: &str, color: u32) {
    game.particles.tick(&ParticleLevel {
        world: &game.world,
        facts: game.res.facts(),
        collision: game.collision,
        player: None,
        cached_chunk: std::cell::Cell::new(None),
    });
    assert_eq!(game.particles.len(), count);
    let mut vertices = Vec::new();
    game.particles.render(
        glam::DVec3::new(4.0, 63.5, 4.5),
        glam::Quat::IDENTITY,
        1.0,
        &|_| 15,
        &mut vertices,
    );
    assert_eq!(vertices.len(), count * 4);
    let rect = &game.gui.atlas.sprites[sprite];
    for v in &vertices {
        assert!((rect.u0..=rect.u1).contains(&v.uv[0]));
        assert!((rect.v0..=rect.v1).contains(&v.uv[1]));
        assert_eq!(v.color, color);
    }
    let first = game.particles.live().next().map(|p| {
        let p = game.particles.snapshot(p);
        (p.quad.unwrap().sprite, p.position)
    });
    println!(
        "{} vertices, first: {first:?}, sounds: {:?}",
        vertices.len(),
        game.audio.heard
    );
    game.particles.clear();
    game.audio.heard.clear();
}

#[test]
#[ignore = "daily"]
fn parts_change_mining_and_break_quads_without_changing_sound() {
    let mods = vec![ModEntry::new("finish", Box::new(Register))];
    mod_platform::testing::with_mods(mods.into(), || {
        with_client_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let pos = BlockPos::new(5, 63, 4);
            let registry = &game.pack.assets.registry;
            let glass = registry.default_state("minecraft:glass").unwrap();
            let stone = registry.default_state("minecraft:stone").unwrap();
            game.audio.record_heard = true;
            game.particles.clear();
            for (state, hits, burst, sound) in [
                (glass, 1, 0, "minecraft:block.glass.break"),
                (stone, 0, 64, "minecraft:block.stone.break"),
            ] {
                game.world.set(5, 63, 4, state).unwrap();
                game.breaking_block_effects([5, 63, 4], [-1, 0, 0], true);
                assert_eq!(game.audio.heard.values().sum::<u32>(), 1);
                check_debris(game, hits, "block/gold_block", 0xff000099);

                game.level_events.push(LevelEvent::LevelEvent {
                    id: 2001,
                    pos,
                    data: state.0 as i32,
                    source: None,
                });
                game.process_level_events().unwrap();
                assert_eq!(game.audio.heard.len(), 1);
                assert_eq!(game.audio.heard.get(sound), Some(&1));
                check_debris(game, burst, "block/gold_block", 0xff000099);
            }

            game.world.set(5, 63, 4, glass).unwrap();
            game.predict_break([5, 63, 4], glass, 1);
            assert_eq!(
                game.audio.heard.get("minecraft:block.glass.break"),
                Some(&1)
            );
            check_debris(game, 0, "block/glass", 0);

            game.settings.extras.hide_block_particles = true;
            game.crack_particle([5, 63, 4], [-1, 0, 0], glass);
            game.destroy_particles([5, 63, 4], stone);
            check_debris(game, 0, "block/gold_block", 0);

            game.settings.extras.hide_block_particles = false;
            // An unresolvable replacement keeps the block's own sprite and tint.
            game.crack_particle([5, 63, 4], [1, 0, 0], stone);
            check_debris(game, 1, "block/stone", 0xff999999);

            game.options.execution_role = ExecutionRole::IntegratedServer;
            game.crack_particle([5, 63, 4], [-1, 0, 0], stone);
            check_debris(game, 1, "block/stone", 0xff999999);
        });
    });
}
