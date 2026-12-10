//! What the checks make of cheats that stay small or come in bursts, measured: for each lie, how
//! soon the prediction counts it, what the blatant check's level comes to under the live server's
//! thresholds, and how far the client got. The lies the blatant check must end are asserted: every
//! flight of them is kicked under both builds' thresholds. The rest is measured and printed
//! (`-- --nocapture`) when `ANTICHEAT_FUZZ_STEPS` asks for the long run, so a change to the rules
//! shows what it does to each.
//!
//! Seeded as the fuzz beside it: `ANTICHEAT_FUZZ_SEEDS` and `ANTICHEAT_FUZZ_STEPS` (a flight's
//! ticks) choose other and longer runs.

use super::fuzz::*;
use super::*;
use crate::lan::fuzz_rng::{Rng, extended, seeds, steps};

/// The live server's `[anticheat.blatant]` `kick` and `decay`: season 2's fifth build, and its
/// sixth.
const RC5: (f32, f32) = (35.0, 1.0);
const RC6: (f32, f32) = (28.0, 0.3);

/// What one lie came to over its flights.
#[derive(Default)]
struct Row {
    flights: usize,
    ticks: usize,
    /// Flights the prediction counted a tick of, and the ticks it counted.
    seen: usize,
    over: u32,
    gross: u32,
    /// The first tick counted, the tick the prediction's level would kick, the first setback and
    /// the kick, of each flight that had one.
    first_over: Vec<usize>,
    prediction_kick: Vec<usize>,
    first_setback: Vec<usize>,
    kicked: Vec<usize>,
    setbacks: u32,
    prediction: f32,
    blatant: f32,
    across: f64,
    up: f64,
}

impl Row {
    fn add(&mut self, flown: &Flown) {
        self.flights += 1;
        self.ticks += flown.ticks;
        self.seen += usize::from(flown.over > 0);
        self.over += flown.over;
        self.gross += flown.gross;
        self.first_over.extend(flown.first_over);
        self.prediction_kick.extend(flown.prediction_kick);
        self.first_setback.extend(flown.first_setback);
        self.kicked.extend(flown.kicked);
        self.setbacks += flown.setbacks;
        self.prediction = self.prediction.max(flown.prediction);
        self.blatant = self.blatant.max(flown.blatant);
        self.across = self.across.max(flown.across);
        self.up = self.up.max(flown.up);
    }

    /// `kicked 8/8 at 31..57`, or `-` when none was.
    fn span(of: &[usize], flights: usize) -> String {
        match (of.iter().min(), of.iter().max()) {
            (Some(lo), Some(hi)) => format!("{}/{flights} at {lo}..{hi}", of.len()),
            _ => "-".to_owned(),
        }
    }
}

/// Flies `cheat` from the open scene's south wall, `told` as in [`Flight::told`].
fn measure(
    f: &'static crate::test_fixtures::Vanilla,
    cheat: Cheat,
    told: Option<u8>,
    kick: (f32, f32),
    ticks: usize,
    low: bool,
) -> Row {
    let mut row = Row::default();
    for seed in seeds(2) {
        let mut rng = Rng::new(seed ^ 0x0057_EA17);
        let mut sim = Sim {
            f,
            world: room(f, "minecraft:stone", low.then_some(2)),
        };
        for _ in 0..4 {
            let at = Vec3::new(rng.range(10.0, 36.0), f64::from(FLOOR), rng.range(4.0, 6.0));
            let mut flight = Flight::of(at, ticks, Some(cheat));
            (flight.told, flight.kick) = (told, Some(kick));
            row.add(&fly(&mut sim, &mut rng, &flight));
        }
    }
    row
}

/// Every lie the fuzz knows, small and large, under both builds' thresholds.
#[test]
fn what_each_cheat_comes_to() {
    let Some(f) = fixture() else {
        return;
    };
    let ticks = steps(600);
    let mut cheats: Vec<(String, Cheat, Option<u8>, bool)> = Vec::new();
    let mut add = |name: String, cheat: Cheat, told: Option<u8>| {
        cheats.push((name, cheat, told, matches!(cheat, Cheat::Hop)));
    };
    // The lies that must end in a kick, in every flight: past the speeds the rules stopped at, and
    // with no direction key told.
    let ended = |name: &str| {
        [
            "ground speed 0.75",
            "ground speed 1.6",
            "ground speed 5",
            "ground speed 9",
            "ground speed 1, no keys told",
            "ground speed 1.4, only jump told",
            "level flight 1.5",
            "level flight 3.6",
            "level flight 9",
            "rise 3.6",
            "rise 7.9",
        ]
        .contains(&name)
    };
    for speed in [0.3, 0.45, 0.5, 0.75, 1.0, 1.4, 1.6, 2.5, 5.0, 9.0] {
        add(format!("ground speed {speed}"), Cheat::Speed(speed), None);
    }
    for speed in [0.5, 1.0, 1.4] {
        add(
            format!("ground speed {speed}, no keys told"),
            Cheat::Speed(speed),
            Some(0),
        );
        add(
            format!("ground speed {speed}, only jump told"),
            Cheat::Speed(speed),
            Some(JUMP),
        );
    }
    for speed in [0.3, 0.6, 0.9, 1.0, 1.5, 3.4, 3.6, 6.0, 9.0] {
        add(format!("level flight {speed}"), Cheat::Fly(speed), None);
    }
    for speed in [0.1, 0.3, 0.6, 0.7, 2.0, 3.4, 3.6, 6.0, 7.9] {
        add(format!("rise {speed}"), Cheat::Rise(speed), None);
    }
    for times in [1.03, 1.05, 1.10, 1.15, 1.3] {
        for jumping in [false, true] {
            let how = if jumping {
                "sprint-jumping"
            } else {
                "sprinting"
            };
            add(
                format!("{how} {times} times as fast"),
                Cheat::Boost(times, jumping),
                None,
            );
        }
    }
    add("sprint untold".into(), Cheat::Sprint(false), None);
    add("sprint-jump untold".into(), Cheat::Sprint(true), None);
    for less in [0.02, 0.035, 0.05] {
        add(format!("gravity less by {less}"), Cheat::Light(less), None);
    }
    for (speed, on, off) in [(0.7, 10, 100), (1.0, 10, 100), (2.0, 10, 100), (1.0, 5, 40)] {
        add(
            format!("flight {speed} for {on} ticks, {off} off"),
            Cheat::Bursts(speed, on, off),
            None,
        );
    }
    add("hop under a ceiling".into(), Cheat::Hop, None);
    println!(
        "{ticks} ticks a flight, 8 flights a row; prediction: flights counted, share of ticks, first tick, level, the tick its level reaches 60; blatant under rc5 (kick 35, decay 1) and rc6 (kick 28, decay 0.3): gross ticks, level, setbacks, first setback, kick\n{:<40} | {:>5} {:>6} {:>9} {:>6} {:>14} | {:>6} {:>6} {:>5} {:>16} {:>16} | {:>6} {:>6} {:>5} {:>16} {:>16} | {:>6} {:>5}",
        "lie",
        "seen",
        "share",
        "first",
        "level",
        "kick at",
        "gross",
        "level",
        "back",
        "first back",
        "kick",
        "gross",
        "level",
        "back",
        "first back",
        "kick",
        "across",
        "up"
    );
    let mut missed = Vec::new();
    for (name, cheat, told, low) in &cheats {
        if !ended(name) && !extended() {
            continue;
        }
        let rc5 = measure(f, *cheat, *told, RC5, ticks, *low);
        let rc6 = measure(f, *cheat, *told, RC6, ticks, *low);
        if ended(name) {
            for (build, row) in [("rc5", &rc5), ("rc6", &rc6)] {
                assert_eq!(
                    row.kicked.len(),
                    row.flights,
                    "{name}, {build}: kicked {}",
                    Row::span(&row.kicked, row.flights)
                );
            }
        }
        let blatant = |row: &Row| {
            format!(
                "{:>6} {:>6.1} {:>5} {:>16} {:>16}",
                row.gross,
                row.blatant,
                row.setbacks,
                Row::span(&row.first_setback, row.flights),
                Row::span(&row.kicked, row.flights)
            )
        };
        println!(
            "{name:<40} | {:>3}/{} {:>5.1}% {:>9} {:>6.1} {:>14} | {} | {} | {:>6.1} {:>5.1}",
            rc5.seen,
            rc5.flights,
            100.0 * f64::from(rc5.over) / rc5.ticks.max(1) as f64,
            Row::span(&rc5.first_over, rc5.flights)
                .split_once(" at ")
                .map_or("-", |(_, at)| at),
            rc5.prediction,
            Row::span(&rc5.prediction_kick, rc5.flights),
            blatant(&rc5),
            blatant(&rc6),
            rc5.across.max(rc6.across),
            rc5.up.max(rc6.up),
        );
        if rc5.seen < rc5.flights {
            missed.push(name.clone());
        }
    }
    println!("never counted by the prediction in some flight: {missed:?}");
}
