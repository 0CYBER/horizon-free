use super::*;

fn stack(count: u32) -> horizon_items::items::ItemStack {
    horizon_items::items::ItemStack::new("minecraft:stone", count)
}

/// A fresh encode with the name inserted as `CustomName`, before any
/// canonical pass.
fn fresh_tag(
    p: (i32, i32, i32),
    e: &crate::containers::BlockEntity,
    block: &str,
    name: Option<&Tag>,
) -> Tag {
    let mut tag = block_entity_encode::encode(p, e, block);
    if let Some(name) = name
        && let Tag::Compound(map) = &mut tag
    {
        map.insert("CustomName".into(), name.clone());
    }
    tag
}

/// The saved tag the canonical pass produces from a fresh encode.
fn expected(
    p: (i32, i32, i32),
    e: &crate::containers::BlockEntity,
    block: &str,
    name: Option<&Tag>,
) -> Tag {
    let tag = fresh_tag(p, e, block, name);
    crate::block_entity_nbt::canonical(&tag).unwrap_or(tag)
}

#[test]
fn fresh_chest_and_furnace_encodes_match_the_canonical_pass() {
    let pos = (1, 64, 2);
    let mut slots: Vec<Option<horizon_items::items::ItemStack>> = vec![None; 27];
    slots[0] = Some(stack(64));
    slots[26] = Some(stack(1));
    let chest = crate::containers::BlockEntity::Chest(slots);
    let name = Tag::String("Box".into());
    // Eligible: the save takes the skip and keeps the name as inserted.
    assert!(fresh_encode_is_canonical(
        &chest,
        &fresh_tag(pos, &chest, "minecraft:chest", Some(&name)),
        Some(&name)
    ));
    assert_eq!(
        saved_block_entity(pos, &chest, "minecraft:chest", Some(&name), None),
        expected(pos, &chest, "minecraft:chest", Some(&name))
    );
    // A count canonical's stack validation rejects: the fresh encode keeps
    // the stack, the canonical pass drops it, and the save must drop it too.
    let mut slots: Vec<Option<horizon_items::items::ItemStack>> = vec![None; 27];
    slots[3] = Some(stack(100));
    let chest = crate::containers::BlockEntity::Chest(slots);
    assert!(!fresh_encode_is_canonical(
        &chest,
        &fresh_tag(pos, &chest, "minecraft:chest", None),
        None
    ));
    assert_eq!(
        saved_block_entity(pos, &chest, "minecraft:chest", None, None),
        expected(pos, &chest, "minecraft:chest", None)
    );
    // A lone-`text` name compound canonical rewrites to a plain string. The
    // chest is otherwise eligible, so only the name guard can be what sends
    // this save through the canonical pass.
    let mut slots: Vec<Option<horizon_items::items::ItemStack>> = vec![None; 27];
    slots[0] = Some(stack(64));
    let chest = crate::containers::BlockEntity::Chest(slots);
    let text_name = Tag::compound([("text", Tag::String("Box".into()))]);
    assert!(!fresh_encode_is_canonical(
        &chest,
        &fresh_tag(pos, &chest, "minecraft:chest", Some(&text_name)),
        Some(&text_name)
    ));
    let saved = saved_block_entity(pos, &chest, "minecraft:chest", Some(&text_name), None);
    assert_eq!(
        saved,
        expected(pos, &chest, "minecraft:chest", Some(&text_name))
    );
    assert_eq!(
        saved.get("CustomName"),
        Some(&Tag::String("Box".into())),
        "canonical rewrites the lone-text compound to a plain string"
    );
    // An item entry carrying a key the encoder never writes is not the
    // tag canonical rebuilds, so the entry check refuses the skip.
    let with_extra = {
        let mut tag = fresh_tag(pos, &chest, "minecraft:chest", None);
        if let Some(Tag::List(items)) = tag.get_mut("Items")
            && let Some(Tag::Compound(entry)) = items.first_mut()
        {
            entry.insert("Damage".into(), Tag::Int(1));
        }
        tag
    };
    assert!(!fresh_encode_is_canonical(&chest, &with_extra, None));
    let mut furnace = crate::containers::BlockEntity::for_block("minecraft:furnace").unwrap();
    if let crate::containers::BlockEntity::Furnace(f) = &mut furnace {
        f.items[0] = Some(stack(3));
        f.lit_remaining = 120;
        f.cooking_timer = 45;
    }
    assert!(fresh_encode_is_canonical(
        &furnace,
        &fresh_tag(pos, &furnace, "minecraft:furnace", None),
        None
    ));
    assert_eq!(
        saved_block_entity(pos, &furnace, "minecraft:furnace", None, None),
        expected(pos, &furnace, "minecraft:furnace", None)
    );
}
