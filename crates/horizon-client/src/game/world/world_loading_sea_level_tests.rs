use super::world_loading::{register_flat_sea_level_if_unset, set_level_sea_levels};
use std::sync::Mutex;

static SEA_LEVEL_TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn a_levels_sea_level_comes_from_its_mod_or_its_noise_settings() {
    let _guard = SEA_LEVEL_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    use horizon_client::datapack::worldgen_overrides_over;
    use horizon_world::worldgen::overrides::ModDimension;
    let level = |id: &str, stem: &str, sea_level| ModDimension {
        id: id.into(),
        stem: stem.into(),
        dimension_type: "{}".into(),
        sea_level,
    };
    let mods = [
        level(
            "test:own",
            r#"{"type":"test:own","generator":{"type":"test:floor"}}"#,
            Some(10),
        ),
        level(
            "test:inline",
            r#"{"type":"test:inline","generator":{"type":"minecraft:noise","settings":{"sea_level":20}}}"#,
            None,
        ),
        level(
            "test:plain",
            r#"{"type":"test:plain","generator":{"type":"test:floor"}}"#,
            None,
        ),
    ];
    let (overrides, _) = worldgen_overrides_over(&mods, &[], |_| true);
    set_level_sea_levels(&overrides, &mods, std::path::Path::new("."));
    let sea =
        |id: &str| horizon_world::level::sea_level_of(horizon_core::LevelKey::parse(id).unwrap());
    assert_eq!(sea("test:own"), 10);
    assert_eq!(sea("test:inline"), 20);
    assert_eq!(sea("test:plain"), 63);
    assert_eq!(sea("minecraft:the_nether"), 32);
    horizon_world::level::set_sea_levels(Vec::new());
}

#[test]
fn flat_sea_level_default_preserves_explicit_mod_sea_level() {
    let _guard = SEA_LEVEL_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    use horizon_client::datapack::worldgen_overrides_over;
    use horizon_world::worldgen::overrides::ModDimension;
    let flat_stem = |id: &str| {
        format!(
            r#"{{"type":"{id}","generator":{{"type":"minecraft:flat","settings":{{"layers":[{{"block":"minecraft:stone","height":1}}]}}}}}}"#
        )
    };
    let mods = [
        ModDimension {
            id: "test:flat_explicit".into(),
            stem: flat_stem("test:flat_explicit"),
            dimension_type: "{}".into(),
            sea_level: Some(12),
        },
        ModDimension {
            id: "test:flat_default".into(),
            stem: flat_stem("test:flat_default"),
            dimension_type: "{}".into(),
            sea_level: None,
        },
    ];
    let (overrides, _) = worldgen_overrides_over(&mods, &[], |_| true);
    set_level_sea_levels(&overrides, &mods, std::path::Path::new("."));

    let explicit = horizon_core::LevelKey::parse("test:flat_explicit").unwrap();
    let default = horizon_core::LevelKey::parse("test:flat_default").unwrap();
    let runtime = horizon_core::LevelKey::parse("test:flat_runtime").unwrap();

    register_flat_sea_level_if_unset(explicit);
    register_flat_sea_level_if_unset(default);
    register_flat_sea_level_if_unset(runtime);

    assert_eq!(horizon_world::level::sea_level_of(explicit), 12);
    assert_eq!(horizon_world::level::sea_level_of(default), -63);
    assert_eq!(horizon_world::level::sea_level_of(runtime), -63);
    horizon_world::level::set_sea_levels(Vec::new());
}

#[test]
fn reopened_runtime_flat_level_does_not_inherit_the_previous_generators_sea_level() {
    let _guard = SEA_LEVEL_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let key = horizon_core::LevelKey::parse("test:flat_reused").unwrap();
    // A staged mod generator registers its sea level when the level opens.
    horizon_world::level::register_sea_level(key, 90);
    horizon_world::level::register_tectonic_snow_start_offset(key, Some(128));
    assert_eq!(horizon_world::level::sea_level_of(key), 90);
    assert_eq!(
        horizon_world::level::tectonic_snow_start_offset_of(key),
        Some(128)
    );
    // Unpublishing the runtime level removes it, as `unpublish_runtime_level` does.
    horizon_world::level::remove_sea_level(key);
    horizon_world::level::remove_tectonic_snow_start_offset(key);
    assert_eq!(horizon_world::level::registered_sea_level(key), None);
    assert_eq!(
        horizon_world::level::tectonic_snow_start_offset_of(key),
        None
    );
    // Reopening the same id as flat therefore registers the -63 default.
    register_flat_sea_level_if_unset(key);
    assert_eq!(horizon_world::level::sea_level_of(key), -63);
    horizon_world::level::set_sea_levels(Vec::new());
}
