use super::*;

#[test]
fn a_level_needs_its_dimension_types_build_range() {
    let types = BTreeMap::from([
        (
            "litho:tall".to_owned(),
            r#"{"min_y":-64,"height":512}"#.to_owned(),
        ),
        ("litho:partial".to_owned(), r#"{"height":128}"#.to_owned()),
        ("litho:bad".to_owned(), r#"{"height":500}"#.to_owned()),
        ("minecraft:overworld".to_owned(), "{}".to_owned()),
    ]);
    let check = |ty: Value| checked_height(&types, &ty);
    for (ty, range) in [
        (Value::from("litho:tall"), (-64, 512)),
        // A pack broke this one.
        ("minecraft:overworld".into(), (-64, 384)),
        ("minecraft:the_end".into(), (0, 256)),
        ("overworld".into(), (-64, 384)),
        (":overworld".into(), (-64, 384)),
        (serde_json::json!({"min_y": 0, "height": 256}), (0, 256)),
    ] {
        let height = check(ty.clone()).unwrap();
        assert_eq!((height.min_y, height.height), range, "{ty}");
    }
    for ty in ["litho:gone", "minecraft:gone"] {
        assert!(matches!(
            check(ty.into()),
            Err(GeneratorError::Missing("dimension type", _))
        ));
    }
    for ty in [
        Value::from("litho:bad"),
        "litho:partial".into(),
        serde_json::json!({"min_y": 0, "height": 250}),
        Value::Null,
        7.into(),
        serde_json::json!([]),
    ] {
        assert!(matches!(check(ty), Err(GeneratorError::BuildRange(_))));
    }
}

/// Preparing the game's data again can't bring back a mod's file, so its
/// absence names the mod, not the bundle.
#[test]
fn a_missing_mod_resource_names_its_namespace() {
    let added = GeneratorError::Missing("noise settings", "litho:gameplay".into());
    assert!(added.is_added_resource());
    assert!(GeneratorError::BuildRange("litho:tall".into()).is_added_resource());
    assert_eq!(
        added.to_string(),
        "invalid generator resources: missing noise settings litho:gameplay: the mod or data \
         pack that adds \"litho\" is not installed, or its file was left out (see \
         horizon-mod-content-warnings.txt)"
    );
    let vanilla = GeneratorError::Missing("noise settings", "minecraft:overworld".into());
    assert!(!vanilla.is_added_resource());
    assert_eq!(
        vanilla.to_string(),
        "invalid generator resources: missing noise settings minecraft:overworld"
    );
    // An empty namespace is vanilla's.
    assert!(!GeneratorError::Missing("noise settings", ":gone".into()).is_added_resource());
}
