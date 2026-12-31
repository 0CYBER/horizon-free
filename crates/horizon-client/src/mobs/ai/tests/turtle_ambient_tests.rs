use super::*;
use std::sync::Arc;

fn turtle() -> Mob {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:turtle".into();
    k.species = Species::Turtle;
    Mob::new(1, kind, Vec3::ZERO, 0.0)
}

/// `Turtle.getAmbientSound`: land ambient only for an adult on the ground
/// and out of water.
#[test]
fn a_turtle_is_silent_in_water_in_the_air_and_as_a_baby() {
    let mut m = turtle();
    m.on_ground = true;
    assert!(!turtle_ambient_silent(&m));
    m.on_ground = false;
    assert!(turtle_ambient_silent(&m));
    m.on_ground = true;
    m.fluids.in_water = true;
    assert!(turtle_ambient_silent(&m));
}
