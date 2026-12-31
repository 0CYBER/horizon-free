use super::drop_motion;
use horizon_core::random::{LegacyRandom, RandomSource};

/// Vanilla 26.4's own `Mth` and `LegacyRandomSource(7)` running
/// `createItemStackToDrop`'s arithmetic: three throws along the view,
/// then two scattered drops, bit for bit, then the random's next int.
#[test]
fn drops_match_vanillas_motion_bit_for_bit() {
    let mut r = LegacyRandom::new(7);
    let bits = |v: [f64; 3]| v.map(|c| c.to_bits() as i64);
    let thrown = [
        (
            0.0,
            0.0,
            [
                -4658604453255681268,
                4595435376155295744,
                4598847571894135436,
            ],
        ),
        (
            37.5,
            -21.25,
            [
                -4627866413966119769,
                4597245257657090048,
                // Vanilla's `Math.sin` is HotSpot's intrinsic, which rounds this
                // one a bit lower on AArch64 than on x86-64 (`jmath`).
                if cfg!(target_arch = "aarch64") {
                    4597448182003169682
                } else {
                    4597448182003169683
                },
            ],
        ),
        (
            -123.4,
            60.0,
            [
                4593474584277402299,
                -4626281767924400128,
                -4631966169946465542,
            ],
        ),
    ];
    for (yaw, pitch, want) in thrown {
        assert_eq!(
            bits(drop_motion(&mut r, yaw, pitch, false)),
            want,
            "{yaw} {pitch}"
        );
    }
    let scattered = [
        [
            -4634512480041697280,
            4596373779801702400,
            -4661085178024689664,
        ],
        [
            4600899750303105024,
            4596373779801702400,
            -4629160881534533632,
        ],
    ];
    for want in scattered {
        assert_eq!(bits(drop_motion(&mut r, 0.0, 0.0, true)), want);
    }
    assert_eq!(r.next_int(), 357425922);
}

/// A scattered drop takes two floats and rises at 0.2; one along the view
/// (south, level) takes four and goes about 0.3 along +z.
#[test]
fn drops_scatter_or_follow_the_view_in_vanillas_draws() {
    let (mut r, mut after) = (LegacyRandom::new(7), LegacyRandom::new(7));
    let v = drop_motion(&mut r, 90.0, 30.0, true);
    let pow = f64::from(after.next_float() * 0.5);
    after.next_float();
    assert_eq!(v[1], f64::from(0.2f32));
    assert!((v[0].hypot(v[2]) - pow).abs() < 1.0e-3);
    let v = drop_motion(&mut r, 0.0, 0.0, false);
    (0..4).for_each(|_| _ = after.next_float());
    assert!(v[0].abs() <= 0.02 && (v[2] - 0.3).abs() <= 0.02, "{v:?}");
    assert!((v[1] - 0.1).abs() <= 0.1, "{v:?}");
    assert_eq!(r.next_int(), after.next_int());
}
