#[test]
fn provenance_saved_nbt_round_trips_nested_ids_without_changing_value() {
    let mut plain = ItemStack::of(ItemKey(1));
    let child = |id: &str| Tag::compound([("id", Tag::String(id.into()))]);
    plain
        .set_components(
            [(
                JavaString::from("minecraft:bundle_contents"),
                Tag::List(vec![child("minecraft:apple"), child("minecraft:stick")]),
            )]
            .into(),
        )
        .unwrap();
    let mut tracked = plain.clone();
    tracked.set_nested(vec![StackId::NONE, StackId::from_raw(u64::MAX)]);
    tracked.set_flagged(true);
    let encoded = tracked.to_saved_nbt(&Definitions).unwrap();
    assert!(
        matches!(encoded.get(&JavaString::from("horizon:provenance")),
        Some(Tag::LongArray(ids)) if ids == &[0, 0, -1])
    );
    let loaded = ItemStack::from_saved_nbt(&Definitions, &encoded).unwrap();
    assert_eq!(loaded, plain);
    assert_eq!(format!("{loaded:?}"), format!("{plain:?}"));
    assert_eq!(
        loaded
            .nested()
            .iter()
            .map(|id| id.raw())
            .collect::<Vec<_>>(),
        [0, u64::MAX]
    );
    assert!(!loaded.provenance_flagged());
    assert!(tracked.provenance_flagged());
    assert_eq!(
        tracked.to_nbt(&Definitions),
        plain.to_saved_nbt(&Definitions)
    );
}

#[test]
fn provenance_saved_nbt_drops_ids_when_equal_length_children_change() {
    let key = JavaString::from("minecraft:bundle_contents");
    let child = |id: &str| Tag::compound([("id", Tag::String(id.into()))]);
    let mut stack = ItemStack::of(ItemKey(1));
    stack
        .set_components([(key.clone(), Tag::List(vec![child("minecraft:stick")]))].into())
        .unwrap();
    stack.set_nested(vec![StackId::from_raw(19)]);
    let mut saved = stack.to_saved_nbt(&Definitions).unwrap();
    let Tag::Compound(patch) = saved.get_mut(&JavaString::from("components")).unwrap() else {
        panic!("expected component patch");
    };
    patch.insert(key, Tag::List(vec![child("minecraft:apple")]));
    assert!(
        ItemStack::from_saved_nbt(&Definitions, &saved)
            .unwrap()
            .nested()
            .is_empty()
    );
    saved.insert(
        JavaString::from("horizon:provenance"),
        Tag::LongArray(vec![19, 19]),
    );
    let malformed = ItemStack::from_saved_nbt(&Definitions, &saved).unwrap();
    assert!(!malformed.origin().is_tracked());
    assert!(malformed.nested().is_empty());
}

#[test]
fn provenance_saved_nbt_rejects_a_nonzero_id_with_zero_sequence() {
    let mut saved = ItemStack::of(ItemKey(1)).to_nbt(&Definitions).unwrap();
    let invalid = StackId::new(7, 0).raw() as i64;
    for ids in [vec![invalid], vec![19, invalid]] {
        saved.insert("horizon:provenance".into(), Tag::LongArray(ids));
        let stack = ItemStack::from_saved_nbt(&Definitions, &saved).unwrap();
        assert!(!stack.origin().is_tracked());
        assert!(stack.nested().is_empty());
    }
}

#[test]
fn origin_is_carried_in_memory_and_omitted_from_nbt() {
    let plain = ItemStack::of(ItemKey(1));
    let mut tracked = plain.clone();
    let id = StackId::new(1, 7);
    crate::__private::set_item_stack_origin(&mut tracked, id);
    assert!(crate::__private::item_stack_origin(&tracked.clone()).same_id(id));
    assert_eq!(tracked, plain);
    assert_eq!(
        format!("{plain:?}"),
        "ItemStack { item: ItemKey(1), count: 1, damage: None, components: None }"
    );
    let mut nbt = tracked.to_nbt(&Definitions).unwrap();
    assert_eq!(nbt, plain.to_nbt(&Definitions).unwrap());
    nbt.insert(
        JavaString::from("horizon:stack_id"),
        Tag::Long(id.raw() as i64),
    );
    assert!(
        !ItemStack::from_nbt(&Definitions, &nbt)
            .unwrap()
            .origin()
            .is_tracked()
    );
}

/// A host whose text NBT is the literal string, and which refuses "bad".
struct TextNbt;
impl crate::prelude::TextHost for TextNbt {
    fn text_from_nbt(&self, tag: &Tag) -> Result<Option<crate::Text>, crate::TextFormError> {
        Ok(match tag {
            Tag::String(s) => Some(crate::Text::literal(s.to_string_lossy())),
            _ => None,
        })
    }
    fn text_to_nbt(&self, text: &crate::Text) -> Result<Tag, crate::TextFormError> {
        match &text.content {
            crate::text::TextContent::Literal(s) if s != "bad" => {
                Ok(Tag::String(s.as_str().into()))
            }
            _ => Err(crate::TextFormError::Malformed),
        }
    }
}
impl crate::Host for TextNbt {
    fn backend(&self) -> Option<crate::BackendRef<'_>> {
        None
    }
}
/// Its items have no prototype defaults.
impl crate::prelude::ItemsHost for TextNbt {
    fn item_key(&self, _: &crate::Identifier) -> Option<ItemKey> {
        None
    }
    fn item_default_component(&self, _: ItemKey, _: &str) -> Option<Tag> {
        None
    }
}
crate::impl_host_areas!(TextNbt, except(text, items));

#[test]
fn set_display_writes_and_clears_the_name_and_lore_components() {
    let name = |stack: &ItemStack| {
        stack.components().and_then(|c| {
            c.as_nbt()
                .get(&JavaString::from("minecraft:custom_name"))
                .cloned()
        })
    };
    let lore = |stack: &ItemStack| {
        stack
            .components()
            .and_then(|c| c.as_nbt().get(&JavaString::from("minecraft:lore")).cloned())
    };
    let mut stack = ItemStack::of(ItemKey(0));
    let lines = [crate::Text::literal("one"), crate::Text::literal("two")];
    stack
        .set_display(&TextNbt, Some(&crate::Text::literal("Sword")), &lines)
        .unwrap();
    assert_eq!(name(&stack), Some(Tag::String("Sword".into())));
    assert_eq!(
        lore(&stack),
        Some(Tag::List(vec![
            Tag::String("one".into()),
            Tag::String("two".into())
        ]))
    );
    // A refused text changes nothing.
    let before = stack.clone();
    assert_eq!(
        stack.set_display(&TextNbt, None, &[crate::Text::literal("bad")]),
        Err(crate::TextFormError::Malformed)
    );
    assert_eq!(stack, before);
    stack.set_display(&TextNbt, None, &[]).unwrap();
    assert!(stack.components().is_none(), "both components removed");
}

/// `display_name_plain` is the unstyled characters of the custom name, None without one.
#[test]
fn display_name_plain_reads_the_custom_name_as_characters() {
    let mut stack = ItemStack::of(ItemKey(0));
    assert_eq!(stack.display_name_plain(&TextNbt), None);
    stack
        .set_display(&TextNbt, Some(&crate::Text::literal("Santa Hat")), &[])
        .unwrap();
    assert_eq!(
        stack.display_name_plain(&TextNbt).as_deref(),
        Some("Santa Hat")
    );
}

/// The name and lore `set_display` wrote read back, a stack with none reads empty, a line that is
/// not a text is left out, and the model data's floats and strings read in order.
#[test]
fn display_and_custom_model_data_read_back() {
    let mut stack = ItemStack::of(ItemKey(0));
    assert_eq!(stack.display_name(&TextNbt), None);
    assert!(stack.lore(&TextNbt).is_empty());
    assert!(stack.custom_model_data_floats().is_empty());
    let lines = [crate::Text::literal("one"), crate::Text::literal("two")];
    stack
        .set_display(&TextNbt, Some(&crate::Text::literal("Sword")), &lines)
        .unwrap();
    assert_eq!(
        stack.display_name(&TextNbt),
        Some(crate::Text::literal("Sword"))
    );
    assert_eq!(stack.lore(&TextNbt), lines);
    stack
        .set_component_value(
            "minecraft:lore",
            Tag::List(vec![
                Tag::String("a".into()),
                Tag::Int(3),
                Tag::String("b".into()),
            ]),
        )
        .unwrap();
    assert_eq!(
        stack.lore(&TextNbt),
        [crate::Text::literal("a"), crate::Text::literal("b")]
    );
    let mut data = Compound::new();
    data.insert(
        JavaString::from("floats"),
        Tag::List(vec![
            Tag::Float(1.5f32.to_bits()),
            Tag::Float(7.0f32.to_bits()),
        ]),
    );
    data.insert(
        JavaString::from("strings"),
        Tag::List(vec![Tag::String("gem".into())]),
    );
    stack
        .set_component_value("minecraft:custom_model_data", Tag::Compound(data))
        .unwrap();
    assert_eq!(stack.custom_model_data_floats(), [1.5, 7.0]);
    assert_eq!(stack.custom_model_data_strings(), ["gem".to_owned()]);
}

/// A patch holding a component and its removal marker reads as removed; model-data floats
/// take any numeric tag.
#[test]
fn removal_markers_hide_components_and_floats_take_any_number() {
    let mut stack = ItemStack::of(ItemKey(0));
    let mut data = Compound::new();
    data.insert(
        JavaString::from("floats"),
        Tag::List(vec![
            Tag::Int(1),
            Tag::Double(2.5f64.to_bits()),
            Tag::String("x".into()),
        ]),
    );
    let mut patch = Compound::new();
    patch.insert(
        JavaString::from("minecraft:custom_name"),
        Tag::String("Sword".into()),
    );
    patch.insert(
        JavaString::from("minecraft:lore"),
        Tag::List(vec![Tag::String("a".into())]),
    );
    patch.insert(
        JavaString::from("minecraft:custom_model_data"),
        Tag::Compound(data),
    );
    stack.set_components(patch.clone()).unwrap();
    assert_eq!(stack.custom_model_data_floats(), [1.0, 2.5]);
    for id in ["custom_name", "lore", "custom_model_data"] {
        patch.insert(
            JavaString::from(format!("!minecraft:{id}").as_str()),
            Tag::Compound(Compound::new()),
        );
    }
    stack.set_components(patch).unwrap();
    assert_eq!(stack.display_name(&TextNbt), None);
    assert!(stack.lore(&TextNbt).is_empty());
    assert!(stack.custom_model_data_floats().is_empty());
    assert!(stack.custom_model_data_strings().is_empty());
}

/// A host that knows three items by id.
struct Shelf;
impl crate::prelude::ItemsHost for Shelf {
    fn item_key(&self, id: &crate::Identifier) -> Option<ItemKey> {
        match id.to_string().as_str() {
            "minecraft:stone" => Some(ItemKey(1)),
            "minecraft:shulker_box" => Some(ItemKey(2)),
            "minecraft:bundle" => Some(ItemKey(3)),
            _ => None,
        }
    }
    fn item_default_component(&self, _: ItemKey, _: &str) -> Option<Tag> {
        None
    }
}
impl crate::Host for Shelf {
    fn backend(&self) -> Option<crate::BackendRef<'_>> {
        None
    }
}
crate::impl_host_areas!(Shelf, except(items));

fn item_tag(id: &str, count: i32, components: Option<(&str, Tag)>) -> Compound {
    let mut item = Compound::new();
    item.insert(JavaString::from("id"), Tag::String(id.into()));
    item.insert(JavaString::from("count"), Tag::Int(count));
    if let Some((name, value)) = components {
        let mut patch = Compound::new();
        patch.insert(JavaString::from(name), value);
        item.insert(JavaString::from("components"), Tag::Compound(patch));
    }
    item
}

/// A shulker box's `container` entries and a bundle's `bundle_contents` read in order, an
/// unknown item or a zero count is left out, and the depth counts the boxes inside boxes.
#[test]
fn contained_stacks_and_nesting_depth_read_containers_and_bundles() {
    let plain = ItemStack::of(ItemKey(0));
    assert!(plain.contained_stacks(&Shelf).is_empty());
    assert_eq!(plain.nesting_depth(&Shelf), 0);
    let slot = |n: i32, item: Compound| {
        let mut entry = Compound::new();
        entry.insert(JavaString::from("slot"), Tag::Int(n));
        entry.insert(JavaString::from("item"), Tag::Compound(item));
        Tag::Compound(entry)
    };
    let bundle = item_tag(
        "minecraft:bundle",
        1,
        Some((
            "minecraft:bundle_contents",
            Tag::List(vec![Tag::Compound(item_tag("minecraft:stone", 7, None))]),
        )),
    );
    let shulker = item_tag(
        "minecraft:shulker_box",
        1,
        Some((
            "minecraft:container",
            Tag::List(vec![
                slot(0, item_tag("minecraft:stone", 3, None)),
                slot(1, item_tag("minecraft:unknown", 1, None)),
                slot(2, item_tag("minecraft:stone", 0, None)),
                slot(4, bundle),
            ]),
        )),
    );
    let outer = ItemStack::from_nbt(&Shelf, &shulker).unwrap();
    let inside = outer.contained_stacks(&Shelf);
    assert_eq!(inside.len(), 2);
    assert_eq!((inside[0].item(), inside[0].count()), (ItemKey(1), 3));
    assert_eq!((inside[1].item(), inside[1].count()), (ItemKey(3), 1));
    let in_bundle = inside[1].contained_stacks(&Shelf);
    assert_eq!((in_bundle[0].item(), in_bundle[0].count()), (ItemKey(1), 7));
    assert_eq!(inside[0].nesting_depth(&Shelf), 0);
    assert_eq!(inside[1].nesting_depth(&Shelf), 1);
    assert_eq!(outer.nesting_depth(&Shelf), 2);
    // A chain of 100 bundles stops at the 64 levels the walk takes.
    let mut chain = item_tag("minecraft:stone", 1, None);
    for _ in 0..100 {
        chain = item_tag(
            "minecraft:bundle",
            1,
            Some((
                "minecraft:bundle_contents",
                Tag::List(vec![Tag::Compound(chain)]),
            )),
        );
    }
    assert_eq!(
        ItemStack::from_nbt(&Shelf, &chain)
            .unwrap()
            .nesting_depth(&Shelf),
        64
    );
}

/// [`TextNbt`] over an item whose prototype supplies a name and a lore.
struct Prototyped;
impl crate::prelude::TextHost for Prototyped {
    fn text_to_nbt(&self, text: &crate::Text) -> Result<Tag, crate::TextFormError> {
        TextNbt.text_to_nbt(text)
    }
}
impl crate::prelude::ItemsHost for Prototyped {
    fn item_key(&self, _: &crate::Identifier) -> Option<ItemKey> {
        None
    }
    fn item_default_component(&self, _: ItemKey, id: &str) -> Option<Tag> {
        matches!(id, "minecraft:custom_name" | "minecraft:lore")
            .then(|| Tag::String("default".into()))
    }
}
impl crate::Host for Prototyped {
    fn backend(&self) -> Option<crate::BackendRef<'_>> {
        None
    }
}
crate::impl_host_areas!(Prototyped, except(text, items));

/// More than 256 lore lines is refused before either component changes, and clearing the name
/// or the lore of an item whose prototype supplies one records a removal.
#[test]
fn set_display_limits_the_lore_and_records_the_removal_of_a_prototype_default() {
    let mut stack = ItemStack::of(ItemKey(0));
    let lines = vec![crate::Text::literal("l"); 257];
    let before = stack.clone();
    assert_eq!(
        stack.set_display(&TextNbt, Some(&crate::Text::literal("Sword")), &lines),
        Err(crate::TextFormError::Malformed)
    );
    assert_eq!(stack, before, "neither component changed");
    stack
        .set_display(&TextNbt, None, &vec![crate::Text::literal("l"); 256])
        .unwrap();
    assert!(stack.components().is_some());
    // no prototype default: clearing leaves no trace; with one, the removal is recorded
    let mut plain = ItemStack::of(ItemKey(0));
    plain.set_display(&TextNbt, None, &[]).unwrap();
    assert!(plain.components().is_none());
    let mut named = ItemStack::of(ItemKey(0));
    named.set_display(&Prototyped, None, &[]).unwrap();
    let patch = named.components().unwrap().as_nbt();
    assert!(patch.contains_key(&JavaString::from("!minecraft:custom_name")));
    assert!(patch.contains_key(&JavaString::from("!minecraft:lore")));
}

/// The enchantments read back in id order with their levels, a book's stored ones from their own
/// component, a negative or non-integer level left out, and a stack with none reads empty.
#[test]
fn enchantments_read_the_stacks_own_levels() {
    let levels = |entries: &[(&str, Tag)]| {
        Tag::Compound(
            entries
                .iter()
                .map(|(id, level)| (JavaString::from(*id), level.clone()))
                .collect(),
        )
    };
    let mut stack = ItemStack::of(ItemKey(0));
    assert!(stack.enchantments().is_empty());
    assert!(stack.stored_enchantments().is_empty());
    stack
        .set_component_value(
            "minecraft:enchantments",
            levels(&[
                ("minecraft:sharpness", Tag::Int(5)),
                ("minecraft:mending", Tag::Int(1)),
                ("minecraft:unbreaking", Tag::Int(-2)),
                ("minecraft:efficiency", Tag::String("3".into())),
            ]),
        )
        .unwrap();
    assert_eq!(
        stack.enchantments(),
        [
            ("minecraft:mending".to_owned(), 1),
            ("minecraft:sharpness".to_owned(), 5),
        ]
    );
    assert!(stack.stored_enchantments().is_empty());
    stack
        .set_component_value(
            "minecraft:stored_enchantments",
            levels(&[("minecraft:silk_touch", Tag::Int(1))]),
        )
        .unwrap();
    assert_eq!(
        stack.stored_enchantments(),
        [("minecraft:silk_touch".to_owned(), 1)]
    );
    // A removal marker reads empty.
    stack.remove_component_value("minecraft:enchantments", true);
    assert!(stack.enchantments().is_empty());
}

/// Byte, short and long levels read like int levels, and a patch that holds both the component and
/// its removal marker reads empty.
#[test]
fn enchantments_read_every_integral_level_and_honor_a_removal_marker() {
    let mut stack = ItemStack::of(ItemKey(0));
    let levels = Tag::compound([
        ("minecraft:a", Tag::Byte(3)),
        ("minecraft:b", Tag::Short(4)),
        ("minecraft:c", Tag::Long(5)),
        ("minecraft:d", Tag::Long(-1)),
        ("minecraft:e", Tag::Long(i64::from(u32::MAX) + 1)),
    ]);
    stack
        .set_components(
            [("minecraft:enchantments".into(), levels.clone())]
                .into_iter()
                .collect(),
        )
        .unwrap();
    assert_eq!(
        stack.enchantments(),
        [
            ("minecraft:a".to_owned(), 3),
            ("minecraft:b".to_owned(), 4),
            ("minecraft:c".to_owned(), 5),
        ]
    );
    stack
        .set_components(
            [
                ("minecraft:enchantments".into(), levels),
                (
                    "!minecraft:enchantments".into(),
                    Tag::Compound(Compound::new()),
                ),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
    assert!(stack.enchantments().is_empty());
}

/// A tooltip display the patch removed is not brought back from the prototype by showing the tooltip.
#[test]
fn showing_a_removed_tooltip_display_keeps_it_removed() {
    let mut stack = ItemStack::of(ItemKey(0));
    stack.remove_component_value("minecraft:tooltip_display", true);
    stack.set_tooltip_hidden(&Dressed, false);
    let patch = stack.components().unwrap().as_nbt();
    assert!(patch.contains_key(&JavaString::from("!minecraft:tooltip_display")));
    assert!(!patch.contains_key(&JavaString::from("minecraft:tooltip_display")));
}

/// [`TextNbt`] over items whose prototype sets a tooltip display that hides a component, and a glint
/// override and a dyed colour.
struct Dressed;
impl crate::prelude::TextHost for Dressed {
    fn text_to_nbt(&self, text: &crate::Text) -> Result<Tag, crate::TextFormError> {
        TextNbt.text_to_nbt(text)
    }
}
impl crate::prelude::ItemsHost for Dressed {
    fn item_key(&self, _: &crate::Identifier) -> Option<ItemKey> {
        None
    }
    fn item_default_component(&self, _: ItemKey, id: &str) -> Option<Tag> {
        match id {
            "minecraft:tooltip_display" => Some(Tag::compound([(
                "hidden_components",
                Tag::List(vec![Tag::String("minecraft:dyed_color".into())]),
            )])),
            "minecraft:enchantment_glint_override" => Some(Tag::Byte(1)),
            "minecraft:dyed_color" => Some(Tag::compound([("rgb", Tag::Int(0x0000_00FF))])),
            _ => None,
        }
    }
}
impl crate::Host for Dressed {
    fn backend(&self) -> Option<crate::BackendRef<'_>> {
        None
    }
}
crate::impl_host_areas!(Dressed, except(text, items));

/// The glint override, the tooltip's hidden flag and the leather colour are written, keep the other
/// keys they share a component with, and clearing one leaves no trace when the item has no prototype
/// value for it (and records a removal when it has one).
#[test]
fn glint_tooltip_and_leather_colour_are_written_and_cleared() {
    let patch = |stack: &ItemStack, id: &str| {
        stack
            .components()
            .and_then(|c| c.as_nbt().get(&JavaString::from(id)).cloned())
    };
    let mut stack = ItemStack::of(ItemKey(0));
    stack.set_glint_override(&TextNbt, Some(true));
    assert_eq!(
        patch(&stack, "minecraft:enchantment_glint_override"),
        Some(Tag::Byte(1))
    );
    stack.set_glint_override(&TextNbt, Some(false));
    assert_eq!(
        patch(&stack, "minecraft:enchantment_glint_override"),
        Some(Tag::Byte(0))
    );
    stack.set_glint_override(&TextNbt, None);
    assert!(stack.components().is_none(), "no prototype: cleared");

    stack.set_tooltip_hidden(&TextNbt, true);
    assert_eq!(
        patch(&stack, "minecraft:tooltip_display"),
        Some(Tag::compound([("hide_tooltip", Tag::Byte(1))]))
    );
    stack.set_tooltip_hidden(&TextNbt, false);
    assert!(stack.components().is_none(), "an empty display is removed");

    stack.set_leather_color(&TextNbt, Some(0xFF_AA_00_12));
    assert_eq!(
        patch(&stack, "minecraft:dyed_color"),
        Some(Tag::Int(0x00AA_0012))
    );
    // The engine's item data reads the component with this decoder.
    let stored = patch(&stack, "minecraft:dyed_color").unwrap();
    assert_eq!(
        horizon_core::color::rgb_color_from_tag(&stored),
        Some(0x00AA_0012)
    );
    stack.set_leather_color(&TextNbt, None);
    assert!(stack.components().is_none(), "no prototype: cleared");
}

/// Over a prototype's display, hiding keeps its `hidden_components`, showing again keeps them too,
/// and clearing the glint or the colour records the removal of the prototype's own value.
#[test]
fn prototype_values_are_kept_and_their_removals_recorded() {
    let mut stack = ItemStack::of(ItemKey(0));
    stack.set_tooltip_hidden(&Dressed, true);
    assert_eq!(
        stack.components().and_then(|c| c
            .as_nbt()
            .get(&JavaString::from("minecraft:tooltip_display"))
            .cloned()),
        Some(Tag::compound([
            (
                "hidden_components",
                Tag::List(vec![Tag::String("minecraft:dyed_color".into())]),
            ),
            ("hide_tooltip", Tag::Byte(1)),
        ]))
    );
    stack.set_tooltip_hidden(&Dressed, false);
    let patch = stack.components().unwrap().as_nbt();
    assert_eq!(
        patch.get(&JavaString::from("minecraft:tooltip_display")),
        Some(&Tag::compound([(
            "hidden_components",
            Tag::List(vec![Tag::String("minecraft:dyed_color".into())]),
        )]))
    );
    let mut plain = ItemStack::of(ItemKey(0));
    plain.set_glint_override(&Dressed, None);
    plain.set_leather_color(&Dressed, None);
    let patch = plain.components().unwrap().as_nbt();
    assert!(patch.contains_key(&JavaString::from("!minecraft:enchantment_glint_override")));
    assert!(patch.contains_key(&JavaString::from("!minecraft:dyed_color")));
}

struct Number;
impl Component for Number {
    type Value = i32;
    fn id(&self) -> &str {
        "test:number"
    }
    fn decode(&self, value: &Tag) -> Option<i32> {
        match value {
            Tag::Int(value) => Some(*value),
            _ => None,
        }
    }
    fn encode(&self, value: i32) -> Tag {
        Tag::Int(value)
    }
}

#[test]
fn count_validation_is_atomic_and_registry_independent() {
    let key = ItemKey(0);
    assert!(ItemStack::new(key, 0).is_none());
    let mut stack = ItemStack::new(key, u32::MAX).unwrap();
    assert_eq!(stack.grow(1), Err(StackError::CountOverflow));
    assert_eq!(stack.set_count(0), Err(StackError::Empty));
    assert_eq!(stack.count(), u32::MAX);
    stack.set_damage(u32::MAX);
    assert_eq!(stack.damage(), u32::MAX);
}

#[test]
fn splits_conserve_items_without_an_empty_sentinel() {
    for n in [0, 1, 4, 5, u32::MAX] {
        let mut stack = ItemStack::new(ItemKey(0), 4).unwrap();
        stack.set(&Number, 17).unwrap();
        let split = stack.split(n);
        assert_eq!(split.taken.as_ref().map_or(0, ItemStack::count), n.min(4));
        assert_eq!(
            split.remainder.as_ref().map_or(0, ItemStack::count),
            4 - n.min(4)
        );
        for portion in [split.taken, split.remainder].into_iter().flatten() {
            assert_eq!(portion.get(&Number), Some(17));
        }
    }
    assert!(ItemStack::of(ItemKey(0)).shrink(1).is_none());
}

#[test]
fn patches_are_lazy_and_comparisons_ignore_counts() {
    let mut stack = ItemStack::of(ItemKey(0));
    assert!(stack.components().is_none());
    stack.set(&Number, 19).unwrap();
    let mut other = stack.clone();
    other.grow(3).unwrap();
    assert!(stack.is_stackable_with(&other));
    other.remove(&Number);
    assert!(!stack.same_components(&other));
    assert!(other.components().is_none());
    stack.remove(&Number);
    assert!(stack.is_stackable_with(&other));
}
