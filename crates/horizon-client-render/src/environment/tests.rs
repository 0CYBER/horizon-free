use super::*;
use horizon_assets::resource_source::Resource;

/// The level table is global, so the tests that set it take turns.
static LEVEL_TABLE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn resolved_dimension_data_and_raw_darkening_need_no_files() {
    for (level, expected) in [(14.5, 0), (13.5, 1), (4.0, 11)] {
        let source = ResourceSource::indexed(std::collections::BTreeMap::from([(
            "data/minecraft/dimension_type/overworld.json".into(),
            Resource::bytes(
                format!(r#"{{"attributes":{{"minecraft:gameplay/sky_light_level":{level}}}}}"#)
                    .into_bytes(),
            ),
        )]));
        let environment = Environment::load(&source).unwrap();
        assert_eq!(sky_darken(&environment, 0, 0.0, 0.0), expected);
        // The sampled sky keeps the attribute's scale, as vanilla's probe prints it.
        let sky = environment.sample(&Sample::default());
        assert_eq!(sky.sky_light_level, level);
        assert!(Environment::load_dimension(&source, "missing").is_err());
    }
}

/// `SkyRenderer.extractRenderState` reads the `visual/moon_phase`
/// attribute: a dimension that sets it keeps that phase whatever the day
/// clock says, and one that sets nothing keeps `FULL_MOON` (as the Nether
/// and the End do), not `(day_time / 24000) % 8`.
#[test]
fn moon_phase_is_the_attribute_value_not_the_day_count() {
    let load = |json: &str| {
        let source = ResourceSource::indexed(std::collections::BTreeMap::from([(
            "data/minecraft/dimension_type/overworld.json".into(),
            Resource::bytes(json.as_bytes().to_vec()),
        )]));
        Environment::load(&source).unwrap()
    };
    let pinned = load(r#"{"attributes":{"minecraft:visual/moon_phase":"new_moon"}}"#);
    for day_time in [0, 24_000, 5 * 24_000] {
        let sky = pinned.sample(&Sample {
            day_time,
            ..Sample::default()
        });
        assert_eq!(sky.moon_phase, 4, "day_time {day_time}");
    }
    let plain = load(r#"{"attributes":{}}"#);
    let sky = plain.sample(&Sample {
        day_time: 5 * 24_000,
        ..Sample::default()
    });
    assert_eq!(sky.moon_phase, 0);
    // Every serialized name maps to its `MoonPhase` index (vanilla order).
    for (name, index) in [
        ("full_moon", 0),
        ("waning_gibbous", 1),
        ("third_quarter", 2),
        ("waning_crescent", 3),
        ("new_moon", 4),
        ("waxing_crescent", 5),
        ("first_quarter", 6),
        ("waxing_gibbous", 7),
    ] {
        let pinned = load(&format!(
            r#"{{"attributes":{{"minecraft:visual/moon_phase":"{name}"}}}}"#
        ));
        assert_eq!(
            pinned.sample(&Sample::default()).moon_phase,
            index,
            "{name}"
        );
    }
}

#[test]
fn layered_timeline_tags_apply_only_successful_stacks_to_the_sky() {
    use std::collections::BTreeMap;
    let file = |v: Json| Resource::bytes(v.to_string().into_bytes());
    let path = "data/minecraft/tags/timeline/sky.json";
    let dimension = "data/minecraft/dimension_type/overworld.json";
    let moon = |value| {
        file(
            serde_json::json!({"clock":"minecraft:overworld","period_ticks":24000,
        "tracks":{"minecraft:visual/moon_phase":{"keyframes":[{"ticks":0,"value":value}]}}}),
        )
    };
    let base = ResourceSource::indexed(BTreeMap::from([(
        path.into(),
        file(serde_json::json!({"values":["#missing"]})),
    )]));
    let source = ResourceSource::layered_stack(
        BTreeMap::from([
            (
                dimension.into(),
                file(serde_json::json!({"attributes":{},"timelines":"#sky"})),
            ),
            (
                path.into(),
                file(serde_json::json!({"values":[],"remove":["test:other"]})),
            ),
            (
                "data/test/tags/timeline/nested.json".into(),
                file(serde_json::json!({"values":[
            {"id":"test:moon","required":false}, {"id":"missing","required":false},"test:other"]})),
            ),
            (
                "data/test/tags/timeline/broken.json".into(),
                file(serde_json::json!({"values":["test:moon","missing"]})),
            ),
            ("data/test/timeline/moon.json".into(), moon("new_moon")),
            (
                "data/test/timeline/other.json".into(),
                moon("first_quarter"),
            ),
        ]),
        BTreeMap::from([(
            path.into(),
            vec![file(
                serde_json::json!({"replace":true,"values":["#test:nested"]}),
            )],
        )]),
        base,
    );
    let environment = Environment::load(&source).unwrap();
    assert_eq!(environment.sample(&Sample::default()).moon_phase, 4);
    let broken = Environment::with_type(
        &environment,
        &serde_json::json!({"timelines":"#test:broken"}),
    )
    .unwrap();
    assert_eq!(broken.sample(&Sample::default()).moon_phase, 0);
}

/// A moon timeline naming its own clock is sampled on that clock, not the
/// day clock (`ClockManager.getInstance(timeline.clock)`), while a sample
/// with no resolver keeps reading the day clock.
#[test]
fn a_moon_timeline_reads_the_clock_it_names() {
    let file = |json: &str| Resource::bytes(json.as_bytes().to_vec());
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([
        (
            "data/minecraft/dimension_type/overworld.json".into(),
            file(r#"{"attributes":{},"timelines":["test:tide"]}"#),
        ),
        (
            "data/test/timeline/tide.json".into(),
            file(
                r#"{"clock":"test:tide","period_ticks":192000,"tracks":{"minecraft:visual/moon_phase":
                    {"keyframes":[{"ticks":0,"value":"new_moon"},{"ticks":24000,"value":"first_quarter"}]}}}"#,
            ),
        ),
    ]));
    let environment = Environment::load(&source).unwrap();
    // The tide clock is at 0 while the day clock is a day on: new moon.
    let tide = |_: &str| 0;
    let sky = environment.sample(&Sample {
        day_time: 24_000,
        clock: Some(&tide),
        ..Sample::default()
    });
    assert_eq!(sky.moon_phase, 4, "the tide clock's phase, not the day's");
    // The tide clock a day on, the day clock at 0: first quarter.
    let tide = |_: &str| 24_000;
    let sky = environment.sample(&Sample {
        clock: Some(&tide),
        ..Sample::default()
    });
    assert_eq!(sky.moon_phase, 6);
    // No resolver: the day clock, as before.
    let sky = environment.sample(&Sample {
        day_time: 24_000,
        ..Sample::default()
    });
    assert_eq!(sky.moon_phase, 6);
}

#[test]
fn a_value_at_a_position_reads_the_noise_biome_over_the_dimension() {
    let file = |json: &str| Resource::bytes(json.as_bytes().to_vec());
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([
        (
            "data/minecraft/dimension_type/overworld.json".into(),
            file(r#"{"attributes":{"minecraft:visual/sky_light_factor":0.5}}"#),
        ),
        (
            "data/minecraft/worldgen/biome/plains.json".into(),
            file(r#"{"attributes":{"minecraft:visual/sky_light_factor":0.25}}"#),
        ),
    ]));
    let environment = Environment::load(&source).unwrap();
    let plains = environment.biome("minecraft:plains");
    let factor = |noise, full| match environment.value_at(
        "visual/sky_light_factor",
        &|_| 6000,
        (0.0, 0.0),
        noise,
        full,
    ) {
        Some(Value::Float(f)) => f,
        other => panic!("{other:?}"),
    };
    assert_eq!(factor(plains, None), 0.25, "the noise biome's layer");
    assert_eq!(factor(None, None), 0.5, "no biome: the dimension's value");
    // Not a full-resolution attribute: the block's zoomed biome isn't read.
    assert_eq!(factor(None, plains), 0.5);
    assert!(
        environment
            .value_at("visual/no_such_attribute", &|_| 0, (0.0, 0.0), None, None)
            .is_none()
    );
}

#[test]
fn a_value_at_a_position_reads_each_timeline_on_its_own_clock() {
    let file = |json: &str| Resource::bytes(json.as_bytes().to_vec());
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([
        (
            "data/minecraft/dimension_type/overworld.json".into(),
            file(r#"{"attributes":{},"timelines":["test:tide"]}"#),
        ),
        (
            "data/test/timeline/tide.json".into(),
            file(
                r#"{"clock":"test:tide","tracks":{"minecraft:visual/sky_light_factor":
                    {"modifier":"multiply","keyframes":[{"ticks":0,"value":0.5},{"ticks":1000,"value":0.1}]}}}"#,
            ),
        ),
    ]));
    let environment = Environment::load(&source).unwrap();
    // The tide clock is at 0 while the day clock is at 6000: the track reads its own clock.
    let clock = |name: &str| if name == "test:tide" { 0 } else { 6000 };
    let value = environment.value_at("visual/sky_light_factor", &clock, (0.0, 0.0), None, None);
    assert_eq!(value, Some(Value::Float(0.5)));
}

#[test]
fn a_datapack_timeline_overrides_the_creaking_night_window() {
    let file = |json: &str| Resource::bytes(json.as_bytes().to_vec());
    // A data pack's timeline in place of the day one: creaking_active is
    // on from tick 0 to 6000 only, where the built-in day track turns it
    // on from 12600 to 23400.
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([
        (
            "data/minecraft/dimension_type/overworld.json".into(),
            file(r#"{"attributes":{},"timelines":["test:cycle"]}"#),
        ),
        (
            "data/test/timeline/cycle.json".into(),
            file(
                r#"{"clock":"minecraft:overworld","period_ticks":24000,"tracks":{"minecraft:gameplay/creaking_active":{"modifier":"or","keyframes":[{"ticks":0,"value":true},{"ticks":6000,"value":false}]}}}"#,
            ),
        ),
        // A custom dimension type's timeline: on from 12000 to 18000 only.
        (
            "data/test/timeline/custom_cycle.json".into(),
            file(
                r#"{"clock":"minecraft:overworld","period_ticks":24000,"tracks":{"minecraft:gameplay/creaking_active":{"modifier":"or","keyframes":[{"ticks":12000,"value":true},{"ticks":18001,"value":false}]}}}"#,
            ),
        ),
    ]));
    let environment = Environment::load(&source).unwrap();
    let at = |environment: &Environment, ticks: i64| {
        environment.value_at(
            "gameplay/creaking_active",
            &|_| ticks,
            (0.0, 0.0),
            None,
            None,
        )
    };
    assert_eq!(
        at(&environment, 1000),
        Some(Value::Bool(true)),
        "active outside the day window"
    );
    assert_eq!(
        at(&environment, 14_000),
        Some(Value::Bool(false)),
        "inactive inside it"
    );
    // The same heart in a custom dimension samples that dimension's own
    // stack, not the overworld's: inactive at 1000, active at 14000.
    Environment::set_level_attributes(vec![(
        "test:creaking_custom".to_owned(),
        serde_json::json!({"timelines": ["test:custom_cycle"]}),
    )]);
    let custom = Environment::for_level("test:creaking_custom", &environment);
    assert_eq!(at(custom, 1000), Some(Value::Bool(false)));
    assert_eq!(at(custom, 14_000), Some(Value::Bool(true)));
    Environment::set_level_attributes(Vec::new());
}

fn overworld() -> Option<Environment> {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client/26.4.1");
    root.join("data/minecraft/timeline/day.json")
        .exists()
        .then(|| Environment::load(&ResourceSource::directory(root)).unwrap())
}

#[test]
fn dark_outside_follows_time_and_weather_levels() {
    let Some(env) = overworld() else {
        return;
    };
    let dark = |time, rain, thunder| sky_darken(&env, time, rain, thunder) >= 4;
    assert!(!dark(6000, 0.0, 0.0), "clear noon");
    assert!(!dark(6000, 1.0, 0.0), "rainy noon");
    assert!(dark(6000, 1.0, 1.0), "thunderstorm at noon");
    assert!(dark(18000, 0.0, 0.0), "clear midnight");
    assert!(!dark(1000, 0.0, 0.0), "clear morning");
}

/// A world with one sky-lit dimension and two biomes, one of them in a tag, and a pack with
/// Polytone modifiers.
fn with_packs(pack: &[(&str, &str)]) -> Environment {
    let files: Vec<(&str, &[u8])> = pack.iter().map(|(p, t)| (*p, t.as_bytes())).collect();
    with_pack_files(&files)
}

fn with_pack_files(pack: &[(&str, &[u8])]) -> Environment {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "horizon-env-packs-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |path: &str, text: &[u8]| {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "world/data/minecraft/dimension_type/overworld.json",
        r##"{"has_skylight": true, "has_ceiling": false,
                "attributes": {"minecraft:visual/sky_color": "#808080", "minecraft:visual/fog_color": "#000000"}}"##.as_bytes(),
    );
    write(
        "world/data/minecraft/worldgen/biome/plains.json",
        r##"{"attributes": {"minecraft:visual/sky_color": "#404040"}}"##.as_bytes(),
    );
    write(
        "world/data/minecraft/worldgen/biome/desert.json",
        r#"{"attributes": {}}"#.as_bytes(),
    );
    write(
        "world/data/minecraft/tags/worldgen/biome/dry.json",
        r#"{"values": ["minecraft:desert"]}"#.as_bytes(),
    );
    for (path, text) in pack {
        write(&format!("pack/{path}"), text);
    }
    let modifiers = PackModifiers::read(&ResourceSource::directory(dir.join("pack"))).with_configs(
        crate::packs::polytone_configs(&crate::packs::Source::Dir(dir.join("pack"))),
    );
    let env = Environment::load_dimension_with(
        &ResourceSource::directory(dir.join("world")),
        "overworld",
        &modifiers,
    )
    .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    env
}

fn sky_at(env: &Environment, biome: &str, rain: f32) -> Sky {
    let map = env.biome(biome).unwrap();
    env.sample(&Sample {
        rain,
        biome: Some(map),
        post_biome: env.biome_post(biome),
        ..Sample::default()
    })
}

const GRAY_40: f32 = 64.0 / 255.0;

#[test]
fn pack_biome_modifiers_change_their_targets_only() {
    let env = with_packs(&[(
        "assets/mypack/polytone/biome_modifiers/dry_fog.json",
        r##"{"targets": "#minecraft:dry", "attributes_modifiers": {"visual/fog_color": "ff0000"}}"##,
    )]);
    assert_eq!(
        sky_at(&env, "minecraft:desert", 0.0).fog_color,
        [1.0, 0.0, 0.0]
    );
    assert_eq!(sky_at(&env, "minecraft:plains", 0.0).fog_color, [0.0; 3]);
    // Without packs the stack is vanilla's: the biome's own sky.
    let plain = with_packs(&[]);
    assert_eq!(
        sky_at(&plain, "minecraft:plains", 0.0).sky_color,
        [GRAY_40; 3]
    );
}

#[test]
fn dimension_modifiers_remove_weather_layers_and_post_process_last() {
    let raining = |env: &Environment| sky_at(env, "minecraft:plains", 1.0).sky_color;
    // Vanilla's rain grays the sky toward a darker gray.
    assert_ne!(raining(&with_packs(&[])), [GRAY_40; 3]);
    let no_rain = with_packs(&[(
        "assets/minecraft/polytone/dimension_modifiers/overworld.json",
        r#"{"attributes_modifiers": {"rain": {"visual/sky_color": "REMOVE"}}}"#,
    )]);
    assert_eq!(raining(&no_rain), [GRAY_40; 3]);
    let post = with_packs(&[(
        "assets/minecraft/polytone/dimension_modifiers/overworld.json",
        r##"{"attributes_modifiers": {"post_process": {"visual/sky_color": "#0000ff"}}}"##,
    )]);
    assert_eq!(raining(&post), [0.0, 0.0, 1.0]);
}

#[test]
fn biome_post_process_and_priority() {
    let env = with_packs(&[
        (
            "assets/a/polytone/biome_modifiers/wins.json",
            r##"{"targets": "minecraft:plains", "priority": 5,
                    "attributes_modifiers": {"base": {"visual/fog_color": "#00ff00"},
                                             "post_process": {"visual/sky_color": "#ffffff"}}}"##,
        ),
        (
            "assets/b/polytone/biome_modifiers/loses.json",
            r##"{"targets": "minecraft:plains", "priority": -1,
                    "attributes_modifiers": {"visual/fog_color": "#0000ff"}}"##,
        ),
    ]);
    // The higher priority's fog wins.
    assert_eq!(
        sky_at(&env, "minecraft:plains", 0.0).fog_color,
        [0.0, 1.0, 0.0]
    );
    // The post-process sky comes after the weather, so the rain doesn't gray it.
    assert_eq!(
        sky_at(&env, "minecraft:plains", 1.0).sky_color,
        [1.0, 1.0, 1.0]
    );
    assert!(env.biome_post("minecraft:desert").is_none());
}

/// A number an expression gives outside the attribute's range is clamped into it, as vanilla
/// clamps a sampled value: a fog end that a pack takes below zero deep underground is fog
/// at once, not the default end.
#[test]
fn an_expression_value_out_of_range_is_clamped() {
    let env = with_packs(&[(
        "assets/minecraft/polytone/dimension_modifiers/overworld.json",
        r#"{"attributes_modifiers": {"visual/fog_end_distance": "64 - (p.y < 0) * 80"}}"#,
    )]);
    let end_at = |y: f64| {
        env.set_frame(Frame {
            player: [0.5, y, 0.5],
            ..Frame::default()
        });
        sky_at(&env, "minecraft:plains", 0.0).fog_end
    };
    assert_eq!(end_at(70.0), 64.0);
    assert_eq!(end_at(-2.0), 0.0);
}

#[test]
fn expression_values_read_the_frame_and_the_value_so_far() {
    let env = with_packs(&[
        (
            "assets/minecraft/polytone/dimension_modifiers/overworld.json",
            r#"{"attributes_modifiers": {
                    "visual/fog_end_distance": "14 * (c.viewDistance / 16) + min(g.rain * 2, 1) * 100",
                    "visual/fog_start_distance": {"argument": "v + config('mypack:shift')", "modifier": "override"},
                    "visual/cloud_height": "v * 0.5"}}"#,
        ),
        (
            "assets/mypack/polytone/config_entries/shift.json",
            r#"{"default_value": 7}"#,
        ),
    ]);
    let at = |rain: f32, thunder: f32, chunks: i32| {
        env.set_frame(Frame {
            rain,
            thunder,
            render_distance: chunks,
            ..Frame::default()
        });
        sky_at(&env, "minecraft:plains", 0.0)
    };
    // `c.viewDistance` is in blocks: 16 chunks are 256.
    assert_eq!(at(0.0, 0.0, 16).fog_end, 224.0);
    // `g.rain` is the mean of rain and thunder: half rain is 0.25 (448 + 50), plain rain
    // 0.5 and a thunderstorm 1, both past the `min` (224 + 100).
    assert_eq!(at(0.5, 0.0, 32).fog_end, 498.0);
    assert_eq!(at(1.0, 0.0, 16).fog_end, 324.0);
    assert_eq!(at(1.0, 1.0, 16).fog_end, 324.0);
    // `v` is the value the layers before gave: the default start 0, and 192.33 for clouds.
    assert_eq!(at(0.0, 0.0, 16).fog_start, 7.0);
    assert_eq!(at(0.0, 0.0, 16).cloud_height, 192.33 * 0.5);
}

/// A PNG of RGBA pixels in one row.
fn png_row(pixels: &[[u8; 4]]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, pixels.len() as u32, 1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&pixels.concat()).unwrap();
    writer.finish().unwrap();
    out
}

#[test]
fn colormap_values_read_the_pixel_their_axes_pick() {
    // Left to right: red, green, transparent, blue; x 1 is the left edge.
    let png = png_row(&[
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [9, 9, 9, 0],
        [0, 0, 255, 255],
    ]);
    let env = with_pack_files(&[
        (
            "assets/minecraft/polytone/dimension_modifiers/overworld.json",
            br#"{"attributes_modifiers": {"visual/sky_color": "mypack:sky"}}"#,
        ),
        (
            "assets/mypack/polytone/colormaps/sky.json",
            br#"{"x_axis": "1 - g.rain", "y_axis": 0}"#,
        ),
        ("assets/mypack/polytone/colormaps/sky.png", &png),
    ]);
    let sky = |rain: f32, thunder: f32| {
        env.set_frame(Frame {
            rain,
            thunder,
            ..Frame::default()
        });
        env.sample(&Sample::default()).sky_color
    };
    // `g.rain` 0, 0.3 (rain 0.6), 1 (a thunderstorm).
    assert_eq!(sky(0.0, 0.0), [1.0, 0.0, 0.0]);
    assert_eq!(sky(0.6, 0.0), [0.0, 1.0, 0.0]);
    assert_eq!(sky(1.0, 1.0), [0.0, 0.0, 1.0]);
    // A transparent pixel keeps the colour the layers before gave (the dimension's #808080):
    // `g.rain` 0.7.
    assert_eq!(sky(1.0, 0.4), [128.0 / 255.0; 3]);
}

/// A level's attributes go over the Overworld's one by one; only a registered level gets its
/// own environment, and the table clears.
#[test]
fn only_a_registered_level_gets_its_own_environment() {
    let _turn = LEVEL_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([(
        "data/minecraft/dimension_type/overworld.json".into(),
        Resource::bytes(br#"{"attributes":{"minecraft:gameplay/sky_light_level":15.0}}"#.to_vec()),
    )]));
    let base = Environment::load(&source).unwrap();
    let id = "test:env_pocket";
    let darken = |e: &Environment| sky_darken(e, 0, 0.0, 0.0);
    assert!(std::ptr::eq(Environment::for_level(id, &base), &base));
    Environment::set_level_attributes(vec![(
        id.to_owned(),
        serde_json::json!({"attributes": {"minecraft:gameplay/sky_light_level": 4.0}}),
    )]);
    let own = Environment::for_level(id, &base);
    assert!(!std::ptr::eq(own, &base));
    assert_eq!((darken(&base), darken(own)), (0, 11));
    assert!(std::ptr::eq(
        Environment::for_level("test:other", &base),
        &base
    ));
    Environment::set_level_attributes(Vec::new());
    assert!(std::ptr::eq(Environment::for_level(id, &base), &base));
}

/// A biome's `visual/moon_phase` applies where no loaded biome sets one and the
/// dimension has no moon timeline: the biome layer exists for the attribute, and a
/// biome without the entry keeps the `FULL_MOON` default.
#[test]
fn a_biome_map_sets_the_moon_phase_where_no_loaded_biome_does() {
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([(
        "data/minecraft/dimension_type/overworld.json".into(),
        Resource::bytes(br#"{"attributes":{},"timelines":[]}"#.to_vec()),
    )]));
    let env = Environment::load(&source).unwrap();
    let biome =
        AttributeMap::parse(&serde_json::json!({"minecraft:visual/moon_phase": "new_moon"}))
            .unwrap();
    let clock = |_: &str| 0;
    assert_eq!(
        env.value_at(
            "visual/moon_phase",
            &clock,
            (0.0, 0.0),
            Some(&biome),
            Some(&biome)
        ),
        Some(Value::Other(serde_json::json!("new_moon")))
    );
    assert_eq!(
        env.value_at("visual/moon_phase", &clock, (0.0, 0.0), None, None),
        Some(Value::Other(serde_json::json!("full_moon")))
    );
}

/// A client's own environment for a server's type: its attributes over the base's, owned.
#[test]
fn a_servers_type_makes_an_owned_environment() {
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([(
        "data/minecraft/dimension_type/overworld.json".into(),
        Resource::bytes(br#"{"attributes":{"minecraft:gameplay/sky_light_level":15.0}}"#.to_vec()),
    )]));
    let base = Environment::load(&source).unwrap();
    let darken = |e: &Environment| sky_darken(e, 0, 0.0, 0.0);
    let own = Environment::with_type(
        &base,
        &serde_json::json!({"attributes": {"minecraft:gameplay/sky_light_level": 4.0}}),
    )
    .unwrap();
    assert_eq!((darken(&base), darken(&own)), (0, 11));
    // Timelines the client has no file for are skipped, not refused.
    assert!(
        Environment::with_type(&base, &serde_json::json!({"timelines": ["test:none"]})).is_some()
    );
    let bad = serde_json::json!({"attributes": {"minecraft:visual/not_an_attribute": 1}});
    assert!(Environment::with_type(&base, &bad).is_none());
}

/// Attributes the game refuses leave the level on the Overworld's environment.
#[test]
fn refused_attributes_fall_back_to_the_base() {
    let _turn = LEVEL_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([(
        "data/minecraft/dimension_type/overworld.json".into(),
        Resource::bytes(br#"{"attributes":{}}"#.to_vec()),
    )]));
    let base = Environment::load(&source).unwrap();
    Environment::set_level_attributes(vec![(
        "test:bad_env".to_owned(),
        serde_json::json!({"attributes": {"minecraft:visual/not_an_attribute": 1}}),
    )]);
    assert!(std::ptr::eq(
        Environment::for_level("test:bad_env", &base),
        &base
    ));
    Environment::set_level_attributes(Vec::new());
}

#[test]
fn biome_id_colormaps_read_the_column_their_mapper_gives_the_biome() {
    // Left to right: red, green, transparent, blue.
    let png = png_row(&[
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [9, 9, 9, 0],
        [0, 0, 255, 255],
    ]);
    let env = with_pack_files(&[
        (
            "assets/minecraft/polytone/dimension_modifiers/overworld.json",
            br#"{"attributes_modifiers": {"visual/sky_color": "mypack:sky"}}"#,
        ),
        (
            "assets/mypack/polytone/colormaps/sky.json",
            br#"{"x_axis": "biome_id", "y_axis": 0, "biome_id_mapper": "mypack:biomes"}"#,
        ),
        ("assets/mypack/polytone/colormaps/sky.png", &png),
        (
            // Pixel columns from the left, over a texture_size of the image's width.
            "assets/mypack/polytone/biome_id_mappers/biomes.json",
            br#"{"minecraft:desert": 3, "swamp": 1, "minecraft:plains": 2, "texture_size": 4}"#,
        ),
    ]);
    let sky = |biome: &str| {
        env.set_frame(Frame {
            biome: biome.to_owned(),
            ..Frame::default()
        });
        env.sample(&Sample::default()).sky_color
    };
    assert_eq!(sky("minecraft:desert"), [0.0, 0.0, 1.0]);
    assert_eq!(sky("minecraft:swamp"), [0.0, 1.0, 0.0]);
    // A biome the mapper doesn't name is 0: the first column.
    assert_eq!(sky("minecraft:forest"), [1.0, 0.0, 0.0]);
    // Plains land on the transparent pixel: the colour before stays.
    assert_eq!(sky("minecraft:plains"), [128.0 / 255.0; 3]);
}

#[test]
fn biomes_load_across_all_namespaces_and_nested_paths() {
    let file = |json: &str| Resource::bytes(json.as_bytes().to_vec());
    let world = ResourceSource::indexed(std::collections::BTreeMap::from([
        (
            "data/minecraft/dimension_type/overworld.json".into(),
            file(
                r##"{"has_skylight": true, "has_ceiling": false,
                    "attributes": {"minecraft:visual/sky_color": "#808080", "minecraft:visual/fog_color": "#000000"}}"##,
            ),
        ),
        (
            "data/minecraft/worldgen/biome/plains.json".into(),
            file(r##"{"attributes": {"minecraft:visual/sky_color": "#404040"}}"##),
        ),
        (
            "data/minecraft/worldgen/biome/sub/x.json".into(),
            file(r##"{"attributes": {"minecraft:visual/sky_color": "#202020"}}"##),
        ),
        (
            "data/custom/worldgen/biome/sub/grove.json".into(),
            file(
                r##"{"attributes": {"minecraft:visual/sky_color": "#00ff00", "minecraft:visual/fog_color": "#0000ff"}}"##,
            ),
        ),
        (
            "data/custom/worldgen/biome/broken.json".into(),
            file("{not valid json"),
        ),
        (
            "data/BadNS/worldgen/biome/ignored.json".into(),
            file(r#"{"attributes": {}}"#),
        ),
        (
            "data/custom/worldgen/biome/BadPath.json".into(),
            file(r#"{"attributes": {}}"#),
        ),
    ]));
    let pack = ResourceSource::indexed(std::collections::BTreeMap::from([(
        "assets/mypack/polytone/biome_modifiers/grove_fog.json".into(),
        file(
            r##"{"targets": "custom:sub/grove", "attributes_modifiers": {"visual/fog_color": "#ff0000"}}"##,
        ),
    )]));
    let modifiers = PackModifiers::read(&pack);
    let env = Environment::load_dimension_with(&world, "overworld", &modifiers).unwrap();

    assert!(env.biome("minecraft:plains").is_some());
    assert!(env.biome("minecraft:sub/x").is_some());
    assert!(env.biome("custom:sub/grove").is_some());
    assert!(env.biome("custom:broken").is_none());
    assert!(env.biome("BadNS:ignored").is_none());
    assert!(env.biome("custom:BadPath").is_none());

    let grove = sky_at(&env, "custom:sub/grove", 0.0);
    assert_eq!(grove.sky_color, [0.0, 1.0, 0.0]);
    assert_eq!(grove.fog_color, [1.0, 0.0, 0.0]);
}

#[test]
fn directory_backed_biomes_enumerate_namespaces_and_skip_malformed() {
    let dir = std::env::temp_dir().join(format!("horizon-env-biome-dir-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |rel: &str, body: &str| {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    };
    write(
        "data/minecraft/dimension_type/overworld.json",
        r##"{"has_skylight": true, "has_ceiling": false,
                "attributes": {"minecraft:visual/sky_color": "#808080"}}"##,
    );
    write(
        "data/minecraft/worldgen/biome/plains.json",
        r##"{"attributes": {"minecraft:visual/sky_color": "#404040"}}"##,
    );
    write(
        "data/minecraft/worldgen/biome/sub/x.json",
        r##"{"attributes": {"minecraft:visual/sky_color": "#202020"}}"##,
    );
    write(
        "data/custom/worldgen/biome/sub/grove.json",
        r##"{"attributes": {"minecraft:visual/sky_color": "#00ff00"}}"##,
    );
    write("data/custom/worldgen/biome/broken.json", "{not valid json");

    let root = ResourceSource::directory(dir.clone());
    let env =
        Environment::load_dimension_with(&root, "overworld", &PackModifiers::default()).unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(env.biome("minecraft:plains").is_some());
    assert!(env.biome("minecraft:sub/x").is_some());
    assert!(env.biome("custom:sub/grove").is_some());
    assert!(env.biome("custom:broken").is_none());
}

#[test]
fn missing_or_null_biome_attributes_do_not_shadow_with_empty_map() {
    let file = |json: &str| Resource::bytes(json.as_bytes().to_vec());
    let world = ResourceSource::indexed(std::collections::BTreeMap::from([
        (
            "data/minecraft/dimension_type/overworld.json".into(),
            file(r##"{"has_skylight": true, "has_ceiling": false}"##),
        ),
        (
            "data/custom/worldgen/biome/no_attrs.json".into(),
            file(r##"{"temperature": 0.8}"##),
        ),
        (
            "data/custom/worldgen/biome/null_attrs.json".into(),
            file(r##"{"attributes": null}"##),
        ),
        (
            "data/custom/worldgen/biome/modded.json".into(),
            file(r##"{"temperature": 0.8}"##),
        ),
    ]));
    let pack = ResourceSource::indexed(std::collections::BTreeMap::from([(
        "assets/mypack/polytone/biome_modifiers/modded_fog.json".into(),
        file(
            r##"{"targets": "custom:modded", "attributes_modifiers": {"visual/fog_color": "#ff0000"}}"##,
        ),
    )]));
    let modifiers = PackModifiers::read(&pack);
    let env = Environment::load_dimension_with(&world, "overworld", &modifiers).unwrap();
    assert!(env.biome("custom:no_attrs").is_none());
    assert!(env.biome("custom:null_attrs").is_none());
    // A matching modifier still applies on top of absent local attributes.
    let modded = sky_at(&env, "custom:modded", 0.0);
    assert_eq!(modded.fog_color, [1.0, 0.0, 0.0]);
}
