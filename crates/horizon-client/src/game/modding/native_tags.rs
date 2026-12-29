//! One membership implementation for full-game and in-write tag services.
use horizon_items::items::Items;
use horizon_world::loot::{BoundTag, LootTags};
use mod_api::{BlockKey, BlockTagLookup, FluidKey, FluidTagLookup, ItemKey, ItemTagLookup, TagKey};

pub(super) fn is_in_tag(items: Option<&Items>, item: ItemKey, tag: TagKey) -> Option<bool> {
    let items = items?;
    let item = mod_api::__private::item_key_id(item)?;
    mod_api::__private::with_tag_name(tag, |name| {
        Some(
            items
                .item_tags
                .get(name?)
                .is_some_and(|members| members.contains(item)),
        )
    })
}
pub(super) fn damage_type_in_tag(
    items: Option<&Items>,
    damage_type: &str,
    tag: TagKey,
) -> Option<bool> {
    let items = items?;
    mod_api::__private::with_tag_name(tag, |name| items.damage_type_in_tag(damage_type, name?))
}

// Read exactly one bound tag from the game or loot snapshot. A missing key mapping
// invalidates the entire read, so mods never see a partially mapped tag.
fn lookup<K, R>(
    source: Option<&(impl LootTags + ?Sized)>,
    registry: &str,
    tag: TagKey,
    key: impl Fn(&str) -> Option<K>,
    missing: R,
    members: fn(Vec<K>) -> R,
) -> Option<R> {
    let source = source?;
    mod_api::__private::with_tag_name(tag, |name| {
        let resolve = |id: &String| key(id);
        let keys: Option<Vec<K>> = match source.bound_tag(registry, name?) {
            BoundTag::Unavailable => return None,
            BoundTag::Missing => return Some(missing),
            BoundTag::Members(ids) => ids.iter().map(resolve).collect(),
            BoundTag::Layer(layer) => layer.bound_ids().map(resolve).collect(),
        };
        keys.map(members)
    })
}

pub(super) fn lookup_items(
    source: Option<&(impl LootTags + ?Sized)>,
    tag: TagKey,
) -> ItemTagLookup {
    use ItemTagLookup::*;
    lookup(
        source,
        "item",
        tag,
        mod_api::__private::item_key,
        Missing,
        Members,
    )
    .unwrap_or(Unavailable)
}

pub(super) fn lookup_blocks(
    source: Option<&(impl LootTags + ?Sized)>,
    tag: TagKey,
) -> BlockTagLookup {
    use BlockTagLookup::*;
    lookup(
        source,
        "block",
        tag,
        mod_api::__private::block_key,
        Missing,
        Members,
    )
    .unwrap_or(Unavailable)
}

pub(super) fn lookup_fluids(
    source: Option<&(impl LootTags + ?Sized)>,
    tag: TagKey,
) -> FluidTagLookup {
    use FluidTagLookup::*;
    lookup(
        source,
        "fluid",
        tag,
        mod_api::__private::fluid_key,
        Missing,
        Members,
    )
    .unwrap_or(Unavailable)
}

pub(super) fn items(items: Option<&Items>, tag: TagKey) -> Option<Vec<ItemKey>> {
    let items = items?;
    mod_api::__private::with_tag_name(tag, |name| {
        items.item_tag_order.get(name?).map_or_else(
            || Some(Vec::new()),
            |members| {
                members
                    .iter()
                    .map(|id| mod_api::__private::item_key(id))
                    .collect()
            },
        )
    })
}
pub(super) fn fluids(items: Option<&Items>, tag: TagKey) -> Option<Vec<FluidKey>> {
    let items = items?;
    mod_api::__private::with_tag_name(tag, |name| {
        items.fluid_tag_order.get(name?).map_or_else(
            || Some(Vec::new()),
            |members| {
                members
                    .iter()
                    .map(|id| mod_api::__private::fluid_key(id))
                    .collect()
            },
        )
    })
}

pub(super) fn blocks(items: Option<&Items>, tag: TagKey) -> Option<Vec<BlockKey>> {
    let items = items?;
    mod_api::__private::with_tag_name(tag, |name| {
        items.block_tag_order.get(name?).map_or_else(
            || Some(Vec::new()),
            |members| {
                members
                    .iter()
                    .map(|id| mod_api::__private::block_key(id))
                    .collect()
            },
        )
    })
}

/// The tags of `tags` whose members hold `member`, sorted by tag name: `Holder.tags()` over
/// the merged sets the membership reads use. None, never a partial list, when a tag name can't
/// get a key.
fn tags_holding(
    tags: &std::collections::HashMap<String, std::collections::HashSet<String>>,
    member: &str,
) -> Option<Vec<TagKey>> {
    let mut names: Vec<&str> = tags
        .iter()
        .filter(|(_, members)| members.contains(member))
        .map(|(name, _)| name.as_str())
        .collect();
    names.sort_unstable();
    names
        .into_iter()
        .map(|name| mod_api::__private::tag_key(&mod_api::Identifier::parse(name).ok()?))
        .collect()
}
pub(crate) fn name(tag: TagKey) -> Option<mod_api::Identifier> {
    mod_api::__private::with_tag_name(tag, |name| mod_api::Identifier::parse(name?).ok())
}
pub(super) fn item_tags(items: Option<&Items>, item: ItemKey) -> Option<Vec<TagKey>> {
    let items = items?;
    tags_holding(&items.item_tags, mod_api::__private::item_key_id(item)?)
}
pub(super) fn block_tags(items: Option<&Items>, block: BlockKey) -> Option<Vec<TagKey>> {
    let items = items?;
    tags_holding(&items.block_tags, mod_api::__private::block_key_id(block)?)
}
pub(super) fn fluid_tags(items: Option<&Items>, fluid: FluidKey) -> Option<Vec<TagKey>> {
    let items = items?;
    tags_holding(&items.fluid_tags, mod_api::__private::fluid_id(fluid)?)
}
pub(super) fn entity_type_tags(items: Option<&Items>, entity_type: &str) -> Option<Vec<TagKey>> {
    let items = items?;
    if !items.entity_type_tags_available {
        return None;
    }
    tags_holding(&items.entity_type_tags, entity_type)
}
pub(super) fn block_entity_type_tags(
    items: Option<&Items>,
    block_entity_type: &str,
) -> Option<Vec<TagKey>> {
    let items = items?;
    if !items.block_entity_type_tags_available {
        return None;
    }
    tags_holding(&items.block_entity_type_tags, block_entity_type)
}

/// Every bound tag name of `tags`, including empty tags, sorted by name, without interning
/// `TagKey` slots. None, never a partial list, when any bound name is not a valid identifier.
fn bound_tag_names(
    tags: &std::collections::HashMap<String, std::collections::HashSet<String>>,
) -> Option<Vec<mod_api::Identifier>> {
    let mut names: Vec<&str> = tags.keys().map(String::as_str).collect();
    names.sort_unstable();
    names
        .into_iter()
        .map(|name| mod_api::Identifier::parse(name).ok())
        .collect()
}
pub(super) fn item_tag_names(items: Option<&Items>) -> Option<Vec<mod_api::Identifier>> {
    bound_tag_names(&items?.item_tags)
}
pub(super) fn block_tag_names(items: Option<&Items>) -> Option<Vec<mod_api::Identifier>> {
    bound_tag_names(&items?.block_tags)
}
pub(super) fn fluid_tag_names(items: Option<&Items>) -> Option<Vec<mod_api::Identifier>> {
    bound_tag_names(&items?.fluid_tags)
}

// A restricted host supplies the same authoritative item tables but cannot borrow Game.
// Only that choice differs; key resolution, ordered reads and membership stay above.
macro_rules! impl_tags {
    ($ty:ty, $this:ident, $items:expr) => {
        impl mod_api::Tags for $ty {
            fn key(&self, id: &mod_api::Identifier) -> Option<mod_api::TagKey> {
                mod_api::__private::tag_key(id)
            }
            fn name(&self, tag: mod_api::TagKey) -> Option<mod_api::Identifier> {
                $crate::game::native_tags::name(tag)
            }
            fn is_in_tag(&self, item: mod_api::ItemKey, tag: mod_api::TagKey) -> Option<bool> {
                let $this = self;
                $crate::game::native_tags::is_in_tag($items, item, tag)
            }
            fn damage_type_in_tag(&self, damage_type: &str, tag: mod_api::TagKey) -> Option<bool> {
                let $this = self;
                $crate::game::native_tags::damage_type_in_tag($items, damage_type, tag)
            }
            fn lookup_items(&self, tag: mod_api::TagKey) -> mod_api::ItemTagLookup {
                let $this = self;
                $crate::game::native_tags::lookup_items($items, tag)
            }
            fn lookup_blocks(&self, tag: mod_api::TagKey) -> mod_api::BlockTagLookup {
                let $this = self;
                $crate::game::native_tags::lookup_blocks($items, tag)
            }
            fn lookup_fluids(&self, tag: mod_api::TagKey) -> mod_api::FluidTagLookup {
                let $this = self;
                $crate::game::native_tags::lookup_fluids($items, tag)
            }
            fn items(&self, tag: mod_api::TagKey) -> Option<Vec<mod_api::ItemKey>> {
                let $this = self;
                $crate::game::native_tags::items($items, tag)
            }
            fn fluids(&self, tag: mod_api::TagKey) -> Option<Vec<mod_api::FluidKey>> {
                let $this = self;
                $crate::game::native_tags::fluids($items, tag)
            }
            fn blocks(&self, tag: mod_api::TagKey) -> Option<Vec<mod_api::BlockKey>> {
                let $this = self;
                $crate::game::native_tags::blocks($items, tag)
            }
            fn item_tags(&self, item: mod_api::ItemKey) -> Option<Vec<mod_api::TagKey>> {
                let $this = self;
                $crate::game::native_tags::item_tags($items, item)
            }
            fn block_tags(&self, block: mod_api::BlockKey) -> Option<Vec<mod_api::TagKey>> {
                let $this = self;
                $crate::game::native_tags::block_tags($items, block)
            }
            fn fluid_tags(&self, fluid: mod_api::FluidKey) -> Option<Vec<mod_api::TagKey>> {
                let $this = self;
                $crate::game::native_tags::fluid_tags($items, fluid)
            }
            fn entity_type_tags(&self, entity_type: &str) -> Option<Vec<mod_api::TagKey>> {
                let $this = self;
                $crate::game::native_tags::entity_type_tags($items, entity_type)
            }
            fn block_entity_type_tags(
                &self,
                block_entity_type: &str,
            ) -> Option<Vec<mod_api::TagKey>> {
                let $this = self;
                $crate::game::native_tags::block_entity_type_tags($items, block_entity_type)
            }
            fn item_tag_names(&self) -> Option<Vec<mod_api::Identifier>> {
                let $this = self;
                $crate::game::native_tags::item_tag_names($items)
            }
            fn block_tag_names(&self) -> Option<Vec<mod_api::Identifier>> {
                let $this = self;
                $crate::game::native_tags::block_tag_names($items)
            }
            fn fluid_tag_names(&self) -> Option<Vec<mod_api::Identifier>> {
                let $this = self;
                $crate::game::native_tags::fluid_tag_names($items)
            }
        }
    };
}
pub(super) use impl_tags;
impl_tags!(super::Game<'_>, game, game.native_tag_items());

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn block_members_preserve_authoritative_order_reload_and_atomic_refusal() {
        crate::game::api_values::install_parts(&[]).unwrap();
        mod_api::__private::resolve_block_keys(
            ["minecraft:air", "minecraft:stone", "minecraft:birch_log"],
            |_| {
                let properties = std::collections::BTreeMap::new();
                horizon_mod_runtime::block_definitions::BlockDefinition::new(&[&properties], 0)
                    .map_err(|error| format!("{error:?}"))
            },
        )
        .unwrap();
        let stone = mod_api::__private::block_key("minecraft:stone").unwrap();
        let birch = mod_api::__private::block_key("minecraft:birch_log").unwrap();
        let tag = mod_api::__private::tag_key(&mod_api::Identifier::parse("test:blocks").unwrap())
            .unwrap();
        let missing =
            mod_api::__private::tag_key(&mod_api::Identifier::parse("test:empty").unwrap())
                .unwrap();
        let mut table = Items::for_tests(Default::default());
        table.block_tag_order.insert(
            "test:blocks".into(),
            vec!["minecraft:stone".into(), "minecraft:birch_log".into()],
        );
        struct TagView<'a>(Option<&'a Items>);
        impl_tags!(TagView<'_>, view, view.0);
        assert_eq!(
            mod_api::Tags::blocks(&TagView(Some(&table)), tag),
            Some(vec![stone, birch])
        );
        assert_eq!(
            mod_api::Tags::blocks(&TagView(Some(&table)), missing),
            Some(vec![])
        );
        assert_eq!(mod_api::Tags::blocks(&TagView(None), tag), None);
        table
            .block_tag_order
            .insert("test:blocks".into(), vec!["minecraft:birch_log".into()]);
        assert_eq!(blocks(Some(&table), tag), Some(vec![birch]));
        table.block_tag_order.insert(
            "test:blocks".into(),
            vec!["minecraft:stone".into(), "test:unloaded".into()],
        );
        assert_eq!(
            blocks(Some(&table), tag),
            None,
            "no partial member list on unresolved block mapping"
        );
        assert_eq!(
            mod_api::Tags::lookup_blocks(&TagView(Some(&table)), tag),
            BlockTagLookup::Unavailable
        );
    }

    /// The tags an item or block is in are the tags whose members hold it, sorted by the names
    /// `name` gives back, so `is_in_tag` is true for exactly those; a member of none gets an
    /// empty list, and no tables give None.
    #[test]
    fn a_members_tags_are_the_tags_holding_it_by_name() {
        crate::game::api_values::install_parts(&[]).unwrap();
        mod_api::__private::resolve_items(["minecraft:iron_ingot", "minecraft:stick"]).unwrap();
        mod_api::__private::resolve_block_keys(["minecraft:air", "minecraft:iron_block"], |_| {
            let properties = std::collections::BTreeMap::new();
            horizon_mod_runtime::block_definitions::BlockDefinition::new(&[&properties], 0)
                .map_err(|error| format!("{error:?}"))
        })
        .unwrap();
        let iron = mod_api::__private::item_key("minecraft:iron_ingot").unwrap();
        let stick = mod_api::__private::item_key("minecraft:stick").unwrap();
        let block = mod_api::__private::block_key("minecraft:iron_block").unwrap();
        let key = |name: &str| {
            mod_api::__private::tag_key(&mod_api::Identifier::parse(name).unwrap()).unwrap()
        };
        let mut table = Items::for_tests(
            [
                ("c:ingots/iron", &["minecraft:iron_ingot"][..]),
                ("c:ingots", &["minecraft:iron_ingot"][..]),
                (
                    "minecraft:beacon_payment_items",
                    &["minecraft:iron_ingot"][..],
                ),
                ("c:rods/wooden", &["minecraft:oak_planks"][..]),
            ]
            .into_iter()
            .map(|(tag, members)| {
                (
                    tag.to_owned(),
                    members.iter().map(|m| (*m).to_owned()).collect(),
                )
            })
            .collect(),
        );
        table.block_tags.insert(
            "minecraft:beacon_base_blocks".into(),
            ["minecraft:iron_block".into()].into(),
        );
        let listed = item_tags(Some(&table), iron).unwrap();
        let names: Vec<String> = listed
            .iter()
            .map(|tag| name(*tag).unwrap().to_string())
            .collect();
        assert_eq!(
            names,
            [
                "c:ingots",
                "c:ingots/iron",
                "minecraft:beacon_payment_items"
            ]
        );
        assert_eq!(
            listed,
            [
                key("c:ingots"),
                key("c:ingots/iron"),
                key("minecraft:beacon_payment_items")
            ]
        );
        for tag in &listed {
            assert_eq!(is_in_tag(Some(&table), iron, *tag), Some(true));
        }
        assert_eq!(
            is_in_tag(Some(&table), iron, key("c:rods/wooden")),
            Some(false)
        );
        assert_eq!(item_tags(Some(&table), stick), Some(vec![]));
        assert_eq!(
            block_tags(Some(&table), block),
            Some(vec![key("minecraft:beacon_base_blocks")])
        );
        assert_eq!(item_tags(None, iron), None);
        assert_eq!(block_tags(None, block), None);
    }

    #[test]
    fn empty_stacks_refuse_before_membership_and_air_is_an_explicit_key() {
        use crate::game::api_values::{StackReadError, TryIntoApi};
        crate::game::api_values::install_parts(&[]).unwrap();
        mod_api::__private::resolve_items(["minecraft:air", "minecraft:stone"]).unwrap();
        let air = mod_api::__private::item_key("minecraft:air").unwrap();
        let stone = mod_api::__private::item_key("minecraft:stone").unwrap();
        let tag = mod_api::__private::tag_key(&mod_api::Identifier::parse("x").unwrap()).unwrap();
        let missing =
            mod_api::__private::tag_key(&mod_api::Identifier::parse("minecraft:y").unwrap())
                .unwrap();
        let mut table = Items::for_tests(
            [(
                "minecraft:x".to_owned(),
                ["minecraft:air".to_owned()].into(),
            )]
            .into(),
        );
        let empty = horizon_client::items::ItemStack::new("minecraft:stone", 0);
        assert_eq!(empty.try_into_api(), Err(StackReadError::Empty));
        assert_eq!(is_in_tag(Some(&table), air, tag), Some(true));
        assert_eq!(is_in_tag(Some(&table), stone, tag), Some(false));
        assert_eq!(is_in_tag(Some(&table), air, missing), Some(false));
        table.item_tag_order.insert(
            "minecraft:x".into(),
            vec!["minecraft:air".into(), "missing:unloaded".into()],
        );
        assert_eq!(
            items(Some(&table), tag),
            None,
            "unresolved members must not produce a partial list"
        );
    }
    #[test]
    fn keys_survive_membership_reload_and_reads_distinguish_unavailable_from_unknown() {
        crate::game::api_values::install_parts(&[]).unwrap();
        mod_api::__private::resolve_items(["minecraft:stick", "minecraft:stone"]).unwrap();
        let stick = mod_api::__private::item_key("minecraft:stick").unwrap();
        let stone = mod_api::__private::item_key("minecraft:stone").unwrap();
        let tag = mod_api::__private::tag_key(&mod_api::Identifier::parse("test:reload").unwrap())
            .unwrap();
        let missing =
            mod_api::__private::tag_key(&mod_api::Identifier::parse("test:missing").unwrap())
                .unwrap();
        let mut table = Items::for_tests(Default::default());
        table
            .item_tags
            .insert("test:reload".into(), ["minecraft:stick".into()].into());
        table
            .item_tag_order
            .insert("test:reload".into(), vec!["minecraft:stick".into()]);
        assert_eq!(is_in_tag(Some(&table), stick, tag), Some(true));
        assert_eq!(items(Some(&table), tag), Some(vec![stick]));
        table
            .item_tags
            .insert("test:reload".into(), ["minecraft:stone".into()].into());
        table
            .item_tag_order
            .insert("test:reload".into(), vec!["minecraft:stone".into()]);
        assert_eq!(is_in_tag(Some(&table), stick, tag), Some(false));
        assert_eq!(items(Some(&table), tag), Some(vec![stone]));
        assert_eq!(is_in_tag(Some(&table), stone, missing), Some(false));
        assert_eq!(items(Some(&table), missing), Some(vec![]));
        assert_eq!(is_in_tag(None, stone, tag), None);
        assert_eq!(items(None, tag), None);
    }

    #[test]
    fn bound_tag_names_include_empty_tags_without_interning_keys() {
        let is_interned = |target: &str| {
            (0u32..)
                .map_while(|slot| {
                    horizon_mod_runtime::registry_keys::with_tag_name(slot, |name| {
                        name.map(|n| n == target)
                    })
                })
                .any(|matched| matched)
        };
        let populated = "test:bound_names_populated_no_intern";
        let empty = "test:bound_names_empty_no_intern";
        let empty_block = "test:bound_block_empty_no_intern";
        let empty_fluid = "test:bound_fluid_empty_no_intern";
        assert!(!is_interned(populated));
        assert!(!is_interned(empty));
        assert!(!is_interned(empty_block));
        assert!(!is_interned(empty_fluid));

        let mut table = Items::for_tests(
            [
                (populated.to_owned(), ["minecraft:stick".to_owned()].into()),
                (empty.to_owned(), Default::default()),
            ]
            .into(),
        );
        table
            .block_tags
            .insert(empty_block.into(), Default::default());
        table
            .fluid_tags
            .insert(empty_fluid.into(), Default::default());

        struct TagView<'a>(Option<&'a Items>);
        impl_tags!(TagView<'_>, view, view.0);

        let id = |s: &str| mod_api::Identifier::parse(s).unwrap();
        assert_eq!(
            mod_api::Tags::item_tag_names(&TagView(Some(&table))),
            Some(vec![id(empty), id(populated)])
        );
        assert_eq!(
            mod_api::Tags::block_tag_names(&TagView(Some(&table))),
            Some(vec![id(empty_block)])
        );
        assert_eq!(
            mod_api::Tags::fluid_tag_names(&TagView(Some(&table))),
            Some(vec![id(empty_fluid)])
        );
        assert_eq!(mod_api::Tags::item_tag_names(&TagView(None)), None);
        assert_eq!(mod_api::Tags::block_tag_names(&TagView(None)), None);
        assert_eq!(mod_api::Tags::fluid_tag_names(&TagView(None)), None);

        assert!(
            !is_interned(populated)
                && !is_interned(empty)
                && !is_interned(empty_block)
                && !is_interned(empty_fluid),
            "listing bound tag names must not intern TagKey slots"
        );

        table.item_tags.clear();
        assert_eq!(
            mod_api::Tags::item_tag_names(&TagView(Some(&table))),
            Some(Vec::new())
        );

        table
            .item_tags
            .insert("Invalid Tag!".into(), Default::default());
        assert_eq!(
            mod_api::Tags::item_tag_names(&TagView(Some(&table))),
            None,
            "invalid tag identifier must not return a partial list"
        );
    }

    #[test]
    fn damage_type_tags_follow_binding_and_distinguish_unavailable_unknown_and_missing() {
        let key = |name: &str| {
            mod_api::__private::tag_key(&mod_api::Identifier::parse(name).unwrap()).unwrap()
        };
        let projectile = key("minecraft:is_projectile");
        let hot = key("test:hot");
        let missing = key("test:missing");

        let mut table = Items::for_tests(Default::default());
        assert_eq!(
            damage_type_in_tag(None, "minecraft:arrow", projectile),
            None
        );
        assert_eq!(
            damage_type_in_tag(Some(&table), "minecraft:arrow", projectile),
            None,
            "unbound damage registry must answer None"
        );

        table.bind_damage_registry(
            vec![
                "minecraft:arrow".into(),
                "minecraft:mob_attack".into(),
                "test:shock".into(),
            ],
            [
                (
                    "minecraft:is_projectile".into(),
                    ["minecraft:arrow".into()].into(),
                ),
                ("test:hot".into(), ["test:shock".into()].into()),
            ]
            .into(),
        );
        struct TagView<'a>(Option<&'a Items>);
        impl_tags!(TagView<'_>, view, view.0);
        let view = TagView(Some(&table));
        assert_eq!(
            mod_api::Tags::damage_type_in_tag(&view, "minecraft:arrow", projectile),
            Some(true)
        );
        assert_eq!(
            mod_api::Tags::damage_type_in_tag(&view, "minecraft:mob_attack", projectile),
            Some(false)
        );
        assert_eq!(
            mod_api::Tags::damage_type_in_tag(&view, "test:shock", hot),
            Some(true)
        );
        assert_eq!(
            mod_api::Tags::damage_type_in_tag(&view, "minecraft:arrow", missing),
            Some(false)
        );
        assert_eq!(
            mod_api::Tags::damage_type_in_tag(&view, "test:unknown", projectile),
            None
        );

        table.bind_damage_registry(
            vec![
                "minecraft:arrow".into(),
                "minecraft:mob_attack".into(),
                "test:shock".into(),
            ],
            [(
                "minecraft:is_projectile".into(),
                ["minecraft:mob_attack".into()].into(),
            )]
            .into(),
        );
        assert_eq!(
            damage_type_in_tag(Some(&table), "minecraft:arrow", projectile),
            Some(false)
        );
        assert_eq!(
            damage_type_in_tag(Some(&table), "minecraft:mob_attack", projectile),
            Some(true)
        );
        assert_eq!(
            damage_type_in_tag(Some(&table), "test:shock", hot),
            Some(false)
        );
    }

    #[test]
    fn entity_type_and_block_entity_type_tags_are_sorted_and_atomic() {
        use std::sync::Arc;
        let key = |name: &str| {
            mod_api::__private::tag_key(&mod_api::Identifier::parse(name).unwrap()).unwrap()
        };
        let members = |values: &[&str]| -> std::collections::HashSet<String> {
            values.iter().map(|value| (*value).to_owned()).collect()
        };
        let mut table = Items::for_tests(Default::default());
        table.entity_type_tags = Arc::new(std::collections::HashMap::from([
            ("test:hostile".to_owned(), members(&["minecraft:zombie"])),
            (
                "minecraft:undead".to_owned(),
                members(&["minecraft:zombie"]),
            ),
            (
                "minecraft:aquatic".to_owned(),
                members(&["minecraft:salmon"]),
            ),
        ]));
        table.block_entity_type_tags = Arc::new(std::collections::HashMap::from([
            ("test:machines".to_owned(), members(&["minecraft:furnace"])),
            (
                "minecraft:mineable/pickaxe".to_owned(),
                members(&["minecraft:furnace"]),
            ),
        ]));
        struct TagView<'a>(Option<&'a Items>);
        impl_tags!(TagView<'_>, view, view.0);
        let list = |keys: Option<Vec<TagKey>>| {
            keys.map(|keys| {
                keys.into_iter()
                    .map(|key| name(key).unwrap().to_string())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            mod_api::Tags::entity_type_tags(&TagView(Some(&table)), "minecraft:zombie"),
            Some(vec![key("minecraft:undead"), key("test:hostile")])
        );
        assert_eq!(
            list(entity_type_tags(Some(&table), "minecraft:zombie")),
            Some(vec![
                "minecraft:undead".to_owned(),
                "test:hostile".to_owned()
            ])
        );
        assert_eq!(
            mod_api::Tags::entity_type_tags(&TagView(Some(&table)), "minecraft:salmon"),
            Some(vec![key("minecraft:aquatic")])
        );
        assert_eq!(
            mod_api::Tags::entity_type_tags(&TagView(Some(&table)), "minecraft:creeper"),
            Some(vec![])
        );
        assert_eq!(
            mod_api::Tags::block_entity_type_tags(&TagView(Some(&table)), "minecraft:furnace"),
            Some(vec![
                key("minecraft:mineable/pickaxe"),
                key("test:machines")
            ])
        );
        assert_eq!(
            list(block_entity_type_tags(Some(&table), "minecraft:furnace")),
            Some(vec![
                "minecraft:mineable/pickaxe".to_owned(),
                "test:machines".to_owned()
            ])
        );
        assert_eq!(
            mod_api::Tags::block_entity_type_tags(&TagView(Some(&table)), "minecraft:hopper"),
            Some(vec![])
        );
        assert_eq!(
            mod_api::Tags::entity_type_tags(&TagView(None), "minecraft:zombie"),
            None
        );
        assert_eq!(
            mod_api::Tags::block_entity_type_tags(&TagView(None), "minecraft:furnace"),
            None
        );
        table.entity_type_tags_available = false;
        table.block_entity_type_tags_available = false;
        assert_eq!(
            mod_api::Tags::entity_type_tags(&TagView(Some(&table)), "minecraft:zombie"),
            None,
            "a category the server did not send reads as unavailable"
        );
        assert_eq!(
            mod_api::Tags::block_entity_type_tags(&TagView(Some(&table)), "minecraft:furnace"),
            None,
            "a category the server did not send reads as unavailable"
        );
        table.entity_type_tags_available = true;
        table.block_entity_type_tags_available = true;

        Arc::make_mut(&mut table.entity_type_tags)
            .get_mut("test:hostile")
            .unwrap()
            .remove("minecraft:zombie");
        assert_eq!(
            mod_api::Tags::entity_type_tags(&TagView(Some(&table)), "minecraft:zombie"),
            Some(vec![key("minecraft:undead")])
        );
        Arc::make_mut(&mut table.block_entity_type_tags)
            .insert("Invalid Tag!".into(), members(&["minecraft:furnace"]));
        assert_eq!(
            mod_api::Tags::block_entity_type_tags(&TagView(Some(&table)), "minecraft:furnace"),
            None,
            "invalid tag identifier must not return a partial list"
        );
    }
}
