use super::PendingPushes;
use horizon_core::geometry::Vec3;

/// Each mob's pushes, in the order they apply.
fn per_mob(p: &PendingPushes) -> std::collections::BTreeMap<u32, Vec<[f64; 3]>> {
    let mut out = std::collections::BTreeMap::<u32, Vec<[f64; 3]>>::new();
    for (&id, &(first, _)) in &p.ends {
        out.insert(id, p.chain(first).map(|v| [v.x, v.y, v.z]).collect());
    }
    out
}

/// Two lists of pushes, the second appended to the first, apply as one list of them all in
/// that order.
#[test]
fn appended_pushes_apply_in_order() {
    let pushes: Vec<(u32, Vec3)> = (0..200u32)
        .map(|k| (k * 7 % 11, Vec3::new(f64::from(k), 0.0, -f64::from(k))))
        .collect();
    let mut all = PendingPushes::default();
    for &(id, v) in &pushes {
        all.push(id, v);
    }
    for split in [0, 30, 64, 70, 150, 200] {
        let (mut first, mut second) = (PendingPushes::default(), PendingPushes::default());
        for &(id, v) in &pushes[..split] {
            first.push(id, v);
        }
        for &(id, v) in &pushes[split..] {
            second.push(id, v);
        }
        first.append(second);
        assert_eq!(per_mob(&first), per_mob(&all), "split at {split}");
    }
}
