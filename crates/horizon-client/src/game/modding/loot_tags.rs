//! Adapt the current loot evaluator's tag reads to the existing API resource.
use mod_api::{BlockKey, FluidKey, Identifier, ItemKey, TagKey, Tags};

pub(crate) struct LootTags<'a>(pub &'a dyn horizon_world::loot::LootTags);

impl LootTags<'_> {
    /// `Holder.tags()` over the loot evaluator's tags: every tag of `registry` that holds
    /// `member`, sorted by name, as the game's own reverse reads. None when the evaluator can't
    /// list its tags or a name can't get a key: never a partial list.
    fn tags_holding(&self, registry: &str, member: &str) -> Option<Vec<TagKey>> {
        let mut names = self.0.tag_names(registry)?;
        names.retain(|name| self.0.contains(registry, name, member));
        names.sort_unstable();
        names
            .iter()
            .map(|name| mod_api::__private::tag_key(&Identifier::parse(name).ok()?))
            .collect()
    }

    /// Every bound tag name of `registry`, including empty bound tags, sorted and deduplicated
    /// without interning `TagKey` slots. None if the evaluator can't list its tags or any name
    /// is not a valid identifier.
    fn bound_tag_names(&self, registry: &str) -> Option<Vec<Identifier>> {
        let mut names = self.0.tag_names(registry)?;
        names.sort_unstable();
        names.dedup();
        names
            .into_iter()
            .map(|name| Identifier::parse(&name).ok())
            .collect()
    }
}

impl Tags for LootTags<'_> {
    fn key(&self, id: &Identifier) -> Option<TagKey> {
        mod_api::__private::tag_key(id)
    }
    fn name(&self, tag: TagKey) -> Option<Identifier> {
        crate::game::native_tags::name(tag)
    }
    fn is_in_tag(&self, item: ItemKey, tag: TagKey) -> Option<bool> {
        let item = mod_api::__private::item_key_id(item)?;
        mod_api::__private::with_tag_name(tag, |tag| Some(self.0.contains("item", tag?, item)))
    }
    fn damage_type_in_tag(&self, damage_type: &str, tag: TagKey) -> Option<bool> {
        mod_api::__private::with_tag_name(tag, |tag| self.0.damage_type_in_tag(damage_type, tag?))
    }
    fn item_tags(&self, item: ItemKey) -> Option<Vec<TagKey>> {
        self.tags_holding("item", mod_api::__private::item_key_id(item)?)
    }
    fn block_tags(&self, block: BlockKey) -> Option<Vec<TagKey>> {
        self.tags_holding("block", mod_api::__private::block_key_id(block)?)
    }
    fn fluid_tags(&self, fluid: FluidKey) -> Option<Vec<TagKey>> {
        self.tags_holding("fluid", mod_api::__private::fluid_id(fluid)?)
    }
    fn entity_type_tags(&self, entity_type: &str) -> Option<Vec<TagKey>> {
        self.tags_holding("entity_type", entity_type)
    }
    fn block_entity_type_tags(&self, block_entity_type: &str) -> Option<Vec<TagKey>> {
        self.tags_holding("block_entity_type", block_entity_type)
    }
    fn item_tag_names(&self) -> Option<Vec<Identifier>> {
        self.bound_tag_names("item")
    }
    fn block_tag_names(&self) -> Option<Vec<Identifier>> {
        self.bound_tag_names("block")
    }
    fn fluid_tag_names(&self) -> Option<Vec<Identifier>> {
        self.bound_tag_names("fluid")
    }
    fn lookup_items(&self, tag: TagKey) -> mod_api::ItemTagLookup {
        crate::game::native_tags::lookup_items(Some(self.0), tag)
    }
    fn lookup_blocks(&self, tag: TagKey) -> mod_api::BlockTagLookup {
        crate::game::native_tags::lookup_blocks(Some(self.0), tag)
    }
    fn lookup_fluids(&self, tag: TagKey) -> mod_api::FluidTagLookup {
        crate::game::native_tags::lookup_fluids(Some(self.0), tag)
    }
    fn items(&self, tag: TagKey) -> Option<Vec<ItemKey>> {
        mod_api::__private::with_tag_name(tag, |tag| {
            self.0
                .members("item", tag?)
                .iter()
                .map(|id| mod_api::__private::item_key(id))
                .collect()
        })
    }
    fn blocks(&self, tag: TagKey) -> Option<Vec<BlockKey>> {
        mod_api::__private::with_tag_name(tag, |tag| {
            self.0
                .members("block", tag?)
                .iter()
                .map(|id| mod_api::__private::block_key(id))
                .collect()
        })
    }
    fn fluids(&self, tag: TagKey) -> Option<Vec<FluidKey>> {
        mod_api::__private::with_tag_name(tag, |tag| {
            self.0
                .members("fluid", tag?)
                .iter()
                .map(|id| mod_api::__private::fluid_key(id))
                .collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Table(HashMap<(&'static str, &'static str), Vec<&'static str>>);
    impl horizon_world::loot::LootTags for Table {
        fn members(&self, registry: &str, tag: &str) -> Vec<String> {
            self.0
                .get(&(registry, tag))
                .map(|members| members.iter().map(|member| (*member).to_owned()).collect())
                .unwrap_or_default()
        }
        fn tag_names(&self, registry: &str) -> Option<Vec<String>> {
            let mut names: Vec<String> = self
                .0
                .keys()
                .filter(|(name, _)| *name == registry)
                .map(|(_, tag)| (*tag).to_owned())
                .collect();
            names.sort_unstable();
            Some(names)
        }
    }

    #[test]
    fn entity_and_block_entity_type_tags_are_listed_sorted_by_name() {
        let table = Table(HashMap::from([
            (("entity_type", "test:hostile"), vec!["minecraft:zombie"]),
            (
                ("entity_type", "minecraft:undead"),
                vec!["minecraft:zombie"],
            ),
            (
                ("block_entity_type", "test:machines"),
                vec!["minecraft:furnace"],
            ),
        ]));
        let tags = LootTags(&table);
        let names = |keys: Option<Vec<TagKey>>| {
            keys.map(|keys| {
                keys.into_iter()
                    .map(|key| tags.name(key).unwrap().to_string())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            names(tags.entity_type_tags("minecraft:zombie")),
            Some(vec![
                "minecraft:undead".to_owned(),
                "test:hostile".to_owned()
            ])
        );
        assert_eq!(names(tags.entity_type_tags("minecraft:cow")), Some(vec![]));
        assert_eq!(
            names(tags.block_entity_type_tags("minecraft:furnace")),
            Some(vec!["test:machines".to_owned()])
        );
        assert_eq!(
            names(tags.block_entity_type_tags("minecraft:hopper")),
            Some(vec![])
        );
        assert_eq!(LootTags(&NoTags).entity_type_tags("minecraft:zombie"), None);
        assert_eq!(
            LootTags(&NoTags).block_entity_type_tags("minecraft:furnace"),
            None
        );
    }

    struct NoTags;
    impl horizon_world::loot::LootTags for NoTags {
        fn members(&self, _: &str, _: &str) -> Vec<String> {
            Vec::new()
        }
        fn tag_names(&self, _: &str) -> Option<Vec<String>> {
            None
        }
    }
}
