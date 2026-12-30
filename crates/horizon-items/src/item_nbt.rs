//! Item stacks in NBT (`ItemStack.CODEC`): id, count and components, alone or in
//! slot lists.
use horizon_client_core::nbt_value::{number, string, text};
use horizon_core::nbt::Tag;
use horizon_core::provenance::{StackId, in_disk_codec};
use std::sync::Arc;

pub use crate::item_json::{
    ItemJsonCodecError, item_from_json, item_from_json_with, item_to_json, item_to_json_with,
};
pub use horizon_core::provenance::STACK_ID_NBT_KEY;

pub(crate) fn encode_stack_id(entries: &mut Vec<(&'static str, Tag)>, id: StackId, disk: bool) {
    if disk && id.is_tracked() {
        entries.push((STACK_ID_NBT_KEY, Tag::Long(id.raw() as i64)));
    }
}

pub(crate) fn decode_stack_id(tag: &Tag, disk: bool) -> StackId {
    if disk && let Some(Tag::Long(raw)) = tag.get(STACK_ID_NBT_KEY) {
        StackId::from_raw(*raw as u64)
    } else {
        StackId::NONE
    }
}

/// Canonicalize the saved forms of `BlockPredicate.CODEC` and the identifiers
/// in `attribute_modifiers` on the fresh ItemStack save.
pub(crate) fn canonical_saved_components(components: &mut Tag) {
    for key in [
        "minecraft:can_break",
        "minecraft:can_place_on",
        "minecraft:attribute_modifiers",
    ] {
        if let Some(value) = components.get_mut(key) {
            canonicalize_component(key, value, |custom| {
                if matches!(custom, Tag::Compound(_)) {
                    *custom =
                        Tag::String(horizon_world::snbt_text::to_snbt(custom).as_str().into());
                }
            });
        }
    }
}

/// Compare the parsed predicate with the original compound. Rendering the
/// original to SNBT could hide a change, such as replacing an unpaired surrogate.
pub(crate) fn canonicalize_component_for_comparison(key: &str, value: &mut Tag) {
    canonicalize_component(key, value, |custom| {
        if let Tag::String(snbt) = custom
            && let Ok((compound @ Tag::Compound(_), used)) =
                horizon_core::nbt::parse_snbt_utf16(&snbt.0)
            && used == snbt.0.len()
        {
            *custom = compound;
        }
    });
}

fn canonicalize_component(key: &str, value: &mut Tag, custom_data: fn(&mut Tag)) {
    match key {
        "minecraft:can_break" | "minecraft:can_place_on" => {
            let predicates = match value {
                Tag::List(predicates) => predicates.as_mut_slice(),
                one => std::slice::from_mut(one),
            };
            for predicate in predicates {
                if let Some(blocks) = predicate.get_mut("blocks")
                    && let Tag::List(names) = blocks
                    && let [Tag::String(name)] = names.as_slice()
                    && horizon_core::identifier::Identifier::parse(&name.to_string_lossy())
                        .is_ok_and(|id| !id.path().is_empty())
                {
                    *blocks = Tag::String(name.clone());
                }
                // CustomDataPredicate -> NbtPredicate -> TagParser.LENIENT_CODEC.
                // Exact `components` and the item's own custom_data are distinct.
                if let Some(custom) = predicate
                    .get_mut("predicates")
                    .and_then(|p| p.get_mut("minecraft:custom_data"))
                {
                    custom_data(custom);
                }
            }
        }
        "minecraft:attribute_modifiers" => {
            // Attribute.CODEC and Identifier.CODEC use the default namespace (#14641).
            if let Tag::List(entries) = value {
                for entry in entries {
                    for key in ["type", "id"] {
                        if let Some(Tag::String(name)) = entry.get_mut(key)
                            && let Ok(text) = name.to_string()
                        {
                            let named = horizon_world::datafix::dynamic::namespaced(&text);
                            *name = named.as_str().into();
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

pub fn encode_item(stack: &crate::items::ItemStack) -> Vec<(&'static str, Tag)> {
    let disk = in_disk_codec();
    encode_item_fields(
        stack,
        crate::item_data::encode_saved_components(stack, disk),
        disk,
    )
}

/// ItemStack.CODEC (id, count, components).
pub fn item_to_nbt(stack: &crate::items::ItemStack) -> Tag {
    Tag::compound(encode_item(stack))
}

/// ItemStack.CODEC saved against the actual loaded item prototype.
pub fn item_to_nbt_with_items(stack: &crate::items::ItemStack, items: &crate::items::Items) -> Tag {
    let disk = in_disk_codec();
    let components = crate::item_data::encode_components_with_items(stack, items);
    Tag::compound(encode_item_fields(stack, components, disk))
}

fn encode_item_fields(
    stack: &crate::items::ItemStack,
    components: Option<Tag>,
    disk: bool,
) -> Vec<(&'static str, Tag)> {
    let mut entries = vec![
        ("id", string(&stack.item)),
        ("count", Tag::Int(stack.count as i32)),
    ];
    if let Some(mut components) = components {
        canonical_saved_components(&mut components);
        entries.push(("components", components));
    }
    encode_stack_id(&mut entries, stack.stack_id, disk);
    entries
}

/// ItemStack.CODEC's count range is independent of the item's stack limit;
/// an out-of-range count uses the field's default of one. The id is read as an
/// `Identifier`: `stone` is `minecraft:stone` (a summoned display's or a
/// command's NBT often leaves the namespace out), and an id that is no valid
/// identifier makes no stack.
pub fn item_from_nbt(tag: &Tag) -> Option<crate::items::ItemStack> {
    decode_item(tag, |_| None, in_disk_codec())
}
/// `item_from_nbt` as `new ItemStack(item, count, patch)` builds it
/// (`PatchedDataComponentMap.applyPatch`) against the item prototypes of the
/// game that owns the save (`Items::component_defaults`): a saved value equal
/// to the prototype's, or a removal of a component it lacks, is left out.
/// Only a caller holding that game's own table passes it; every other read
/// keeps the patch as saved.
pub fn item_from_nbt_in(
    tag: &Tag,
    prototypes: &std::collections::HashMap<String, horizon_core::nbt::Compound>,
) -> Option<crate::items::ItemStack> {
    decode_item(tag, |id| prototypes.get(id), in_disk_codec())
}

/// Strict `ItemStack.CODEC` persistent NBT decoder: requires a compound with a valid non-air `id`,
/// an optional numeric `count` read through Java's `Number.intValue` and kept in `1..=99`,
/// an optional compound `components` (refusing non-compound `components` and invalid consume
/// effects), and ignores extra entry keys.
pub fn item_from_persistent_nbt(tag: &Tag) -> Option<crate::items::ItemStack> {
    decode_persistent_item(tag, |_| None, in_disk_codec())
}

/// [`item_from_persistent_nbt`] canonicalized against the owning game's item prototypes.
pub fn item_from_persistent_nbt_in(
    tag: &Tag,
    prototypes: &std::collections::HashMap<String, horizon_core::nbt::Compound>,
) -> Option<crate::items::ItemStack> {
    decode_persistent_item(tag, |id| prototypes.get(id), in_disk_codec())
}

fn persistent_int_value(tag: &Tag) -> Option<i32> {
    Some(match tag {
        Tag::Byte(v) => i32::from(*v),
        Tag::Short(v) => i32::from(*v),
        Tag::Int(v) => *v,
        Tag::Long(v) => *v as i32,
        Tag::Float(b) => f32::from_bits(*b) as i32,
        Tag::Double(b) => f64::from_bits(*b) as i32,
        _ => return None,
    })
}

fn valid_consume_effects(component: &Tag, field: &str) -> bool {
    if !matches!(component, Tag::Compound(_)) {
        return false;
    }
    let Some(effects) = component.get(field) else {
        return true;
    };
    let Tag::List(entries) = effects else {
        return false;
    };
    entries.iter().all(|entry| {
        if !matches!(entry, Tag::Compound(_)) {
            return false;
        }
        let json = horizon_client_core::scoreboard::tag_to_json(entry);
        let Some(kind) = json.get("type").and_then(serde_json::Value::as_str) else {
            return false;
        };
        if kind.contains(':') && !kind.starts_with("minecraft:") && !kind.starts_with(':') {
            horizon_core::json_nbt::json_to_tag(&json).is_ok()
        } else {
            crate::items::parse_consume_effect(&json).is_some()
        }
    })
}

fn decode_persistent_item<'a>(
    tag: &Tag,
    prototype: impl Fn(&str) -> Option<&'a horizon_core::nbt::Compound>,
    disk: bool,
) -> Option<crate::items::ItemStack> {
    if !matches!(tag, Tag::Compound(_)) {
        return None;
    }
    let id = saved_item_id(tag)?;
    if id == "minecraft:air" {
        return None;
    }
    let count = match tag.get("count") {
        None => 1,
        Some(raw) => {
            let value = persistent_int_value(raw)?;
            if !(1..=99).contains(&value) {
                return None;
            }
            value as u32
        }
    };
    let saved = match tag.get("components") {
        None => None,
        Some(tag @ Tag::Compound(_)) => {
            if let Some(raw) = tag.get("minecraft:damage") {
                persistent_int_value(raw)?;
            }
            if let Some(raw) = tag.get("minecraft:consumable") {
                if !valid_consume_effects(raw, "on_consume_effects") {
                    return None;
                }
                crate::items::parse_consumable(&horizon_client_core::scoreboard::tag_to_json(raw))
                    .ok()?;
            }
            if let Some(raw) = tag.get("minecraft:death_protection") {
                if !valid_consume_effects(raw, "death_effects") {
                    return None;
                }
                crate::items::parse_death_effects(&horizon_client_core::scoreboard::tag_to_json(
                    raw,
                ))
                .ok()?;
            }
            Some(tag)
        }
        Some(_) => return None,
    };
    let canonical = match (saved, prototype(&id)) {
        (Some(Tag::Compound(patch)), Some(prototype)) => {
            let mut patch = patch.clone();
            crate::item_data::prototype_patch_for_item(&id, &mut patch, prototype)
                .then_some(Tag::Compound(patch))
        }
        _ => None,
    };
    let (damage, extra) =
        crate::item_data::decode_stack_components(&id, canonical.as_ref().or(saved), disk);
    Some(crate::items::ItemStack {
        item: Arc::from(id.as_str()),
        count,
        damage,
        extra,
        stack_id: decode_stack_id(tag, disk),
    })
}

/// A saved stack's item id, read as an `Identifier`; a removed mod's item with a vanilla one to
/// read it as is that one (`replaced_ids`).
fn saved_item_id(tag: &Tag) -> Option<String> {
    let (namespace, path) = horizon_world::datafix::identifier(&text(tag.get("id"))?)?;
    let id = format!("{namespace}:{path}");
    Some(horizon_world::replaced_ids::item(&id).unwrap_or(id))
}

pub(crate) fn decode_item<'a>(
    tag: &Tag,
    prototype: impl Fn(&str) -> Option<&'a horizon_core::nbt::Compound>,
    disk: bool,
) -> Option<crate::items::ItemStack> {
    let id = saved_item_id(tag)?;
    if id == "minecraft:air" {
        return None;
    }
    let count = number(tag.get("count"))
        .or_else(|| number(tag.get("Count")))
        .filter(|count| (1..=99).contains(count))
        .unwrap_or(1) as u32;
    let saved = tag.get("components");
    let canonical = match (saved, prototype(&id)) {
        (Some(Tag::Compound(patch)), Some(prototype)) => {
            let mut patch = patch.clone();
            crate::item_data::prototype_patch_for_item(&id, &mut patch, prototype)
                .then_some(Tag::Compound(patch))
        }
        _ => None,
    };
    let (damage, extra) =
        crate::item_data::decode_stack_components(&id, canonical.as_ref().or(saved), disk);
    Some(crate::items::ItemStack {
        item: Arc::from(id.as_str()),
        count,
        damage,
        extra,
        stack_id: decode_stack_id(tag, disk),
    })
}
pub fn encode_items(slots: &[Option<crate::items::ItemStack>]) -> Tag {
    Tag::List(
        slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                let mut entries = vec![("Slot", Tag::Byte(i as i8))];
                entries.extend(encode_item(s.as_ref()?));
                Some(Tag::compound(entries))
            })
            .collect(),
    )
}
pub fn decode_items(tag: Option<&Tag>, size: usize) -> Vec<Option<crate::items::ItemStack>> {
    let mut slots = vec![None; size];
    if let Some(Tag::List(items)) = tag {
        for it in items {
            let slot = number(it.get("Slot")).unwrap_or(0) as u8 as usize;
            if let Some(cell) = slots.get_mut(slot) {
                *cell = item_from_nbt(it);
            }
        }
    }
    slots
}

/// A stack as its saved NBT (`item_to_nbt`).
impl From<&crate::items::ItemStack> for Tag {
    fn from(stack: &crate::items::ItemStack) -> Self {
        item_to_nbt(stack)
    }
}

/// A stack read from its saved NBT (`item_from_nbt`); a tag that is no stack is refused as
/// itself.
impl TryFrom<Tag> for crate::items::ItemStack {
    type Error = Tag;
    fn try_from(tag: Tag) -> Result<Self, Tag> {
        item_from_nbt(&tag).ok_or(tag)
    }
}

/// Components as a stack's `components` compound (`components_tag`), undamaged.
impl From<&crate::item_data::StackData> for Tag {
    fn from(data: &crate::item_data::StackData) -> Self {
        crate::item_data::components_tag(0, Some(data))
            .unwrap_or_else(|| Tag::Compound(Default::default()))
    }
}

/// Components read from a stack's `components` compound (`decode_components`); a damage in it
/// is not a component of these.
impl TryFrom<Tag> for crate::item_data::StackData {
    type Error = Tag;
    fn try_from(tag: Tag) -> Result<Self, Tag> {
        let (_, extra) = crate::item_data::decode_components(Some(&tag));
        Ok(extra
            .map(std::sync::Arc::unwrap_or_clone)
            .unwrap_or_default())
    }
}

#[cfg(test)]
#[path = "item_nbt_provenance_fuzz.rs"]
mod provenance_fuzz;

#[cfg(test)]
mod tests {
    use super::*;

    use crate::items::{ItemStack, Items};
    use horizon_core::nbt::{Limits, NamedTag, read_named, write_named};
    use horizon_core::provenance::with_disk_codec;
    use std::hash::{DefaultHasher, Hash, Hasher};

    #[test]
    fn persistent_nbt_refuses_bad_damage_and_partial_effect_lists() {
        for patch in [
            r#"{"minecraft:damage":"bad"}"#,
            r#"{"minecraft:consumable":{on_consume_effects:[{type:"minecraft:apply_effects",effects:[{id:"minecraft:speed"},{}]}]}}"#,
        ] {
            let input = format!(r#"{{id:"minecraft:stick",components:{patch}}}"#);
            let (tag, _) = horizon_core::nbt::parse_snbt(&input).unwrap();
            assert!(item_from_persistent_nbt(&tag).is_none(), "{input}");
            assert!(item_from_nbt(&tag).is_some());
        }
    }

    #[test]
    fn stack_provenance_does_not_change_value_semantics() {
        let plain = ItemStack::new("minecraft:stone", 2);
        let mut tracked = plain.clone();
        tracked.stack_id = StackId::new(3, 42);
        let hash = |stack: &ItemStack| {
            let mut hasher = DefaultHasher::new();
            stack.hash(&mut hasher);
            hasher.finish()
        };
        assert_eq!(tracked, plain);
        assert_eq!(hash(&tracked), hash(&plain));
        assert_eq!(
            format!("{plain:?}"),
            r#"ItemStack { item: "minecraft:stone", count: 2, damage: 0, extra: None }"#
        );
        assert!(format!("{tracked:?}").contains("stack_id: StackId(0x003000000000002a)"));
    }

    #[test]
    fn item_nbt_only_keeps_provenance_in_the_disk_scope() {
        let items = Items::empty();
        let mut plain = ItemStack::new("minecraft:stone", 2);
        plain.data_mut().set_other(
            "minecraft:custom_data",
            Some(Tag::compound([("example", Tag::Int(7))])),
        );
        let mut tracked = plain.clone();
        tracked.stack_id = StackId::new(0xabc, 42);

        let encodings = |stack: &ItemStack| {
            let Tag::List(mut slots) = encode_items(&[None, Some(stack.clone())]) else {
                panic!("expected an item list");
            };
            [
                item_to_nbt(stack),
                item_to_nbt_with_items(stack, &items),
                slots.remove(0),
            ]
        };
        let untracked = encodings(&plain);
        assert_eq!(encodings(&tracked), untracked);
        assert_eq!(with_disk_codec(|| encodings(&plain)), untracked);

        for saved in with_disk_codec(|| encodings(&tracked)) {
            assert_eq!(
                saved.get(STACK_ID_NBT_KEY),
                Some(&Tag::Long(0xabc0_0000_0000_002a_u64 as i64))
            );
            assert_eq!(saved.get("components"), untracked[0].get("components"));
            let restored = with_disk_codec(|| item_from_nbt(&saved)).unwrap();
            assert!(restored.stack_id.same_id(tracked.stack_id));
            assert!(!item_from_nbt(&saved).unwrap().stack_id.is_tracked());
        }

        let save = |tag| {
            write_named(
                &NamedTag {
                    name: "Items".into(),
                    tag,
                },
                Limits::default(),
            )
            .unwrap()
        };
        let saved = with_disk_codec(|| save(encode_items(&[None, Some(tracked.clone())])));
        let (root, used) = read_named(&saved, Limits::default()).unwrap();
        assert_eq!(used, saved.len());
        let enabled = with_disk_codec(|| decode_items(Some(&root.tag), 2));
        assert!(
            enabled[1]
                .as_ref()
                .unwrap()
                .stack_id
                .same_id(tracked.stack_id)
        );
        let disabled = decode_items(Some(&root.tag), 2);
        assert!(!disabled[1].as_ref().unwrap().stack_id.is_tracked());
        assert_eq!(
            save(encode_items(&disabled)),
            save(encode_items(&[None, Some(plain)]))
        );

        for invalid in [Tag::Long(0), Tag::Int(42)] {
            let tag = Tag::compound([
                ("id", string("minecraft:stone")),
                (STACK_ID_NBT_KEY, invalid),
            ]);
            assert!(
                !with_disk_codec(|| item_from_nbt(&tag))
                    .unwrap()
                    .stack_id
                    .is_tracked()
            );
        }
    }

    #[test]
    fn disk_item_nbt_recurses_through_shulkers_and_bundles() {
        let items = Items::empty();
        let mut stone = ItemStack::new("minecraft:stone", 1);
        stone.stack_id = StackId::new(1, 3);
        let mut bundle = ItemStack::new("minecraft:bundle", 1);
        bundle.stack_id = StackId::new(1, 2);
        bundle.data_mut().bundle_contents.push(stone);
        let mut shulker = ItemStack::new("minecraft:shulker_box", 1);
        shulker.stack_id = StackId::new(1, 1);
        shulker.data_mut().container.push((4, bundle));
        let ids = |stack: &ItemStack| {
            let (slot, bundle) = &stack.container()[0];
            let stone = &bundle.data().unwrap().bundle_contents[0];
            assert_eq!(*slot, 4);
            assert_eq!(stone.item.as_ref(), "minecraft:stone");
            [
                stack.stack_id.raw(),
                bundle.stack_id.raw(),
                stone.stack_id.raw(),
            ]
        };
        let tags = with_disk_codec(|| {
            [
                item_to_nbt(&shulker),
                item_to_nbt_with_items(&shulker, &items),
            ]
        });
        for tag in tags {
            let tracked = with_disk_codec(|| item_from_nbt(&tag)).unwrap();
            assert_eq!(ids(&tracked), ids(&shulker));
            let stripped = item_from_nbt(&tag).unwrap();
            assert_eq!(ids(&stripped), [0; 3]);
            assert_eq!(item_to_nbt(&tracked), item_to_nbt(&stripped));
            let live = with_disk_codec(|| crate::item_data::encode_extra_components(&tracked));
            assert_eq!(live, crate::item_data::encode_extra_components(&stripped));
            assert_eq!(
                with_disk_codec(|| item_to_nbt(&stripped)),
                item_to_nbt(&stripped)
            );
        }
    }

    /// `ItemStack.CODEC` decodes through `applyPatch`: against the prototype a saved
    /// stack equals (and hashes like) the stack built with the same patch, and its
    /// re-saved patch differs from the verbatim one only by the dropped keys.
    #[test]
    fn saved_stacks_decode_against_the_prototype() {
        let prototype = horizon_core::json_nbt::json_to_compound(
            serde_json::json!({
                "minecraft:damage": 0, "minecraft:max_damage": 250,
                "minecraft:max_stack_size": 1, "minecraft:repair_cost": 0,
                "minecraft:enchantments": {}, "minecraft:rarity": "common"
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        let hash = |stack: &crate::items::ItemStack| {
            use std::hash::{Hash, Hasher};
            let mut state = std::collections::hash_map::DefaultHasher::new();
            stack.hash(&mut state);
            state.finish()
        };
        let tag = |components: &str| {
            Tag::compound([
                ("id", string("minecraft:iron_pickaxe")),
                ("count", Tag::Int(1)),
                (
                    "components",
                    horizon_core::nbt::parse_snbt(components).unwrap().0,
                ),
            ])
        };
        for (saved, kept) in [
            (
                r#"{"minecraft:damage":0,"minecraft:max_damage":250.5f,"minecraft:repair_cost":0}"#,
                None,
            ),
            (
                r#"{"minecraft:damage":3,"minecraft:max_damage":100,"minecraft:enchantments":{}}"#,
                Some(r#"{"minecraft:damage":3,"minecraft:max_damage":100}"#),
            ),
            (
                r#"{"!minecraft:damage":{},"!minecraft:custom_name":{},"test:unknown":1b}"#,
                Some(r#"{"!minecraft:damage":{},"test:unknown":1b}"#),
            ),
            (
                r#"{"minecraft:custom_data":{k:1b},"minecraft:rarity":"rare"}"#,
                Some(r#"{"minecraft:custom_data":{k:1b},"minecraft:rarity":"rare"}"#),
            ),
        ] {
            let decoded = decode_item(&tag(saved), |_| Some(&prototype), false).unwrap();
            let verbatim = decode_item(&tag(saved), |_| None, false).unwrap();
            let mut built = verbatim.clone();
            crate::item_data::drop_prototype_values(&mut built, &prototype);
            assert_eq!(decoded, built, "{saved}");
            assert_eq!(hash(&decoded), hash(&built), "{saved}");
            let resaved = item_to_nbt(&decoded);
            let expected = kept.map(|k| horizon_core::nbt::parse_snbt(k).unwrap().0);
            assert_eq!(
                resaved.get("components").map(crate::item_data::canon_tag),
                expected.as_ref().map(crate::item_data::canon_tag),
                "{saved}"
            );
            // Only the dropped keys differ from the verbatim decode's patch.
            let Some(Tag::Compound(all)) = item_to_nbt(&verbatim).get("components").cloned() else {
                panic!("{saved}: verbatim patch")
            };
            let mut filtered = all.clone();
            crate::item_data::prototype_patch(&mut filtered, &prototype);
            assert_eq!(
                resaved.get("components").cloned(),
                (!filtered.is_empty()).then_some(Tag::Compound(filtered)),
                "{saved}"
            );
        }
        // A nested template (`ChargedProjectiles`) keeps its patch as saved.
        let crossbow = decode_item(
            &tag(r#"{"minecraft:charged_projectiles":[{id:"minecraft:arrow",count:1,components:{"minecraft:max_stack_size":64,"minecraft:repair_cost":0}}],"minecraft:max_stack_size":1}"#),
            |id| (id == "minecraft:iron_pickaxe").then_some(&prototype),
            false,
        )
        .unwrap();
        let data = crossbow.data().unwrap();
        assert_eq!(data.other("minecraft:max_stack_size"), None);
        assert_eq!(
            crate::item_data::encode_components(&data.charged[0]),
            Some(
                horizon_core::nbt::parse_snbt(
                    r#"{"minecraft:max_stack_size":64,"minecraft:repair_cost":0}"#
                )
                .unwrap()
                .0
            )
        );
    }

    /// A value is left out only against the prototypes of the game that owns the
    /// save: an explicit `damage:75` is a real override where the default is 0
    /// and survives a load and save there, and the plain decode keeps every value.
    #[test]
    fn only_the_owning_prototypes_leave_a_value_out() {
        let table = |damage: i32| {
            let prototype = horizon_core::json_nbt::json_to_compound(
                serde_json::json!({"minecraft:damage": damage, "minecraft:max_damage": 250})
                    .as_object()
                    .unwrap(),
            )
            .unwrap();
            std::collections::HashMap::from([("minecraft:iron_sword".to_owned(), prototype)])
        };
        let (vanilla, altered) = (table(0), table(75));
        let saved = Tag::compound([
            ("id", string("minecraft:iron_sword")),
            ("count", Tag::Int(1)),
            (
                "components",
                horizon_core::nbt::parse_snbt(r#"{"minecraft:damage":75}"#)
                    .unwrap()
                    .0,
            ),
        ]);
        let damage = |stack: &crate::items::ItemStack| {
            number(
                item_to_nbt(stack)
                    .get("components")
                    .and_then(|c| c.get("minecraft:damage")),
            )
        };
        for kept in [
            item_from_nbt(&saved).unwrap(),
            item_from_nbt_in(&saved, &vanilla).unwrap(),
        ] {
            assert_eq!(kept.damage, 75);
            let resaved = item_to_nbt(&kept);
            assert_eq!(damage(&kept), Some(75));
            // A second load and save under the same table keeps it as well.
            assert_eq!(
                damage(&item_from_nbt_in(&resaved, &vanilla).unwrap()),
                Some(75)
            );
        }
        let elided = item_from_nbt_in(&saved, &altered).unwrap();
        assert_eq!(item_to_nbt(&elided).get("components"), None);
    }

    #[test]
    fn nbt_count_defaults_to_one_outside_codec_range() {
        for item in ["minecraft:stone", "minecraft:diamond_sword"] {
            for (raw, expected) in [
                (None, 1),
                (Some(Tag::Int(-1)), 1),
                (Some(Tag::Int(0)), 1),
                (Some(Tag::Int(1)), 1),
                (Some(Tag::Int(2)), 2),
                (Some(Tag::Int(64)), 64),
                (Some(Tag::Int(99)), 99),
                (Some(Tag::Int(100)), 1),
                (Some(Tag::Int(255)), 1),
                (Some(Tag::Int(256)), 1),
                (Some(Tag::Int(i32::MAX)), 1),
                (Some(Tag::Byte(1)), 1),
                (Some(Tag::Float(1.5_f32.to_bits())), 1),
                (Some(string("1")), 1),
            ] {
                let mut tag = Tag::compound([("id", string(item))]);
                if let (Tag::Compound(map), Some(raw)) = (&mut tag, &raw) {
                    map.insert("count".into(), raw.clone());
                }
                let stack = item_from_nbt(&tag).unwrap();
                assert_eq!(stack.count, expected, "{item}: {raw:?}");
                assert_eq!(
                    number(item_to_nbt(&stack).get("count")),
                    Some(i64::from(expected))
                );
            }
        }
    }

    /// `/summon item_display ~ ~ ~ {item:{id:"stone"}}` shows stone in vanilla:
    /// the id reads as an Identifier, with the default namespace (#8570).
    #[test]
    fn an_id_without_a_namespace_is_a_minecraft_item() {
        let read = |id: &str| item_from_nbt(&Tag::compound([("id", string(id))]));
        assert_eq!(
            read("stone").map(|s| s.item),
            Some("minecraft:stone".into())
        );
        assert_eq!(
            read(":diamond").map(|s| s.item),
            Some("minecraft:diamond".into())
        );
        assert_eq!(read("nexo:ruby").map(|s| s.item), Some("nexo:ruby".into()));
        assert!(read("air").is_none());
        assert!(read("Stone").is_none(), "not a valid identifier");
    }

    #[test]
    fn empty_writable_book_content_is_only_elided_for_its_own_prototype() {
        let key = "minecraft:writable_book_content";
        let removed = "!minecraft:writable_book_content";
        let writable_book = "minecraft:writable_book";
        let stack = |item, patch| {
            item_from_nbt(&Tag::compound([
                ("id", string(item)),
                ("components", patch),
            ]))
            .unwrap()
        };
        let empty = Tag::compound([("pages", Tag::List(vec![]))]);
        for value in [Tag::Compound(Default::default()), empty] {
            let book = stack(writable_book, Tag::compound([(key, value)]));
            assert_eq!(item_to_nbt(&book).get("components"), None);
        }

        let page = Tag::compound([(
            "pages",
            Tag::List(vec![Tag::compound([("raw", string("draft"))])]),
        )]);
        for (item, patch_key, value) in [
            ("minecraft:paper", key, Tag::Compound(Default::default())),
            (writable_book, key, page),
            (writable_book, removed, Tag::Compound(Default::default())),
        ] {
            let patch = Tag::compound([(patch_key, value)]);
            assert_eq!(
                item_to_nbt(&stack(item, patch.clone())).get("components"),
                Some(&patch)
            );
        }
    }

    #[test]
    fn default_inner_fields_encode_elided() {
        let stack = |snbt: &str| {
            let components = horizon_core::nbt::parse_snbt(snbt).unwrap().0;
            item_from_nbt(&Tag::compound([
                ("id", string("minecraft:stone")),
                ("count", Tag::Int(1)),
                ("components", components),
            ]))
            .unwrap()
        };
        let death = stack(r#"{"minecraft:death_protection":{death_effects:[]}}"#);
        assert_eq!(
            item_to_nbt(&death)
                .get("components")
                .and_then(|c| c.get("minecraft:death_protection")),
            Some(&Tag::Compound(Default::default()))
        );
        let attrs = stack(
            r#"{"minecraft:attribute_modifiers":{modifiers:[{type:"minecraft:generic.armor",amount:1.0d,operation:"add_value",slot:"any"}]}}"#,
        );
        let encoded = item_to_nbt(&attrs);
        let first = encoded
            .get("components")
            .and_then(|c| c.get("minecraft:attribute_modifiers"))
            .and_then(|m| m.get("modifiers"))
            .and_then(|modifiers| match modifiers {
                Tag::List(modifiers) => modifiers.first().cloned(),
                _ => None,
            })
            .expect("one modifier");
        assert_eq!(first.get("slot"), None, "{first:?}");
        // The retained bare-list form elides the same default on save.
        let entry = horizon_core::nbt::parse_snbt(
            r#"{type:"minecraft:armor",amount:1.0d,operation:"add_value",slot:"any"}"#,
        )
        .unwrap()
        .0;
        let mut bare = crate::items::ItemStack::new("minecraft:stone", 1);
        bare.data_mut().set_other(
            "minecraft:attribute_modifiers",
            Some(Tag::List(vec![entry])),
        );
        let saved = item_to_nbt(&bare);
        let without_slot = horizon_core::nbt::parse_snbt(
            r#"{type:"minecraft:armor",amount:1.0d,operation:"add_value"}"#,
        )
        .unwrap()
        .0;
        assert_eq!(
            saved
                .get("components")
                .and_then(|c| c.get("minecraft:attribute_modifiers")),
            Some(&Tag::List(vec![without_slot]))
        );
        // A stack saved with a default elided still matches its reload.
        for stack in [&death, &attrs, &bare] {
            assert!(
                stack.matches_saved(&item_from_nbt(&item_to_nbt(stack)).unwrap()),
                "{stack:?}"
            );
        }
    }

    #[test]
    fn runtime_counts_remain_independent_of_the_nbt_decode_range() {
        let stack = crate::items::ItemStack::new("minecraft:diamond_sword", 1000);
        assert_eq!(stack.count, 1000);
        assert_eq!(number(item_to_nbt(&stack).get("count")), Some(1000));
    }
}

#[cfg(test)]
mod h285_saved_adventure_tests {
    use super::*;
    use crate::{item_data::components_tag, items::ItemStack};
    fn parse(s: &str) -> Tag {
        horizon_core::nbt::parse_snbt(s).unwrap().0
    }
    fn item(key: &str, value: Tag) -> Tag {
        Tag::compound([
            ("id", string("minecraft:stone")),
            ("count", Tag::Int(3)),
            (
                "components",
                Tag::compound([
                    (key, value),
                    ("minecraft:custom_data", parse("{keep:17}")),
                    ("minecraft:repair_cost", Tag::Int(2)),
                ]),
            ),
        ])
    }
    #[derive(Clone, Copy)]
    enum Mode {
        Decoded,
        NoSource,
        Mutated,
    }
    fn check(mode: Mode, custom: bool) {
        for key in ["minecraft:can_break", "minecraft:can_place_on"] {
            let wanted = if custom {
                parse(r#"{predicates:{"minecraft:custom_data":{mark:7}}}"#)
            } else {
                parse(r#"{blocks:["minecraft:stone"]}"#)
            };
            let stale = if custom {
                parse(r#"{predicates:{"minecraft:custom_data":{mark:1}}}"#)
            } else {
                parse(r#"{blocks:["minecraft:dirt"]}"#)
            };
            let source = item(
                key,
                if matches!(mode, Mode::Mutated) {
                    stale.clone()
                } else {
                    wanted.clone()
                },
            );
            let mut stack = if matches!(mode, Mode::NoSource) {
                let mut s = ItemStack::new("minecraft:stone", 3);
                s.data_mut().repair_cost = 2;
                s.data_mut()
                    .set_other("minecraft:custom_data", Some(parse("{keep:17}")));
                s.data_mut().set_other(key, Some(wanted.clone()));
                s
            } else {
                item_from_nbt(&source).unwrap()
            };
            if matches!(mode, Mode::Mutated) {
                assert_eq!(stack.data().unwrap().other(key), Some(&stale));
                stack.data_mut().set_other(key, Some(wanted.clone()));
                assert_eq!(source.get("components").unwrap().get(key), Some(&stale));
            }
            assert_eq!((&*stack.item, stack.count), ("minecraft:stone", 3));
            assert_eq!(stack.data().unwrap().other(key), Some(&wanted));
            assert!(stack.data().unwrap().wire.patch().is_none());
            let live = components_tag(stack.damage, stack.data()).unwrap();
            let saved = item_to_nbt(&stack);
            let components = saved.get("components").unwrap();
            assert_eq!(saved.get("id"), Some(&string("minecraft:stone")));
            assert_eq!(saved.get("count"), Some(&Tag::Int(3)));
            assert_eq!(
                components.get("minecraft:custom_data"),
                Some(&parse("{keep:17}"))
            );
            assert_eq!(components.get("minecraft:repair_cost"), Some(&Tag::Int(2)));
            assert_eq!(components_tag(stack.damage, stack.data()), Some(live));
            assert_eq!(stack.data().unwrap().other(key), Some(&wanted));
            let canonical = if custom {
                parse(r#"{predicates:{"minecraft:custom_data":"{mark:7}"}}"#)
            } else {
                parse(r#"{blocks:"minecraft:stone"}"#)
            };
            assert_eq!(
                components.get(key),
                Some(&canonical),
                "actual saved codec must canonicalize the two admitted forms"
            );
            assert!(stack.matches_saved(&item_from_nbt(&saved).unwrap()));
        }
    }
    #[test]
    fn decoded_singleton() {
        check(Mode::Decoded, false)
    }
    #[test]
    fn no_source_singleton() {
        check(Mode::NoSource, false)
    }
    #[test]
    fn mutated_singleton_ignores_stale_source() {
        check(Mode::Mutated, false)
    }
    #[test]
    fn decoded_custom_data() {
        check(Mode::Decoded, true)
    }
    #[test]
    fn no_source_custom_data() {
        check(Mode::NoSource, true)
    }
    #[test]
    fn mutated_custom_data_ignores_stale_source() {
        check(Mode::Mutated, true)
    }
    #[test]
    fn canonical_and_unrelated_forms_keep_their_types_and_order() {
        for key in ["minecraft:can_break", "minecraft:can_place_on"] {
            for value in [
                r#"{blocks:"minecraft:stone"}"#,
                r#"{blocks:["minecraft:stone","minecraft:dirt"]}"#,
                r#"[{blocks:"minecraft:stone"},{blocks:"minecraft:dirt"}]"#,
                r#"{predicates:{"minecraft:custom_data":"{mark:7}"}}"#,
                r#"{components:{"minecraft:custom_data":{mark:7}}}"#,
                r#"{state:{axis:"y"}}"#,
                "{}",
            ] {
                let wanted = parse(value);
                let stack = item_from_nbt(&item(key, wanted.clone())).unwrap();
                assert_eq!(
                    item_to_nbt(&stack).get("components").unwrap().get(key),
                    Some(&wanted)
                );
            }
        }
        assert!(
            item_to_nbt(&ItemStack::new("minecraft:stone", 3))
                .get("components")
                .is_none()
        );
    }
    // Added after the frozen old proof: both saved wrappers and repeat safety.
    #[test]
    fn both_saved_wrappers_are_idempotent_without_mutating_the_model() {
        let items = crate::items::Items::for_tests(Default::default());
        for key in ["minecraft:can_break", "minecraft:can_place_on"] {
            for (wanted, stale, expected) in [
                (
                    r#"{blocks:["minecraft:stone"]}"#,
                    r#"{blocks:["minecraft:dirt"]}"#,
                    r#"{blocks:"minecraft:stone"}"#,
                ),
                (
                    r#"{predicates:{"minecraft:custom_data":{mark:7}}}"#,
                    r#"{predicates:{"minecraft:custom_data":{mark:1}}}"#,
                    r#"{predicates:{"minecraft:custom_data":"{mark:7}"}}"#,
                ),
            ] {
                for mode in [Mode::Decoded, Mode::NoSource, Mode::Mutated] {
                    let source = item(
                        key,
                        parse(if matches!(mode, Mode::Mutated) {
                            stale
                        } else {
                            wanted
                        }),
                    );
                    let mut stack = if matches!(mode, Mode::NoSource) {
                        let mut s = ItemStack::new("minecraft:stone", 3);
                        s.data_mut().repair_cost = 2;
                        s.data_mut()
                            .set_other("minecraft:custom_data", Some(parse("{keep:17}")));
                        s.data_mut().set_other(key, Some(parse(wanted)));
                        s
                    } else {
                        item_from_nbt(&source).unwrap()
                    };
                    if matches!(mode, Mode::Mutated) {
                        stack.data_mut().set_other(key, Some(parse(wanted)));
                        assert_eq!(
                            source.get("components").unwrap().get(key),
                            Some(&parse(stale))
                        );
                    }
                    let before = stack.clone();
                    let live = components_tag(stack.damage, stack.data());
                    let a = item_to_nbt(&stack);
                    let b = item_to_nbt_with_items(&stack, &items);
                    assert_eq!(a, b);
                    assert_eq!(
                        a.get("components").unwrap().get(key),
                        Some(&parse(expected))
                    );
                    assert_eq!(item_to_nbt(&stack), a);
                    assert_eq!(item_to_nbt_with_items(&stack, &items), b);
                    let back = item_from_nbt(&a).unwrap();
                    assert_eq!(item_to_nbt(&back), a);
                    assert_eq!(item_to_nbt_with_items(&back, &items), a);
                    assert_eq!(stack, before);
                    assert_eq!(components_tag(stack.damage, stack.data()), live);
                    assert_eq!(stack.data().unwrap().other(key), Some(&parse(wanted)));
                    assert_eq!(a.get("id"), Some(&string("minecraft:stone")));
                    assert_eq!(a.get("count"), Some(&Tag::Int(3)));
                    assert_eq!(
                        a.get("components").unwrap().get("minecraft:custom_data"),
                        Some(&parse("{keep:17}"))
                    );
                }
            }
        }
    }
    #[test]
    fn tag_reference_unmeasured_and_exact_forms_keep_the_prior_path() {
        for key in ["minecraft:can_break", "minecraft:can_place_on"] {
            for value in [
                r##"{blocks:"#minecraft:logs"}"##,
                r##"{blocks:["#minecraft:logs"]}"##,
                r#"{blocks:[]}"#,
                r#"{blocks:[""]}"#,
                r#"{blocks:["minecraft:"]}"#,
                r#"{blocks:7}"#,
                r#"{blocks:[7]}"#,
                r#"{nbt:"{mark:7}"}"#,
                r#"{components:{"minecraft:custom_data":{mark:7}}}"#,
            ] {
                let value = parse(value);
                let stack = item_from_nbt(&item(key, value.clone())).unwrap();
                assert_eq!(
                    item_to_nbt(&stack).get("components").unwrap().get(key),
                    Some(&value)
                );
            }
        }
        let value =
            parse(r#"{blocks:["minecraft:stone"],predicates:{"minecraft:custom_data":{mark:7}}}"#);
        let mut stack = ItemStack::new("minecraft:stone", 3);
        stack
            .data_mut()
            .set_other("minecraft:custom_data", Some(value.clone()));
        stack
            .data_mut()
            .set_other("!minecraft:can_break", Some(parse("{}")));
        let saved = item_to_nbt(&stack);
        assert_eq!(
            saved
                .get("components")
                .unwrap()
                .get("minecraft:custom_data"),
            Some(&value)
        );
        assert_eq!(
            saved.get("components").unwrap().get("!minecraft:can_break"),
            Some(&parse("{}"))
        );
    }
    #[test]
    fn direct_encoder_and_nested_templates_are_outside_the_projection() {
        let raw =
            parse(r#"{blocks:["minecraft:stone"],predicates:{"minecraft:custom_data":{mark:7}}}"#);
        let mut inner = ItemStack::new("minecraft:stone", 3);
        inner
            .data_mut()
            .set_other("minecraft:can_break", Some(raw.clone()));
        assert_eq!(
            crate::item_data::encode_components(&inner)
                .unwrap()
                .get("minecraft:can_break"),
            Some(&raw)
        );
        assert_eq!(
            components_tag(inner.damage, inner.data())
                .unwrap()
                .get("minecraft:can_break"),
            Some(&raw)
        );
        let mut outer = ItemStack::new("minecraft:shulker_box", 1);
        outer.data_mut().container.push((0, inner));
        let saved = item_to_nbt(&outer);
        let Some(Tag::List(slots)) = saved.get("components").unwrap().get("minecraft:container")
        else {
            panic!("container")
        };
        assert_eq!(
            slots[0]
                .get("item")
                .unwrap()
                .get("components")
                .unwrap()
                .get("minecraft:can_break"),
            Some(&raw),
            "retained source gap, not a Java parity assertion"
        );
    }
    /// `Attribute.CODEC` and `Identifier.CODEC` save a bare name as
    /// `minecraft:`'s: vanilla's `/item replace` of `type:"attack_damage"`
    /// saves `type:"minecraft:attack_damage"` (checked against the 26.3 server
    /// by `test_builtin_component_delivery_parity`, #14641).
    #[test]
    fn a_bare_attribute_and_modifier_name_save_namespaced() {
        let entry = |attribute: &str, id: &str| {
            parse(&format!(
                r#"{{type:"{attribute}",id:"{id}",amount:20.0d,operation:"add_value",slot:"mainhand"}}"#
            ))
        };
        let mut stack = ItemStack::new("minecraft:iron_pickaxe", 1);
        stack.data_mut().set_other(
            "minecraft:attribute_modifiers",
            Some(Tag::List(vec![
                entry("attack_damage", "base_attack_damage"),
                entry("minecraft:armor", "mod:x"),
            ])),
        );
        let saved = item_to_nbt(&stack);
        assert_eq!(
            saved
                .get("components")
                .unwrap()
                .get("minecraft:attribute_modifiers"),
            Some(&Tag::List(vec![
                entry("minecraft:attack_damage", "minecraft:base_attack_damage"),
                entry("minecraft:armor", "mod:x"),
            ]))
        );
        assert!(stack.matches_saved(&item_from_nbt(&saved).unwrap()));
        // The live stack keeps what it was given: only the save is canonical.
        assert_eq!(
            stack.data().unwrap().other("minecraft:attribute_modifiers"),
            Some(&Tag::List(vec![
                entry("attack_damage", "base_attack_damage"),
                entry("minecraft:armor", "mod:x"),
            ]))
        );
    }

    #[test]
    fn persistent_nbt_refuses_non_compound_components_bad_counts_and_bad_consume_effects() {
        // Non-compound components are refused.
        let bad_components = Tag::compound([
            ("id", string("minecraft:stone")),
            ("components", Tag::List(vec![])),
        ]);
        assert!(item_from_persistent_nbt(&bad_components).is_none());
        let int_components = Tag::compound([
            ("id", string("minecraft:stone")),
            ("components", Tag::Int(3)),
        ]);
        assert!(item_from_persistent_nbt(&int_components).is_none());

        // Float count truncates via Number.intValue; out-of-range or non-numeric counts fail.
        let float_count = Tag::compound([
            ("id", string("minecraft:stone")),
            ("count", Tag::Float(3.9_f32.to_bits())),
            ("extra_key", Tag::Int(7)),
        ]);
        let decoded = item_from_persistent_nbt(&float_count).unwrap();
        assert_eq!(decoded.count, 3);
        assert!(item_to_nbt(&decoded).get("extra_key").is_none());

        for bad_count in [
            Tag::Int(0),
            Tag::Int(100),
            Tag::Int(-1),
            Tag::Float(0.5_f32.to_bits()),
            string("2"),
        ] {
            let tag = Tag::compound([("id", string("minecraft:stone")), ("count", bad_count)]);
            assert!(item_from_persistent_nbt(&tag).is_none());
        }

        // Refused consume effect in minecraft:consumable fails decoding.
        let bad_consumable = Tag::compound([
            ("id", string("minecraft:apple")),
            (
                "components",
                Tag::compound([(
                    "minecraft:consumable",
                    Tag::compound([(
                        "on_consume_effects",
                        Tag::List(vec![Tag::compound([("type", Tag::Int(1))])]),
                    )]),
                )]),
            ),
        ]);
        assert!(item_from_persistent_nbt(&bad_consumable).is_none());
    }
}
