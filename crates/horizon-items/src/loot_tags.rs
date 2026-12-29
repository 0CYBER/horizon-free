//! Borrow the item engine's authoritative merged tags during custom loot evaluation.
use crate::items::{Items, TagRegistry};
use horizon_world::loot::BoundTag;

impl horizon_world::loot::LootTags for Items {
    fn bound_tag(&self, registry: &str, tag: &str) -> BoundTag<'_> {
        let kind = match registry {
            "item" => TagRegistry::Item,
            "block" => TagRegistry::Block,
            "fluid" => TagRegistry::Fluid,
            _ => return BoundTag::Unavailable,
        };
        match self.tag_members(kind, tag) {
            // Generated class tags can exist before a server sends its block tags.
            Some(ids) => BoundTag::Members(ids),
            None if self.has_tag_registry(kind) => BoundTag::Missing,
            None => BoundTag::Unavailable,
        }
    }
    fn members(&self, registry: &str, tag: &str) -> Vec<String> {
        match registry {
            "item" => &self.item_tag_order,
            "block" => &self.block_tag_order,
            "fluid" => &self.fluid_tag_order,
            "entity_type" => {
                return ordered_members(&self.entity_type_tag_order, &self.entity_type_tags, tag);
            }
            "block_entity_type" => {
                return ordered_members(
                    &self.block_entity_type_tag_order,
                    &self.block_entity_type_tags,
                    tag,
                );
            }
            _ => return Vec::new(),
        }
        .get(tag)
        .cloned()
        .unwrap_or_default()
    }
    fn contains(&self, registry: &str, tag: &str, id: &str) -> bool {
        match registry {
            "item" => &self.item_tags,
            "block" => &self.block_tags,
            "fluid" => &self.fluid_tags,
            "entity_type" => &self.entity_type_tags,
            "block_entity_type" => &self.block_entity_type_tags,
            _ => return false,
        }
        .get(tag)
        .is_some_and(|members| members.contains(id))
    }
    fn tag_names(&self, registry: &str) -> Option<Vec<String>> {
        let tags = match registry {
            "item" => &self.item_tags,
            "block" => &self.block_tags,
            "fluid" => &self.fluid_tags,
            "entity_type" => &self.entity_type_tags,
            "block_entity_type" => &self.block_entity_type_tags,
            _ => return Some(Vec::new()),
        };
        let mut names: Vec<String> = tags.keys().cloned().collect();
        names.sort_unstable();
        Some(names)
    }
    fn damage_type_in_tag(&self, damage_type: &str, tag: &str) -> Option<bool> {
        Items::damage_type_in_tag(self, damage_type, tag)
    }
}

/// Members in the resolved order the table now keeps; a table built before the order map
/// existed (or a test setting only the set) falls back to sorted members.
fn ordered_members(
    order: &std::collections::HashMap<String, Vec<String>>,
    tags: &std::collections::HashMap<String, std::collections::HashSet<String>>,
    tag: &str,
) -> Vec<String> {
    order
        .get(tag)
        .cloned()
        .unwrap_or_else(|| sorted_members(tags, tag))
}

/// Members of a registry tag the item table keeps only as a set: sorted for a
/// deterministic order.
fn sorted_members(
    tags: &std::collections::HashMap<String, std::collections::HashSet<String>>,
    tag: &str,
) -> Vec<String> {
    let mut members: Vec<String> = tags.get(tag).into_iter().flatten().cloned().collect();
    members.sort_unstable();
    members
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_world::loot::LootTags;
    use std::collections::HashMap;
    use std::sync::Arc;

    #[test]
    fn loot_reads_use_current_registry_and_member_order() {
        let mut items = Items::for_tests(HashMap::new());
        for (kind, registry, member) in [
            (TagRegistry::Item, "item", "minecraft:stick"),
            (TagRegistry::Block, "block", "minecraft:stone"),
            (TagRegistry::Fluid, "fluid", "minecraft:water"),
        ] {
            items.set_tags(
                kind,
                HashMap::from([("test:tag".into(), vec![member.into()])]),
            );
            assert_eq!(items.members(registry, "test:tag"), [member]);
            assert!(items.contains(registry, "test:tag", member));
            assert!(!items.contains(registry, "test:missing", member));
        }
        items.set_tags(
            TagRegistry::Item,
            HashMap::from([(
                "test:tag".into(),
                vec!["minecraft:potion".into(), "minecraft:stick".into()],
            )]),
        );
        assert_eq!(
            items.members("item", "test:tag"),
            ["minecraft:potion", "minecraft:stick"]
        );
        items.set_tags(TagRegistry::Item, HashMap::new());
        assert!(!items.contains("item", "test:tag", "minecraft:stick"));
        assert_eq!(items.members("block", "test:tag"), ["minecraft:stone"]);
    }

    #[test]
    fn with_tags_keeps_entity_and_block_entity_member_order() {
        let items = Items::for_tests(HashMap::new()).with_tags(
            None,
            None,
            Some(HashMap::from([(
                "test:undead".into(),
                vec!["minecraft:zombie".into(), "minecraft:skeleton".into()],
            )])),
            Some(HashMap::from([(
                "test:machines".into(),
                vec!["minecraft:furnace".into(), "minecraft:chest".into()],
            )])),
        );
        assert_eq!(
            items.members("entity_type", "test:undead"),
            ["minecraft:zombie", "minecraft:skeleton"]
        );
        assert_eq!(
            items.members("block_entity_type", "test:machines"),
            ["minecraft:furnace", "minecraft:chest"]
        );
    }

    #[test]
    fn entity_and_block_entity_type_tags_are_read_by_reverse_queries() {
        let mut items = Items::for_tests(HashMap::new());
        items.entity_type_tags = Arc::new(HashMap::from([(
            "minecraft:undead".into(),
            ["minecraft:zombie".into(), "minecraft:skeleton".into()]
                .into_iter()
                .collect(),
        )]));
        items.entity_type_tag_order = HashMap::from([(
            "minecraft:undead".into(),
            vec!["minecraft:zombie".into(), "minecraft:skeleton".into()],
        )]);
        items.block_entity_type_tags = Arc::new(HashMap::from([
            (
                "test:containers".into(),
                ["minecraft:chest".into(), "minecraft:furnace".into()]
                    .into_iter()
                    .collect(),
            ),
            ("test:empty".into(), std::collections::HashSet::new()),
        ]));
        items.block_entity_type_tag_order = HashMap::from([
            (
                "test:containers".into(),
                vec!["minecraft:furnace".into(), "minecraft:chest".into()],
            ),
            ("test:empty".into(), Vec::new()),
        ]);

        assert!(items.contains("entity_type", "minecraft:undead", "minecraft:zombie"));
        assert!(!items.contains("entity_type", "minecraft:undead", "minecraft:cow"));
        assert!(!items.contains("entity_type", "test:missing", "minecraft:zombie"));
        assert_eq!(
            items.members("entity_type", "minecraft:undead"),
            ["minecraft:zombie", "minecraft:skeleton"]
        );
        assert!(items.members("entity_type", "test:missing").is_empty());
        assert_eq!(
            items.tag_names("entity_type"),
            Some(vec!["minecraft:undead".to_owned()])
        );

        assert!(items.contains("block_entity_type", "test:containers", "minecraft:chest"));
        assert!(items.contains("block_entity_type", "test:containers", "minecraft:furnace"));
        assert_eq!(
            items.members("block_entity_type", "test:containers"),
            ["minecraft:furnace", "minecraft:chest"]
        );
        assert!(items.members("block_entity_type", "test:empty").is_empty());
        assert_eq!(
            items.tag_names("block_entity_type"),
            Some(vec!["test:containers".to_owned(), "test:empty".to_owned()])
        );
    }
}
