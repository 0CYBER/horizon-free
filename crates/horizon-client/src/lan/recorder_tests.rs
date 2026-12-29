use super::*;
use crate::lan::prediction::window::{FORMAT, Window};
use std::io::{Read, Write};
use std::time::UNIX_EPOCH;

fn config() -> RecorderConfig {
    RecorderConfig {
        enabled: true,
        alerts_only: false,
        ..RecorderConfig::default()
    }
}

fn keyframe(tick: u64, bytes: usize) -> Keyframe {
    Keyframe {
        seq: tick,
        tick,
        replay: None,
        record: vec![0; bytes],
        server: Vec::new(),
    }
}

/// A ring fed one turn a tick, a keyframe every [`KEYFRAME_TICKS`], trimmed as the recorder trims
/// it: the window's start always has a keyframe at or before it, and nothing older is kept.
#[test]
fn a_ring_keeps_its_last_seconds_and_no_more_than_its_bytes() {
    let mut ring = Ring::new(1, "p", "minecraft:overworld");
    let before = 30 * TICKS;
    for tick in 0..2_000u64 {
        if ring.wants_keyframe(tick) {
            ring.keyframe(keyframe(tick, 1_000), false);
        }
        ring.push(tick, tick, [[0.0; 3]; 2], &[0; 50]);
        ring.trim(tick.saturating_sub(before), RING_BYTES);
        let first = ring.segments[0].keyframe.tick;
        assert!(first <= tick.saturating_sub(before), "tick {tick}: {first}");
        if let Some(second) = ring.segments.get(1) {
            assert!(
                second.keyframe.tick > tick.saturating_sub(before),
                "tick {tick}"
            );
        }
    }
    let held: usize = ring
        .segments
        .iter()
        .map(|s| s.keyframe.len() + s.data.len() + s.turns.len() * PLACE_BYTES)
        .sum();
    assert_eq!(ring.bytes, held);
    // 35 seconds at most: 30 back to a keyframe up to 5 seconds before.
    assert!(ring.segments.len() <= 8, "{}", ring.segments.len());
    // A cap in bytes drops the oldest whatever the seconds.
    ring.trim(0, 20_000);
    assert!(ring.held() <= 20_000, "{}", ring.held());
    assert!(!ring.segments.is_empty());
    // The flags of a window still to be made count; a segment alone over the cap goes too.
    ring.trigger(
        "prediction",
        2_000,
        &config(),
        Some(Flag {
            tick: 2_000,
            check: "prediction".into(),
            weight: 1.0,
            vl: 1.0,
            setback: false,
            kick: false,
        }),
    );
    let flags = ring.flag_bytes;
    assert!(flags > 0 && ring.held() == ring.bytes + flags);
    ring.trim(0, flags);
    assert!(ring.segments.is_empty() && ring.bytes == 0);
    assert!(ring.wants_keyframe(2_001));
    let open = ring.open.take().unwrap();
    ring.made(&open);
    assert_eq!(ring.held(), 0);
}

/// Flags and excuses count against the cap as they come, not at the next turn: a ring holds no
/// more than [`RING_BYTES`] between turns, and of a flood of flags it keeps [`FLAG_BYTES`] and
/// counts the rest.
#[test]
fn a_ring_stays_within_its_bytes_between_turns() {
    let (send, _windows) = std::sync::mpsc::sync_channel(1);
    let mut r = Recorder::with_sender(config(), send);
    let mut ring = Ring::new(1, "p", "minecraft:overworld");
    ring.keyframe(keyframe(0, 10), false);
    ring.push(0, 5, [[0.0; 3]; 2], &vec![0; RING_BYTES - 100]);
    r.rings.insert(1, ring);
    let excuse = Excuse::<String> {
        entities: vec![(1, "minecraft:pig".to_owned(), [0.0; 3]); 16],
        ..Excuse::default()
    };
    r.excuse(1, 5, &excuse);
    assert!(r.memory() <= RING_BYTES, "{}", r.memory());
    for tick in 10..200_010 {
        r.flag(1, "prediction", 1.0, 1.0, false, false, tick, false);
    }
    assert!(r.memory() <= RING_BYTES, "{}", r.memory());
    assert!(r.rings[&1].flag_bytes <= FLAG_BYTES);
    assert!(r.flags_cut > 0);
}

#[test]
fn region_incidents_share_the_server_queue_and_filter_repeat_alerts() {
    let (send, windows) = std::sync::mpsc::sync_channel(2);
    let mut server = Recorder::with_sender(
        RecorderConfig {
            alerts_only: true,
            ..config()
        },
        send,
    );
    let mut region = server.for_region();
    region
        .rings
        .insert(1, Ring::new(1, "p", "minecraft:overworld"));
    region.flag(1, "prediction", 1.0, 1.0, true, false, 1, false);
    assert!(region.rings[&1].open.is_none());
    region.flag(1, "prediction", 5.0, 5.0, true, false, 2, true);
    assert!(region.rings.get_mut(&1).unwrap().open.take().is_some());
    region.flag(1, "prediction", 5.0, 5.0, true, false, 900, true);
    assert!(region.rings[&1].open.is_none());
    region.flag(1, "movement", 8.0, 8.0, false, true, 901, false);
    assert!(region.rings[&1].open.as_ref().unwrap().flags[0].kick);
    region.send(Window::default(), None);
    assert!(windows.try_recv().is_ok());
    server.finish(Duration::ZERO);
    assert!(matches!(
        windows.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
}

/// A flag opens a window 30 seconds back and 10 on; one in it moves the end, never past
/// `max_seconds` from the start; the next after the window is written opens another.
#[test]
fn flags_open_and_extend_a_window_up_to_its_cap() {
    let config = config();
    let mut ring = Ring::new(1, "p", "minecraft:overworld");
    ring.trigger("prediction", 1_000, &config, None);
    let open = ring.open.clone().unwrap();
    assert_eq!((open.start, open.until), (400, 1_200));
    ring.trigger("blatant", 1_100, &config, None);
    assert_eq!(ring.open.as_ref().unwrap().until, 1_300);
    // An earlier end never shortens it.
    ring.trigger("ground", 1_050, &config, None);
    assert_eq!(ring.open.as_ref().unwrap().until, 1_300);
    for tick in (1_100..5_000).step_by(100) {
        ring.trigger("prediction", tick, &config, None);
    }
    let open = ring.open.take().unwrap();
    assert_eq!(open.until, 400 + 120 * TICKS, "capped at max_seconds");
    assert_eq!(open.trigger, "prediction");
    ring.trigger("timer", 6_000, &config, None);
    assert_eq!(ring.open.as_ref().unwrap().start, 5_400);
}

/// What the window takes: from the last keyframe at or before its start, never across a break
/// before its trigger, and up to the next break after it.
#[test]
fn a_window_starts_at_a_keyframe_and_never_spans_a_break() {
    let config = config();
    let mut ring = Ring::new(1, "p", "minecraft:overworld");
    for tick in 0..1_000u64 {
        if ring.wants_keyframe(tick) {
            let reset = tick == 700 || tick == 900;
            ring.keyframe(keyframe(tick, 10), reset);
        }
        ring.push(tick, tick, [[tick as f64, 0.0, 0.0]; 2], &[1]);
    }
    ring.trigger("prediction", 600, &config, None);
    let open = ring.open.take().unwrap();
    let taken = ring.take(&open).unwrap();
    let (k, data, path, last) = (taken.keyframe, taken.data, taken.path, taken.last);
    assert_eq!(k.tick, 0, "the start, 600 - 600, has a keyframe at 0");
    assert_eq!((data.len(), last), (700, 699), "up to the break at 700");
    assert_eq!(path.len(), 1_400);
    ring.trigger("prediction", 950, &config, None);
    let open = ring.open.take().unwrap();
    let taken = ring.take(&open).unwrap();
    let (k, last) = (taken.keyframe, taken.last);
    assert_eq!(
        (k.tick, last),
        (900, 999),
        "after the last break before its trigger"
    );
}

#[test]
fn samples_come_at_the_rate_asked() {
    let (mut hit, n) = (0u32, 200_000u64);
    for player in 0..2_000u128 {
        for minute in 0..n / 2_000 {
            if sample(
                player.wrapping_mul(0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C834),
                minute,
            ) < 0.01
            {
                hit += 1;
            }
        }
    }
    let rate = f64::from(hit) / n as f64;
    assert!((0.008..0.012).contains(&rate), "{rate}");
    assert_eq!(sample(7, 3), sample(7, 3), "the same draw on every run");
}

fn store(dir: &Path) -> Store {
    let mut config = config();
    config.min_free_gb = 5.0;
    config.max_mb_per_day = 0.000_25;
    Store::new(dir, &config)
}

/// The disk below `min_free_gb`, then the day's quota spent: nothing written. The next day writes
/// again; a restart counts what the day's files already hold.
#[test]
fn the_store_stops_at_a_full_disk_and_a_spent_day() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = store(dir.path());
    let day = UNIX_EPOCH + Duration::from_secs(20_000 * 86_400 + 3_600);
    let plenty = |_: &Path| Some(100_000_000_000);
    let low = |_: &Path| Some(4_000_000_000);
    let unknown = |_: &Path| None;
    assert_eq!(s.save("a.acw", &[0; 100], day, low), Err(Refused::Disk));
    // Free space unknown: too little for a reserve, enough without one.
    assert_eq!(s.save("a.acw", &[0; 100], day, unknown), Err(Refused::Disk));
    let mut no_reserve = store(dir.path());
    no_reserve.min_free = 0;
    let other = day - Duration::from_secs(86_400);
    let saved = no_reserve.save("u.acw", &[0; 100], other, unknown).unwrap();
    std::fs::remove_file(saved).unwrap();
    assert!(s.save("a.acw", &[0; 100], day, plenty).is_ok());
    assert!(s.save("b.acw", &[0; 100], day, plenty).is_ok());
    assert_eq!(s.save("c.acw", &[0; 100], day, plenty), Err(Refused::Quota));
    let next = day + Duration::from_secs(86_400);
    assert!(s.save("c.acw", &[0; 100], next, plenty).is_ok());
    // Files written now count for today, as a restarted server finds them.
    let now = SystemTime::now();
    let mut restarted = store(dir.path());
    assert_eq!(
        restarted.save("d.acw", &[0; 100], now, plenty),
        Err(Refused::Quota)
    );
    let parts = std::fs::read_dir(dir.path()).unwrap().flatten();
    assert!(
        !parts
            .into_iter()
            .any(|e| e.path().extension().is_some_and(|x| x == "part"))
    );
}

/// A window never takes the place of another of the same name: it is written beside it.
#[test]
fn a_window_never_overwrites_another() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = store(dir.path());
    s.min_free = 0;
    s.per_day = u64::MAX;
    let now = SystemTime::now();
    let free = |_: &Path| None;
    let first = s.save("w.acw", b"first", now, free).unwrap();
    let second = s.save("w.acw", b"second", now, free).unwrap();
    assert_eq!(second, dir.path().join("w-1.acw"));
    assert_eq!(std::fs::read(first).unwrap(), b"first");
    assert_eq!(std::fs::read(second).unwrap(), b"second");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

/// A store that writes whatever comes.
fn open_store(dir: &Path) -> Store {
    let mut s = store(dir);
    s.min_free = 0;
    s.per_day = u64::MAX;
    s
}

/// A partial file under the name a write would take is another write's: it stays, and the window
/// is written under a fresh one.
#[test]
fn a_write_leaves_another_writes_partial_file_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = open_store(dir.path());
    let theirs = dir
        .path()
        .join(format!("w.acw.{}-0.part", std::process::id()));
    std::fs::write(&theirs, b"theirs").unwrap();
    let saved = s
        .save("w.acw", b"mine", SystemTime::now(), |_| None)
        .unwrap();
    assert_eq!(std::fs::read(&saved).unwrap(), b"mine");
    assert_eq!(std::fs::read(&theirs).unwrap(), b"theirs");
}

/// A window is published by a link or not at all: where linking fails other than on a name
/// taken, nothing is moved under a name that was free a moment before.
#[test]
fn a_window_is_published_by_a_link_or_not_at_all() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_store(dir.path());
    // A folder can't be linked, though it could be moved.
    let part = dir.path().join("d.acw.1-0.part");
    std::fs::create_dir(&part).unwrap();
    assert!(s.publish(&part, "d.acw").is_err());
    assert!(part.is_dir() && !dir.path().join("d.acw").exists());
}

/// The writer deletes old windows at its start and on its timer, with no window to write.
#[test]
fn the_writer_sweeps_with_no_window_to_write() {
    let dir = tempfile::tempdir().unwrap();
    let first = aged(dir.path(), "first.acw", 20 * 24);
    let (_, closed) = std::sync::mpsc::sync_channel(1);
    write_loop(store(dir.path()), closed, SWEEP_EVERY);
    assert!(!first.try_exists().unwrap());

    let (send, windows) = std::sync::mpsc::sync_channel(1);
    let s = store(dir.path());
    let writer = std::thread::spawn(move || write_loop(s, windows, Duration::from_millis(50)));
    let until = Instant::now() + Duration::from_secs(2);
    for name in ["start.acw", "later.acw"] {
        aged(dir.path(), name, 20 * 24);
        // Windows can deny a metadata lookup while the writer deletes the file.
        while std::fs::read_dir(dir.path())
            .unwrap()
            .any(|entry| entry.unwrap().file_name() == name)
        {
            assert!(Instant::now() < until, "still present: {name}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    drop(send);
    writer.join().unwrap();
}

/// A file of these ages (hours) in `dir`.
fn aged(dir: &Path, name: &str, hours: u64) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, b"x").unwrap();
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(hours * 3_600))
        .unwrap();
    path
}

/// A window is named, and counted to its day, by when it came, not when the writer began waiting.
#[test]
fn the_writer_dates_a_window_by_when_it_came() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_store(dir.path());
    let (send, windows) = std::sync::mpsc::sync_channel::<Window>(1);
    let writer = std::thread::spawn(move || write_loop(s, windows, Duration::from_secs(60)));
    std::thread::sleep(Duration::from_millis(1_200));
    let came = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    send.send(window()).unwrap();
    drop(send);
    writer.join().unwrap();
    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
    let secs: u64 = names[0].split('-').next().unwrap().parse().unwrap();
    assert!(secs >= came, "{secs} before {came}");
}

/// After a window the writer waits only until its next sweep is due, not a whole period more.
#[test]
fn the_writer_sweeps_on_time_between_windows() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_store(dir.path());
    let (send, windows) = std::sync::mpsc::sync_channel::<Window>(1);
    let writer = std::thread::spawn(move || write_loop(s, windows, Duration::from_secs(1)));
    std::thread::sleep(Duration::from_millis(100));
    let later = aged(dir.path(), "later.acw", 20 * 24);
    std::thread::sleep(Duration::from_millis(700));
    send.send(window()).unwrap();
    // The sweep due a second after the first comes 0.2 s after the window, not 1 s.
    std::thread::sleep(Duration::from_millis(600));
    assert!(!later.exists());
    drop(send);
    writer.join().unwrap();
}

/// Window files older than `retention_days` go; newer ones and other files stay.
#[test]
fn old_windows_are_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(dir.path());
    let now = SystemTime::now();
    // Ages in hours; a partial window's file goes after an hour.
    let files = [
        ("old.acw", 15 * 24),
        ("new.acw", 13 * 24),
        ("notes.txt", 30 * 24),
        ("old.acw.17-0.part", 2),
        ("new.acw.17-1.part", 0),
        ("notes.part", 30 * 24),
    ];
    for (name, age) in files {
        let path = dir.path().join(name);
        std::fs::write(&path, b"x").unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(now - Duration::from_secs(age * 3_600))
            .unwrap();
    }
    assert_eq!(s.sweep(now), 2);
    for (name, _) in files {
        let gone = name.starts_with("old.");
        assert_eq!(dir.path().join(name).exists(), !gone, "{name}");
    }
}

/// A writer that is behind: the window that doesn't fit is dropped and counted, nothing waits.
#[test]
fn a_full_queue_drops_the_window_and_counts_it() {
    let (send, windows) = std::sync::mpsc::sync_channel(1);
    let mut r = Recorder::with_sender(config(), send);
    r.send(Window::default(), None);
    r.send(Window::default(), None);
    r.send(Window::default(), None);
    assert_eq!((r.sent, r.dropped), (1, 2));
    assert!(windows.try_recv().is_ok());
    r.send(Window::default(), None);
    assert_eq!((r.sent, r.dropped), (2, 2));
}

/// The server stops: every window the writer took is on disk when `finish` returns.
#[test]
fn a_stop_writes_what_the_writer_holds() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Recorder::new(
        RecorderConfig {
            dir: dir.path().display().to_string(),
            min_free_gb: 0.0,
            ..config()
        },
        String::new(),
    );
    for tick in 0..QUEUED as u64 + 2 {
        r.send(
            Window {
                legacy_status: false,
                legacy_launch: false,
                trigger_tick: tick,
                ..window()
            },
            None,
        );
    }
    assert!(r.sent > 0);
    let began = std::time::Instant::now();
    r.finish(STOP_WAIT);
    assert!(began.elapsed() < STOP_WAIT);
    let files = std::fs::read_dir(dir.path()).unwrap().flatten();
    let written = files
        .filter(|e| e.path().extension().is_some_and(|x| x == EXTENSION))
        .count();
    assert_eq!(written as u64, r.sent);
    assert!(r.writer.is_none() && r.broken && !r.recording());
}

/// Windows due together are made one a tick; a stop makes all those still open and hands each to
/// the writer, waiting for room in its queue rather than dropping one.
#[test]
fn windows_due_together_come_one_a_tick_and_a_stop_takes_them_all() {
    let (send, windows) = std::sync::mpsc::sync_channel(64);
    let mut r = Recorder::with_sender(config(), send);
    let dim = "minecraft:overworld";
    let players = 3u32;
    for conn in 0..players {
        let mut ring = Ring::new(u128::from(conn), "p", dim);
        ring.keyframe(keyframe(0, 10), false);
        ring.segments
            .back_mut()
            .unwrap()
            .turns
            .push((1, 1, [[0.0; 3]; 2]));
        ring.trigger("mark", 1, &r.config, None);
        r.rings.insert(conn, ring);
    }
    let world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    let levels = [Level { dim, world: &world }];
    let name = |_: u32| Some(("minecraft:air".to_owned(), Vec::new()));
    let due = r.rings[&0].open.as_ref().unwrap().until;
    r.tick_end(due, &levels, |_| true, name);
    assert_eq!(windows.try_iter().count(), 1);
    // Another level's pass in the same tick makes none.
    r.tick_end(due, &levels, |_| true, name);
    assert_eq!(windows.try_iter().count(), 0);
    r.tick_end(due + 1, &levels, |_| true, name);
    assert_eq!(windows.try_iter().count(), 1);
    r.stop(due + 2, &levels, name, Instant::now(), STOP_WAIT);
    assert_eq!(windows.try_iter().count(), 1);
    assert_eq!((r.sent, r.dropped), (u64::from(players), 0));

    // A queue of one, its reader slow: the stop waits on it instead of dropping.
    let (send, slow) = std::sync::mpsc::sync_channel(1);
    let mut r = Recorder::with_sender(config(), send);
    for conn in 0..players {
        let mut ring = Ring::new(u128::from(conn), "p", dim);
        ring.keyframe(keyframe(0, 10), false);
        ring.segments
            .back_mut()
            .unwrap()
            .turns
            .push((1, 1, [[0.0; 3]; 2]));
        ring.trigger("mark", 1, &r.config, None);
        r.rings.insert(conn, ring);
    }
    let reader = std::thread::spawn(move || {
        let mut n = 0;
        while slow.recv_timeout(Duration::from_secs(1)).is_ok() {
            n += 1;
            std::thread::sleep(Duration::from_millis(20));
        }
        n
    });
    r.stop(5, &levels, name, Instant::now(), STOP_WAIT);
    assert_eq!((r.sent, r.dropped), (u64::from(players), 0));
    assert_eq!(reader.join().unwrap(), players);
}

/// A level whose blocks around the origin are all `state`.
fn level_of(state: u32) -> crate::world::World {
    use horizon_world::registry::BlockStateId as S;
    let mut world = crate::world::World::new(S(0), 0);
    let chunk = crate::chunk::Chunk::empty(0, 0);
    world.chunks.insert((0, 0), std::sync::Arc::new(chunk));
    for x in 0..16 {
        for z in 0..16 {
            for y in 60..80 {
                world.set(x, y, z, S(state)).unwrap();
            }
        }
    }
    world
}

/// A player's ring in level `dim` from tick `from` to `to`, at the same place, with a window
/// open at its last tick.
fn ring_in(dim: &str, from: u64, to: u64, config: &RecorderConfig) -> Ring {
    let mut ring = Ring::new(1, "p", dim);
    ring.keyframe(keyframe(from, 10), false);
    for tick in from..to {
        ring.push(tick, tick, [[8.5, 70.0, 8.5]; 2], &[1]);
    }
    ring.trigger("prediction", to - 1, config, None);
    ring
}

/// A window open when its player changes level is made in the level it was recorded in, with
/// its blocks and its name, at the next tick's end; one whose level is gone isn't made, and is
/// counted.
#[test]
fn a_window_open_when_its_player_changes_level_stays_in_that_level() {
    let (send, windows) = std::sync::mpsc::sync_channel(8);
    let mut r = Recorder::with_sender(config(), send);
    let (a, b) = ("minecraft:overworld", "minecraft:the_nether");
    let (world_a, world_b) = (level_of(1), level_of(2));
    let mut ring = ring_in(a, 0, 40, &r.config);
    // Its flag comes at the tick of its first turn in the next level.
    ring.open = None;
    ring.trigger("timer", 40, &r.config, None);
    assert!(ring.enter(b, 40));
    assert!(ring.open.is_none() && ring.sealed.len() == 1);
    ring.keyframe(keyframe(40, 10), true);
    for tick in 40..60 {
        ring.push(tick, tick, [[8.5, 70.0, 8.5]; 2], &[2]);
    }
    r.rings.insert(1, ring);
    let name = |s: u32| Some((format!("b{s}"), Vec::new()));
    let levels = [
        Level {
            dim: b,
            world: &world_b,
        },
        Level {
            dim: a,
            world: &world_a,
        },
    ];
    r.tick_end(60, &levels, |_| true, name);
    let w = windows.try_recv().unwrap();
    assert_eq!((w.dimension.as_str(), w.keyframe.tick), (a, 0));
    assert!(w.steps.iter().all(|&b| b == 1), "only its turns in a");
    assert!(w.blocks.complete);
    let names: FxHashSet<&str> = w
        .blocks
        .start
        .iter()
        .map(|s| w.blocks.palette[s.1 as usize].0.as_str())
        .collect();
    assert_eq!(names, FxHashSet::from_iter(["b1"]));

    // Flagged in b, then back in a, with b gone by the tick's end.
    let ring = r.rings.get_mut(&1).unwrap();
    ring.trigger("prediction", 59, &config(), None);
    assert!(ring.enter(a, 60));
    r.tick_end(61, &levels[1..], |_| true, name);
    assert!(windows.try_recv().is_err());
    assert_eq!(r.unmade, 1);
    assert!(r.rings[&1].sealed.is_empty());
}

/// A stop makes the windows open in every level, each in its own; out of time, it makes none and
/// counts them.
#[test]
fn a_stop_makes_the_windows_of_every_level() {
    let (a, b) = ("minecraft:overworld", "minecraft:the_nether");
    let (world_a, world_b) = (level_of(1), level_of(2));
    let levels = [
        Level {
            dim: a,
            world: &world_a,
        },
        Level {
            dim: b,
            world: &world_b,
        },
    ];
    let name = |s: u32| Some((format!("b{s}"), Vec::new()));
    for wait in [STOP_WAIT, Duration::ZERO] {
        let (send, windows) = std::sync::mpsc::sync_channel(8);
        let mut r = Recorder::with_sender(config(), send);
        r.rings.insert(1, ring_in(a, 0, 40, &r.config));
        r.rings.insert(2, ring_in(b, 0, 40, &r.config));
        r.stop(40, &levels, name, Instant::now(), wait);
        let made: Vec<String> = windows.try_iter().map(|w| w.dimension).collect();
        if wait.is_zero() {
            assert!(made.is_empty());
            assert_eq!((r.sent, r.unmade), (0, 2));
        } else {
            assert_eq!(
                made.iter().collect::<FxHashSet<_>>(),
                FxHashSet::from_iter([&a.to_owned(), &b.to_owned()])
            );
            assert_eq!((r.sent, r.unmade), (2, 0));
        }
    }
}

/// A window whose making runs past the stop's deadline is not handed on, however far it got; it
/// is counted. The time counts from when the stop began (hearing the levels' last blocks first),
/// not from when the recorder was called.
#[test]
fn a_window_made_past_the_stop_deadline_is_counted_not_sent() {
    let a = "minecraft:overworld";
    let world = level_of(1);
    let levels = [Level {
        dim: a,
        world: &world,
    }];
    let (send, windows) = std::sync::mpsc::sync_channel(8);
    let mut r = Recorder::with_sender(config(), send);
    r.rings.insert(1, ring_in(a, 0, 40, &r.config));
    let wait = Duration::from_millis(100);
    let slow = |s: u32| {
        std::thread::sleep(2 * wait);
        Some((format!("b{s}"), Vec::new()))
    };
    r.stop(40, &levels, slow, Instant::now(), wait);
    assert_eq!(windows.try_iter().count(), 0);
    assert_eq!((r.sent, r.unmade), (0, 1));

    // Its time spent before the call: none is made.
    let (send, windows) = std::sync::mpsc::sync_channel(8);
    let mut r = Recorder::with_sender(config(), send);
    r.rings.insert(1, ring_in(a, 0, 40, &r.config));
    let name = |s: u32| Some((format!("b{s}"), Vec::new()));
    let began = Instant::now();
    std::thread::sleep(wait);
    r.stop(40, &levels, name, began, wait);
    assert_eq!(windows.try_iter().count(), 0);
    assert_eq!((r.sent, r.unmade), (0, 1));

    // Every block a state of its own, each name slow: the making stops at the deadline, not
    // once all the names are looked up.
    use horizon_world::registry::BlockStateId as S;
    let mut world = crate::world::World::new(S(0), 0);
    world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
    );
    for x in 0..16 {
        for z in 0..16 {
            for y in 60..80 {
                world
                    .set(x, y, z, S(1 + (x * 16 + z) as u32 * 32 + y as u32))
                    .unwrap();
            }
        }
    }
    let levels = [Level {
        dim: a,
        world: &world,
    }];
    let (send, windows) = std::sync::mpsc::sync_channel(8);
    let mut r = Recorder::with_sender(config(), send);
    r.rings.insert(1, ring_in(a, 0, 40, &r.config));
    let slow = |s: u32| {
        std::thread::sleep(Duration::from_millis(10));
        Some((format!("b{s}"), Vec::new()))
    };
    let began = Instant::now();
    r.stop(40, &levels, slow, began, wait);
    let took = began.elapsed();
    // All the names take four seconds.
    assert!(took < wait + Duration::from_secs(1), "{took:?}");
    assert_eq!(windows.try_iter().count(), 0);
    assert_eq!((r.sent, r.unmade), (0, 1));
}

/// Past a stop's deadline nothing is handed to the writer, room or not, and it is counted; a full
/// queue is waited on until the deadline.
#[test]
fn nothing_is_handed_on_past_the_stop_deadline() {
    let (send, queue) = std::sync::mpsc::sync_channel(1);
    let mut r = Recorder::with_sender(config(), send);
    r.send(window(), Some(Instant::now()));
    assert_eq!((r.sent, r.unmade), (0, 1));
    assert!(queue.try_recv().is_err());
    // The queue full and never read.
    r.send(window(), None);
    let wait = Duration::from_millis(30);
    let began = Instant::now();
    r.send(window(), Some(began + wait));
    assert!(began.elapsed() >= wait);
    assert_eq!((r.sent, r.dropped, r.unmade), (1, 0, 2));
}

/// A stop's drain of a level's blocks hears no more past its deadline: what it didn't hear is lost,
/// and the level's windows incomplete.
#[test]
fn a_stop_hears_no_more_blocks_past_its_deadline() {
    use horizon_world::registry::BlockStateId as S;
    let dim = "minecraft:overworld";
    let (send, _windows) = std::sync::mpsc::sync_channel(1);
    let mut r = Recorder::with_sender(config(), send);
    let mut world = level_of(1);
    // The lists on.
    r.heard_blocks(dim, &mut world);
    for k in 0..3 * BATCH {
        world.set(0, 60, 0, S(2 + (k % 2) as u32)).unwrap();
    }
    r.heard_blocks_until(dim, &mut world, Some(Instant::now()));
    assert!(r.writes.len() < BATCH, "{} heard", r.writes.len());
    let d = usize::from(r.dim(dim));
    assert_eq!(r.writes_lost[d], r.seq);
    assert!(world.recorder_writes.as_ref().unwrap().is_empty());
}

fn window() -> Window {
    Window {
        legacy_status: false,
        legacy_launch: false,
        commit: "abc".into(),
        dimension: "minecraft:the_nether".into(),
        config: "[prediction]\ntolerance = 0.03\n".into(),
        uuid: 0x0123_4567_89ab_cdef_0011_2233_4455_6677,
        name: "Steve".into(),
        trigger: "prediction".into(),
        trigger_tick: 1_234,
        flags: vec![Flag {
            tick: 1_234,
            check: "prediction".into(),
            weight: 2.5,
            vl: 7.25,
            setback: false,
            kick: true,
        }],
        fight_id: None,
        participants: Vec::new(),
        keyframe: Keyframe {
            seq: 9,
            tick: 1_200,
            replay: Some(vec![1, 2, 3]),
            record: vec![4, 5],
            server: vec![6],
        },
        blocks: Blocks {
            complete: true,
            palette: vec![
                ("minecraft:air".into(), Vec::new()),
                (
                    "minecraft:oak_stairs".into(),
                    vec![("facing".into(), "north".into())],
                ),
            ],
            start: vec![([1, -64, 3], 0), ([1, 64, 3], 1)],
            changes: vec![(12, [1, 64, 3], 0)],
        },
        steps: vec![7, 8, 9],
    }
}

#[test]
fn a_window_file_reads_back_as_written() {
    let w = window();
    let bytes = w.to_bytes().unwrap();
    let back = Window::from_bytes(&bytes).unwrap();
    assert_eq!(back.to_bytes().unwrap(), bytes);
    assert_eq!((back.uuid, back.name.as_str()), (w.uuid, "Steve"));
    assert_eq!(back.flags, w.flags);
    assert_eq!(back.blocks.palette, w.blocks.palette);
    assert_eq!(back.keyframe.replay, Some(vec![1, 2, 3]));
    assert!(file_name(&w, UNIX_EPOCH).ends_with("-Steve-prediction-1234.acw"));
}

/// A file of another format, or not a window at all, is refused with a reason, not misread.
#[test]
fn a_window_of_another_format_is_refused() {
    let bytes = window().to_bytes().unwrap();
    let mut raw = Vec::new();
    flate2::read::GzDecoder::new(bytes.as_slice())
        .read_to_end(&mut raw)
        .unwrap();
    let gzip = |bytes: &[u8]| {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(bytes).unwrap();
        gz.finish().unwrap()
    };
    let mut other = raw.clone();
    other[8..12].copy_from_slice(&(FORMAT + 1).to_le_bytes());
    let error = Window::from_bytes(&gzip(&other)).unwrap_err();
    assert!(error.contains(&format!("format {}", FORMAT + 1)), "{error}");
    assert!(Window::from_bytes(b"not gzip").is_err());
    // Cut short anywhere: an error, never a panic.
    for end in (0..raw.len()).step_by(3) {
        assert!(
            Window::from_bytes(&gzip(&raw[..end])).is_err(),
            "cut at {end}"
        );
    }
}

/// A flight of two minutes, too fast for the box of blocks a window takes ([`BOX_BLOCKS`]) over
/// a level's real chunks.
struct Flight {
    ring: Ring,
    world: crate::world::World,
}

impl Flight {
    fn new(config: &RecorderConfig) -> Self {
        let mut ring = Ring::new(1, "p", "minecraft:overworld");
        let end = u64::from(config.max_seconds) * TICKS;
        for tick in 0..end {
            if ring.wants_keyframe(tick) {
                ring.keyframe(keyframe(tick, 10), false);
            }
            let t = tick as f64;
            let at = [t * 2.5, 70.0 + (tick % 40) as f64 * 0.5, t * 2.5];
            ring.push(tick, tick, [at; 2], &[1]);
        }
        // Its blocks varied, so a lookup costs what it does in a level.
        let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
        for p in ring.segments.iter().flat_map(|s| &s.turns).map(|t| t.2[0]) {
            let c = p.map(|v| v.floor() as i32);
            for x in c[0] - ACROSS..=c[0] + ACROSS {
                for z in c[2] - ACROSS..=c[2] + ACROSS {
                    if !world.loaded(x, z) {
                        let chunk = crate::chunk::Chunk::empty(x >> 4, z >> 4);
                        world
                            .chunks
                            .insert((x >> 4, z >> 4), std::sync::Arc::new(chunk));
                    }
                    for y in c[1] - BELOW..=c[1] + ABOVE {
                        let s = (x ^ y ^ z).rem_euclid(64) as u32;
                        let _ = world.set(x, y, z, horizon_world::registry::BlockStateId(s));
                    }
                }
            }
        }
        Self { ring, world }
    }

    /// The window of the flags at `ticks`, made as the recorder makes it with `log` writes of the
    /// level since its start (inside its bounds, outside its box), and how long that took.
    fn window(
        mut self,
        config: &RecorderConfig,
        ticks: impl Iterator<Item = u64>,
        log: usize,
    ) -> (Window, std::time::Duration, crate::world::World) {
        for tick in ticks {
            self.ring.trigger("prediction", tick, config, None);
        }
        let open = self.ring.open.take().unwrap();
        let (send, _windows) = std::sync::mpsc::sync_channel(1);
        let mut r = Recorder::with_sender(config.clone(), send);
        let d = r.dim("minecraft:overworld");
        r.rings.insert(1, self.ring);
        for i in 0..log {
            r.writes.push_back(BlockWrite {
                seq: i as u64,
                dim: d,
                at: [
                    (i * 7_919 % 3_000) as i32,
                    300,
                    (i * 104_729 % 3_000) as i32,
                ],
                old: 0,
                new: 1,
            });
        }
        let world = self.world;
        let level = Level {
            dim: "minecraft:overworld",
            world: &world,
        };
        let name = |s: u32| Some((format!("minecraft:b{s}"), vec![("n".into(), s.to_string())]));
        let began = std::time::Instant::now();
        let w = r.window(1, d, &level, &open, &name, None).unwrap();
        let made = began.elapsed();
        (w, made, world)
    }
}

/// Each block of a window once, as it is in the level.
fn blocks_as_in(w: &Window, world: &crate::world::World) {
    let mut seen = FxHashSet::default();
    for &(p, i) in &w.blocks.start {
        assert!(seen.insert(p), "{p:?} twice");
        let s = world.block(p[0], p[1], p[2]).0;
        assert_eq!(w.blocks.palette[i as usize].0, format!("minecraft:b{s}"));
    }
}

/// A path whose boxes take more than [`BOX_BLOCKS`] keeps its end: the window starts at a later
/// keyframe, complete, its trigger in it. One whose trigger itself is too far back keeps its start
/// and is incomplete. `ANTICHEAT_RECORDER_COST=1` prints what the largest costs the game thread to
/// make, and the writer's to pack.
#[test]
#[ignore = "daily"]
fn a_path_too_long_for_its_box_keeps_its_end() {
    let config = config();
    let end = u64::from(config.max_seconds) * TICKS;
    let (w, _, world) = Flight::new(&config).window(&config, std::iter::once(end - 200), 0);
    assert!(w.blocks.complete);
    assert!(w.blocks.start.len() <= BOX_BLOCKS);
    assert!(
        (end - 600..=end - 200).contains(&w.keyframe.tick),
        "{}",
        w.keyframe.tick
    );
    blocks_as_in(&w, &world);
    // Every place the window's turns pass has its blocks.
    let at: FxHashSet<[i32; 3]> = w.blocks.start.iter().map(|&(p, _)| p).collect();
    for tick in w.keyframe.tick..end {
        let t = tick as f64;
        let p = [t * 2.5, 70.0 + (tick % 40) as f64 * 0.5, t * 2.5].map(|v| v.floor() as i32);
        assert!(at.contains(&p), "tick {tick}");
    }

    let ticks = (u64::from(config.before_seconds) * TICKS..end).step_by(100);
    // With the log full of the level's writes elsewhere, as on a busy server.
    let (w, made, world) = Flight::new(&config).window(&config, ticks, WRITES_KEPT);
    assert!(!w.blocks.complete, "a box cut short is not complete");
    assert_eq!(w.keyframe.tick, 0);
    let n = w.blocks.start.len();
    assert!((BOX_BLOCKS - 8..=BOX_BLOCKS).contains(&n), "{n}");
    blocks_as_in(&w, &world);
    let began = std::time::Instant::now();
    let bytes = w.to_bytes().unwrap().len();
    let packed = began.elapsed();
    if std::env::var("ANTICHEAT_RECORDER_COST").is_ok_and(|v| v == "1") {
        println!(
            "largest window: {n} blocks, {WRITES_KEPT} writes in the log, made in {made:?} on the game thread, {bytes} bytes packed in {packed:?} on the writer's"
        );
    }
}

/// A turn of several ticks (a client catching up) has the way its body went in all of them in its
/// window's box, a block apart, not only where the client said it started and ended.
#[test]
fn a_turn_of_several_ticks_has_its_whole_way_in_the_box() {
    use crate::lan::prediction::Played;
    use crate::lan::prediction::turn::{Turn, Turned};
    let dim = "minecraft:overworld";
    let (send, _windows) = std::sync::mpsc::sync_channel(1);
    let mut r = Recorder::with_sender(config(), send);
    let mut ring = Ring::new(1, "p", dim);
    ring.keyframe(keyframe(0, 10), false);
    r.rings.insert(1, ring);
    let played = |x: f64| Played {
        offset: 0.0,
        candidate: 0,
        ground: true,
        off: [0.0; 3],
        moved: 10.0,
        client: [10.0, 0.0, 0.0],
        state: 0,
        input: 0,
        at: [x, 70.0, 0.5],
        velocity: [10.0, 0.0, 0.0],
    };
    let step = Step {
        seq: 0,
        tick: 1,
        ops: Vec::new(),
        turn: Turn {
            held: false,
            waiting: false,
            position: [0.5, 70.0, 0.5],
            tolerance: 0.03,
            blatant_speed: 0.25,
        },
        sync: crate::lan::prediction::window::Sync::default(),
        mod_boxes: Vec::new(),
        server: None,
        over: None,
        turned: Turned {
            fresh: false,
            plays: 3,
        },
        played: vec![played(10.5), played(20.5), played(30.5)],
        excuse: None,
    };
    // Where the body went, which the client's word needn't be.
    let ways = [0.5, 10.5, 20.5].map(|x| ([[x, 70.0, 0.5], [x + 10.0, 70.0, 0.5]], 0));
    r.after_turn(1, 1, 1, &step, &ways, &[], &[]);
    let config = r.config.clone();
    let ring = r.rings.get_mut(&1).unwrap();
    ring.trigger("prediction", 1, &config, None);
    let open = ring.open.take().unwrap();
    let d = r.dim(dim);
    let world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    let level = Level { dim, world: &world };
    let name = |_: u32| Some(("minecraft:air".to_owned(), Vec::new()));
    let w = r.window(1, d, &level, &open, &name, None).unwrap();
    let start: FxHashSet<[i32; 3]> = w.blocks.start.iter().map(|s| s.0).collect();
    for x in 0..=30 {
        assert!(start.contains(&[x, 70, 0]), "{x}");
    }
    assert!(!r.rings[&1].take(&open).unwrap().gap, "no gap");

    // A tick farther than a body goes: its ends only, and the blocks not all known.
    let ring = r.rings.get_mut(&1).unwrap();
    let mut last = [i32::MIN; 3];
    ring.way(2, 2, [[0.5, 70.0, 0.5], [1e6, 70.0, 0.5]], &mut last);
    ring.trigger("prediction", 2, &config, None);
    let open = ring.open.take().unwrap();
    assert!(r.rings[&1].take(&open).unwrap().gap, "a gap");
}

/// A box a collision looked through is kept as places whose blocks cover every block its scan
/// visits; an ordinary tick's, which the blocks around its ends cover, adds none; one too big for a
/// window's box leaves its blocks incomplete.
#[test]
fn a_collisions_box_is_kept_unless_covered_or_too_big() {
    use horizon_core::geometry::Vec3;
    let mut ring = Ring::new(1, "p", "minecraft:overworld");
    ring.keyframe(keyframe(0, 10), false);
    let at = [8.5, 70.0, 8.5];
    let ends = |to: [f64; 3]| [at, to].map(|p| margin(p.map(|v| v.floor() as i32)));
    let body = Aabb::new(Vec3::new(8.2, 70.0, 8.2), Vec3::new(8.8, 71.8, 8.8));
    let step = Vec3::new(0.0, 0.6, 0.0);
    let swept = |by: Vec3| body.expand_towards(by).expand_towards(step);
    let walk = swept(Vec3::new(0.2, -0.08, 0.1));
    ring.read(0, 0, walk, &ends([8.7, 70.0, 8.6]));
    assert!(ring.segments[0].turns.is_empty(), "a walking tick's box");

    // A fast move stopped along x by a wall, the move along z going on.
    let read = swept(Vec3::new(12.0, 0.0, 11.0));
    ring.read(1, 1, read, &ends([14.7, 70.0, 19.5]));
    let places: Vec<Cells> = ring.segments[0]
        .turns
        .iter()
        .map(|t| margin(t.2[0].map(|v| v.floor() as i32)))
        .collect();
    let cells = scanned(read).unwrap();
    for x in cells[0][0]..=cells[0][1] {
        for y in cells[1][0]..=cells[1][1] {
            for z in cells[2][0]..=cells[2][1] {
                let kept = places.iter().any(|m| {
                    [x, y, z]
                        .iter()
                        .zip(m)
                        .all(|(&v, &[lo, hi])| (lo..=hi).contains(&v))
                });
                assert!(kept, "{:?} not kept", [x, y, z]);
            }
        }
    }
    assert!(!ring.segments[0].gap);

    let kept = ring.segments[0].turns.len();
    ring.read(2, 2, swept(Vec3::new(200.0, 0.0, 200.0)), &ends(at));
    assert_eq!(ring.segments[0].turns.len(), kept);
    assert!(ring.segments[0].gap, "too big a box");

    // So many blocks that their count overflows an i64, each side short of `scanned`'s cap: the
    // same.
    let mut ring = Ring::new(1, "p", "minecraft:overworld");
    ring.keyframe(keyframe(0, 10), false);
    let vast = Aabb::new(Vec3::new(-9e8, -9e8, -9e8), Vec3::new(9e8, 9e8, 9e8));
    ring.read(0, 0, vast, &ends(at));
    assert!(ring.segments[0].turns.is_empty());
    assert!(ring.segments[0].gap, "a box past counting");
}

/// Writes and chunks put in whole anywhere reach a window whose path comes there later. A block
/// written before the path reached its chunk starts as it was, its change in the window; a chunk
/// put in whole before the turns reach it starts as they found it; one put in whole after they did
/// leaves the window incomplete. What no ring reaches back to is forgotten.
#[test]
fn blocks_changed_before_the_path_reaches_them_are_in_its_window() {
    use horizon_world::registry::BlockStateId as S;
    use std::sync::Arc;
    let dim = "minecraft:overworld";
    let far = [72, 70, 8];
    let reload = |world: &mut crate::world::World, state: Option<u32>| {
        let mut chunk = (**world.chunks.get(&(4, 0)).unwrap()).clone();
        if let Some(state) = state {
            chunk.set(far[0] & 15, far[1], far[2] & 15, state);
        }
        world.chunks.insert((4, 0), Arc::new(chunk));
    };
    // `put_in`: the chunk there put in whole at this tick, with this block there.
    let run = |put_in: Option<(u64, Option<u32>)>| {
        let (send, _windows) = std::sync::mpsc::sync_channel(1);
        let mut r = Recorder::with_sender(config(), send);
        let mut world = crate::world::World::new(S(0), 0);
        for cx in -1..=5 {
            for cz in -1..=1 {
                let chunk = crate::chunk::Chunk::empty(cx, cz);
                world.chunks.insert((cx, cz), Arc::new(chunk));
            }
        }
        // The lists on.
        r.heard_blocks(dim, &mut world);
        let mut ring = Ring::new(1, "p", dim);
        ring.keyframe(
            Keyframe {
                seq: r.seq,
                ..keyframe(0, 10)
            },
            false,
        );
        r.rings.insert(1, ring);
        // Near the origin for two seconds, then at the far block's chunk.
        for tick in 0..80 {
            if tick == 10 {
                world.set(far[0], far[1], far[2], S(1)).unwrap();
            }
            if let Some((at, state)) = put_in
                && at == tick
            {
                reload(&mut world, state);
            }
            r.heard_blocks(dim, &mut world);
            let x = if tick < 40 { 8.5 } else { 72.5 };
            let seq = r.seq;
            let ring = r.rings.get_mut(&1).unwrap();
            ring.push(seq, tick, [[x, 70.0, 8.5]; 2], &[1]);
            r.seq += 1;
        }
        let config = r.config.clone();
        let ring = r.rings.get_mut(&1).unwrap();
        ring.trigger("prediction", 79, &config, None);
        let open = ring.open.take().unwrap();
        let d = r.dim(dim);
        let level = Level { dim, world: &world };
        let name = |s: u32| Some((format!("b{s}"), Vec::new()));
        let w = r.window(1, d, &level, &open, &name, None).unwrap();
        (w, r)
    };
    let at_far = |w: &Window| {
        let start = w.blocks.start.iter().find(|s| s.0 == far).unwrap().1;
        let changes: Vec<&str> = w
            .blocks
            .changes
            .iter()
            .filter(|c| c.1 == far)
            .map(|c| w.blocks.palette[c.2 as usize].0.as_str())
            .collect();
        (
            w.blocks.palette[start as usize].0.as_str().to_owned(),
            changes.join(","),
        )
    };

    let (w, _) = run(None);
    assert!(w.blocks.complete);
    assert_eq!(at_far(&w), ("b0".to_owned(), "b1".to_owned()));
    // Put in whole before the turns reach it: as they found it, the write before it gone.
    let (w, _) = run(Some((20, Some(2))));
    assert!(w.blocks.complete);
    assert_eq!(at_far(&w), ("b2".to_owned(), String::new()));
    // After they did: what they read there is lost.
    let (w, mut r) = run(Some((60, None)));
    assert!(!w.blocks.complete);

    assert!(!r.writes.is_empty() && !r.lost.is_empty());
    r.rings.clear();
    r.tick_end(80, &[], |_| false, |_| None);
    assert!(r.writes.is_empty() && r.lost.is_empty());
}

/// A write and then its chunk put in whole, heard together: the chunk as put in counts and the
/// write before it doesn't; the other way around, the write after it counts.
#[test]
fn a_write_and_a_chunk_put_in_whole_keep_their_order() {
    use horizon_world::registry::BlockStateId as S;
    use std::sync::Arc;
    let dim = "minecraft:overworld";
    let at = [8, 70, 8];
    let run = |write_first: bool| {
        let (send, _windows) = std::sync::mpsc::sync_channel(1);
        let mut r = Recorder::with_sender(config(), send);
        let mut world = crate::world::World::new(S(0), 0);
        for cx in -1..=5 {
            for cz in -1..=1 {
                let chunk = crate::chunk::Chunk::empty(cx, cz);
                world.chunks.insert((cx, cz), Arc::new(chunk));
            }
        }
        r.heard_blocks(dim, &mut world);
        let mut ring = Ring::new(1, "p", dim);
        ring.keyframe(
            Keyframe {
                seq: r.seq,
                ..keyframe(0, 10)
            },
            false,
        );
        r.rings.insert(1, ring);
        // Away from the block's chunk, then at it.
        for tick in 0..40 {
            if tick == 10 {
                let write = |world: &mut crate::world::World| {
                    world.set(at[0], at[1], at[2], S(1)).unwrap();
                };
                let reload = |world: &mut crate::world::World| {
                    let mut chunk = (**world.chunks.get(&(0, 0)).unwrap()).clone();
                    chunk.set(at[0] & 15, at[1], at[2] & 15, 2);
                    world.chunks.insert((0, 0), Arc::new(chunk));
                };
                if write_first {
                    write(&mut world);
                    reload(&mut world);
                } else {
                    reload(&mut world);
                    write(&mut world);
                }
            }
            r.heard_blocks(dim, &mut world);
            let x = if tick < 20 { 72.5 } else { 8.5 };
            let seq = r.seq;
            r.rings
                .get_mut(&1)
                .unwrap()
                .push(seq, tick, [[x, 70.0, 8.5]; 2], &[1]);
            r.seq += 1;
        }
        let config = r.config.clone();
        let ring = r.rings.get_mut(&1).unwrap();
        ring.trigger("prediction", 39, &config, None);
        let open = ring.open.take().unwrap();
        let d = r.dim(dim);
        let level = Level { dim, world: &world };
        let name = |s: u32| Some((format!("b{s}"), Vec::new()));
        let w = r.window(1, d, &level, &open, &name, None).unwrap();
        assert!(w.blocks.complete);
        let start = w.blocks.start.iter().find(|s| s.0 == at).unwrap().1;
        let changes: Vec<&str> = w
            .blocks
            .changes
            .iter()
            .filter(|c| c.1 == at)
            .map(|c| w.blocks.palette[c.2 as usize].0.as_str())
            .collect();
        (
            w.blocks.palette[start as usize].0.clone(),
            changes.join(","),
        )
    };
    assert_eq!(run(true), ("b2".to_owned(), String::new()));
    assert_eq!(run(false), ("b2".to_owned(), "b1".to_owned()));
}

/// Ranges of y join where they meet or overlap, and count only what they add.
#[test]
fn a_columns_ranges_join() {
    let mut ys = Vec::new();
    assert_eq!(merge(&mut ys, [0, 7]), 8);
    assert_eq!(merge(&mut ys, [20, 27]), 8);
    assert_eq!(merge(&mut ys, [4, 11]), 4);
    assert_eq!(merge(&mut ys, [12, 19]), 8);
    assert_eq!(ys, vec![[0, 27]]);
    assert_eq!(merge(&mut ys, [-10, -3]), 8);
    assert_eq!(merge(&mut ys, [3, 9]), 0);
    assert_eq!(ys, vec![[-10, -3], [0, 27]]);
}

#[path = "recorder_pvp_tests.rs"]
mod pvp_tests;
