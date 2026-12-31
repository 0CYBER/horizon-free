use super::Entity as _;
use crate::game::{commands::Target, trident::ThrownTrident};
use horizon_core::geometry::Vec3;

/// `@e`, `/kill` and `/data` reach a thrown trident like any other entity
/// (`EntityTypeTest.forClass(Entity.class)`: every entity in the level).
#[test]
fn a_thrown_trident_is_a_selector_target() {
    let t = ThrownTrident::remote(9, Vec3::new(0.5, 100.0, 0.5), 0.0, 0.0);
    assert_eq!(t.selector_target(), Some(Target::Trident(9)));
}
