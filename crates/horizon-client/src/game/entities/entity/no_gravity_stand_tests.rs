use super::Entity as _;
use horizon_client::entities::ArmorStand;
use horizon_core::geometry::Vec3;

#[test]
fn a_no_gravity_stand_is_not_swept_for_the_blocks_it_is_in() {
    let mut stand = ArmorStand::new(1, Vec3::new(0.5, 100.0, 0.5), 0.0);
    // A resting stand presses a plate (measured beside the real server)...
    assert!(stand.sweeps_blocks_inside() && stand.triggers_blocks());
    // ...a NoGravity one does not, nor does a marker.
    stand.no_gravity = true;
    assert!(!stand.sweeps_blocks_inside());
    stand.no_gravity = false;
    stand.marker = true;
    assert!(!stand.sweeps_blocks_inside());
    assert!(!stand.triggers_blocks());
}
