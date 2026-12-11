//! A shaped recipe whose pattern `ShapedRecipePattern.Data`'s codec refuses is skipped, as the
//! codec's error skips it in vanilla; the other recipes still load.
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
fn a_shaped_recipe_vanillas_codec_refuses_is_skipped_not_read() {
    let root = tempfile::tempdir().unwrap();
    let recipes = Recipes::from_sources(
        root.path(),
        &Items::empty(),
        &horizon_world::loot::PackOverlay::NONE,
        vec![
            ("test:ragged".into(), shaped(json!(["A", "ABA", "A"]))),
            ("test:wide".into(), shaped(json!(["AAAA"]))),
            ("test:tall".into(), shaped(json!(["A", "A", "A", "A"]))),
            ("test:plain".into(), shaped(json!(["A", "B"]))),
        ],
        &crate::test_resources::server_load(),
    )
    .expect("a refused recipe doesn't stop the load");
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
