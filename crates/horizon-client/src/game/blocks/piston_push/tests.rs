use super::*;
use horizon_client::collisions::EmptyCollisions;

/// A border 10 wide around the origin: its wall's inner face is at x = 5.
fn border() -> BorderGeometry {
    BorderGeometry::new([0.0, 0.0], 10.0, 29_999_984).expect("a border")
}

/// `Entity.collectCollidersIgnoringWorldBorder`: the border's walls stop a
/// pushed body that is inside close to the border.
#[test]
fn a_pushed_body_stops_at_the_world_border() {
    // A body 0.6 wide, 0.4 blocks short of the wall, pushed east into it.
    let before = Aabb::new(Vec3::new(4.0, 0.0, 0.0), Vec3::new(4.6, 1.8, 0.6));
    let border = border();
    let moved = pushed_movement(
        &mut MoveGate::new(),
        EmptyCollisions,
        &border,
        [4.3, 0.3],
        before,
        Vec3::new(0.51, 0.0, 0.0),
        0.0,
        false,
        None,
        &[],
    )
    .expect("the push resolves");
    // The wall stops the body 0.4 blocks short of the whole push.
    assert!(
        (moved.x - 0.4).abs() < 1.0e-9,
        "the body was not stopped by the border: {moved:?}"
    );
}

/// Away from the border, the same push moves the whole way.
#[test]
fn a_pushed_body_moves_whole_away_from_the_border() {
    let before = Aabb::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.6, 1.8, 0.6));
    let border = border();
    let moved = pushed_movement(
        &mut MoveGate::new(),
        EmptyCollisions,
        &border,
        [0.3, 0.3],
        before,
        Vec3::new(0.51, 0.0, 0.0),
        0.0,
        false,
        None,
        &[],
    )
    .expect("the push resolves");
    assert!(
        (moved.x - 0.51).abs() < 1.0e-9,
        "the body did not move the whole push: {moved:?}"
    );
}
