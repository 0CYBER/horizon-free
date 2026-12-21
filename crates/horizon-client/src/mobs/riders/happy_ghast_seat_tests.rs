use super::happy_ghast_attachment;

#[test]
fn passengers_take_separate_seats() {
    assert_eq!(happy_ghast_attachment(0), [0.0, 4.0, 1.7]);
    let seats: Vec<_> = (0..4).map(happy_ghast_attachment).collect();
    for (i, a) in seats.iter().enumerate() {
        assert!(seats[i + 1..].iter().all(|b| a != b));
    }
    assert_eq!(happy_ghast_attachment(9), seats[3]);
}

#[test]
fn content_mod_mob_uses_configured_passenger_attachments() {
    let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "ruby:bird".into();
    kind.species = super::Species::Zombie;
    kind.passenger_attachments = vec![[0.0, 0.7, -0.1], [0.0, 0.9, 0.2]];
    let kind = std::sync::Arc::new(kind);

    let vehicle = super::Mob::new(1, kind.clone(), horizon_core::geometry::Vec3::ZERO, 0.0);
    let first = super::passenger_attachment(&vehicle);
    assert!(close(first[0], 0.0));
    assert!(close(first[1], 0.7));
    assert!(close(first[2], -0.1));

    let second = super::passenger_attachment_at(&vehicle, 1);
    assert!(close(second[0], 0.0));
    assert!(close(second[1], 0.9));
    assert!(close(second[2], 0.2));

    // Clamps to last seat
    let clamped = super::passenger_attachment_at(&vehicle, 5);
    assert_eq!(clamped, second);

    // Scale scales the attachments
    let mut scaled = super::Mob::new(2, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
    scaled.extra.model_scale = 2.0;
    let scaled_first = super::passenger_attachment(&scaled);
    assert!(close(scaled_first[1], 1.4));
    assert!(close(scaled_first[2], -0.2));
}
