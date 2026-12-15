//! Class membership derived from the first state of each registered block.
use horizon_world::level::classes::Class;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Nested recipe ingredients can reference a generated class tag.
pub fn refers_to_class(value: &Value, prefix: &str) -> bool {
    match value {
        Value::String(text) => text.trim_start_matches('#').starts_with(prefix),
        Value::Array(values) => values.iter().any(|v| refers_to_class(v, prefix)),
        Value::Object(entries) => entries.values().any(|v| refers_to_class(v, prefix)),
        _ => false,
    }
}

/// Start each class empty, including those with no blocks. State properties
/// cannot change class membership, so visit a block's inheritance chain once.
pub fn add_memberships<'a>(
    tags: &mut HashMap<String, HashSet<String>>,
    states: impl IntoIterator<Item = (&'a str, impl IntoIterator<Item = &'a str>)>,
) {
    for class in Class::ALL {
        tags.insert(class.tag().to_owned(), HashSet::new());
    }
    let mut seen = HashSet::new();
    for (block, chain) in states {
        if !seen.insert(block) {
            continue;
        }
        for name in chain {
            if let Some(class) = Class::from_java(name) {
                tags.get_mut(class.tag()).unwrap().insert(block.to_owned());
            }
        }
    }
}
