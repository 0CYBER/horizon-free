//! Replay the pinned client's small and large firework starters at both distances.
use horizon_assets::resource_source::ResourceSource;
use horizon_client_render::{
    audio::Audio,
    blocks::BlockFacts,
    particles::{FireworkExplosion, FireworkShape, ParticleEngine, ParticleLevel},
    settings::{SOUND_SOURCES, Settings},
    world::World,
};
use horizon_world::block_collision::BlockCollisionRegistry;
use std::{
    collections::{HashMap, HashSet},
    io::Write,
};

#[path = "../fixtures/empty_particle_level.rs"]
mod empty_particle_level;

fn main() {
    let mut output =
        std::fs::File::create(std::env::args_os().nth(1).expect("output path")).unwrap();
    let root = ResourceSource::indexed(Default::default());
    let camera = [0.0; 3];
    let ambient_muted = Settings::parse("soundCategory_ambient:0.0\nsoundCategory_neutral:1.0\n");
    let neutral_muted = Settings::parse("soundCategory_ambient:1.0\nsoundCategory_neutral:0.0\n");
    empty_particle_level::with_empty_particle_level(|level| {
        for x in [4.0, 24.0] {
            for shape in [FireworkShape::SmallBall, FireworkShape::LargeBall] {
                let mut particles = ParticleEngine::new(&root, &HashMap::new(), &HashSet::new());
                let mut audio = Audio::silent(&root);
                audio.capture = Some(Vec::new());
                particles.fireworks(
                    [x, 5.0, 0.0],
                    [0.0; 3],
                    vec![FireworkExplosion {
                        shape,
                        twinkle: true,
                        colors: vec![0xff0000],
                        ..Default::default()
                    }],
                    camera,
                    true,
                );
                for _ in 0..20 {
                    particles.tick(level);
                    for (name, at, volume, pitch, delayed) in particles.sounds.drain(..) {
                        assert!(delayed);
                        audio.play_distance_delayed(name, at, volume, pitch, camera);
                    }
                }
                let capture = audio.capture.as_ref().unwrap();
                assert_eq!(capture.len(), 2);
                for sound in capture {
                    let source = SOUND_SOURCES[sound.source];
                    writeln!(output, "{} {source}", sound.event).unwrap();
                    assert_eq!(ambient_muted.final_volume(source), 0.0, "{}", sound.event);
                    assert_eq!(neutral_muted.final_volume(source), 1.0, "{}", sound.event);
                }
            }
        }
    });

    // These non-particle events guard Horizon's fallback, outside the Starter comparison.
    let mut audio = Audio::silent(&root);
    audio.capture = Some(Vec::new());
    for event in [
        "minecraft:entity.firework_rocket.launch",
        "minecraft:entity.firework_rocket.shoot",
    ] {
        audio.play(event, Some(camera), 1.0, 1.0);
        let sound = audio.capture.as_mut().unwrap().pop().unwrap();
        assert_eq!(SOUND_SOURCES[sound.source], "neutral", "{event}");
    }
}
