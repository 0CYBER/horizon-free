use super::*;
#[test]
fn the_smithing_preview_wears_armour_and_holds_the_rest_in_its_off_hand() {
    assert_eq!(preview_slot(Some("head")), 5);
    assert_eq!(preview_slot(Some("chest")), 4);
    assert_eq!(preview_slot(Some("legs")), 3);
    assert_eq!(preview_slot(Some("feet")), 2);
    // A netherite sword has no equippable slot; a saddle or a
    // main-hand item falls to the same default branch.
    for other in [
        None,
        Some("mainhand"),
        Some("offhand"),
        Some("body"),
        Some("saddle"),
    ] {
        assert_eq!(preview_slot(other), 1);
    }
}

#[test]
fn a_dyed_stack_overrides_the_undyed_leather_colour() {
    let mut dyed = ItemStack::new("minecraft:leather_helmet", 1);
    dyed.data_mut().dyed_color = Some(0x1E_90FF);
    // Dyed blue, R and B swapped into the renderer's order, opaque.
    assert_eq!(layer_color(Some(0xA06540), Some(&dyed)), 0xFFFF_901E);
    // An undyed stack keeps the asset's brown.
    let plain = ItemStack::new("minecraft:leather_helmet", 1);
    assert_eq!(layer_color(Some(0xA06540), Some(&plain)), 0xFF40_65A0);
    // No dye and no undyed colour: white.
    assert_eq!(layer_color(None, Some(&plain)), 0xFFFF_FFFF);
    // A layer that isn't dyeable stays white even on a dyed stack.
    assert_eq!(layer_color(None, Some(&dyed)), 0xFFFF_FFFF);
}
