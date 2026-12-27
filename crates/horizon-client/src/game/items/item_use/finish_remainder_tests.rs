use super::finish_remaining;
use horizon_client::items::{ItemInfo, ItemStack};
use horizon_core::nbt::Tag;

/// The stack's own `use_remainder` decides what an emptied hand holds,
/// and a removed component leaves nothing even when the item has one.
#[test]
fn a_used_up_stack_keeps_its_own_use_remainder() {
    let info = ItemInfo::default();
    let mut stew = ItemStack::new("minecraft:mushroom_stew", 1);
    stew.data_mut().set_other(
        "minecraft:use_remainder",
        Some(Tag::compound([(
            "id",
            Tag::String("minecraft:bowl".into()),
        )])),
    );
    let left = finish_remaining(&stew, info.use_remainder.clone(), false, true).unwrap();
    assert_eq!(&*left.item, "minecraft:bowl");

    let plain = ItemStack::new("minecraft:mushroom_stew", 1);
    let left =
        finish_remaining(&plain, Some("minecraft:glass_bottle".into()), false, true).unwrap();
    assert_eq!(&*left.item, "minecraft:glass_bottle");

    let mut removed = plain.clone();
    removed.data_mut().set_other(
        "!minecraft:use_remainder",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert!(
        finish_remaining(&removed, Some("minecraft:glass_bottle".into()), false, true).is_none()
    );
}
