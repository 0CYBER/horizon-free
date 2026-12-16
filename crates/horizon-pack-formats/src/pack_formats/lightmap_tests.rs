//! OptiFine lightmap pictures, through the formats' `Lightmaps` as the renderer's table reads them.
use super::Formats;
use horizon_client_render::environment::Sky;
use horizon_client_render::gfx::Renderer;
use horizon_client_render::pack_hooks::{Lightmaps, PackFormats};
use horizon_client_render::resource_source::{Resource, ResourceSource};
use std::sync::Arc;

// Encode independent markers for the weather, sky and torch levels, and columns in each
// band. Non-opaque alpha must not change the RGB contributions or the output alpha.
fn picture(tag: u8, height: u32) -> Vec<u8> {
    let mut pixels = Vec::new();
    for y in 0..height as u8 {
        for x in 0..5 {
            let rgb = match y / 16 {
                0 => [tag + x * 10, y, 0],
                1 => [0, (y - 16) * 4, x * 40],
                2 => [tag + x * 10, y, 200],
                _ => [0, (y - 48) * 5, x * 40],
            };
            pixels.extend(rgb);
            pixels.push(17);
        }
    }
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 5, height);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    bytes
}

fn pack(files: impl IntoIterator<Item = (&'static str, Vec<u8>)>) -> Option<Arc<dyn Lightmaps>> {
    let resources = files
        .into_iter()
        .map(|(path, png)| (format!("assets/minecraft/{path}"), Resource::bytes(png)))
        .collect();
    Formats.lightmaps(&ResourceSource::indexed(resources))
}

#[test]
fn lightmap_rows_follow_world_weather_flash_and_night_vision() {
    let maps = pack([
        ("optifine/lightmap/world0.png", picture(10, 64)),
        ("mcpatcher/lightmap/world0.png", picture(11, 64)),
        ("optifine/lightmap/world0_rain.png", picture(50, 64)),
        ("optifine/lightmap/world0_thunder.png", picture(90, 64)),
        ("optifine/lightmap/world-1.png", picture(130, 32)),
        ("mcpatcher/lightmap/world1.png", picture(170, 32)),
    ]);
    let mut sky = Sky {
        sky_light_factor: 1.0,
        ..Sky::default()
    };
    let texel = |sky: &Sky, flicker, vision| {
        let table = Renderer::cpu_lightmap_pixels_for_test(
            maps.as_deref(),
            sky,
            0.0,
            0.0,
            vision,
            flicker,
            0.0,
        );
        table.as_chunks::<4>().0[3 * 16 + 7]
    };
    // Sky 3, block 7: day x=3 and neutral torch x=2.
    assert_eq!(texel(&sky, 0.0, 0.0), [40, 31, 80, 255]);
    sky.lightmap_weather = (1.0, 0.0);
    assert_eq!(texel(&sky, 0.0, 0.0), [80, 31, 80, 255]);
    sky.lightmap_weather = (1.0, 1.0);
    assert_eq!(texel(&sky, 0.0, 0.0), [120, 31, 80, 255]);
    assert_eq!(texel(&sky, 0.0, 1.0), [120, 70, 255, 255]);
    sky.lightmap_weather = (0.5, 0.25);
    assert_eq!(texel(&sky, 0.0, 0.0), [70, 31, 80, 255]);
    sky.lightmap_weather = (0.0, 0.0);
    sky.lightning_flash = true;
    assert_eq!(texel(&sky, 0.0, 0.0), [50, 31, 80, 255]);
    sky.lightning_flash = false;
    sky.sky_light_factor = 0.24;
    assert_eq!(texel(&sky, -0.5, 0.0), [10, 31, 0, 255]);
    sky.sky_light_factor = 0.62;
    assert_eq!(texel(&sky, 0.125, 0.0), [25, 31, 100, 255]);
    sky.lightmap_weather = (1.0, 1.0);
    sky.lightmap_world = -1;
    assert_eq!(texel(&sky, 0.5, 0.0), [145, 31, 160, 255]);
    sky.lightmap_world = 1;
    assert_eq!(texel(&sky, 0.0, 0.0), [185, 31, 80, 255]);
}

#[test]
fn lightmap_thunder_only_replaces_the_storm_fraction() {
    let maps = pack([
        ("optifine/lightmap/world0.png", picture(10, 64)),
        ("optifine/lightmap/world0_thunder.png", picture(90, 32)),
    ]);
    let table = |weather, vision| {
        let sky = Sky {
            lightmap_weather: weather,
            ..Sky::default()
        };
        Renderer::cpu_lightmap_pixels_for_test(maps.as_deref(), &sky, 0.0, 0.0, vision, 0.0, 0.0)
    };
    assert_eq!(table((1.0, 0.25), 0.0)[..4], [30, 0, 80, 255]);
    // The unused storm palette lacks vision rows but must not suppress the base ones.
    assert_eq!(table((1.0, 0.0), 1.0)[..4], [10, 32, 255, 255]);
}

#[test]
fn lightmap_without_a_matching_picture_keeps_vanilla() {
    // Weather-only images and invalid dimensions cannot activate the pack.
    assert!(
        pack([
            ("optifine/lightmap/world0.png", picture(10, 48)),
            ("optifine/lightmap/world0_rain.png", picture(50, 32)),
            ("optifine/lightmap/world1.png", vec![1, 2, 3]),
        ])
        .is_none()
    );
    let maps = pack([
        ("optifine/lightmap/world0.png", picture(10, 32)),
        ("optifine/lightmap/world0_rain.png", picture(50, 32)),
        ("optifine/lightmap/world0_thunder.png", picture(90, 31)),
    ]);
    let mut sky = Sky {
        lightmap_weather: (1.0, 1.0),
        sky_light_factor: 1.0,
        ambient_light_color: [1.0, 0.0, 0.0],
        ..Sky::default()
    };
    let table = |sky: &Sky, vision| {
        Renderer::cpu_lightmap_pixels_for_test(maps.as_deref(), sky, 0.0, 0.0, vision, 0.0, 0.0)
    };
    // Invalid thunder falls back to rain; 32-row night vision uses the vanilla ambient floor.
    assert_eq!(table(&sky, 0.0)[..4], [80, 0, 80, 255]);
    assert_eq!(table(&sky, 1.0)[..4], [255, 153, 153, 255]);
    for world in [-1, 1, 2] {
        sky.lightmap_world = world;
        assert_eq!(table(&sky, 0.0)[..4], [255, 0, 0, 255]);
    }
}
