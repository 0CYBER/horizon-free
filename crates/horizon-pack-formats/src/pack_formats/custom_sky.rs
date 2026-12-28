//! OptiFine custom skies (`horizon_optifine::sky`) on the engine's sky layers
//! ([`horizon_client_render::custom_sky`]): a pack's layers with their decoded textures, read once with the pack,
//! and each frame's choice of layers, their brightness and rotation. A pack without
//! `optifine/sky` has none, and the sky stays vanilla.

use horizon_client_render::resource_source::ResourceSource;
use std::collections::HashMap;

use glam::{Mat4, Vec3};
use horizon_optifine::sky::{Blend, Conditions, Now, Skies, SkyLayer, Transition};

use horizon_client_render::custom_sky::{self as engine, Draw, Image, SkyLayers, State};

/// The pack's layers, by world, each with its texture's place in `images`. Layers with the same
/// texture share it.
#[derive(Default)]
pub struct CustomSky {
    worlds: Vec<(i32, Vec<(SkyLayer, u16)>)>,
    pub images: Vec<Image>,
}

/// Textures past this many texels in all are left out (a skybox is a few megapixels at most).
const TEXEL_BUDGET: u64 = 64 << 20;

/// Layers past this many, over all worlds, are left out: each is looked at every frame, and its texture is
/// one on the GPU.
const MAX_LAYERS: usize = 1024;

impl CustomSky {
    /// The custom skies of the overlay at `root`. A layer whose texture does not decode is
    /// dropped with a warning.
    pub fn load(root: &ResourceSource) -> Self {
        Self::load_with_budget(root, TEXEL_BUDGET)
    }

    fn load_with_budget(root: &ResourceSource, budget: u64) -> Self {
        let skies = Skies::scan(root);
        let mut out = Self::default();
        let mut texels = 0u64;
        let mut count = 0;
        let mut left_out = 0;
        // Each texture is read once; `None` is one that is left out.
        let mut images: HashMap<String, Option<u16>> = HashMap::new();
        for (world, sky) in skies.worlds {
            let mut layers = Vec::new();
            for layer in sky.layers {
                if count == MAX_LAYERS {
                    left_out += 1;
                    continue;
                }
                count += 1;
                if let Some(&image) = images.get(&layer.source) {
                    layers.extend(image.map(|image| (layer, image)));
                    continue;
                }
                let mut image = None;
                // The budget is checked from the PNG header, before the texture is read or
                // decoded: a pack of distinct skyboxes far past it would otherwise decode
                // every one only to drop it. A texture already loaded above still draws.
                if texels == budget {
                    log::warn!("{}: past the custom sky's texture budget", layer.source);
                } else {
                    match root.read_head(&layer.source, 24) {
                        Ok(head)
                            if horizon_client_render::hud::png_bytes_size(&head).is_some_and(
                                |(width, height)| {
                                    u64::from(width) * u64::from(height) > budget - texels
                                },
                            ) =>
                        {
                            log::warn!("{}: past the custom sky's texture budget", layer.source);
                        }
                        Ok(_) => {
                            match root
                                .read(&layer.source)
                                .map_err(Into::into)
                                .and_then(|bytes| {
                                    horizon_client_render::hud::decode_image_bytes(&bytes)
                                }) {
                                Ok((width, height, rgba))
                                    if u64::from(width) * u64::from(height) <= budget - texels =>
                                {
                                    texels += u64::from(width) * u64::from(height);
                                    // Under MAX_LAYERS, so it fits.
                                    image = Some(out.images.len() as u16);
                                    out.images.push(Image {
                                        width,
                                        height,
                                        rgba,
                                    });
                                }
                                Ok(_) => log::warn!(
                                    "{}: past the custom sky's texture budget",
                                    layer.source
                                ),
                                Err(e) => log::warn!("{}: {e:#}", layer.source),
                            }
                        }
                        Err(e) => log::warn!("{}: {e}", layer.source),
                    }
                }
                images.insert(layer.source.clone(), image);
                layers.extend(image.map(|image| (layer, image)));
            }
            if !layers.is_empty() {
                out.worlds.push((world, layers));
            }
        }
        if left_out > 0 {
            log::warn!("custom sky: {left_out} layers past the first {MAX_LAYERS} are left out");
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.worlds.is_empty()
    }
}

/// The engine's sky blend for OptiFine's.
fn blend(blend: Blend) -> engine::Blend {
    match blend {
        Blend::Add => engine::Blend::Add,
        Blend::Subtract => engine::Blend::Subtract,
        Blend::Multiply => engine::Blend::Multiply,
        Blend::Dodge => engine::Blend::Dodge,
        Blend::Burn => engine::Blend::Burn,
        Blend::Screen => engine::Blend::Screen,
        Blend::Replace => engine::Blend::Replace,
        Blend::Overlay => engine::Blend::Overlay,
        Blend::Alpha => engine::Blend::Alpha,
    }
}

impl SkyLayers for CustomSky {
    fn images(&self) -> &[Image] {
        &self.images
    }

    /// Whether `world` has layers (`0` the Overworld, `1` the End).
    fn has(&self, world: i32) -> bool {
        self.worlds.iter().any(|(w, _)| *w == world)
    }

    /// The layers whose conditions hold, eased over their `transition`, at the brightness of
    /// their fade times.
    fn draws(
        &self,
        world: i32,
        conditions: &engine::Conditions,
        sun_turns: f32,
        seconds: f32,
        state: &mut State,
        out: &mut Vec<Draw>,
    ) {
        let conditions = &Conditions {
            day_time: conditions.day_time,
            weather: match conditions.weather {
                engine::Weather::Clear => Now::Clear,
                engine::Weather::Rain => Now::Rain,
                engine::Weather::Thunder => Now::Thunder,
            },
            biome: conditions.biome,
            y: conditions.y,
        };
        out.clear();
        let Some((_, layers)) = self.worlds.iter().find(|(w, _)| *w == world) else {
            state.world = None;
            return;
        };
        // A new world (or pack) starts each layer where its conditions put it: no fade in.
        let snap = state.world != Some(world) || state.eased.len() != layers.len();
        if snap {
            state.world = Some(world);
            state.eased.clear();
            state.eased.resize(layers.len(), 0.0);
        }
        for ((layer, image), eased) in layers.iter().zip(&mut state.eased) {
            let target = if layer.shows(conditions) { 1.0 } else { 0.0 };
            let shown = if snap {
                *eased = target;
                target
            } else {
                let mut t = Transition { value: *eased };
                *eased = t.step(target, seconds, layer.transition);
                *eased
            };
            let brightness = shown * layer.brightness(conditions.day_time);
            if brightness <= 0.0 {
                continue;
            }
            let turns = layer.turns(conditions.day_time, sun_turns);
            let rotation = if turns == 0.0 {
                Mat4::IDENTITY
            } else {
                Mat4::from_axis_angle(Vec3::from_array(layer.axis), turns * std::f32::consts::TAU)
            };
            out.push(Draw {
                image: *image,
                blend: blend(layer.blend),
                brightness,
                rotation,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client_render::custom_sky::{Conditions, Weather};

    fn pack(files: &[(&str, &str)]) -> (std::path::PathBuf, CustomSky) {
        let root = std::env::temp_dir().join(format!(
            "horizon-custom-sky-{}-{}",
            std::process::id(),
            files.len()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("assets/minecraft/optifine/sky/world0");
        std::fs::create_dir_all(&dir).unwrap();
        let png = {
            let mut bytes = Vec::new();
            let mut encoder = png::Encoder::new(&mut bytes, 6, 4);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer
                .write_image_data(&[255, 0, 0, 255].repeat(24))
                .unwrap();
            writer.finish().unwrap();
            bytes
        };
        for (name, text) in files {
            std::fs::write(dir.join(format!("{name}.properties")), text).unwrap();
            std::fs::write(dir.join(format!("{name}.png")), &png).unwrap();
        }
        let sky = CustomSky::load(&ResourceSource::directory(root.clone()));
        (root, sky)
    }

    fn noon(biome: &str) -> Conditions<'_> {
        Conditions {
            day_time: 6000,
            weather: Weather::Clear,
            biome,
            y: 64,
        }
    }

    #[test]
    fn layers_ease_in_at_a_biome_border_but_not_on_arrival() {
        let (root, sky) = pack(&[
            ("sky1", "biomes=desert\ntransition=2"),
            ("sky2", "blend=alpha\nrotate=false"),
        ]);
        let _ = std::fs::remove_dir_all(root);
        assert!(sky.has(0) && !sky.has(1));
        assert_eq!(sky.images[0].width, 6);
        let (mut state, mut out) = (State::default(), Vec::new());
        sky.draws(
            0,
            &noon("minecraft:desert"),
            0.0,
            0.05,
            &mut state,
            &mut out,
        );
        assert_eq!(
            out.iter().map(|d| d.brightness).collect::<Vec<_>>(),
            [1.0, 1.0]
        );
        // Out of the desert: the first layer fades over its two seconds.
        sky.draws(0, &noon("minecraft:plains"), 0.0, 0.5, &mut state, &mut out);
        assert_eq!(out[0].brightness, 0.75);
        assert_eq!(out[1].blend, engine::Blend::Alpha);
        sky.draws(0, &noon("minecraft:plains"), 0.0, 2.0, &mut state, &mut out);
        assert_eq!(out.len(), 1, "a dark layer is not drawn");
        assert_eq!(out[0].image, 1);
        // Into the End, which has no layers, and back: no fade.
        sky.draws(1, &noon("minecraft:desert"), 0.0, 0.0, &mut state, &mut out);
        assert!(out.is_empty());
        sky.draws(0, &noon("minecraft:desert"), 0.0, 0.0, &mut state, &mut out);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn layers_share_a_texture_and_stop_at_the_cap() {
        let root =
            std::env::temp_dir().join(format!("horizon-custom-sky-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sky = root.join("assets/minecraft/optifine/sky");
        for world in ["world0", "world1"] {
            std::fs::create_dir_all(sky.join(world)).unwrap();
        }
        for (name, grey) in [("a", 1), ("b", 2)] {
            let file = std::fs::File::create(sky.join(format!("{name}.png"))).unwrap();
            let mut encoder = png::Encoder::new(file, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[grey, grey, grey, 255]).unwrap();
        }
        let layer = |world: &str, i: usize, name: &str| {
            std::fs::write(
                sky.join(format!("{world}/sky{i}.properties")),
                format!("source=optifine/sky/{name}.png"),
            )
            .unwrap();
        };
        for i in 1..MAX_LAYERS {
            layer("world0", i, "a");
        }
        for i in 1..=3 {
            layer("world1", i, "b");
        }
        let sky = CustomSky::load(&ResourceSource::directory(root.clone()));
        let _ = std::fs::remove_dir_all(root);
        assert_eq!(sky.images.len(), 2);
        let (mut state, mut out) = (State::default(), Vec::new());
        let c = noon("minecraft:plains");
        sky.draws(0, &c, 0.0, 0.0, &mut state, &mut out);
        assert_eq!(out.len(), MAX_LAYERS - 1);
        assert!(out.iter().all(|draw| draw.image == 0));
        // Only one of the second world's layers is under the cap, and it draws its own texture.
        sky.draws(1, &c, 0.0, 0.0, &mut state, &mut out);
        assert_eq!(out.iter().map(|draw| draw.image).collect::<Vec<_>>(), [1]);
        assert_eq!(sky.images[1].rgba[0], 2);
    }

    #[test]
    fn a_layer_turns_west_like_the_sun() {
        let (root, sky) = pack(&[("sky1", "")]);
        let _ = std::fs::remove_dir_all(root);
        let (mut state, mut out) = (State::default(), Vec::new());
        // A quarter turn after noon (sunset): the skybox's zenith has gone down to the west.
        let c = Conditions {
            day_time: 12000,
            ..noon("minecraft:plains")
        };
        sky.draws(0, &c, 0.25, 0.0, &mut state, &mut out);
        let up = out[0].rotation.transform_vector3(Vec3::Y);
        assert!((up - Vec3::NEG_X).length() < 1e-5, "{up}");
    }

    /// The warnings `run` emits on this thread, as in the renderer's test log capture.
    fn capture<T>(run: impl FnOnce() -> T) -> (T, Vec<String>) {
        thread_local! {
            static WARNINGS: std::cell::RefCell<Vec<String>> =
                const { std::cell::RefCell::new(Vec::new()) };
        }
        struct Logger;
        impl log::Log for Logger {
            fn enabled(&self, _: &log::Metadata<'_>) -> bool {
                true
            }
            fn log(&self, record: &log::Record<'_>) {
                if record.level() == log::Level::Warn {
                    WARNINGS.with(|lines| lines.borrow_mut().push(record.args().to_string()));
                }
            }
            fn flush(&self) {}
        }
        static LOGGER: Logger = Logger;
        static INIT: std::sync::Once = std::sync::Once::new();
        INIT.call_once(|| {
            log::set_logger(&LOGGER).expect("test log capture");
            log::set_max_level(log::LevelFilter::Warn);
        });
        WARNINGS.with(|lines| lines.borrow_mut().clear());
        let result = run();
        (result, WARNINGS.with(|lines| lines.take()))
    }

    #[test]
    fn textures_past_the_budget_are_left_out_without_decoding() {
        let root =
            std::env::temp_dir().join(format!("horizon-custom-sky-budget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("assets/minecraft/optifine/sky/world0");
        std::fs::create_dir_all(&dir).unwrap();
        let png = |width: u32, height: u32| {
            let mut bytes = Vec::new();
            let mut encoder = png::Encoder::new(&mut bytes, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer
                .write_image_data(&[255, 0, 0, 255].repeat((width * height) as usize))
                .unwrap();
            writer.finish().unwrap();
            bytes
        };
        // A PNG header claiming 20x20 and nothing after it: decoding it would fail, so a
        // budget warning for it proves it was left out from the header alone.
        let mut header_only = b"\x89PNG\r\n\x1a\n".to_vec();
        header_only.extend_from_slice(&13u32.to_be_bytes());
        header_only.extend_from_slice(b"IHDR");
        header_only.extend_from_slice(&20u32.to_be_bytes());
        header_only.extend_from_slice(&20u32.to_be_bytes());
        for (name, properties, texture) in [
            ("sky1", "", Some(png(6, 4))),
            ("sky2", "", Some(header_only)),
            ("sky3", "", Some(png(6, 4))),
            ("sky4", "source=./sky3.png", None),
            ("sky5", "", Some(png(1, 1))),
            ("sky6", "source=./sky1.png", None),
        ] {
            std::fs::write(dir.join(format!("{name}.properties")), properties).unwrap();
            if let Some(texture) = texture {
                std::fs::write(dir.join(format!("{name}.png")), texture).unwrap();
            }
        }
        // Two 6x4 textures fill the budget exactly: sky2 is past what is left when it is
        // reached, sky5 comes after it is full, and the layers sharing a loaded texture
        // (sky4, sky6) still draw.
        let (sky, warnings) =
            capture(|| CustomSky::load_with_budget(&ResourceSource::directory(root.clone()), 48));
        let _ = std::fs::remove_dir_all(root);
        assert_eq!(
            warnings,
            [
                "assets/minecraft/optifine/sky/world0/sky2.png: \
                 past the custom sky's texture budget",
                "assets/minecraft/optifine/sky/world0/sky5.png: \
                 past the custom sky's texture budget",
            ]
        );
        assert_eq!(sky.images.len(), 2);
        let (mut state, mut out) = (State::default(), Vec::new());
        sky.draws(0, &noon("minecraft:plains"), 0.0, 0.0, &mut state, &mut out);
        assert_eq!(
            out.iter().map(|draw| draw.image).collect::<Vec<_>>(),
            [0, 1, 1, 0]
        );
    }
}
