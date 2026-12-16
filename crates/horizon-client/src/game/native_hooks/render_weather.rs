use super::*;

impl Game<'_> {
    /// Once a frame before vanilla's rain and snow columns are built
    /// (`WeatherEffectRenderer.render`). Client-side.
    pub(in crate::game) fn native_render_weather(
        &mut self,
        dimension: &str,
        camera: [f64; 3],
        partial: f32,
        rain: f32,
        canceled: &mut bool,
    ) {
        self.fire_render_weather(dimension, camera, partial, rain, canceled);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::chunk::Chunk;
    use mod_api::{ClientHost, Flow, Hooks, ModEntry, RenderWeatherEvent};
    use mod_platform::testing::with_mods;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    type Log = Arc<Mutex<Vec<(String, [f64; 3], f32, f32)>>>;

    struct CustomPrecipitation {
        log: Log,
        cancel: Arc<AtomicBool>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for CustomPrecipitation {
        fn render_weather(&self, _: &mut dyn ClientHost, event: &mut RenderWeatherEvent<'_>) -> Flow {
            self.log.lock().unwrap().push((
                event.dimension.to_owned(),
                event.camera,
                event.partial,
                event.rain,
            ));
            if self.cancel.load(Ordering::Relaxed) {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }

    /// Under full rain, letting the hook continue builds vanilla's rain columns and canceling
    /// builds none, while the dimension, camera, partial tick and rain level are delivered. The
    /// hook also fires when dry and when Horizon Weather is off.
    #[test]
    #[ignore = "daily"]
    fn a_mod_replaces_the_rain_and_snow_columns() {
        let log: Log = Arc::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "custom_precipitation",
            Box::new(CustomPrecipitation {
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
                // Plains: a biome where it rains (not snows) at the floor.
                let plains = game.res.biomes().id("minecraft:plains");
                let mut chunk = Chunk::empty(0, 0);
                for qx in 0..4 {
                    for qy in 30..36 {
                        for qz in 0..4 {
                            chunk.set_biome_cell(qx, qy, qz, plains);
                        }
                    }
                }
                game.world.chunks.insert((0, 0), Arc::new(chunk));
                for x in 0..16 {
                    for z in 0..16 {
                        game.world.set(x, 63, z, stone).unwrap();
                    }
                }
                let camera = glam::DVec3::new(8.5, 65.62, 8.5);
                game.world.weather.rain_level = (1.0, 1.0);
                game.settings.horizon.weather = true;
                game.settings.weather_radius = 5;

                assert!(
                    !game.frame_weather(camera, 0.5).is_empty(),
                    "uncanceled rainy frame builds vanilla rain columns"
                );
                cancel.store(true, Ordering::Relaxed);
                assert!(
                    game.frame_weather(camera, 0.25).is_empty(),
                    "canceled rainy frame builds no rain columns"
                );

                // Dry with Horizon Weather off: the hook still fires with rain 0.0.
                cancel.store(false, Ordering::Relaxed);
                game.world.weather.rain_level = (0.0, 0.0);
                game.settings.horizon.weather = false;
                assert!(game.frame_weather(camera, 0.75).is_empty());

                let eye = [8.5, 65.62, 8.5];
                assert_eq!(
                    *log.lock().unwrap(),
                    vec![
                        ("minecraft:overworld".into(), eye, 0.5, 1.0),
                        ("minecraft:overworld".into(), eye, 0.25, 1.0),
                        ("minecraft:overworld".into(), eye, 0.75, 0.0),
                    ]
                );
            });
        });
    }
}
