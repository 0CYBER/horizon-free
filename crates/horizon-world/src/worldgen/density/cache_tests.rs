use super::*;
#[test]
fn classify_vanilla_density_types_for_cache_fills() {
    // The density parity harness checks these names against both vanilla registries.
    let cases: BTreeMap<String, (String, serde_json::Value)> =
        serde_json::from_str(include_str!("../density_cache_cases.json")).unwrap();
    let noises = BTreeMap::from([("test:n".to_owned(), r#"{"base_octave":-1}"#.to_owned())]);
    for (name, (expected, mut node)) in cases {
        node["type"] = name.clone().into();
        let mut registry = DensityRegistry::from_json(&noises, &BTreeMap::new()).unwrap();
        let result = registry.decode_functions(&[&node.to_string()]);
        if expected == "unsupported" {
            assert!(
                matches!(result, Err(DecodeError::Registry(ref msg)) if msg.contains("unknown density type")),
                "{name}: {result:?}"
            );
        } else {
            result.unwrap();
            let policy = if registry.graph().can_skip_cache_fills() {
                "skip"
            } else {
                "full"
            };
            assert_eq!(policy, expected, "{name}");
        }
    }
}

#[test]
fn unsafe_intermediates_disable_skipping_even_under_a_clamp() {
    for input in [
        r#"{"type":"div","left":1,"right":-0.0}"#,
        r#"{"type":"cube","input":{"type":"cube","input":{"type":"cube","input":100}}}"#,
    ] {
        let mut registry = DensityRegistry::from_json(&BTreeMap::new(), &BTreeMap::new()).unwrap();
        registry
            .decode_functions(&[&format!(
                r#"{{"type":"clamp","input":{input},"min":0,"max":1}}"#
            )])
            .unwrap();
        assert!(!registry.graph().can_skip_cache_fills(), "{input}");
    }
}
