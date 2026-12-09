//! `ArrowColumns` says "no arrow there" only for an area no arrow's box meets: for every box of a crowd of
//! arrows (0.5 wide and high at its position) and every area, an arrow that meets the area leaves it reached.
use super::*;

/// A small deterministic stream of numbers in `0.0..1.0`.
fn stream(mut seed: u64) -> impl FnMut() -> f64 {
    move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn arrow_box(p: Vec3) -> Aabb {
    Aabb::new(
        Vec3::new(p.x - 0.25, p.y, p.z - 0.25),
        Vec3::new(p.x + 0.25, p.y + 0.5, p.z + 0.25),
    )
}

#[test]
fn an_area_an_arrow_meets_is_always_reached() {
    let mut next = stream(7);
    for round in 0..20 {
        // Arrows spread over about 40 blocks, some on a column line.
        let arrows: Vec<Vec3> = (0..(round * 5))
            .map(|i| {
                let snap = if i % 4 == 0 { 0.25 } else { 0.0 };
                Vec3::new(
                    (next() * 40.0 - 20.0).round() + snap,
                    next() * 10.0,
                    (next() * 40.0 - 20.0).round() - snap,
                )
            })
            .collect();
        let mut columns = ArrowColumns::default();
        columns.fill(arrows.iter().copied());
        for _ in 0..400 {
            let (x, y, z) = (next() * 44.0 - 22.0, next() * 10.0, next() * 44.0 - 22.0);
            let (w, h) = (next() * 3.0, next() * 3.0);
            let area = Aabb::new(Vec3::new(x, y, z), Vec3::new(x + w, y + h, z + w));
            let met = arrows.iter().any(|p| arrow_box(*p).intersects(area));
            if met {
                assert!(columns.reaches(area), "round {round}: {area:?}");
            }
        }
    }
}

#[test]
fn no_arrow_reaches_nothing_and_a_box_that_is_no_number_asks_the_walk() {
    let mut columns = ArrowColumns::default();
    columns.fill(std::iter::empty());
    let area = Aabb::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 1.0));
    assert!(!columns.reaches(area));
    columns.fill([Vec3::new(500.5, 1.0, 500.5)].into_iter());
    assert!(!columns.reaches(area), "an arrow far away");
    assert!(columns.reaches(Aabb::new(
        Vec3::new(500.0, 0.0, 500.0),
        Vec3::new(501.0, 1.0, 501.0)
    )));
    let wide = Aabb::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(200.0, 1.0, 1.0));
    assert!(
        columns.reaches(wide),
        "a box over more columns than the index: the walk answers"
    );
    let nan = Aabb::new(Vec3::new(f64::NAN, 0.0, 0.0), Vec3::new(f64::NAN, 1.0, 1.0));
    assert!(
        columns.reaches(nan),
        "a box that is no number: the walk answers"
    );
}
