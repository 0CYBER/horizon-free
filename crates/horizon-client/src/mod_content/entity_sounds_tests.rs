use super::super::EntityType;
use super::mod_entity_row;

#[test]
fn a_living_mod_types_row_is_its_templates_with_its_attributes() {
    let zombie = r#"{"width":0.6,"height":1.95,"eye_height":1.74,"category":"monster","fire_immune":false,"attributes":{"minecraft:max_health":20.0,"minecraft:movement_speed":0.23000000417232513,"minecraft:armor":2.0}}"#;
    let row = serde_json::value::RawValue::from_string(zombie.to_owned()).unwrap();
    let ghoul = |attributes: &[(&str, f64)], attachments: &[[f32; 3]]| EntityType {
        id: "ruby:ghoul".into(),
        template: "minecraft:zombie".into(),
        shadow_radius: Some(0.2),
        shadow_strength: Some(0.6),
        item: None,
        damage: 0.0,
        sounds: Default::default(),
        attributes: attributes.iter().map(|&(a, v)| (a.into(), v)).collect(),
        passenger_attachments: attachments.to_vec(),
        width: None,
        height: None,
        allowed_in_peaceful: None,
        is_pushable: None,
        do_push: None,
        baby: None,
        experience_multiplier: None,
        raid_waves: None,
    };
    let modded = ghoul(&[("minecraft:max_health", 40.0)], &[[0.0, 0.7, -0.1]]);
    let written: serde_json::Value =
        serde_json::from_slice(&mod_entity_row(&row, &modded).unwrap()).unwrap();
    let mut expected: serde_json::Value = serde_json::from_str(zombie).unwrap();
    expected["attributes"]["minecraft:max_health"] = 40.0.into();
    expected["shadow_radius"] = serde_json::json!(0.2);
    expected["shadow_strength"] = serde_json::json!(0.6);
    expected["template"] = "minecraft:zombie".into();
    expected["passenger_attachments"] = serde_json::json!([[0.0, 0.7, -0.1]]);
    assert_eq!(written, expected);
    // the untouched speed keeps the template's text, not a reparsed float.
    let text = String::from_utf8(mod_entity_row(&row, &ghoul(&[], &[])).unwrap()).unwrap();
    assert!(text.contains("0.23000000417232513"), "{text}");
    assert!(!text.contains("passenger_attachments"), "{text}");
    let e = mod_entity_row(&row, &ghoul(&[("minecraft:flying_speed", 1.0)], &[])).unwrap_err();
    assert!(e.contains("not one of minecraft:zombie's"), "{e}");
}

/// A declared box replaces the template's width and height, and its eyes are
/// `sized`'s default for it (`0.85 * height`) and its passenger seat the top of the box
/// unless it places its own; every other field keeps the template's text. With no box the row is the template's, byte for byte.
#[test]
fn a_living_mod_types_declared_box_replaces_its_templates() {
    let zombie = r#"{"attributes":{"minecraft:movement_speed":0.23000000417232513},"category":"monster","eye_height":1.74,"fire_immune":false,"height":1.95,"width":0.6}"#;
    let row = serde_json::value::RawValue::from_string(zombie.to_owned()).unwrap();
    let raider = |width: Option<f32>, height: Option<f32>| EntityType {
        id: "ruby:raider".into(),
        template: "minecraft:zombie".into(),
        shadow_radius: None,
        shadow_strength: None,
        item: None,
        damage: 0.0,
        sounds: Default::default(),
        attributes: Default::default(),
        passenger_attachments: Vec::new(),
        width,
        height,
        allowed_in_peaceful: None,
        is_pushable: None,
        do_push: None,
        baby: None,
        experience_multiplier: None,
        raid_waves: None,
    };
    let text = |t: &EntityType| String::from_utf8(mod_entity_row(&row, t).unwrap()).unwrap();
    let template_row = zombie.replace(
        r#""height":1.95,"#,
        r#""height":1.95,"template":"minecraft:zombie","#,
    );
    assert_eq!(text(&raider(None, None)), template_row);
    let boxed = text(&raider(Some(1.4), Some(0.9)));
    let expected = template_row
        .replace(r#""eye_height":1.74"#, r#""eye_height":0.765"#)
        .replace(r#""height":1.95"#, r#""height":0.9"#)
        .replace(r#""width":0.6"#, r#""width":1.4"#);
    // `createDefault(width, height)`'s passenger seat, at the top of the declared box.
    let mut expected: serde_json::Value = serde_json::from_str(&expected).unwrap();
    expected["passenger_attachments"] = serde_json::json!([[0.0, 0.9, 0.0]]);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&boxed).unwrap(),
        expected
    );
    assert_eq!(0.9f32 * 0.85f32, 0.765f32);
    // Seats the type places itself stay as given.
    let mut seated = raider(Some(1.4), Some(0.9));
    seated.passenger_attachments = vec![[0.0, 0.7, -0.1]];
    let seated: serde_json::Value = serde_json::from_str(&text(&seated)).unwrap();
    assert_eq!(
        seated["passenger_attachments"],
        serde_json::json!([[0.0, 0.7, -0.1]])
    );
    let mut peaceful = raider(None, None);
    peaceful.allowed_in_peaceful = Some(true);
    let peaceful: serde_json::Value = serde_json::from_str(&text(&peaceful)).unwrap();
    assert_eq!(peaceful["allowed_in_peaceful"], serde_json::json!(true));
    let mut forbidden = raider(None, None);
    forbidden.allowed_in_peaceful = Some(false);
    let forbidden: serde_json::Value = serde_json::from_str(&text(&forbidden)).unwrap();
    assert_eq!(forbidden["allowed_in_peaceful"], serde_json::json!(false));
    let inherited: serde_json::Value = serde_json::from_str(&text(&raider(None, None))).unwrap();
    assert!(inherited.get("allowed_in_peaceful").is_none());
    let mut baby = raider(Some(0.3), Some(0.85));
    baby.baby = Some(true);
    baby.experience_multiplier = Some(2.5);
    let baby: serde_json::Value = serde_json::from_str(&text(&baby)).unwrap();
    assert_eq!(baby["baby"], serde_json::json!(true));
    assert_eq!(baby["experience_multiplier"], serde_json::json!(2.5));
    // An explicit `false` stays out of the row (its default), and the
    // template's own row remains byte for byte when nothing asks for the keys.
    let mut not_baby = raider(None, None);
    not_baby.baby = Some(false);
    assert_eq!(text(&not_baby), template_row);
}
