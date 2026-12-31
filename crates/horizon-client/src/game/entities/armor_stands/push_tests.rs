use super::super::minecarts::{CartKind, Minecart};
use super::*;

fn boxes(kind: CartKind, cart_at: Vec3) -> (Aabb, Aabb) {
    let stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
    let cart = Minecart::new(2, kind, cart_at);
    (stand.bounds(), cart.bounds())
}

#[test]
fn a_rideable_minecart_inside_the_0_2_gate_is_shoved() {
    // 0.25² is inside the 0.2 gate; 0.5² is not. The function's Some/None is the check.
    let near = Vec3::new(0.25, 0.0, 0.0);
    let far = Vec3::new(0.5, 0.0, 0.0);
    let (stand_box, cart_box) = boxes(CartKind::Rideable, near);
    let shove = armor_stand_cart_shove(
        Vec3::ZERO,
        stand_box,
        near,
        cart_box,
        CartKind::Rideable,
        false,
    )
    .expect("a rideable cart 0.25 away is shoved");
    // AbstractMinecart.push: gap 0.25, length 0.25, pow capped at 1, then 0.1F * 0.5.
    // The cart moves east, away from the stand; the stand takes a quarter west.
    let scale = f64::from(0.1_f32) * 0.5;
    assert_eq!(shove.cart_x, scale);
    assert_eq!(shove.cart_z, 0.0);
    assert_eq!(shove.stand_x, -scale / 4.0);
    assert_eq!(shove.stand_z, 0.0);

    let (stand_box, cart_box) = boxes(CartKind::Rideable, far);
    assert!(
        armor_stand_cart_shove(
            Vec3::ZERO,
            stand_box,
            far,
            cart_box,
            CartKind::Rideable,
            false
        )
        .is_none(),
        "past 0.2 the cart stays"
    );
    for kind in [
        CartKind::Chest,
        CartKind::Hopper,
        CartKind::Furnace,
        CartKind::Tnt,
        CartKind::CommandBlock,
        CartKind::Spawner,
    ] {
        let (stand_box, cart_box) = boxes(kind, near);
        assert!(
            armor_stand_cart_shove(Vec3::ZERO, stand_box, near, cart_box, kind, false).is_none(),
            "{} is not a rideable minecart",
            kind.id()
        );
    }
    let (stand_box, cart_box) = boxes(CartKind::Rideable, near);
    assert!(
        armor_stand_cart_shove(
            Vec3::ZERO,
            stand_box,
            near,
            cart_box,
            CartKind::Rideable,
            true
        )
        .is_none(),
        "a cart does not shove the stand riding it"
    );
}
