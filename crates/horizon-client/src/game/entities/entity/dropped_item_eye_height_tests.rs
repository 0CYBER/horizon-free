use super::Entity as _;
use horizon_client::entities::ItemEntity;
use horizon_client::items::ItemStack;
use horizon_core::geometry::Vec3;

/// `ServerExplosion` aims knockback `getEyeHeight` above the feet; for a
/// dropped item that is vanilla's `float` `0.2125F` widened to `f64`,
/// which differs bit-for-bit from the `f64` literal `0.2125`.
#[test]
fn a_dropped_item_explosion_eye_height_is_the_widened_float() {
    let item = ItemEntity::new(
        1,
        ItemStack::new("minecraft:stone", 1),
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::ZERO,
        0.0,
    );
    let widened = f64::from(0.2125f32);
    assert_eq!(item.explosion_eye_height().to_bits(), widened.to_bits());
    assert_eq!(
        item.explosion_eye_height().to_bits(),
        ItemEntity::EYE_HEIGHT.to_bits()
    );
    assert_ne!(item.explosion_eye_height().to_bits(), 0.2125f64.to_bits());
}
