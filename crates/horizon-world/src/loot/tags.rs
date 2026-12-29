//! Engine-owned tag reads passed only while evaluating custom loot kinds.

/// One tag from the current evaluator, without copying its ordered members.
pub enum BoundTag<'a> {
    /// This source cannot establish binding for the requested registry.
    Unavailable,
    /// The registry was bound without this name.
    Missing,
    /// Ordered IDs in an item table, possibly empty.
    Members(&'a [String]),
    /// A loot tag flattened to direct, deduplicated IDs by the binder.
    Layer(&'a TagLayers),
}

/// Authoritative tag reads without a game or registry borrow.
/// Registry names are vanilla directory names (`item`, `block`, `fluid`, `entity_type`,
/// `block_entity_type`).
pub trait LootTags {
    /// Members of one tag in its resolved order. Unknown tags are empty.
    fn members(&self, registry: &str, tag: &str) -> Vec<String>;
    /// Look up a single item, block or fluid tag in the successfully bound snapshot.
    fn bound_tag(&self, _registry: &str, _tag: &str) -> BoundTag<'_> {
        BoundTag::Unavailable
    }
    /// Whether one registry value belongs to a tag.
    fn contains(&self, registry: &str, tag: &str, id: &str) -> bool {
        self.members(registry, tag)
            .iter()
            .any(|member| member == id)
    }
    /// Every tag name of a registry these reads know, for a member's reverse read
    /// (`Holder.tags()`): each one `contains` answers for. None when this source can't list
    /// them, so a reverse read answers "unavailable" rather than a partial list.
    fn tag_names(&self, _registry: &str) -> Option<Vec<String>> {
        None
    }
    /// Whether `damage_type` is in the damage type tag `tag`. `Some(true)` or `Some(false)` for
    /// a known damage type (`Some(false)` for an undefined tag); `None` when `damage_type` is
    /// not in the bound damage type registry or no damage type registry is bound.
    fn damage_type_in_tag(&self, _damage_type: &str, _tag: &str) -> Option<bool> {
        None
    }
}

impl LootTags for super::LootData {
    fn bound_tag(&self, registry: &str, tag: &str) -> BoundTag<'_> {
        // Items bind against item facts. Without a frozen block or fluid registry,
        // a resource-only load cannot verify required entries.
        match registry {
            "item" => {}
            "block" | "fluid" if self.frozen_tag_registries.contains(registry) => {}
            _ => return BoundTag::Unavailable,
        }
        let Some(tags) = self.tags.get(registry) else {
            return BoundTag::Unavailable;
        };
        tags.get(tag).map_or(BoundTag::Missing, BoundTag::Layer)
    }
    fn contains(&self, registry: &str, tag: &str, id: &str) -> bool {
        self.in_tag(registry, tag, id)
    }
    fn members(&self, registry: &str, tag: &str) -> Vec<String> {
        self.tag(registry, tag)
    }
    fn tag_names(&self, registry: &str) -> Option<Vec<String>> {
        // Without the registry export that binds tag members, the new type
        // lookups cannot tell a real type from an absent one: report them as
        // unavailable instead of exposing unfiltered members.
        if matches!(registry, "entity_type" | "block_entity_type")
            && !self.frozen_tag_registries.contains(registry)
        {
            return None;
        }
        Some(self.tag_names_of(registry))
    }
    fn damage_type_in_tag(&self, damage_type: &str, tag: &str) -> Option<bool> {
        self.damage_type_in_tag(damage_type, tag)
    }
}

use crate::tag_layers::TagLayers;
use std::collections::{HashMap, HashSet};

/// The loot snapshot keeps one normalized layer per successful tag. Only
/// direct entries remain, so lookups never walk the dependency graph again.
pub(super) type Bound = HashMap<&'static str, HashMap<String, TagLayers>>;

fn bound_layers(tags: HashMap<String, Vec<String>>) -> HashMap<String, TagLayers> {
    tags.into_iter()
        .map(|(name, members)| (name, TagLayers::bound(members)))
        .collect()
}

pub(super) fn members<'a>(
    tags: &'a Bound,
    registry: &str,
    name: &str,
) -> impl Iterator<Item = &'a String> {
    tags.get(registry)
        .and_then(|tags| tags.get(name))
        .into_iter()
        .flat_map(TagLayers::bound_ids)
}

/// Bind once before walking holder sets, so predicate reads, tag entries,
/// smelting recipes and native loot functions see exactly the same members.
pub(super) fn bind(
    root: &std::path::Path,
    overlay: &super::PackOverlay,
    binding: &super::holder_sets::Binding,
) -> std::io::Result<(Bound, HashSet<&'static str>)> {
    let mut ids = crate::tag_layers::frozen_registry_ids(
        root,
        &[
            "block",
            "fluid",
            "entity_type",
            "block_entity_type",
            "damage_type",
            "villager_type",
            "worldgen/structure",
            "potion",
        ],
    );
    // These data-driven registries are not among the holder-set universes.
    for kind in [
        "damage_type",
        "worldgen/structure",
        "trim_material",
        "trim_pattern",
        "jukebox_song",
    ] {
        if let Some(known) = ids.get_mut(kind) {
            known.retain(|name| !overlay.hides_id(kind, name));
        }
        for ns in crate::json_folder::namespaces(&root.join("data")) {
            let dir = root.join("data").join(&ns).join(kind);
            if !dir.is_dir() {
                continue;
            }
            for (name, _) in crate::json_folder::list(&dir)? {
                let id = format!("{ns}:{name}");
                if !overlay.hides_id(kind, &id) {
                    ids.entry(kind).or_default().insert(id);
                }
            }
        }
        for (id, _) in overlay.kind(kind) {
            ids.entry(kind).or_default().insert(id.to_owned());
        }
    }
    let mut bound = Bound::new();
    for kind in [
        "item",
        "block",
        "fluid",
        "enchantment",
        "instrument",
        "entity_type",
        "block_entity_type",
        "damage_type",
        "villager_type",
        "worldgen/biome",
        "worldgen/structure",
        "loot_table",
        "predicate",
        "item_modifier",
        "trim_material",
        "trim_pattern",
        "jukebox_song",
        "attribute",
        "potion",
    ] {
        // Item and enchantment lists are sorted by identifier. Instrument and
        // biome lists have file order (path first), not identifier order.
        let universe = binding.universes.get(kind);
        let by_name = universe
            .filter(|_| matches!(kind, "instrument" | "worldgen/biome"))
            .map(|names| names.iter().map(String::as_str).collect::<HashSet<_>>());
        let frozen = ids.get(kind);
        let tags = crate::tag_layers::load_with_overlay(root, kind, overlay, |id| {
            if let Some(names) = &by_name {
                names.contains(id)
            } else if let Some(names) = universe {
                names.binary_search_by(|name| name.as_str().cmp(id)).is_ok()
            } else {
                frozen.is_none_or(|names| names.contains(id))
            }
        })?;
        bound.insert(kind, bound_layers(tags));
    }
    Ok((bound, ids.into_keys().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn resolved(tags: HashMap<String, TagLayers>) -> Bound {
        HashMap::from([("item", bound_layers(TagLayers::resolve_all(tags, |_| true)))])
    }

    fn layers(values: Vec<serde_json::Value>) -> TagLayers {
        TagLayers::from_file(&json!({ "values": values }))
    }

    #[test]
    fn a_removal_takes_out_an_entry_or_a_nested_tags_members() {
        let mut tags = std::collections::HashMap::new();
        let mut things = layers(vec![json!("minecraft:stone"), json!("#test:other")]);
        things.push(&json!({"values": [], "remove": ["minecraft:stone"]}));
        tags.insert("test:things".into(), things);
        tags.insert(
            "test:other".into(),
            layers(vec![json!("minecraft:dirt"), json!("minecraft:sand")]),
        );
        let mut gone = layers(vec![json!("#test:things")]);
        gone.push(&json!({"values": [], "remove": ["#test:other"]}));
        tags.insert("test:gone".into(), gone);
        let tags = resolved(tags);
        assert_eq!(
            members(&tags, "item", "test:things").collect::<Vec<_>>(),
            ["minecraft:dirt", "minecraft:sand"]
        );
        assert!(members(&tags, "item", "test:gone").next().is_none());
    }
    #[test]
    fn repeated_shared_subtags_are_visited_once_without_exponential_work() {
        let mut tags = std::collections::HashMap::new();
        for index in 0..128 {
            let next = json!(format!("#test:{}", index + 1));
            tags.insert(format!("test:{index}"), layers(vec![next.clone(), next]));
        }
        tags.insert("test:128".into(), layers(vec![json!("minecraft:stick")]));
        // A deterministic test-only work budget kills repeated traversal without a
        // timing assertion or allowing an exponential mutant to hang the suite.
        let bound = crate::tag_layers::work_budget::with_limit(4096, || resolved(tags));
        let result = members(&bound, "item", "test:0").collect::<Vec<_>>();
        assert_eq!(result, ["minecraft:stick"]);
    }

    #[test]
    fn nested_members_preserve_order_deduplicate_and_do_not_truncate_at_sixteen() {
        let mut tags = std::collections::HashMap::new();
        for index in 0..64 {
            tags.insert(
                format!("test:{index}"),
                layers(vec![json!(format!("#test:{}", index + 1))]),
            );
        }
        tags.insert(
            "test:64".into(),
            layers(vec![
                json!("minecraft:stick"),
                json!({"id":"minecraft:potion"}),
                json!("minecraft:stick"),
            ]),
        );
        let bound = resolved(tags.clone());
        assert_eq!(
            members(&bound, "item", "test:0").collect::<Vec<_>>(),
            ["minecraft:stick", "minecraft:potion"]
        );
        assert!(members(&bound, "item", "test:missing").next().is_none());
        tags.insert("test:64".into(), layers(vec![json!("#test:0")]));
        assert!(members(&resolved(tags), "item", "test:0").next().is_none());
    }
}
