//! Zero-dependency performance & accuracy benchmark for `horizon-anticheat`.
//!
//! Run with:
//! `cargo run --profile fast -p horizon-anticheat --example anticheat_bench`

use horizon_anticheat::combat::{self, ReachInput};
use horizon_anticheat::{Check, CheckMode, Config, Player};
use std::collections::BTreeMap;
use std::hint::black_box;
use std::time::Instant;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn bench_scenario(players: usize, active: bool, mode: &str) {
    let ticks = 500usize;
    let mut cfg = Config::default();
    if mode == "off" {
        cfg.enabled = false;
    } else {
        cfg.reach.mode = CheckMode::LogOnly;
    }

    let mut ac_players = vec![Player::default(); players];
    let mut legacy_strikes: BTreeMap<String, BTreeMap<String, u32>> = BTreeMap::new();
    let mut tick_us = Vec::with_capacity(ticks);
    let mut events_processed = 0u64;

    for t in 0..ticks {
        let t0 = Instant::now();
        if mode != "off" {
            for (idx, p) in ac_players.iter_mut().enumerate() {
                if cfg.runs(Check::Timer) {
                    p.timer.elapse(50.0, &cfg.timer);
                    let jitter = if active { (idx % 30) as f64 } else { 0.0 };
                    let _ = black_box(
                        p.timer
                            .tick_end_with_context(20.0, jitter, 50.0, &cfg.timer),
                    );
                    events_processed += 1;
                }
                if active && t % 2 == 0 {
                    // Legit combat swing + attack + reach fast-path
                    let _ = black_box(p.attacks.attack((idx + 1) as i32));
                    p.attacks.swing();
                    let _ = black_box(p.attacks.tick_end_with_grace(1));
                    let reach_in = ReachInput {
                        attacker_eye: [0.0, 1.62, 0.0],
                        target_pos: [2.0, 0.0, 0.0],
                        target_half_width: 0.3,
                        target_height: 1.8,
                        creative: false,
                        ping_ms: 40,
                    };
                    let _ = black_box(combat::check_reach(reach_in, &cfg.reach));
                    events_processed += 2;

                    if mode == "old" && t % 50 == 0 && idx % 10 == 0 {
                        // Simulate legacy per-flag String/BTreeMap overhead
                        let uuid = format!("00000000-0000-0000-0000-{idx:012x}");
                        let _line = format!("player_{idx} failed timer (VL 1.0): 50 ms ahead");
                        let c = legacy_strikes
                            .entry(uuid)
                            .or_default()
                            .entry("timer".to_owned())
                            .or_default();
                        *c += 1;
                    }
                }
            }
        } else {
            black_box(&ac_players);
        }
        tick_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
    }

    tick_us.sort_by(|a, b| a.total_cmp(b));
    let avg = tick_us.iter().sum::<f64>() / tick_us.len() as f64;
    let p95 = percentile(&tick_us, 0.95);
    let p99 = percentile(&tick_us, 0.99);
    let max = *tick_us.last().unwrap_or(&0.0);
    let per_event = if events_processed > 0 {
        tick_us.iter().sum::<f64>() / events_processed as f64
    } else {
        0.0
    };
    let label = match mode {
        "off" => "AC Off ",
        "old" => "Old AC ",
        _ => "New AC ",
    };
    let kind = if active { "active" } else { "idle  " };
    println!(
        "{players:>3} players ({kind}) | {label} | avg {avg:7.2} us | P95 {p95:7.2} us | P99 {p99:7.2} us | max {max:7.2} us | per_event {per_event:6.4} us"
    );
}

fn accuracy_suite() {
    let mut cfg = Config::default();
    cfg.timer.mode = CheckMode::FlagOnly;
    cfg.timer.alert = 2.0;
    cfg.timer.min_samples = 2;
    cfg.combat.alert = 2.0;
    cfg.combat.min_samples = 2;
    cfg.reach.alert = 2.0;
    cfg.reach.min_samples = 2;

    let mut rng = Rng(0xDEAD_BEEF_2026);
    let traces = 100usize;

    // 1. Timer: legit low-ping, legit high-ping/jitter (150-300ms + 40-80ms jitter), cheat (1.15x)
    let (mut t_tp, mut t_fp, mut t_jfp) = (0usize, 0usize, 0usize);
    for _ in 0..traces {
        // Legit low ping
        let mut p = Player::default();
        let mut flagged = false;
        for t in 0..200u64 {
            p.timer.elapse(50.0, &cfg.timer);
            if p.timer
                .tick_end_with_context(20.0, 5.0, 50.0, &cfg.timer)
                .is_some()
                && p.timer.take_flag_window()
                && p.flag_at(&cfg, Check::Timer, 2.0, t as f64 * 50.0).alert
            {
                flagged = true;
            }
        }
        t_fp += usize::from(flagged);

        // Legit high ping/jitter + burst
        let mut p = Player::default();
        let mut flagged = false;
        for t in 0..200u64 {
            p.timer.elapse(50.0, &cfg.timer);
            let jitter = 40.0 + rng.unit() * 40.0;
            if t % 6 == 0 {
                for _ in 0..2 {
                    if p.timer
                        .tick_end_with_context(20.0, jitter, 50.0, &cfg.timer)
                        .is_some()
                        && p.timer.take_flag_window()
                        && p.flag_at(&cfg, Check::Timer, 2.0, t as f64 * 50.0).alert
                    {
                        flagged = true;
                    }
                }
            } else if t % 6 != 5
                && p.timer
                    .tick_end_with_context(20.0, jitter, 50.0, &cfg.timer)
                    .is_some()
                && p.timer.take_flag_window()
                && p.flag_at(&cfg, Check::Timer, 2.0, t as f64 * 50.0).alert
            {
                flagged = true;
            }
        }
        t_jfp += usize::from(flagged);

        // Cheat 1.15x timer
        let mut p = Player::default();
        let mut caught = false;
        let mut owed = 0.0;
        for t in 0..400u64 {
            p.timer.elapse(50.0, &cfg.timer);
            owed += 1.15;
            while owed >= 1.0 {
                owed -= 1.0;
                if p.timer
                    .tick_end_with_context(20.0, 10.0, 50.0, &cfg.timer)
                    .is_some()
                    && p.timer.take_flag_window()
                    && p.flag_at(&cfg, Check::Timer, 2.0, t as f64 * 50.0).vl >= 2.0
                {
                    caught = true;
                }
            }
        }
        t_tp += usize::from(caught);
    }

    // 2. Combat (NoSwing / MultiTarget)
    let (mut c_tp, mut c_fp, mut c_jfp) = (0usize, 0usize, 0usize);
    for _ in 0..traces {
        // Legit normal
        let mut p = Player::default();
        let mut flagged = false;
        for t in 0..100u64 {
            if p.attacks.attack(1).is_some() {
                flagged = true;
            }
            p.attacks.swing();
            if p.attacks.tick_end_with_grace(1).is_some() && t > 0 {
                flagged = true;
            }
        }
        c_fp += usize::from(flagged);

        // Legit coalesced swing (1-tick jitter boundary)
        let mut p = Player::default();
        let mut flagged = false;
        for t in 0..100u64 {
            if t % 10 == 0 {
                if p.attacks.attack(1).is_some() {
                    flagged = true;
                }
                if p.attacks.tick_end_with_grace(1).is_some() {
                    flagged = true;
                }
                p.attacks.swing();
                if p.attacks.tick_end_with_grace(1).is_some() {
                    flagged = true;
                }
            }
        }
        c_jfp += usize::from(flagged);

        // Cheat no-swing kill aura
        let mut p = Player::default();
        let mut caught = false;
        for t in 0..20u64 {
            let _ = p.attacks.attack(1);
            if p.attacks.tick_end_with_grace(1).is_some()
                && p.flag_at(&cfg, Check::Combat, 1.0, t as f64 * 50.0)
                    .restrict
            {
                caught = true;
            }
        }
        c_tp += usize::from(caught);
    }

    // 3. Reach
    let (mut r_tp, mut r_fp, mut r_jfp) = (0usize, 0usize, 0usize);
    for _ in 0..traces {
        let legit = ReachInput {
            attacker_eye: [0.0, 1.62, 0.0],
            target_pos: [2.8, 0.0, 0.0],
            target_half_width: 0.3,
            target_height: 1.8,
            creative: false,
            ping_ms: 40,
        };
        r_fp += usize::from(combat::check_reach(legit, &cfg.reach).is_some());

        let laggy = ReachInput {
            attacker_eye: [0.0, 1.62, 0.0],
            target_pos: [3.9, 0.0, 0.0],
            target_half_width: 0.3,
            target_height: 1.8,
            creative: false,
            ping_ms: 250,
        };
        r_jfp += usize::from(combat::check_reach(laggy, &cfg.reach).is_some());

        let cheat = ReachInput {
            attacker_eye: [0.0, 1.62, 0.0],
            target_pos: [5.4, 0.0, 0.0],
            target_half_width: 0.3,
            target_height: 1.8,
            creative: false,
            ping_ms: 80,
        };
        r_tp += usize::from(combat::check_reach(cheat, &cfg.reach).is_some());
    }

    println!("\n=== Accuracy Suite ({traces} traces each) ===");
    println!(
        "timer  | TPR: {t_tp}/{traces} | FPR: {t_fp}/{traces} | High-Ping/Jitter FP: {t_jfp}/{traces}"
    );
    println!(
        "combat | TPR: {c_tp}/{traces} | FPR: {c_fp}/{traces} | High-Ping/Jitter FP: {c_jfp}/{traces}"
    );
    println!(
        "reach  | TPR: {r_tp}/{traces} | FPR: {r_fp}/{traces} | High-Ping/Jitter FP: {r_jfp}/{traces}"
    );
}

fn main() {
    println!(
        "sizeof(Player) = {} bytes, sizeof(FlagContext) = {} bytes",
        std::mem::size_of::<Player>(),
        std::mem::size_of::<horizon_anticheat::FlagContext>()
    );
    println!("\n=== Performance Suite (500 ticks per scenario) ===");
    for players in [10usize, 50, 100, 200] {
        for active in [false, true] {
            for mode in ["off", "old", "new"] {
                bench_scenario(players, active, mode);
            }
        }
    }
    accuracy_suite();
}
