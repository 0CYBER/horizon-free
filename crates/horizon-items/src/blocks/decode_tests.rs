use super::*;

#[test]
fn shape_identity_and_geometry_match_the_value_loader() -> crate::Result<()> {
    let inputs = [
        "[]",
        "[ ]",
        "[[0,0,0,1,1,1]]",
        "[ [0, 0, 0, 1, 1, 1] ]",
        "[[0.0,0,0,1,1,1]]",
        "[[0e0,0,0,1,1,1]]",
        "[[-0.0,0,0,1,1,1]]",
        "[[0,0,0,1,1,1,7]]",
        "[[0,0,0,1,1,1,8]]",
        "[[1,null,\"2\"],true,{}]",
        "[[1,null,\"\\u0032\"],true,{}]",
        "[{\"z\":0,\"a\":1}]",
        "[{\"a\":1,\"z\":0}]",
        "[[18446744073709551615,-9223372036854775808,1e20]]",
        "[{\"a\":2,\"a\":1,\"z\":0}]",
    ];
    let values = inputs
        .iter()
        .map(|s| serde_json::from_str::<Value>(s))
        .collect::<Result<Vec<_>, _>>()?;
    // Value equality merges signed zero; the legacy string keys do not.
    let keys: Vec<_> = values.iter().map(Value::to_string).collect();
    let mut shapes = Shapes::default();
    let actual = inputs
        .iter()
        .map(|s| {
            shapes.intern(Some(serde_json::from_str::<&RawValue>(s)?), || {
                panic!("array fallback")
            })
        })
        .collect::<crate::Result<Vec<_>>>()?;
    for (i, value) in values.iter().enumerate() {
        let expected: Vec<[f64; 6]> = value
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|b| {
                let b = b.as_array()?;
                Some(std::array::from_fn(|i| {
                    b.get(i).and_then(Value::as_f64).unwrap_or(0.0)
                }))
            })
            .collect();
        // Bit comparisons include negative zero.
        assert_eq!(
            actual[i]
                .iter()
                .flatten()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>(),
            expected
                .iter()
                .flatten()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>()
        );
        for j in 0..values.len() {
            assert_eq!(
                Arc::ptr_eq(&actual[i], &actual[j]),
                keys[i] == keys[j],
                "{i}, {j}"
            );
        }
    }
    for input in ["null", "false", "7", "{}", "\"shape\""] {
        let raw = serde_json::from_str(input)?;
        let a = shapes.intern(Some(raw), || vec![[7.0; 6]])?;
        let b = shapes.intern(Some(raw), || vec![[7.0; 6]])?;
        assert_eq!(&*a, &[[7.0; 6]]);
        assert!(!Arc::ptr_eq(&a, &b)); // Fallbacks were never interned.
    }
    Ok(())
}

#[test]
fn the_validation_error_still_fails_the_load_first() {
    // The typed decode reads this shape (raw), the validation pass rejects
    // its number, and the empty behaviour document would fail the load next.
    let facts = br#"{"states":[{"id":0,"outline":[[1e400]]}]}"#;
    let expected = serde_json::from_slice::<Value>(facts)
        .unwrap_err()
        .to_string();
    let root = std::env::temp_dir().join(format!("horizon-facts-validate-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("gameplay-facts.json"), facts).unwrap();
    let registry = horizon_world::registry::BlockRegistry::from_facts_json(
        &br#"{"states":[["minecraft:air",true,false,"","minecraft:air"]],"defaults":{"minecraft:air":0}}"#[..],
    )
    .unwrap();
    let expected = format!("{}: {expected}", root.join("gameplay-facts.json").display());
    for parallel in [false, true] {
        let error = super::super::BlockFacts::load_with_projection(
            &root,
            &registry,
            &Value::Null,
            parallel,
        )
        .err()
        .unwrap();
        assert_eq!(error.to_string(), expected, "parallel: {parallel}");
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_state_past_the_registry_has_airs_facts() {
    let registry = horizon_world::registry::BlockRegistry::from_facts_json(
        &br#"{"states":[["minecraft:air",true,false,"","minecraft:air"],["minecraft:stone",true,false,"","minecraft:stone"]],"defaults":{"minecraft:air":0,"minecraft:stone":1}}"#[..],
    )
    .unwrap();
    let root = std::env::temp_dir().join(format!("horizon-facts-unknown-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("gameplay-facts.json"),
        br#"{"states":[{"id":0},{"id":1}]}"#,
    )
    .unwrap();
    let behaviours = serde_json::json!({
        "states": [[0, 0], [0, 0]],
        "blocks": [
            {"name": "minecraft:air", "class": ["Block"]},
            {"name": "minecraft:stone", "class": ["Block"]},
        ],
    });
    let facts =
        super::super::BlockFacts::load_with_behaviour_json(&root, &registry, &behaviours).unwrap();
    std::fs::remove_dir_all(&root).unwrap();

    let id = horizon_world::registry::BlockStateId;
    assert_eq!(&*facts.get(id(1)).name, "minecraft:stone");
    assert!(!facts.is_air(id(1)));
    assert_eq!(&*facts.get(id(2)).name, "minecraft:air");
    assert!(facts.is_air(id(2)));
}
