use super::decode::{Gameplay, Validate};
use serde_json::Value;

#[test]
fn typed_fields_keep_defaults_duplicates_and_wrong_type_behavior() -> serde_json::Result<()> {
    let input = r#"{"states":[null,[],{"id":0,"i\u0064":2,"emission":4.5,"dampening":"15",
        "hardness":-0.0,"skylight_down":true,"offset":true,"outline_offset":"true",
        "item":42,"pick_item":"m:seed","render_shape":false,"sound":{"volume":null,"pitch":2,"br\u0065ak":{"id":"a\u0062"},
        "step":false,"hit":{"id":2}},"outline":[[0,1]],"unknown":{"nested":true}}]}"#;
    let parsed: Gameplay<'_> = serde_json::from_str(input)?;
    let entries = parsed.states.0.unwrap();
    assert_eq!(entries[0].id, None);
    assert_eq!(entries[1].id, None);
    let e = &entries[2];
    assert_eq!(e.id, Some(2));
    assert_eq!(e.emission.as_f64(), Some(4.5));
    assert_eq!(e.dampening.as_f64().unwrap_or(0.0), 0.0);
    assert_eq!(e.hardness.as_f64().unwrap().to_bits(), (-0.0f64).to_bits());
    assert!(e.skylight_down && e.outline_offset.unwrap_or(e.offset));
    assert_eq!(e.item, None);
    assert_eq!(e.pick_item.as_deref(), Some("m:seed"));
    assert_eq!(e.render_shape, None);
    assert_eq!((e.sound.volume, e.sound.pitch), (1.0, 2.0));
    assert_eq!(e.sound.on_break.id.as_deref(), Some("ab"));
    assert_eq!(e.sound.step.id, None);
    assert_eq!(e.sound.hit.id, None);
    assert_eq!(e.outline.unwrap().get(), "[[0,1]]");
    for input in ["null", "[]", "{}", r#"{"states":null}"#, r#"{"states":{}}"#] {
        let parsed: Gameplay<'_> = serde_json::from_str(input)?;
        assert!(parsed.states.0.is_none());
    }
    for input in [
        r#"{"states":["#,
        r#"{"states":[{"id":1e400}]}"#,
        "{} trailing",
        r#"{"unknown":1e400}"#,
    ] {
        let before = serde_json::from_str::<Value>(input).err().unwrap();
        let after = serde_json::from_str::<Gameplay<'_>>(input).err().unwrap();
        assert_eq!(before.classify(), after.classify());
    }
    Ok(())
}

#[test]
fn wrong_type_containers_drain_to_permissive_defaults() -> serde_json::Result<()> {
    let input = r#"{"states":[{"id":[2],"friction":[1,{"x":1}],"explosion_resistance":{"x":[2]},
        "item":{"x":1},"pick_item":["seed"],"render_shape":{"x":1},
        "skylight_down":[true],"offset":{"x":1},"map_color":{"x":2},
        "outline_offset":[true],"sound":{"volume":[1],"pitch":{"x":1}}}]}"#;
    let parsed: Gameplay<'_> = serde_json::from_str(input)?;
    let entries = parsed.states.0.unwrap();
    let e = &entries[0];
    assert_eq!(e.id, None);
    assert_eq!(e.friction, 0.0);
    assert_eq!(e.explosion_resistance, 0.0);
    assert_eq!(e.item, None);
    assert_eq!(e.pick_item, None);
    assert_eq!(e.render_shape, None);
    assert!(!e.skylight_down && !e.offset);
    assert_eq!(e.map_color, None);
    assert_eq!(e.outline_offset, None);
    assert_eq!((e.sound.volume, e.sound.pitch), (1.0, 1.0));
    for input in [
        r#"{"states":[{"friction":[1e400]}]}"#,
        r#"{"states":[{"explosion_resistance":{"x":1e400}}]}"#,
        r#"{"states":[{"item":[1e400]}]}"#,
        r#"{"states":[{"pick_item":{"x":1e400}}]}"#,
    ] {
        let before = serde_json::from_str::<Value>(input).err().unwrap();
        let after = serde_json::from_str::<Gameplay<'_>>(input).err().unwrap();
        assert_eq!(before.classify(), after.classify());
    }
    Ok(())
}

#[test]
fn raw_shape_capture_keeps_original_json_errors() {
    let deep = format!("{}0{}", "[".repeat(130), "]".repeat(130));
    let inputs = [
        br#"{"states":[{"outline":[[1e400]],"outline":[]}]}"#.to_vec(),
        format!("{{\"states\":[{{\"outline\":{deep}}}]}}").into_bytes(),
        br#"{"states":[{"outline":[[0]]}]} trailing"#.to_vec(),
        b"{\"states\":[{\"outline\":[[\"\xff\"]]}]}".to_vec(),
    ];
    for input in inputs {
        let old = serde_json::from_slice::<Value>(&input).err().unwrap();
        let new = serde_json::from_slice::<Validate>(&input).err().unwrap();
        assert_eq!(
            (old.classify(), old.line(), old.column()),
            (new.classify(), new.line(), new.column())
        );
    }
}
