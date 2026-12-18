//! Bounded log writer and wall-clock flag/restriction fuzz tests.

use super::*;
use crate::lan::fuzz_rng::{Rng, seeds, steps};
use horizon_anticheat::CheckMode;

#[test]
fn bounded_log_channel_never_blocks_or_panics_under_burst() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("burst.log");
    let mut ac = Anticheat::new(Config {
        log: path.to_string_lossy().into_owned(),
        ..Config::default()
    });
    for i in 0..20_000 {
        ac.write_log(&format!("burst {i}"));
    }
    let dropped = ac.dropped_logs();
    drop(ac);
    let written = std::fs::read_to_string(&path).unwrap();
    let lines = written.lines().count() as u64;
    assert_eq!(lines + dropped, 20_000);
}

#[test]
fn wall_clock_flags_and_temporary_restrictions_expire_deterministically() {
    for seed in seeds(4) {
        let mut rng = Rng::new(seed);
        let mut cfg = Config::default();
        cfg.combat.mode = CheckMode::FlagAndTemporaryRestriction;
        cfg.combat.restrict = 2.0;
        cfg.combat.alert = 4.0;
        cfg.combat.min_samples = 2;
        cfg.combat.restrict_duration_ms = 500;
        let mut p = horizon_anticheat::Player::default();
        let mut now_ms = 0.0;
        for _ in 0..steps(500) {
            now_ms += rng.below(400) as f64;
            let w = if rng.chance(0.5) { 1.5 } else { 0.5 };
            let v = p.flag_at(&cfg, Check::Combat, w, now_ms);
            assert!(v.vl.is_finite() && v.vl >= 0.0);
            assert!((0.0..=1.0).contains(&v.confidence));
            if v.restrict {
                assert!(p.is_restricted(&cfg, Check::Combat, now_ms));
                assert!(!p.is_restricted(&cfg, Check::Combat, now_ms + 5000.0));
            }
        }
    }
}
