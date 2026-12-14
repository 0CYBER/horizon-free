use super::*;

impl Game<'_> {
    /// Once per client tick before vanilla's per-tick weather effects
    /// (`ClientLevel.tickWeatherEffects`): rain splashes around the camera,
    /// smoke on lava, magma blocks and lit campfires, and the ambient rain
    /// sound. Client-side.
    pub(in crate::game) fn native_tick_weather_effects(
        &mut self,
        dimension: &str,
        game_time: i64,
        camera: [f64; 3],
        rain: f32,
        canceled: &mut bool,
    ) {
        self.fire_tick_weather_effects(dimension, game_time, camera, rain, canceled);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::chunk::Chunk;
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::Vec3;
    use mod_api::{ClientHost, Flow, Hooks, ModEntry, TickWeatherEffectsEvent};
    use mod_platform::testing::with_mods;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    type Log = Arc<Mutex<Vec<(String, i64, [f64; 3], f32)>>>;

    struct CustomWeather {
        log: Log,
        cancel: Arc<AtomicBool>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for CustomWeather {
        fn tick_weather_effects(
            &self,
            _: &mut dyn ClientHost,
            event: &mut TickWeatherEffectsEvent<'_>,
        ) -> Flow {
            self.log.lock().unwrap().push((
                event.dimension.to_owned(),
                event.game_time,
                event.camera,
                event.rain,
            ));
            if self.cancel.load(Ordering::Relaxed) {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }

    /// Under rain over a stone floor in a rainy biome, letting the hook continue
    /// spawns vanilla rain splashes and advances the rain sound timer; canceling
    /// skips both while still delivering the dimension, game time, camera and
    /// rain level. The hook also fires when dry and when Horizon Weather is off.
    #[test]
    #[ignore = "daily"]
    fn a_mod_takes_the_weather_effects_over() {
        let log: Log = Arc::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "custom_weather",
            Box::new(CustomWeather {
                log: log.clone(),
                cancel: cancel.clone(),
            }),
        )]
        .into();
        with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                for x in 0..16 {
                    for z in 0..16 {
                        game.world.set(x, 63, z, stone).unwrap();
                    }
                }
                game.player =
                    Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap());
                let expected_eye = game.eye_position().unwrap();
                game.world.weather.rain_level = (1.0, 1.0);
                game.settings.horizon.weather = true;
                game.settings.particles = 0;
                game.settings.weather_radius = 5;
                game.particles.requested = Some(Vec::new());

                // Uncanceled: vanilla rain splashes spawn and the rain sound timer moves.
                game.world.game_time = 42;
                game.rain_sound_time = 0;
                game.tick_particle_spawns();
                assert!(
                    !game.particles.requested.as_ref().unwrap().is_empty(),
                    "uncanceled rain tick spawns vanilla splash particles"
                );
                assert_eq!(
                    game.rain_sound_time, 1,
                    "uncanceled rain tick advances rain_sound_time"
                );

                // Canceled: no vanilla splashes and rain_sound_time stays unmoved.
                cancel.store(true, Ordering::Relaxed);
                game.particles.requested.as_mut().unwrap().clear();
                game.world.game_time = 43;
                game.rain_sound_time = 2;
                game.tick_particle_spawns();
                assert!(
                    game.particles.requested.as_ref().unwrap().is_empty(),
                    "canceled rain tick spawns no vanilla splash particles"
                );
                assert_eq!(
                    game.rain_sound_time, 2,
                    "canceled rain tick leaves rain_sound_time unchanged"
                );

                // Dry tick with Horizon Weather off: the hook still fires with rain 0.0.
                game.world.weather.rain_level = (0.0, 0.0);
                game.settings.horizon.weather = false;
                game.world.game_time = 44;
                game.tick_particle_spawns();

                assert_eq!(
                    *log.lock().unwrap(),
                    vec![
                        ("minecraft:overworld".into(), 42, expected_eye, 1.0),
                        ("minecraft:overworld".into(), 43, expected_eye, 1.0),
                        ("minecraft:overworld".into(), 44, expected_eye, 0.0),
                    ]
                );
            });
        });
    }
}
