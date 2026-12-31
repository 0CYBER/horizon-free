use super::blatant_moved_too_quickly;

#[test]
fn flags_mace_vclip_and_extreme_teleport_but_ignores_ordinary_fast_bursts() {
    // Exact mace vclip packet observed live (0.0, 22.0, 0.0) and fly step (0.0, 11.88, 0.0)
    let vclip = blatant_moved_too_quickly([0.0, 22.0, 0.0], 484.0, 1, false);
    assert!(
        vclip
            .as_deref()
            .is_some_and(|s| s.contains("vertical jump"))
    );
    let fly_step = blatant_moved_too_quickly([0.0, 11.88, 0.0], 141.1, 1, false);
    assert!(
        fly_step
            .as_deref()
            .is_some_and(|s| s.contains("vertical jump"))
    );
    // Extreme coordinate spoof (12178, -64, 10720)
    let tp = blatant_moved_too_quickly([12178.5, -64.0, 10720.7], 2.6e8, 1, false);
    assert!(
        tp.as_deref()
            .is_some_and(|s| s.contains("teleport distance"))
    );
    // Ordinary ~10-15 block horizontal/downward lag bursts stay vanilla-only
    assert!(blatant_moved_too_quickly([9.86, -1.81, -0.30], 100.6, 1, false).is_none());
    assert!(blatant_moved_too_quickly([2.0, -1.4, -14.8], 225.0, 1, false).is_none());
    // Fall-flying (elytra) is exempt
    assert!(blatant_moved_too_quickly([0.0, 22.0, 0.0], 484.0, 1, true).is_none());
}

/// Any move the vanilla check refused, with any numbers: a gliding player's is never blatant;
/// a rise of 8 blocks or more always is, whatever else the move did; under that, only more
/// than 20 blocks a packet over what was expected; and no number breaks it (not a number,
/// infinity, a count of no packets or fewer).
#[test]
fn any_refused_move_is_judged_by_its_rise_then_its_distance() {
    use crate::lan::fuzz_rng::{Rng, seeds, steps};
    let odd = [
        0.0,
        7.999_999,
        8.0,
        25.0,
        400.0,
        400.000_001,
        1.0e12,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ];
    for seed in seeds(8) {
        let mut rng = Rng::new(seed);
        let (mut rises, mut far) = (0, 0);
        for step in 0..steps(5000) {
            let number = |rng: &mut Rng, span: f64| {
                if rng.chance(0.15) {
                    rng.pick(&odd)
                } else {
                    rng.range(-span, span)
                }
            };
            let d = [
                number(&mut rng, 40.0),
                number(&mut rng, 30.0),
                number(&mut rng, 40.0),
            ];
            let excess = number(&mut rng, 3000.0);
            let packets = rng.below(9) as i32 - 2;
            let at = format!("seed {seed}, step {step}: {d:?}, {excess}, {packets}");
            assert!(
                blatant_moved_too_quickly(d, excess, packets, true).is_none(),
                "{at}"
            );
            let said = blatant_moved_too_quickly(d, excess, packets, false);
            if d[1] >= 8.0 {
                rises += 1;
                assert!(said.is_some_and(|s| s.starts_with("vertical jump")), "{at}");
            } else if excess > 400.0 * f64::from(packets.max(1)) {
                far += 1;
                assert!(
                    said.is_some_and(|s| s.starts_with("teleport distance")),
                    "{at}"
                );
            } else {
                assert_eq!(said, None, "{at}");
            }
        }
        assert!(
            rises > 0 && far > 0,
            "seed {seed}: {rises} rises, {far} far moves"
        );
        // A step up of 8 to 25 blocks, as the cheats take it: in any burst of packets.
        for _ in 0..200 {
            let d = [
                rng.range(-3.0, 3.0),
                rng.range(8.0, 25.0),
                rng.range(-3.0, 3.0),
            ];
            let packets = 1 + rng.below(5) as i32;
            let said = blatant_moved_too_quickly(d, rng.range(0.0, 700.0), packets, false);
            assert!(
                said.is_some_and(|s| s.starts_with("vertical jump")),
                "{d:?}"
            );
        }
    }
}
