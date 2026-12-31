use super::*;
use horizon_world::attributes::{Modifier, Operation};
use std::sync::Arc;

/// `LivingEntity.getDefaultGravity` is `getAttributeValue(Attributes.GRAVITY)`:
/// 0.08 by default (the gravity attribute: default 0.08, range -1..1), and
/// a base set plus a modifier move it, as writing the attribute on a stand
/// does. `NoGravity` still zeroes the gravity it is asked for.
#[test]
fn a_stand_takes_its_gravity_from_its_attribute() {
    let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
    assert_eq!(stand.get_default_gravity(), 0.08);
    assert_eq!(stand.get_gravity(), 0.08);
    let bits = |v: f64| format!("{:016x}", v.to_bits());
    let catalog = Arc::new(
        horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
            "data_version": horizon_world::DATA_VERSION,
            "attributes": [
                {"id": "minecraft:gravity", "default": bits(0.08), "min": bits(-1.0), "max": bits(1.0), "syncable": true},
            ],
            "entities": {"minecraft:armor_stand": {"minecraft:gravity": bits(0.08)}},
        }))
        .unwrap(),
    );
    let modifier = Modifier::new("test:light", -0.125, Operation::AddValue).unwrap();
    let edited = stand.live.edit(
        &catalog,
        "minecraft:armor_stand",
        "minecraft:gravity",
        true,
        Vec::new,
        |instance, observer| {
            instance.set_base_value(0.25, observer)?;
            instance.add_transient(modifier.clone(), observer)
        },
    );
    assert_eq!(edited, Some(()));
    // Base 0.25 with an ADD_VALUE -0.125 modifier computes 0.125.
    assert_eq!(stand.get_default_gravity(), 0.125);
    assert_eq!(stand.get_gravity(), 0.125);
    stand.no_gravity = true;
    assert_eq!(stand.get_gravity(), 0.0);
}
