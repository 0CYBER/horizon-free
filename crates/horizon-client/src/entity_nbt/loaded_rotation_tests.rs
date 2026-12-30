use super::*;

fn tag(yaw: f32, pitch: f32) -> Tag {
    Tag::compound([(
        "Rotation",
        Tag::List(vec![Tag::Float(yaw.to_bits()), Tag::Float(pitch.to_bits())]),
    )])
}

/// vanilla 26.3's values (the parity rows): yaw `% 360`, pitch `% 360` clamped to +-90.
#[test]
fn oversized_entity_vectors_keep_the_first_components() {
    let vector = |values: &[f64]| {
        Tag::List(
            values
                .iter()
                .map(|value| Tag::Double(value.to_bits()))
                .collect(),
        )
    };
    let tag = Tag::compound([
        ("Pos", vector(&[1.0, 2.0, 3.0, 4.0])),
        ("Motion", vector(&[5.0, 6.0, 7.0, 8.0])),
        ("Rotation", vector(&[90.0, 45.0, 180.0])),
    ]);
    assert_eq!(position(&tag), Some(Vec3::new(1.0, 2.0, 3.0)));
    assert_eq!(motion(&tag), Vec3::new(5.0, 6.0, 7.0));
    assert_eq!(rotation(&tag), [90.0, 45.0]);
}

#[test]
fn a_saved_rotation_loads_like_vanilla() {
    assert_eq!(loaded_rotation(&tag(400.0, 100.0)), [40.0, 90.0]);
    assert_eq!(loaded_rotation(&tag(270.0, 370.0)), [270.0, 10.0]);
    assert_eq!(loaded_rotation(&tag(-190.0, -100.0)), [-190.0, -90.0]);
    assert_eq!(loaded_rotation(&tag(180.0, 45.0)), [180.0, 45.0]);
    assert_eq!(loaded_rotation(&tag(73.0, -24.0)), [73.0, -24.0]);
    // a non-finite component is discarded: it loads as 0 and a save writes 0
    assert_eq!(loaded_rotation(&tag(f32::NAN, 20.0)), [0.0, 20.0]);
    assert_eq!(loaded_rotation(&tag(30.0, f32::INFINITY)), [30.0, 0.0]);
    // a save writes the raw value (a painting's yaw 270 from its facing) and reads it back as it is
    assert_eq!(rotation(&tag(270.0, 10.0)), [270.0, 10.0]);
    assert_eq!(
        loaded_rotation(&Tag::compound(Vec::<(&str, Tag)>::new())),
        [0.0, 0.0]
    );
}
