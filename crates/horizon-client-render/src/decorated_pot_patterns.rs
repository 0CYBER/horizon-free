//! Decorated-pot sherd pattern resolution (`provides_pottery_pattern` ->
//! `data/<namespace>/decorated_pot_pattern/<name>.json` -> atlas sprite key).

use crate::Result;
use horizon_assets::resource_source::ResourceSource;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

pub(super) fn load_pot_patterns(
    source: &ResourceSource,
    entries: &BTreeMap<String, Value>,
) -> Result<HashMap<String, String>> {
    let mut pot_patterns = HashMap::new();
    for (item, components) in entries {
        let Some(pattern) = components["minecraft:provides_pottery_pattern"].as_str() else {
            continue;
        };
        let (namespace, name) = pattern.split_once(':').unwrap_or(("minecraft", pattern));
        let file = format!("data/{namespace}/decorated_pot_pattern/{name}.json");
        let Ok(def) = source.read(&file) else {
            continue;
        };
        let def: Value = serde_json::from_slice(&def)?;
        if let Some(asset) = def["asset_id"].as_str() {
            pot_patterns.insert(item.clone(), decorated_pot_pattern_sprite(asset));
        }
    }
    Ok(pot_patterns)
}

pub(super) fn decorated_pot_pattern_sprite(asset_id: &str) -> String {
    match asset_id.split_once(':') {
        Some(("minecraft", path)) => format!("entity/decorated_pot/{path}"),
        Some((namespace, path)) => format!("{namespace}:entity/decorated_pot/{path}"),
        None => format!("entity/decorated_pot/{asset_id}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_assets::resource_source::Resource;
    use serde_json::json;

    #[test]
    fn pack_and_vanilla_decorated_pot_sherds_resolve_to_entity_sprites() {
        let files = BTreeMap::from([
            (
                "data/minecraft/decorated_pot_pattern/angler.json".to_owned(),
                Resource::bytes(br#"{"asset_id":"minecraft:angler_pottery_pattern"}"#.to_vec()),
            ),
            (
                "data/mypack/decorated_pot_pattern/rune.json".to_owned(),
                Resource::bytes(br#"{"asset_id":"mypack:rune_pottery_pattern"}"#.to_vec()),
            ),
            (
                "data/mypack/decorated_pot_pattern/bare.json".to_owned(),
                Resource::bytes(br#"{"asset_id":"bare_pottery_pattern"}"#.to_vec()),
            ),
        ]);
        let source = ResourceSource::indexed(files);
        let defaults = BTreeMap::from([
            (
                "minecraft:angler_pottery_sherd".to_owned(),
                json!({"minecraft:provides_pottery_pattern": "minecraft:angler"}),
            ),
            (
                "mypack:rune_pottery_sherd".to_owned(),
                json!({"minecraft:provides_pottery_pattern": "mypack:rune"}),
            ),
            (
                "mypack:bare_pottery_sherd".to_owned(),
                json!({"minecraft:provides_pottery_pattern": "mypack:bare"}),
            ),
            ("minecraft:brick".to_owned(), json!({})),
        ]);

        let patterns = load_pot_patterns(&source, &defaults).unwrap();
        assert_eq!(
            patterns
                .get("minecraft:angler_pottery_sherd")
                .map(String::as_str),
            Some("entity/decorated_pot/angler_pottery_pattern")
        );
        assert_eq!(
            patterns
                .get("mypack:rune_pottery_sherd")
                .map(String::as_str),
            Some("mypack:entity/decorated_pot/rune_pottery_pattern")
        );
        assert_eq!(
            patterns
                .get("mypack:bare_pottery_sherd")
                .map(String::as_str),
            Some("entity/decorated_pot/bare_pottery_pattern")
        );
        assert!(!patterns.contains_key("minecraft:brick"));
    }
}
