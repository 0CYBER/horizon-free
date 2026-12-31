use super::*;

/// A falling stand is drawn between last tick's position and this one's,
/// so it slides down every frame instead of jumping once a tick (#4416).
#[test]
fn a_falling_stand_is_drawn_between_its_ticks() {
    let mut stand = ArmorStand::new(1, Vec3::new(0.5, 70.0, 0.5), 0.0);
    // A new stand has no move behind it.
    assert_eq!(stand.render_position(0.5), stand.position);
    let fall = |s: &ArmorStand| Some((Vec3::new(0.5, s.position.y - 1.0, 0.5), 0.0));
    stand.interpolate(fall(&stand));
    assert_eq!(stand.render_position(0.0).y, 70.0);
    assert_eq!(stand.render_position(0.25).y, 69.75);
    assert_eq!(stand.render_position(1.0).y, 69.0);
    stand.interpolate(fall(&stand));
    assert_eq!(stand.render_position(0.5).y, 68.5);
    // Landed: no step is due, so it stays put, and so does every frame.
    stand.interpolate(None);
    assert_eq!(stand.render_position(0.5).y, 68.0);
}

/// A turning stand's body turns between ticks too, the short way round.
#[test]
fn a_turning_stand_is_drawn_between_its_ticks() {
    let mut stand = ArmorStand::new(1, Vec3::ZERO, 170.0);
    assert_eq!(stand.render_yaw(0.5), 170.0);
    // To -170 is 20 degrees on through 180, not 340 back through 0.
    stand.interpolate(Some((Vec3::ZERO, -170.0)));
    assert_eq!(stand.render_yaw(0.0), 170.0);
    assert_eq!(stand.render_yaw(0.5), 180.0);
    assert_eq!(stand.render_yaw(1.0), 190.0);
    stand.interpolate(None);
    assert_eq!(stand.render_yaw(0.5), 190.0);
}

/// A snap (a move too far to interpolate) leaves nothing to blend from.
#[test]
fn a_snapped_stand_is_drawn_where_it_landed() {
    let mut stand = ArmorStand::new(1, Vec3::new(0.5, 70.0, 0.5), 0.0);
    stand.interpolate(Some((Vec3::new(0.5, 69.0, 0.5), 0.0)));
    stand.snap(Vec3::new(200.5, 64.0, 0.5), 90.0);
    assert_eq!(stand.render_position(0.5), Vec3::new(200.5, 64.0, 0.5));
    assert_eq!(stand.render_yaw(0.5), 90.0);
}
