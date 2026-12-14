use super::*;
use crate::{Package, content::Content};

#[test]
fn entity_sounds_admission_preserves_inherit_id_and_mute_and_rejects_bad_ids() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bird.hmod");
    let manifest = "id = \"bird\"\nname = \"Bird\"\nversion = \"1.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n";
    for slot in ["ambient", "hurt", "death", "step"] {
        let file = format!(
            r#"{{"template":"minecraft:wandering_trader","sounds":{{"{slot}":"bird:bad id"}}}}"#
        );
        std::fs::write(
            &path,
            Package::write_files(
                manifest,
                &[(
                    "data/bird/horizon/entity_type/vulture.json",
                    file.as_bytes(),
                )],
            )
            .unwrap(),
        )
        .unwrap();
        let package = Package::read(&path).unwrap();
        let error = Content::read(&path, &package.manifest).expect_err("bad sound admitted");
        assert!(
            error.contains("bird:vulture") && error.contains(slot),
            "{error}"
        );
    }
    let sounds: EntitySounds =
        serde_json::from_str(r#"{"hurt":"bird:hurt","step":"none"}"#).unwrap();
    assert_eq!(sounds.ambient, None);
    assert_eq!(sounds.hurt, Some(SoundOverride::Id("bird:hurt".into())));
    assert!(matches!(sounds.step, Some(StepOverride::Mute(_))));
    sounds.validate("bird:vulture").unwrap();
    for bad in ["hurt", "Bird:hurt", "bird:", ":hurt", "bird:a:b"] {
        let sounds = EntitySounds {
            hurt: Some(SoundOverride::Id(bad.into())),
            ..Default::default()
        };
        assert!(sounds.validate("bird:vulture").is_err(), "{bad}");
    }
}

#[test]
fn entity_sounds_thrown_type_refuses_sounds_with_exact_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bird.hmod");
    let manifest = "id = \"bird\"\nname = \"Bird\"\nversion = \"1.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n";
    let declaration = br#"{"template":"minecraft:snowball","sounds":{"hurt":"bird:hurt"}}"#;
    std::fs::write(
        &path,
        Package::write_files(
            manifest,
            &[("data/bird/horizon/entity_type/bolt.json", declaration)],
        )
        .unwrap(),
    )
    .unwrap();
    let package = Package::read(&path).unwrap();
    let error = Content::read(&path, &package.manifest).expect_err("thrown sounds admitted");
    assert_eq!(
        error,
        "data/bird/horizon/entity_type/bolt.json: only a living type has sounds (its template is minecraft:snowball)"
    );
}

#[test]
fn entity_sounds_tuning_admits_finite_floats_and_any_interval() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bird.hmod");
    let manifest = "id = \"bird\"\nname = \"Bird\"\nversion = \"1.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n";
    for interval in [i32::MIN, -5, 0, 200, i32::MAX] {
        let declaration = serde_json::json!({
            "template": "minecraft:wandering_trader",
            "sounds": {
                "step": {"sound": "bird:step", "volume": 1.0, "pitch": 0.8},
                "volume": 0.25,
                "voice_pitch": 0.5,
                "ambient_interval": interval,
            }
        })
        .to_string();
        std::fs::write(
            &path,
            Package::write_files(
                manifest,
                &[(
                    "data/bird/horizon/entity_type/vulture.json",
                    declaration.as_bytes(),
                )],
            )
            .unwrap(),
        )
        .unwrap();
        let package = Package::read(&path).unwrap();
        let content = Content::read(&path, &package.manifest).unwrap();
        let sounds = &content.entity_types[0].sounds;
        assert_eq!(
            sounds.step,
            Some(StepOverride::Sound(StepSound {
                sound: "bird:step".into(),
                volume: 1.0,
                pitch: 0.8,
            }))
        );
        assert_eq!(sounds.volume, Some(0.25));
        assert_eq!(sounds.voice_pitch, Some(0.5));
        assert_eq!(sounds.ambient_interval, Some(interval));
        let roundtrip: EntitySounds =
            serde_json::from_str(&serde_json::to_string(sounds).unwrap()).unwrap();
        assert_eq!(&roundtrip, sounds);
    }
}

#[test]
fn entity_sounds_tuning_refuses_bad_numbers_and_step_forms_by_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bird.hmod");
    let file_name = "data/bird/horizon/entity_type/vulture.json";
    let manifest = "id = \"bird\"\nname = \"Bird\"\nversion = \"1.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n";
    let read_err = |json: &str| {
        std::fs::write(
            &path,
            Package::write_files(manifest, &[(file_name, json.as_bytes())]).unwrap(),
        )
        .unwrap();
        let package = Package::read(&path).unwrap();
        Content::read(&path, &package.manifest).expect_err(json)
    };
    for (sounds_json, expected_key) in [
        (r#"{"volume":1e39}"#, "sounds.volume"),
        (r#"{"volume":1e400}"#, "sounds.volume"),
        (r#"{"voice_pitch":1e39}"#, "sounds.voice_pitch"),
        (r#"{"voice_pitch":1e400}"#, "sounds.voice_pitch"),
        (
            r#"{"step":{"sound":"bird:step","volume":1e39,"pitch":1.0}}"#,
            "sounds.step.volume",
        ),
        (
            r#"{"step":{"sound":"bird:step","volume":1.0,"pitch":1e39}}"#,
            "sounds.step.pitch",
        ),
        (
            r#"{"step":{"sound":"bird:step","volume":1e400,"pitch":1.0}}"#,
            "sounds.step.volume",
        ),
        (
            r#"{"step":{"sound":"bird:step","volume":1.0,"pitch":1e400}}"#,
            "sounds.step.pitch",
        ),
        (r#"{"step":["bird:step",1.0,0.8]}"#, "sounds.step"),
        (
            r#"{"step":{"sound":"bird:step","volume":1.0,"pitch":1.0,"extra":true}}"#,
            "sounds.step",
        ),
        (
            r#"{"ambient_interval":3000000000}"#,
            "sounds.ambient_interval",
        ),
    ] {
        let json = format!(r#"{{"template":"minecraft:wandering_trader","sounds":{sounds_json}}}"#);
        let error = read_err(&json);
        assert!(
            error.contains(file_name) && error.contains(expected_key),
            "expected {file_name} and {expected_key} in {error:?}"
        );
    }
    let bad_step_id = read_err(
        r#"{"template":"minecraft:wandering_trader","sounds":{"step":{"sound":"none","volume":1.0,"pitch":1.0}}}"#,
    );
    assert!(
        bad_step_id.contains("bird:vulture") && bad_step_id.contains("sounds.step"),
        "{bad_step_id}"
    );
}
