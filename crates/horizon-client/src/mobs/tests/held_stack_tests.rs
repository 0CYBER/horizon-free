use super::*;

#[test]
fn replacing_even_the_same_item_clears_its_old_components() {
    let mut extra = Extra::default();
    let mut named = crate::items::ItemStack::new("minecraft:diamond_sword", 1);
    named.data_mut().custom_name = Some(horizon_core::nbt::Tag::String("Old Sword".into()));
    extra.set_main_hand_stack(Some(named.clone()));
    assert_eq!(
        extra.main_hand_stack().unwrap().custom_name().as_deref(),
        Some("Old Sword")
    );
    extra.set_main_hand(Some(named.item.clone()));
    assert_eq!(extra.main_hand_stack().unwrap().custom_name(), None);
    extra.set_main_hand_stack(Some(named));
    extra.take_slot_id(horizon_items::equipment::MAINHAND);
    assert!(extra.main_hand_id().is_none());
    assert!(extra.main_hand_stack().is_none());
}
