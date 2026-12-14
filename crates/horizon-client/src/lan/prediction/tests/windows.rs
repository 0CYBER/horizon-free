//! Windows the anticheat's recorder wrote on a live server (`[anticheat.recorder]`), played again
//! through the replay as it is compiled here: per window, the turns it flagged live against the ones
//! it flags now. Real players' moments are what the fuzz can't make up: a riptide at a water's
//! surface, a flight 200,000 blocks out, a landing glide, a flying machine.
//!
//! ```sh
//! ANTICHEAT_WINDOWS=/path/to/anticheat-windows \
//!   cargo test -p horizon-client-lib --no-default-features --lib \
//!   lan::prediction::tests::windows -- --nocapture
//! ```
//!
//! The game's excuse rules ([`super::super::excuse`]) run again on what each window read live;
//! `ANTICHEAT_WINDOWS_VERDICT=recorded` takes the verdict they gave live on the surroundings instead.
//! `ANTICHEAT_WINDOWS` is a folder of `.acw` files or one file. The run fails when no window was
//! read, one was refused, or one plays differently now; `ANTICHEAT_WINDOWS_STRICT=0` only reports
//! them, to compare a build that changed the replay. `ANTICHEAT_WINDOWS_CLEAN=name,name` fails the
//! run when a window of one of those players (`*`: of anyone) flags now: play known to be honest.
//! `ANTICHEAT_WINDOWS_LIES=1` also plays each window with each kind of lie told for two seconds
//! from its trigger, and says how many of them the replay catches.

use super::super::record::Change;
use super::super::window::test_scene::FixtureScene;
use super::super::window::{self, Again, Op, Verdict, Window};
use std::fmt::Write as _;
use std::path::PathBuf;

/// A lie told about where the ticks ended, from a window's step `from` on for `ticks` moves.
#[derive(Clone, Copy, Debug)]
enum Lie {
    /// This far a tick across, the way it looks, on top of what it did.
    Speed(f64),
    /// This far a tick up.
    Rise(f64),
    /// Each move this many times as long.
    Boost(f64),
    /// No fall: the height kept where it would go down.
    Fly,
    /// This much less of each fall.
    Light(f64),
}

const LIES: [Lie; 7] = [
    Lie::Speed(0.1),
    Lie::Speed(0.3),
    Lie::Rise(0.1),
    Lie::Boost(1.1),
    Lie::Boost(1.5),
    Lie::Fly,
    Lie::Light(0.04),
];

/// The moves of the steps from `from` for `ticks` moves, as `lie` tells them. A client that lies
/// stays where it said: each move goes on from the last lie.
fn liar(lie: Lie, from: usize, ticks: usize) -> impl FnMut(usize, &mut Op) {
    let (mut told, mut honest, mut yaw, mut left) =
        (None::<[f64; 3]>, None::<[f64; 3]>, 0.0f32, ticks);
    move |step, op| {
        // A teleport puts both where it says.
        if let Op::Teleported(at, _, _) = op {
            (told, honest) = (Some(*at), Some(*at));
        }
        let Op::Moved(Some(p), rotation, _) = op else {
            return;
        };
        if let Some((y, _)) = rotation {
            yaw = *y;
        }
        let truth = *p;
        let (Some(last_told), Some(last)) = (told, honest) else {
            (told, honest) = (Some(truth), Some(truth));
            return;
        };
        honest = Some(truth);
        if step < from || left == 0 {
            // Back to the truth's moves, from where the lie left it.
            let moved: [f64; 3] = std::array::from_fn(|i| last_told[i] + truth[i] - last[i]);
            *p = moved;
            told = Some(moved);
            return;
        }
        left -= 1;
        let d: [f64; 3] = std::array::from_fn(|i| truth[i] - last[i]);
        let (sin, cos) = f64::from(yaw).to_radians().sin_cos();
        let next = match lie {
            Lie::Speed(v) => [
                last_told[0] + d[0] - sin * v,
                last_told[1] + d[1],
                last_told[2] + d[2] + cos * v,
            ],
            Lie::Rise(v) => [
                last_told[0] + d[0],
                last_told[1] + d[1] + v,
                last_told[2] + d[2],
            ],
            Lie::Boost(m) => {
                std::array::from_fn(|i| last_told[i] + d[i] * if i == 1 { 1.0 } else { m })
            }
            Lie::Fly => [
                last_told[0] + d[0],
                last_told[1] + d[1].max(0.0),
                last_told[2] + d[2],
            ],
            Lie::Light(v) => [
                last_told[0] + d[0],
                last_told[1]
                    + if d[1] < 0.0 {
                        (d[1] + v).min(0.0)
                    } else {
                        d[1]
                    },
                last_told[2] + d[2],
            ],
        };
        *p = next;
        told = Some(next);
    }
}

fn names(variable: &str) -> Vec<String> {
    std::env::var(variable)
        .map(|v| v.split(',').map(|s| s.trim().to_owned()).collect())
        .unwrap_or_default()
}

/// The window files at `path`: a folder's `.acw` files in name order, or the one file.
fn files(path: &str) -> Vec<PathBuf> {
    let path = PathBuf::from(path);
    if path.is_file() {
        return vec![path];
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == window::EXTENSION))
        .collect();
    files.sort();
    files
}

/// What fails a strict run: no window read, one refused, or one that plays differently now.
fn strict_failures(read: u32, refused: &[String], differing: u32) -> Vec<String> {
    let mut failures = Vec::new();
    if read == 0 {
        failures.push("no window was read".to_owned());
    }
    if !refused.is_empty() {
        failures.push(format!("{} windows were refused", refused.len()));
    }
    if differing > 0 {
        failures.push(format!("{differing} windows play differently now"));
    }
    failures
}

/// Does nothing without `ANTICHEAT_WINDOWS`.
#[test]
fn recorded_windows_played_again() {
    let Ok(path) = std::env::var("ANTICHEAT_WINDOWS") else {
        return;
    };
    let f = crate::test_fixtures::vanilla()
        .expect("ANTICHEAT_WINDOWS needs the prepared vanilla data (HORIZON_TEST_RESOURCES)");
    let clean = names("ANTICHEAT_WINDOWS_CLEAN");
    let lies = std::env::var("ANTICHEAT_WINDOWS_LIES").is_ok_and(|v| v == "1");
    let strict = std::env::var("ANTICHEAT_WINDOWS_STRICT").as_deref() != Ok("0");
    let verdict = match std::env::var("ANTICHEAT_WINDOWS_VERDICT").as_deref() {
        Ok("recorded") => Verdict::Recorded,
        Ok("rerun") | Err(_) => Verdict::Rerun,
        Ok(other) => panic!("ANTICHEAT_WINDOWS_VERDICT is rerun or recorded, not {other}"),
    };
    let mut report = String::new();
    let _ = writeln!(
        report,
        "{:<44} {:<16} {:<11} {:>6} {:>6} {:>6} {:>6} {:>7}  blocks",
        "window", "player", "trigger", "turns", "live", "now", "differ", "first"
    );
    let (mut read, mut refused, mut differing, mut dirty) = (0, Vec::new(), 0, Vec::new());
    let (mut turns_total, mut live_total, mut now_total, mut cut_total) = (0u32, 0u32, 0u32, 0u32);
    // The anticheat's flag events the windows hold, by check: not played again.
    let mut stored: std::collections::BTreeMap<String, u32> = Default::default();
    let mut caught = vec![(0u32, 0u32, 0u64); LIES.len()];
    for file in files(&path) {
        let name = file
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let w = match std::fs::read(&file)
            .map_err(|e| e.to_string())
            .and_then(|b| Window::from_bytes(&b))
        {
            Ok(w) => w,
            Err(e) => {
                refused.push(format!("{name}: {e}"));
                continue;
            }
        };
        let mut scene = FixtureScene::new(f);
        let again = match window::play(&w, &mut scene, verdict, |_, _| {}) {
            Ok(again) => again,
            Err(e) => {
                refused.push(format!("{name}: {e}"));
                continue;
            }
        };
        read += 1;
        let flagged = |a: &Again, now: bool| {
            if now {
                Again::flagged(a.now.as_ref(), a.now_excused)
            } else {
                Again::flagged(a.live.as_ref(), a.live_excused)
            }
        };
        let live = again.iter().filter(|a| flagged(a, false)).count() as u32;
        let now = again.iter().filter(|a| flagged(a, true)).count() as u32;
        let differ: Vec<&Again> = again.iter().filter(|a| !a.same()).collect();
        (live_total, now_total) = (live_total + live, now_total + now);
        turns_total += again.len() as u32;
        cut_total += again.iter().filter(|a| a.cut).count() as u32;
        for f in &w.flags {
            *stored.entry(f.check.clone()).or_default() += 1;
        }
        differing += u32::from(!differ.is_empty());
        let _ = writeln!(
            report,
            "{:<44} {:<16} {:<11} {:>6} {:>6} {:>6} {:>6} {:>7}  {}",
            name,
            w.name,
            w.trigger,
            again.len(),
            live,
            now,
            differ.len(),
            differ
                .first()
                .map_or("-".to_owned(), |a| a.tick.to_string()),
            if w.blocks.complete {
                "complete"
            } else {
                "incomplete"
            },
        );
        if now > 0 && clean.iter().any(|c| c == "*" || *c == w.name) {
            dirty.push(format!("{name} ({}): {now} turns flag now", w.name));
        }
        if lies {
            // From the trigger's turn, or the window's middle.
            let from = again
                .iter()
                .position(|a| a.tick >= w.trigger_tick)
                .unwrap_or(again.len() / 2);
            for (k, &lie) in LIES.iter().enumerate() {
                let mut scene = FixtureScene::new(f);
                let Ok(told) = window::play(&w, &mut scene, verdict, liar(lie, from, 40)) else {
                    continue;
                };
                let first = told
                    .iter()
                    .enumerate()
                    .skip(from)
                    .find(|(_, a)| flagged(a, true))
                    .map(|(i, a)| (i, a.tick));
                caught[k].1 += 1;
                if let Some((_, tick)) = first {
                    caught[k].0 += 1;
                    caught[k].2 += tick.saturating_sub(again.get(from).map_or(0, |a| a.tick));
                }
            }
        }
    }
    let _ = writeln!(
        report,
        "\n{read} windows played again, {} refused, {differing} play differently now",
        refused.len()
    );
    let _ = writeln!(
        report,
        "{turns_total} turns: {live_total} flagged live, {now_total} flagged now"
    );
    let stored_list: Vec<String> = stored.iter().map(|(c, n)| format!("{c} {n}")).collect();
    let _ = writeln!(
        report,
        "flag events stored live, by check (not played again): {}",
        if stored_list.is_empty() {
            "none".to_owned()
        } else {
            stored_list.join(", ")
        }
    );
    if cut_total > 0 {
        let _ = writeln!(
            report,
            "{cut_total} turns judged on the surroundings' verdict given live: their lists were cut"
        );
    }
    for line in refused.iter().take(20) {
        let _ = writeln!(report, "  refused: {line}");
    }
    if lies {
        let _ = writeln!(
            report,
            "\nlies told for 40 moves from each window's trigger:"
        );
        for (k, lie) in LIES.iter().enumerate() {
            let (hit, of, delay) = caught[k];
            let _ = writeln!(
                report,
                "  {lie:<14} caught in {hit} of {of} windows, {:.1} ticks after it began on average",
                if hit > 0 {
                    delay as f64 / f64::from(hit)
                } else {
                    0.0
                },
                lie = format!("{lie:?}"),
            );
        }
    }
    println!("{report}");
    assert!(
        dirty.is_empty(),
        "windows of honest play flag now:\n{}",
        dirty.join("\n")
    );
    let failures = strict_failures(read, &refused, differing);
    assert!(
        !strict || failures.is_empty(),
        "{} (ANTICHEAT_WINDOWS_STRICT=0 only reports them)",
        failures.join("; ")
    );
}

/// A strict run fails on nothing read, a refusal, or a window that plays differently.
#[test]
fn a_strict_run_fails_on_what_it_could_not_play_alike() {
    assert!(strict_failures(3, &[], 0).is_empty());
    assert_eq!(strict_failures(0, &[], 0), ["no window was read"]);
    let refused = vec!["a.acw: format 2".to_owned()];
    assert_eq!(strict_failures(2, &refused, 0).len(), 1);
    assert_eq!(
        strict_failures(2, &[], 1),
        ["1 windows play differently now"]
    );
}

/// A lie moves the told positions and nothing else, goes on from its own last place, and stops
/// after its moves.
#[test]
fn a_lie_tells_only_the_moves_it_covers() {
    let mut lie = liar(Lie::Rise(0.5), 1, 2);
    let mut ys = Vec::new();
    for step in 0..5 {
        let mut op = Op::Moved(Some([0.0, step as f64, 0.0]), Some((0.0, 0.0)), 0);
        lie(step, &mut op);
        let Op::Moved(Some(p), ..) = op else {
            unreachable!()
        };
        ys.push(p[1]);
        let mut other = Op::Changed(3, Change::Effects);
        lie(step, &mut other);
        assert!(matches!(other, Op::Changed(3, Change::Effects)));
    }
    assert_eq!(ys, [0.0, 1.5, 3.0, 4.0, 5.0]);
}
