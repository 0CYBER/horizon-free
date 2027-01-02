use super::*;
use serde_json::json;

/// `location_based_effects` is an optional list of conditional effects, and a
/// body item swap runs only those of archetypes the old item was not in.
#[test]
fn location_based_effects_decode_and_run_for_newly_matched_archetypes() {
    let disk = json!({"effect": {"type": "minecraft:replace_disk", "radius": 3.0, "height": 1.0}});
    let decoded = |effects: Value| location_effects(&json!({"location_based_effects": effects}));
    assert_eq!(location_effects(&json!({})), Some(vec![]), "optional");
    assert_eq!(decoded(json!([disk])), Some(vec![disk.clone()]));
    assert_eq!(decoded(disk.clone()), None, "not a list");
    assert_eq!(decoded(json!([{"requirements": {}}])), None, "no effect");

    let entry = |location_effects| Entry {
        body: super::super::ARCHETYPES[0],
        modifiers: Vec::new(),
        contact: None,
        location_effects,
    };
    let table = Archetypes {
        entries: vec![entry(vec![]), entry(vec![disk.clone()])],
        by_item: HashMap::from([
            ("test:stone".into(), vec![0]),
            ("test:ice".into(), vec![1]),
            ("test:snow".into(), vec![0, 1]),
        ]),
        ..Default::default()
    };
    let effects = |item, previous| {
        table
            .location_effects(item, previous)
            .cloned()
            .collect::<Vec<_>>()
    };
    let disk = vec![disk];
    assert_eq!(effects("test:ice", None), disk);
    assert_eq!(effects("test:snow", Some("test:stone")), disk);
    assert!(effects("test:snow", Some("test:ice")).is_empty());
    assert!(effects("test:stone", None).is_empty());
}
