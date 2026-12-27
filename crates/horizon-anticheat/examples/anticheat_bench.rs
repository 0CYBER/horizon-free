//! A synthetic microbenchmark of `horizon-anticheat`'s bookkeeping, and its detectors' answers to
//! made-up input.
//!
//! The timings cover this crate's calls alone, with the anticheat off and on: no server tick, no
//! network, no movement replay, and nothing about an earlier version of the code. The rates in the
//! second half hold for the generators below, not for real players or real cheats.
//!
//! Run with:
//! `cargo run --profile fast -p horizon-anticheat --example anticheat_bench`

use horizon_anticheat::cases::{CaseStore, CheckEvidence, FlagReport};
use horizon_anticheat::combat::{self, ReachInput, TargetHistory, TargetPosSample};
use horizon_anticheat::export::{ExportConfig, ExportEvent, Exporter};
use horizon_anticheat::{
    Check, CheckMode, Config, FlagContext, GraceReason, Player, RuledOutFactors, Severity,
};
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
    fn range(&mut self, low: f64, high: f64) -> f64 {
        low + self.unit() * (high - low)
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn one_sided_95_upper_bound(fp: usize, n: usize) -> f64 {
    if n == 0 || fp >= n {
        return 1.0;
    }
    if fp == 0 {
        return 1.0 - 0.05_f64.powf(1.0 / n as f64);
    }
    // Exact one-sided 95% Clopper-Pearson upper bound: find p such that P(X <= fp | n, p) = 0.05.
    let binom_cdf = |p: f64| -> f64 {
        let mut sum = 0.0;
        let mut log_coeff = 0.0;
        let ln_p = p.ln();
        let ln_q = (1.0 - p).ln();
        for k in 0..=fp {
            if k > 0 {
                log_coeff += ((n - k + 1) as f64 / k as f64).ln();
            }
            sum += (log_coeff + k as f64 * ln_p + (n - k) as f64 * ln_q).exp();
        }
        sum
    };
    let mut lo = fp as f64 / n as f64;
    let mut hi = 1.0;
    for _ in 0..64 {
        let mid = 0.5 * (lo + hi);
        if binom_cdf(mid) > 0.05 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

fn bench_scenario(players: usize, active: bool, enabled: bool) {
    let ticks = 500usize;
    let mut cfg = Config::default();
    if !enabled {
        cfg.enabled = false;
    } else {
        cfg.reach.mode = CheckMode::LogOnly;
        cfg.rotation.mode = CheckMode::LogOnly;
        cfg.autoclicker.mode = CheckMode::LogOnly;
    }

    let mut ac_players = vec![Player::default(); players];
    let mut tick_us = Vec::with_capacity(ticks);
    let mut events_processed = 0u64;

    for t in 0..ticks {
        let t0 = Instant::now();
        if enabled {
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
                    let _ = black_box(p.rotation.record(
                        3.5,
                        0.8,
                        t as f64 * 50.0,
                        true,
                        &cfg.rotation,
                    ));
                    p.autoclicker.click();
                    events_processed += 4;
                }
                if active {
                    let _ = black_box(p.autoclicker.tick_end(&cfg.autoclicker));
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
    let label = if enabled { "AC on " } else { "AC off" };
    let kind = if active { "active" } else { "idle  " };
    println!(
        "{players:>3} players ({kind}) | {label} | avg {avg:7.2} us | P95 {p95:7.2} us | P99 {p99:7.2} us | max {max:7.2} us | per_event {per_event:6.4} us"
    );
}

fn bench_moderator_slow_path() {
    struct BenchHook;
    impl horizon_anticheat::AnticheatHook for BenchHook {
        fn on_event(&self, env: &horizon_anticheat::ExportEnvelope) {
            black_box(env);
        }
    }
    let mut store = CaseStore::default();
    let mut exporter = Exporter::new(ExportConfig::default());
    exporter.add_hook(std::sync::Arc::new(BenchHook));
    let p = Player::default();
    let n = 500usize;
    let mut times = Vec::with_capacity(n);
    for i in 0..n {
        let t0 = Instant::now();
        let samples = p.history.snapshot();
        let (cid, _) = store.record_flag(FlagReport {
            player_id: (i % 16) as u128 + 1,
            player_name: "Player",
            check: Check::Reach,
            now_ms: 1000.0 + i as f64 * 100.0,
            vl: 4.5,
            confidence: 0.75,
            severity: Severity::High,
            alert: true,
            ping_ms: 45,
            jitter_ms: 5,
            server_tick_ms: 12.0,
            why: "attacked at 4.10b (allowed 3.47b)",
            ruled_out: RuledOutFactors(RuledOutFactors::NO_KNOCKBACK | RuledOutFactors::TPS_NORMAL),
            data_reliability: "all required signals available",
            flag_pos: [0.0, 64.0, 0.0],
            dimension: "minecraft:overworld",
            evidence: CheckEvidence::Reach {
                observed_blocks: 4.1,
                allowed_blocks: 3.47,
                eye_height: 1.62,
                target_half_width: 0.3,
            },
            samples,
        });
        let ctx = FlagContext {
            player_id: (i % 16) as u128 + 1,
            check: Check::Reach,
            timestamp_ms: 1000.0 + i as f64 * 100.0,
            vl: 4.5,
            confidence: 0.75,
            severity: Severity::High,
            ping_ms: 45,
            jitter_ms: 5,
            server_tick_ms: 12.0,
            observed: 4.1,
            expected: 3.47,
            temp_restriction_applied: false,
        };
        let _ = black_box(exporter.emit(ExportEvent::from_flag(&ctx, "Player", cid, "reach")));
        times.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
    }
    times.sort_by(|a, b| a.total_cmp(b));
    let avg = times.iter().sum::<f64>() / times.len() as f64;
    let p95 = percentile(&times, 0.95);
    let p99 = percentile(&times, 0.99);
    println!(
        "\nModerator slow-path (CaseStore + HistoryRing + ExportEvent hook, file I/O excluded, n={n}): avg {avg:.2} us | P95 {p95:.2} us | P99 {p99:.2} us"
    );
}

/// Hand-written cases with one right answer each. They repeat exactly, so they are counted once and
/// give no rate.
fn fixtures() {
    let cfg = Config::default();
    let mut wrong = 0usize;
    let mut check = |name: &str, flagged: bool, expected: bool| {
        let ok = flagged == expected;
        wrong += usize::from(!ok);
        println!(
            "{} {name}: {}",
            if ok { "ok   " } else { "WRONG" },
            if flagged { "flagged" } else { "not flagged" }
        );
    };

    let mut p = Player::default();
    let steady = (0..200).any(|_| {
        p.timer.elapse(50.0, &cfg.timer);
        p.timer.tick_end(20.0, &cfg.timer).is_some()
    });
    check("timer, 200 even ticks", steady, false);

    let mut p = Player::default();
    let fair = (0..100).any(|_| {
        let attack = p.attacks.attack(1).is_some();
        p.attacks.swing();
        attack || p.attacks.tick_end_with_grace(1).is_some()
    });
    check("combat, every attack swings", fair, false);

    let mut p = Player::default();
    let no_swing = (0..20).any(|_| {
        let _ = p.attacks.attack(1);
        p.attacks.tick_end_with_grace(1).is_some()
    });
    check("combat, no attack swings", no_swing, true);

    let mut p = Player::default();
    let _ = p.attacks.attack(1);
    check(
        "combat, two targets in a tick",
        p.attacks.attack(2).is_some(),
        true,
    );

    let mut p = Player::default();
    let sprinting = p.inventory_tracker.on_click(20, true, &cfg.inventory);
    check(
        "inventory, a sprint that goes on between clicks",
        sprinting.is_some(),
        true,
    );

    for reason in [
        GraceReason::Join,
        GraceReason::Respawn,
        GraceReason::Teleport,
        GraceReason::DimensionChange,
        GraceReason::GameModeChange,
        GraceReason::ChunkLoad,
        GraceReason::ServerLag,
        GraceReason::Knockback,
        GraceReason::VehicleTransition,
    ] {
        let mut p = Player::default();
        p.grace.grant(reason, 1000.0, &cfg.grace);
        let logged = p.flag_at(&cfg, Check::Prediction, 5.0, 1200.0).log;
        check(&format!("grace after {reason:?}"), logged, false);
    }
    println!("fixtures with a wrong answer: {wrong}");
}

/// Ten seconds of a client whose game runs at `speed`, its packets held up by a varying network.
fn timer_trace(rng: &mut Rng, speed: f64, cfg: &Config) -> bool {
    let mut p = Player::default();
    let latency = rng.range(5.0, 150.0);
    let wobble = rng.range(0.0, 60.0);
    // One stall in most traces, its packets then come at once.
    let (stall_at, stall_ms) = (rng.range(0.0, 9000.0), rng.range(0.0, 900.0));
    let mut arrivals = Vec::new();
    let mut last = 0.0_f64;
    let mut sent = 0.0;
    while sent < 10_000.0 {
        let mut at = sent + latency + rng.range(0.0, wobble);
        if sent >= stall_at && sent < stall_at + stall_ms {
            at = at.max(stall_at + stall_ms + latency);
        }
        last = last.max(at);
        arrivals.push(last);
        sent += 50.0 / speed;
    }
    let mut arrivals = arrivals.into_iter().peekable();
    (1..=205).any(|tick| {
        p.timer.elapse(50.0, &cfg.timer);
        let now = f64::from(tick) * 50.0;
        let mut flagged = false;
        while arrivals.next_if(|&at| at <= now).is_some() {
            let foul = p
                .timer
                .tick_end_with_context(20.0, wobble / 2.0, 50.0, &cfg.timer);
            flagged |= foul.is_some();
        }
        flagged
    })
}

/// One hit from `distance` blocks off the target's box, as the attacker saw it a ping ago.
fn reach_trace(rng: &mut Rng, distance: f64, cfg: &Config) -> bool {
    let ping_ms = rng.range(0.0, 300.0) as u16;
    let now = 100u64;
    // A target walking or sprinting any way.
    let (speed, way) = (rng.range(0.0, 0.28), rng.range(0.0, std::f64::consts::TAU));
    let step = [speed * way.cos(), speed * way.sin()];
    let pose = |back: u64| {
        let ticks = 20.0 - back as f64;
        TargetPosSample {
            tick: now - back,
            pos: [step[0] * ticks, 64.0, step[1] * ticks],
            half_width: 0.3,
            height: 1.8,
        }
    };
    let mut history = TargetHistory::default();
    for back in (0..20).rev() {
        history.push(pose(back));
    }
    let seen = 20.0 - f64::from(ping_ms) / 50.0;
    // Straight off the face of the box (with vanilla's 0.1 pick margin) the attacker saw.
    let side = rng.range(-0.3, 0.3);
    let eye = [
        step[0] * seen + 0.4 + distance,
        64.0 + rng.range(0.2, 1.7),
        step[1] * seen + side,
    ];
    history
        .check_reach_lag_comp(eye, pose(0), ping_ms, false, None, &cfg.reach)
        .is_some()
}

fn rotation_trace(rng: &mut Rng, snapping: bool, cfg: &Config) -> bool {
    let mut p = Player::default();
    let snap = rng.range(80.0, 175.0);
    let (turn, noise) = (rng.range(2.0, 25.0), rng.range(0.5, 6.0));
    let slow = rng.range(0.2, 0.9);
    (0..40).any(|k| {
        let yaw = if snapping {
            let side = if k % 2 == 0 { 1.0 } else { -1.0 };
            side * snap + rng.range(-4.0, 4.0)
        } else {
            // Following a target round: a slow sway with an unsteady hand.
            turn * (f64::from(k) * slow).sin() + rng.range(-noise, noise)
        };
        let pitch = rng.range(-2.0, 2.0);
        let now = f64::from(k) * 50.0;
        p.rotation
            .record(yaw as f32, pitch as f32, now, true, &cfg.rotation)
            .is_some()
    })
}

/// 15 s of clicks `mean` ms apart, the time between two of them spread by `spread` of it (one
/// standard deviation), heard as the client sends them: how many each of its ticks had.
fn click_trace(rng: &mut Rng, mean: f64, spread: f64, cfg: &Config) -> bool {
    let mut p = Player::default();
    let mut next = rng.range(0.0, mean);
    (1..=300).any(|tick| {
        while next < f64::from(tick) * 50.0 {
            p.autoclicker.click();
            // The sum of twelve even draws is close to a normal one, of deviation 1 round 6.
            let off = (0..12).map(|_| rng.range(0.0, 1.0)).sum::<f64>() - 6.0;
            next += (mean * (1.0 + spread * off)).max(1.0);
        }
        p.autoclicker.tick_end(&cfg.autoclicker).is_some()
    })
}

/// One dig stopped at `share` of the ticks its block needs. The server's STOP decision that leads
/// here is covered by the client's `an_early_stop_is_flagged_and_an_honest_dig_is_not`.
fn dig_trace(rng: &mut Rng, share: f64, cfg: &Config) -> bool {
    let mut p = Player::default();
    let ping_ms = rng.range(0.0, 200.0) as u16;
    // Blocks of 1 to 10 seconds: shorter digs are inside the ping margin.
    let needed = rng.range(20.0, 200.0);
    let per_tick = (1.0 / needed) as f32;
    let client = (needed * share).ceil() as u64;
    // The server hears START and STOP up to two ticks closer together or further apart.
    let server = (client + rng.next() % 5).saturating_sub(2);
    let pos = [0, 64, 0];
    p.world_tracker.on_dig_start(100, pos);
    p.world_tracker
        .on_dig_stop(
            100 + server,
            pos,
            per_tick,
            Some(client),
            ping_ms,
            &cfg.world_interaction,
        )
        .is_some()
}

fn container_trace(rng: &mut Rng, per_second: f64, cfg: &Config) -> bool {
    let mut p = Player::default();
    // In client ticks.
    let mut now = 20.0;
    (0..60).any(|_| {
        now += 20.0 / per_second * rng.range(0.7, 1.3);
        p.inventory_tracker
            .on_click(now as u64, false, &cfg.inventory)
            .is_some()
    })
}

/// Independent traces with their input drawn anew each time, so a rate and its bound mean something
/// for the generator they came from.
fn samples() {
    let cfg = Config::default();
    let mut rng = Rng(0xDEAD_BEEF_2026);
    let mut rate = |name: &str, honest: &str, cheat: &str, run: &dyn Fn(&mut Rng, bool) -> bool| {
        let wrong = (0..SAMPLES).filter(|_| run(&mut rng, false)).count();
        let missed = (0..SAMPLES).filter(|_| !run(&mut rng, true)).count();
        for (what, n, input) in [("flagged", wrong, honest), ("missed ", missed, cheat)] {
            let bound = one_sided_95_upper_bound(n, SAMPLES) * 100.0;
            println!("{name:<11} {what} {n:>4}/{SAMPLES} (95% bound {bound:5.2}%) {input}");
        }
    };
    rate(
        "timer",
        "honest speed, 0-60 ms wobble, a stall up to 0.9 s",
        "1.2x to 2x speed on the same network",
        &|rng, cheat| {
            let speed = if cheat { rng.range(1.2, 2.0) } else { 1.0 };
            timer_trace(rng, speed, &cfg)
        },
    );
    rate(
        "reach",
        "0.5-3 blocks, 0-300 ms ping, moving target",
        "4.5-6 blocks, the same",
        &|rng, cheat| {
            let distance = if cheat {
                rng.range(4.5, 6.0)
            } else {
                rng.range(0.5, 3.0)
            };
            reach_trace(rng, distance, &cfg)
        },
    );
    rate(
        "rotation",
        "swaying aim with noise",
        "80-175 degree snaps and back",
        &|rng, cheat| rotation_trace(rng, cheat, &cfg),
    );
    rate(
        "autoclicker",
        "50-200 ms apart, 8-20% spread",
        "55-120 ms apart, 0-1% spread",
        &|rng, cheat| {
            let (mean, spread) = if cheat {
                (rng.range(55.0, 120.0), rng.range(0.0, 0.01))
            } else {
                (rng.range(50.0, 200.0), rng.range(0.08, 0.2))
            };
            click_trace(rng, mean, spread, &cfg)
        },
    );
    rate(
        "fast_break",
        "stopped at 70-120% of the dig, 0-200 ms ping",
        "stopped at 0-20% of the dig, the same",
        &|rng, cheat| {
            let share = if cheat {
                rng.range(0.0, 0.2)
            } else {
                rng.range(0.7, 1.2)
            };
            dig_trace(rng, share, &cfg)
        },
    );
    rate(
        "inventory",
        "1-12 clicks a second",
        "30-60 clicks a second",
        &|rng, cheat| {
            let rate = if cheat {
                rng.range(30.0, 60.0)
            } else {
                rng.range(1.0, 12.0)
            };
            container_trace(rng, rate, &cfg)
        },
    );
}

const SAMPLES: usize = 2000;

fn main() {
    println!(
        "sizeof(Player) = {} bytes, sizeof(FlagContext) = {} bytes",
        std::mem::size_of::<Player>(),
        std::mem::size_of::<FlagContext>()
    );
    println!("\n=== Synthetic bookkeeping, 500 ticks each (not a server tick) ===");
    for players in [10usize, 50, 100, 200] {
        for active in [false, true] {
            for enabled in [false, true] {
                bench_scenario(players, active, enabled);
            }
        }
    }
    bench_moderator_slow_path();
    println!("\n=== Fixtures: one fixed input each ===");
    fixtures();
    println!(
        "\n=== Samples: {SAMPLES} random inputs a row; the rates hold for these generators only ==="
    );
    samples();
}
