//! Default passenger attachment dimensions for otherwise unsteerable vehicles.

/// Armor stands are sized(0.5F, 1.975F), half that when small, nothing as a
/// marker. Widen the float height, as for the default passenger point.
pub fn armor_stand_dimensions(marker: bool, small: bool) -> (f64, f32) {
    if marker {
        (0.0, 0.0)
    } else if small {
        (f64::from(0.9875_f32), 0.25)
    } else {
        (f64::from(1.975_f32), 0.5)
    }
}
