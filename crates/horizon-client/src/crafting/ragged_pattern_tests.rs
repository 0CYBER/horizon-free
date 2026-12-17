//! A client projection can omit unrepresentable recipes; a data load must reject them.
use super::{Recipes, pattern_error};
use crate::items::Items;
use serde_json::json;

fn shaped(pattern: serde_json::Value) -> serde_json::Value {
    json!({
        "type": "minecraft:crafting_shaped",
        "category": "misc",
        "pattern": pattern,
        "key": {"A": "minecraft:stick", "B": "minecraft:redstone"},
        "result": {"id": "minecraft:torch", "count": 1}
    })
}

#[test]
fn client_projection_omits_refused_patterns_but_registry_load_collects_them() {
    let root = tempfile::tempdir().unwrap();
    let files = vec![
        ("test:ragged".into(), shaped(json!(["A", "ABA", "A"]))),
        ("test:wide".into(), shaped(json!(["AAAA"]))),
        ("test:tall".into(), shaped(json!(["A", "A", "A", "A"]))),
        ("test:undefined".into(), shaped(json!(["CZ"]))),
        ("test:blank".into(), shaped(json!(["  "]))),
        (
            "test:malformed".into(),
            json!({"type":"minecraft:crafting_shapeless", "ingredients":[42], "result":"torch"}),
        ),
        ("test:plain".into(), shaped(json!(["A", "B"]))),
    ];
    let context = crate::test_resources::server_load();
    let sources = super::ResolvedSources::resolve(files.clone(), &context).unwrap();
    let error = Recipes::from_resolved(
        root.path(),
        &super::tests::registry(&["stick", "redstone", "torch"]),
        &horizon_world::loot::PackOverlay::NONE,
        &sources,
    )
    .err()
    .unwrap()
    .to_string();
    for file in ["ragged.json", "wide.json", "tall.json"] {
        assert!(error.contains(file), "{error}");
    }
    for (file, reason) in [
        ("undefined.json", "undefined symbol"),
        ("blank.json", "empty pattern"),
        ("malformed.json", "invalid ingredient"),
    ] {
        assert!(
            error
                .lines()
                .any(|line| line.contains(file) && line.contains(reason)),
            "{error}"
        );
    }
    assert!(!error.contains("plain.json"), "{error}");
    let recipes = Recipes::from_sources(
        root.path(),
        &Items::empty(),
        &horizon_world::loot::PackOverlay::NONE,
        files,
        &context,
    )
    .unwrap();
    let names: Vec<&str> = recipes.crafting.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["test:plain"]);
}

#[test]
fn a_refused_pattern_gets_vanillas_message_for_its_first_fault() {
    let rows =
        |rows: &[&str]| -> Vec<Vec<char>> { rows.iter().map(|r| r.chars().collect()).collect() };
    // Vanilla's codec walks the rows in order: `AB` breaks the width before `AAAA` breaks the limit.
    assert_eq!(
        pattern_error(&rows(&["A", "AB", "AAAA"])),
        Some("Invalid pattern: each row must be the same width")
    );
    assert_eq!(
        pattern_error(&rows(&[])),
        Some("Invalid pattern: empty pattern not allowed")
    );
}
