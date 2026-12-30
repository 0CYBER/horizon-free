use super::*;

#[test]
fn values_follow_the_declared_type() {
    let mut out = vec![0u8; 64];
    Value::i(&[7]).write("float", &mut out, 0);
    assert_eq!(f32::from_ne_bytes(out[0..4].try_into().unwrap()), 7.0);
    Value::f(&[1.5, 2.5]).write("ivec2", &mut out, 4);
    assert_eq!(i32::from_ne_bytes(out[8..12].try_into().unwrap()), 2);
    Value::i(&[1]).write("bool", &mut out, 16);
    assert_eq!(i32::from_ne_bytes(out[16..20].try_into().unwrap()), 1);
    Value::f(&[1.0; 16]).write("mat4", &mut out, 60);
    assert_eq!(out[60..64], [0; 4], "a value past the block is dropped");
}

/// The declarations our probe packs (#9307) ran in Iris 1.11.7: kept, or read as 0.
#[test]
fn built_ins_are_read_only_as_iris_gives_them() {
    let int = Value::i(&[1]);
    let float = Value::f(&[0.25]);
    let matrix = Value::f(&[1.0; 16]);
    for (value, name, ty, kept) in [
        (&int, "isSpectator", "bool", true),
        (&int, "isSpectator", "int", true),
        (&int, "worldTime", "bool", true),
        (&int, "worldTime", "uint", false),
        (&int, "worldTime", "float", false),
        (&Value::i(&[2048, 2048]), "atlasSize", "ivec2", true),
        (&Value::i(&[2048, 2048]), "atlasSize", "vec2", false),
        (&Value::i(&[2048, 2048]), "atlasSize", "int", false),
        (&Value::i(&[2048, 2048]), "atlasSize", "ivec3", false),
        (&float, "sunAngle", "float", true),
        (&float, "sunAngle", "vec2", false),
        (&float, "viewWidth", "int", false),
        (&Value::f(&[1.0, 2.0, 3.0]), "cameraPosition", "vec3", true),
        (&Value::f(&[1.0, 2.0, 3.0]), "cameraPosition", "vec4", false),
        (&Value::f(&[1.0, 2.0, 3.0]), "cameraPosition", "vec2", false),
        (&matrix, "gbufferModelView", "mat4", true),
        (&matrix, "gbufferModelView", "mat3", false),
        (&Value::i(&[1]), GBUFFERS_FOG_MODE, "int", true),
        // Horizon's own: a dynamic light and a water patch box half are vec4s, their counts
        // ints.
        (
            &Value::f(&[1.0, 64.0, 2.0, 14.0]),
            "horizonDynamicLight0",
            "vec4",
            true,
        ),
        (
            &Value::f(&[1.0, 64.0, 2.0, 14.0]),
            "horizonDynamicLight0",
            "float",
            false,
        ),
        (
            &Value::f(&[0.5, -1.0, 62.0, 62.5]),
            "horizonWaterPatch0",
            "vec4",
            true,
        ),
        (&Value::i(&[3]), "horizonDynamicLightCount", "int", true),
        (&Value::i(&[1]), "horizonWaterPatchCount", "int", true),
    ] {
        assert_eq!(value.read_as(name, ty), kept, "{ty} {name}");
    }
}

/// The load-time run of custom uniforms sees each built-in at its size: Iris 1.11.7 reads 2
/// for the first line of our probes K and X (#9086) and 0 for the others.
#[test]
fn custom_uniforms_check_the_shapes_of_built_ins_before_the_first_frame() {
    let properties = horizon_shaders::Properties::parse(
        "uniform.vec3.a = skyColor * vec3(0.0, 0.0, 0.0) + vec3(2.0, 2.0, 2.0)\n\
             uniform.float.b = skyColor\n\
             uniform.float.c = gbufferModelView * 0.0 + 2.0\n",
        &horizon_shaders::Macros::standard(),
    );
    let mut custom = horizon_shaders::Custom::parse(&properties);
    custom.eval(0.0, &zero);
    let broken: Vec<&str> = custom.notes.iter().map(|n| &n[1..2]).collect();
    assert_eq!(broken, ["b", "c"], "{:?}", custom.notes);
}

/// Iris's status uniforms as its documentation defines them (shaders.properties, "Status").
#[test]
fn status_uniforms_follow_iris() {
    let float = |name: &str, inputs: &PackInputs| match status_value(name, inputs) {
        Some(Value::F(f)) => f[0],
        other => panic!("{name}: {other:?}"),
    };
    let int = |name: &str, inputs: &PackInputs| match status_value(name, inputs) {
        Some(Value::I(i)) => i[0],
        other => panic!("{name}: {other:?}"),
    };
    let mut inputs = PackInputs {
        status: PlayerStatus {
            survival: true,
            health: 15.0,
            max_health: 20.0,
            food: 10.0,
            air: 150.0,
            armor: 20.0,
            sneaking: true,
            ..Default::default()
        },
        ..Default::default()
    };
    // The vitals are fractions of their maximums.
    assert_eq!(float("currentPlayerHealth", &inputs), 0.75);
    assert_eq!(float("maxPlayerHealth", &inputs), 20.0);
    assert_eq!(float("currentPlayerHunger", &inputs), 0.5);
    assert_eq!(float("maxPlayerHunger", &inputs), 20.0);
    assert_eq!(float("currentPlayerAir", &inputs), 0.5);
    assert_eq!(float("maxPlayerAir", &inputs), 300.0);
    assert_eq!(float("currentPlayerArmor", &inputs), 0.4);
    assert_eq!(float("maxPlayerArmor", &inputs), 50.0);
    assert_eq!(int("is_sneaking", &inputs), 1);
    assert_eq!(int("is_invisible", &inputs), 0);
    // Creative and spectator: -1 for the vitals and the maximums of health and air;
    // spectators are invisible.
    inputs.status.survival = false;
    inputs.status.spectator = true;
    for name in [
        "currentPlayerHealth",
        "maxPlayerHealth",
        "currentPlayerHunger",
        "currentPlayerAir",
        "maxPlayerAir",
        "currentPlayerArmor",
    ] {
        assert_eq!(float(name, &inputs), -1.0, "{name}");
    }
    assert_eq!(float("maxPlayerHunger", &inputs), 20.0);
    assert_eq!(float("maxPlayerArmor", &inputs), 50.0);
    assert_eq!(int("isSpectator", &inputs), 1);
    assert_eq!(int("is_invisible", &inputs), 1);
    // Each is provided, not left at zero for the pack.
    for name in [
        "currentPlayerHealth",
        "isSpectator",
        "is_sprinting",
        "bedrockLevel",
    ] {
        assert!(index(name).is_some(), "{name} is not provided");
    }
    assert!(
        NAMES
            .iter()
            .filter(|n| status_value(n, &inputs).is_some())
            .count()
            == 18
    );
}

/// A dimension type of `attributes` (JSON), loaded as the game loads one and sampled at noon.
fn sky_of(name: &str, attributes: &str) -> crate::environment::Sky {
    let root = std::env::temp_dir().join(format!(
        "horizon-cloud-height-{}-{name}",
        std::process::id()
    ));
    let dir = root.join("data/minecraft/dimension_type");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{name}.json")),
        format!(r#"{{"attributes": {attributes}}}"#),
    )
    .unwrap();
    let environment = crate::environment::Environment::load_dimension(
        &horizon_assets::resource_source::ResourceSource::directory(root.clone()),
        name,
    )
    .unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    environment.sample(&crate::environment::Sample {
        day_time: 6000,
        ..Default::default()
    })
}

#[test]
fn cloud_height_is_the_dimensions_with_or_without_clouds() {
    // Our probe packs read 192.33 in Iris 1.11.7's Nether and End, whose dimension types
    // set neither a cloud colour nor a cloud height.
    let nether = sky_of(
        "nether_like",
        r##"{"minecraft:visual/fog_start_distance": 10.0, "minecraft:visual/fog_end_distance": 96.0}"##,
    );
    assert_eq!(nether.cloud_color[3], 0.0, "no clouds");
    assert_eq!(cloud_height(&nether), 192.33);
    let cloudy = sky_of(
        "cloudy",
        r##"{"minecraft:visual/cloud_color": "#ccffffff", "minecraft:visual/cloud_height": 120.0}"##,
    );
    assert_eq!(cloud_height(&cloudy), 120.0);
}

#[test]
fn elytra_and_cloud_height_uniforms_are_written() {
    assert!(NAMES.ends_with(&[
        "isElytraFlying",
        "cloudHeight",
        "bossBattle",
        "lightningBoltPosition"
    ]));
    let mut out = vec![0u8; 16];
    Value::i(&[1]).write("bool", &mut out, 0);
    assert_eq!(i32::from_ne_bytes(out[0..4].try_into().unwrap()), 1);
    Value::f(&[192.33]).write("float", &mut out, 4);
    assert_eq!(f32::from_ne_bytes(out[4..8].try_into().unwrap()), 192.33);
    Value::f(&[f32::NAN]).write("float", &mut out, 8);
    assert!(f32::from_ne_bytes(out[8..12].try_into().unwrap()).is_nan());
}

#[test]
fn noon_is_straight_up_and_the_sun_sets_in_the_west() {
    assert!(body(0.0, 0.0).abs_diff_eq(Vec3::new(0.0, 100.0, 0.0), 1e-3));
    assert!(body(90.0, 0.0).abs_diff_eq(Vec3::new(-100.0, 0.0, 0.0), 1e-3));
    // sunPathRotation tilts noon toward -Z and leaves sunset on the horizon.
    assert!(body(0.0, 30.0).abs_diff_eq(Vec3::new(0.0, 86.60254, -50.0), 1e-3));
    assert!(body(90.0, 30.0).abs_diff_eq(Vec3::new(-100.0, 0.0, 0.0), 1e-3));
}

#[test]
fn the_shadow_camera_looks_down_from_the_light_in_steps() {
    let shadow = Shadow::default();
    let mut camera = DVec3::new(1000.3, 70.0, -20.7);
    // Noon: the light is straight up.
    let (view, projection) = shadow_camera(Vec3::Y, camera, &shadow);
    let at = |p: Vec3| view.transform_point3(p);
    // Straight down: a block below the player is farther from the light.
    assert!(at(Vec3::new(0.0, -1.0, 0.0)).z < at(Vec3::ZERO).z);
    // The view's origin is interval / 2 - camera % interval from the player on each axis,
    // the remainder with the camera's sign: up to a step and a half on negative axes.
    let origin = view.inverse().w_axis.truncate();
    assert!(
        origin.abs_diff_eq(Vec3::new(0.7, 1.0, 1.7), 1e-3),
        "{origin}"
    );
    // Moving within a step keeps the world where it was in the map.
    camera.x = 1000.6;
    let (moved, _) = shadow_camera(Vec3::Y, camera, &shadow);
    let world = Vec3::new(5.0, -3.0, 9.0);
    let shift = Vec3::new(0.3, 0.0, 0.0);
    assert!(
        moved
            .transform_point3(world - shift)
            .abs_diff_eq(at(world), 1e-3)
    );
    // shadowDistance blocks reach the map's edge.
    let edge = projection.project_point3(Vec3::new(160.0, 0.0, 0.0));
    assert!((edge.x.abs() - 1.0).abs() < 1e-4, "{edge}");
}

/// Iris's matrices at 3000 ticks with `sunPathRotation = 30` and the camera at
/// (0.5, -58.38, 0.5), read from its uniforms by a probe pack.
#[test]
fn the_shadow_camera_matches_iris() {
    let shadow = Shadow {
        sun_path_rotation: 30.0,
        ..Shadow::default()
    };
    let light = Vec3::new(0.56782, 0.71287, -0.41158).normalize();
    let (view, projection) = shadow_camera(light, DVec3::new(0.5, -58.38, 0.5), &shadow);
    let iris_view = Mat4::from_cols_array_2d(&[
        [0.82315, 0.0, 0.56782, 0.0],
        [-0.49175, -0.5, 0.71287, 0.0],
        [0.28391, -0.86603, -0.41158, 0.0],
        [0.12508, 1.12301, -1.06188, 1.0],
    ]);
    assert!(view.abs_diff_eq(iris_view, 2e-4), "{view}");
    assert!(
        (projection.z_axis.z + 0.0078110).abs() < 1e-6,
        "{projection}"
    );
    assert!((projection.w_axis.z + 0.21851).abs() < 1e-4, "{projection}");
    // Elsewhere the origin keeps to the steps: Iris put it at (-0.5, 1.38, 2.5) here.
    let (view, _) = shadow_camera(light, DVec3::new(3.5, -58.38, -1.5), &shadow);
    let origin = view.inverse().w_axis.truncate();
    assert!(
        origin.abs_diff_eq(Vec3::new(-0.5, 1.38, 2.5), 1e-3),
        "{origin}"
    );
}
