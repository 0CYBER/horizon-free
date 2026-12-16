//! Frozen item-tag snapshots carried by loop contexts across resource generations.
use super::LoopContext;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Clone, Default)]
pub(super) struct ItemTagMembers {
    order: Box<[String]>,
    members: HashSet<String>,
}

#[derive(Clone, Default)]
pub(super) struct ItemTagSnapshot {
    tags: HashMap<String, ItemTagMembers>,
}

impl ItemTagSnapshot {
    fn from_order(tags: HashMap<String, Vec<String>>) -> Self {
        let tags = tags
            .into_iter()
            .map(|(tag, items)| {
                let mut members = HashSet::with_capacity(items.len());
                let mut order = Vec::with_capacity(items.len());
                for item in items {
                    if members.insert(item.clone()) {
                        order.push(item);
                    }
                }
                (
                    tag,
                    ItemTagMembers {
                        order: order.into_boxed_slice(),
                        members,
                    },
                )
            })
            .collect();
        Self { tags }
    }
}

impl LoopContext {
    /// Publish this generation's authoritative item-tag snapshot (`None` when
    /// item tags are not yet ready). Cloned readers keep their previous generation.
    pub fn set_item_tags(&mut self, tags: Option<HashMap<String, Vec<String>>>) {
        self.item_tags = tags.map(|tags| Arc::new(ItemTagSnapshot::from_order(tags)));
    }

    /// Whether `item` is in `tag` in this generation's frozen item-tag snapshot.
    /// Returns `None` before item tags are published; unknown tags return `Some(false)`.
    pub fn is_in_item_tag(&self, item: &str, tag: &str) -> Option<bool> {
        let snapshot = self.item_tags.as_ref()?;
        Some(
            snapshot
                .tags
                .get(tag)
                .is_some_and(|members| members.members.contains(item)),
        )
    }

    /// Number of items in `tag` in authoritative source order.
    /// Returns `None` before item tags are published; unknown tags return `Some(0)`.
    pub fn item_tag_count(&self, tag: &str) -> Option<usize> {
        let snapshot = self.item_tags.as_ref()?;
        Some(
            snapshot
                .tags
                .get(tag)
                .map_or(0, |members| members.order.len()),
        )
    }

    /// The `index`-th item in `tag` in authoritative source order.
    /// Returns `None` before item tags are published, for unknown tags, or out of range.
    pub fn item_tag_at(&self, tag: &str, index: usize) -> Option<&str> {
        let snapshot = self.item_tags.as_ref()?;
        snapshot.tags.get(tag)?.order.get(index).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DataLoadOrigin, LoadContext, LoadInputs, LoopSide};
    use super::*;

    #[test]
    fn item_tags_preserve_unavailable_order_and_generation_isolation() {
        let load = LoadContext::new(
            DataLoadOrigin::ServerDataLoad,
            Arc::new(LoadInputs::new(Default::default(), Default::default())),
            [],
        );
        let mut current = load.loop_context(LoopSide::Server, []);
        assert_eq!(
            current.is_in_item_tag("minecraft:stick", "test:sticks"),
            None
        );
        assert_eq!(current.item_tag_count("test:sticks"), None);
        assert_eq!(current.item_tag_at("test:sticks", 0), None);

        current.set_item_tags(Some(HashMap::from([(
            "test:sticks".into(),
            vec![
                "minecraft:blaze_rod".into(),
                "minecraft:stick".into(),
                "minecraft:blaze_rod".into(),
            ],
        )])));
        let frozen = current.clone();
        assert_eq!(
            frozen.is_in_item_tag("minecraft:stick", "test:sticks"),
            Some(true)
        );
        assert_eq!(
            frozen.is_in_item_tag("minecraft:stone", "test:sticks"),
            Some(false)
        );
        assert_eq!(
            frozen.is_in_item_tag("minecraft:stick", "test:missing"),
            Some(false)
        );
        assert_eq!(frozen.item_tag_count("test:sticks"), Some(2));
        assert_eq!(frozen.item_tag_count("test:missing"), Some(0));
        assert_eq!(
            frozen.item_tag_at("test:sticks", 0),
            Some("minecraft:blaze_rod")
        );
        assert_eq!(
            frozen.item_tag_at("test:sticks", 1),
            Some("minecraft:stick")
        );
        assert_eq!(frozen.item_tag_at("test:sticks", 2), None);

        current.set_item_tags(Some(HashMap::new()));
        assert_eq!(
            current.is_in_item_tag("minecraft:stick", "test:sticks"),
            Some(false)
        );
        assert_eq!(current.item_tag_count("test:sticks"), Some(0));
        assert_eq!(
            frozen.is_in_item_tag("minecraft:stick", "test:sticks"),
            Some(true)
        );
        assert_eq!(frozen.item_tag_count("test:sticks"), Some(2));
    }
}
