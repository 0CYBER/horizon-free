use super::*;
use crate::items::ItemStack;
use horizon_core::nbt::Tag;

/// `Arrow.updateColor`: `ID_EFFECT_COLOR` is -1 only while the pickup
/// item's contents are `PotionContents.EMPTY`, and otherwise
/// `PotionContents.getColor` — so a tipped arrow whose contents have a
/// `custom_color` or only custom effects, with no potion id at all, still
/// syncs a colour.
#[test]
fn a_tipped_arrows_synced_colour_is_its_whole_contents() {
    let color = |stack: &ItemStack| {
        let kind = ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        };
        let mut p = Projectile::new(kind, Vec3::new(0.5, 64.0, 0.5), None);
        let mut arrow = crate::arrows::ArrowState::new();
        arrow.set_item(stack);
        p.arrow = Some(Box::new(arrow));
        p.arrow_effect_color()
    };
    let tipped = || ItemStack::new("minecraft:tipped_arrow", 1);
    assert_eq!(color(&tipped()), -1, "PotionContents.EMPTY has no colour");
    // `PotionContents.getColor`: an explicit `custom_color` wins, as given.
    let mut custom_color = tipped();
    custom_color
        .data_mut()
        .potion_extra
        .push(("custom_color".into(), Tag::Int(0x8012_3456u32 as i32)));
    assert_eq!(color(&custom_color), 0x8012_3456u32 as i32);
    // Else the mix of the visible effects: poison's own colour (0x87A363).
    let mut custom_effect = tipped();
    custom_effect.data_mut().potion_extra.push((
        "custom_effects".into(),
        Tag::List(vec![Tag::compound([
            ("id", Tag::String("minecraft:poison".into())),
            ("duration", Tag::Int(900)),
        ])]),
    ));
    assert_eq!(color(&custom_effect), 0xFF87_A363u32 as i32);
    // `updateColor` reads the pickup stack, whatever arrow item it is.
    let mut plain = ItemStack::new("minecraft:arrow", 1);
    plain
        .data_mut()
        .potion_extra
        .push(("custom_color".into(), Tag::Int(0x8012_3456u32 as i32)));
    assert_eq!(color(&plain), 0x8012_3456u32 as i32);
}
