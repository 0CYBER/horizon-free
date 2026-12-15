//! The kick cooldowns and the strike file under anything: kicks and reconnects at any times, and
//! any bytes where the strikes are kept. Seeded: `ANTICHEAT_FUZZ_SEEDS` and `ANTICHEAT_FUZZ_STEPS`
//! choose other and longer runs.

use super::*;
use crate::lan::fuzz_rng::{Rng, seeds, steps};

/// Kicks and reconnects of a few players, seconds or minutes apart: a kick's wait is 0, then 1, 5
/// and 15 minutes, by the player's kicks with less than half an hour between them; a reconnect
/// waits exactly what is left of it; and no player's kicks touch another's.
#[test]
fn cooldowns_grow_with_the_kicks_of_the_last_half_hour() {
    for seed in seeds(8) {
        let mut rng = Rng::new(seed);
        let mut ac = Anticheat::new(Config::default());
        let start = Instant::now();
        let mut now = Duration::ZERO;
        // Each player's kicks in a row, when the last was, its wait, and its check.
        let mut kicked: HashMap<u128, (u32, Duration, Duration, Check)> = HashMap::new();
        let mut longest = Duration::ZERO;
        for step in 0..steps(2000) {
            // A reconnect spam, a while, or long enough to be forgiven.
            now += match rng.below(10) {
                0..=5 => Duration::from_millis(rng.below(3000)),
                6..=8 => Duration::from_secs(rng.below(600)),
                _ => Duration::from_secs(1700 + rng.below(400)),
            };
            let uuid = u128::from(rng.below(4));
            let at = format!("seed {seed}, step {step}, player {uuid}");
            if rng.chance(0.3) {
                let before = kicked
                    .get(&uuid)
                    .filter(|&&(_, last, _, _)| now - last <= KICK_COOLDOWN_WINDOW)
                    .map_or(0, |&(kicks, _, _, _)| kicks);
                let check = Check::ALL[rng.below(Check::ALL.len() as u64) as usize];
                let wait = ac.record_kick_cooldown(uuid, Some(check), start + now);
                let expected = [0, 60, 300, 900][before.min(3) as usize];
                assert_eq!(wait, Duration::from_secs(expected), "{at}");
                kicked.insert(uuid, (before + 1, now, wait, check));
                longest = longest.max(wait);
            } else {
                let left = kicked.get(&uuid).and_then(|&(_, last, wait, check)| {
                    (last + wait)
                        .checked_sub(now)
                        .filter(|left| !left.is_zero())
                        .map(|left| (left, Some(check)))
                });
                assert_eq!(ac.reconnect_wait(uuid, start + now), left, "{at}");
                if let Some((left, _)) = left {
                    let said = format_cooldown(left);
                    assert!(said.ends_with('s') || said.ends_with('m'), "{at}: {said}");
                    assert_ne!(said, "0s", "{at}");
                }
            }
        }
        assert_eq!(longest, Duration::from_secs(900), "seed {seed}");
    }
}

/// Any bytes where the strikes are kept (a write cut short, flipped bytes, another file, nothing):
/// a strike history is counted on from and saved whole; anything else is left as it is, and the
/// kicks count in memory.
#[test]
fn a_strike_file_of_any_bytes_is_counted_on_from_or_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("strikes.json");
    let config = Config {
        strikes: path.to_str().unwrap().to_owned(),
        ..Config::default()
    };
    // A history to break.
    let mut ac = Anticheat::new(config.clone());
    for uuid in 0..6u128 {
        for _ in 0..=uuid {
            ac.strike(uuid, Check::Ground);
            ac.strike(uuid * 7, Check::Timer);
        }
    }
    let whole = std::fs::read(&path).unwrap();
    let (mut kept, mut left) = (0, 0);
    for seed in seeds(8) {
        let mut rng = Rng::new(seed);
        // Every step writes the file twice, each time to the disk for good.
        for step in 0..steps(60).min(1000) {
            let mut bytes = whole.clone();
            let length = bytes.len() as u64;
            match rng.below(6) {
                0 => bytes.truncate(rng.below(length) as usize),
                1 => {
                    for _ in 0..=rng.below(8) {
                        bytes[rng.below(length) as usize] = rng.below(256) as u8;
                    }
                }
                2 => bytes = (0..rng.below(200)).map(|_| rng.below(256) as u8).collect(),
                3 => bytes.clear(),
                4 => {
                    let (at, part) = (rng.below(length) as usize, rng.below(length) as usize);
                    bytes.splice(at..at, whole[..part].iter().copied());
                }
                _ => {}
            }
            std::fs::write(&path, &bytes).unwrap();
            let history = serde_json::from_slice::<Strikes>(&bytes).is_ok();
            assert_eq!(read_strikes(&path).persist, history);
            let at = format!("seed {seed}, step {step}");
            let uuid = u128::from(rng.below(8));
            let mut ac = Anticheat::new(config.clone());
            let (kicks, banned) = ac.strike(uuid, Check::Ground);
            let after = std::fs::read(&path).unwrap();
            if history {
                kept += 1;
                assert!(serde_json::from_slice::<Strikes>(&after).is_ok(), "{at}");
                // A restart counts on from what was saved.
                let next = Anticheat::new(config.clone()).strike(uuid, Check::Ground).0;
                assert_eq!(
                    next,
                    if banned { 1 } else { kicks.saturating_add(1) },
                    "{at}"
                );
            } else {
                left += 1;
                assert_eq!(after, bytes, "{at}: written over");
                assert_eq!((kicks, ac.strike(uuid, Check::Ground).0), (1, 2), "{at}");
            }
        }
    }
    assert!(kept > 0 && left > 0, "{kept} histories, {left} other files");
}
