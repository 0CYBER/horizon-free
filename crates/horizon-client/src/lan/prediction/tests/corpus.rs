//! A live server's `anticheat.log` played through the blatant check as it is compiled here: every
//! tick the log holds goes through [`is_gross_ground_speed`] and [`is_gross_air_fly`], and what they
//! flag through [`horizon_anticheat::Player::flag`], under the thresholds the server ran with.
//!
//! The log holds what the server's replay made of each flagged tick (its offset, the client's move,
//! the replayed body's state), not the tick's inputs. So this tells what a change to the rules or
//! the thresholds would have done to those players, and nothing of a change to the replay itself.
//!
//! ```sh
//! ANTICHEAT_CORPUS_LOG=/path/to/anticheat.log \
//!   cargo test -p horizon-client-lib --no-default-features --lib \
//!   lan::prediction::tests::corpus -- --nocapture
//! ```
//!
//! `ANTICHEAT_CORPUS_SINCE="2026-11-28 16:44:40"` leaves out the lines before a restart,
//! `ANTICHEAT_CORPUS_WATCH=name,name` adds those players to the table whatever they did,
//! `ANTICHEAT_CORPUS_CLEAN=name,name` fails the run when one of them is sent back or kicked,
//! `ANTICHEAT_CORPUS_SHOW=name,name` lists the lines of those players the rules call gross,
//! `ANTICHEAT_CORPUS_REPORT=/path` also writes the report there, and
//! `ANTICHEAT_CORPUS_KICK=28 ANTICHEAT_CORPUS_DECAY=0.3` play the ticks under another build's
//! `kick` and `decay` (the server's own lines then differ from the levels counted here).

use super::*;
use horizon_anticheat::{Check, Config, Player};
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

/// The season 2 server's `[anticheat.blatant]`, with the `kick` and `decay` asked for if any.
fn live() -> Config {
    let asked = |variable: &str, default: f32| {
        std::env::var(variable).map_or(default, |v| v.parse().unwrap())
    };
    let mut c = Config::default();
    c.blatant.mode = horizon_anticheat::CheckMode::FlagAndTemporaryRestriction;
    c.blatant.restrict = 12.0;
    c.blatant.alert = asked("ANTICHEAT_CORPUS_KICK", 35.0);
    c.blatant.min_samples = 1;
    c.blatant.decay = asked("ANTICHEAT_CORPUS_DECAY", 1.0);
    c.blatant.speed = 0.25;
    // `ANTICHEAT_CORPUS_SHADOW=kick,decay,ticks,window_s`: the shadow score's settings.
    if let Ok(shadow) = std::env::var("ANTICHEAT_CORPUS_SHADOW") {
        let v: Vec<f32> = shadow
            .split(',')
            .map(|v| v.trim().parse().unwrap())
            .collect();
        c.blatant.shadow_kick = v[0];
        c.blatant.shadow_decay = v[1];
        c.blatant.shadow_ticks = v[2] as u32;
        c.blatant.shadow_window_s = v[3] as u32;
    }
    c
}

/// What `Hub::position_change` weighs a move the blatant check refuses.
const MOVED_TOO_QUICKLY: f32 = 15.0;

/// One line: `[2026-11-29 06:23:44] Name failed check (VL 1.0): what it saw`.
struct Line<'a> {
    when: &'a str,
    /// Seconds, counted from some day: only the time between two lines matters.
    seconds: i64,
    name: &'a str,
    check: &'a str,
    vl: f32,
    saw: &'a str,
}

fn line(text: &str) -> Option<Line<'_>> {
    let (when, rest) = text.strip_prefix('[')?.split_once("] ")?;
    let (name, rest) = rest.split_once(" failed ")?;
    let (check, rest) = rest.split_once(" (VL ")?;
    let (vl, saw) = rest.split_once("): ")?;
    let n = |at: std::ops::Range<usize>| when.get(at)?.parse::<i64>().ok();
    let (year, month, day) = (n(0..4)?, n(5..7)?, n(8..10)?);
    // Days since a March 1st, leap days counted (a civil date's day number).
    let year = if month <= 2 { year - 1 } else { year };
    let months = if month > 2 { month - 3 } else { month + 9 };
    let days = year * 365 + year / 4 - year / 100 + year / 400 + (153 * months + 2) / 5 + day;
    let seconds = days * 86_400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?;
    Some(Line {
        when,
        seconds,
        name,
        check,
        vl: vl.parse().ok()?,
        saw,
    })
}

fn three(text: &str) -> Option<[f64; 3]> {
    let mut numbers = text.split_whitespace().map(str::parse::<f64>);
    let three = [
        numbers.next()?.ok()?,
        numbers.next()?.ok()?,
        numbers.next()?.ok()?,
    ];
    numbers.next().is_none().then_some(three)
}

/// The tick a line tells of ([`Played::describe`]), how many ticks the line stands for, and what
/// was done about it (`, sent back`).
fn tick(saw: &str) -> Option<(u32, Played, &str)> {
    let (_, rest) = saw.split_once(" (")?;
    let (count, rest) = rest.split_once(" tick")?;
    let (_, rest) = rest.split_once("; off ")?;
    let (off, rest) = rest.split_once(", moved ")?;
    let (moved, rest) = rest.split_once(", client ")?;
    let (client, rest) = rest.split_once(", ")?;
    let (state, rest) = rest.split_once(", keys ")?;
    let (keys, rest) = rest.split_once(", at ")?;
    let (at, rest) = rest.split_once(", velocity ")?;
    let (velocity, rest) = rest.split_once(", dim ")?;
    let (_, done) = rest.split_once(')')?;
    let off = three(off)?;
    let bits = |words: &str, names: &[(&str, u8)]| {
        words
            .split_whitespace()
            .filter_map(|word| names.iter().find(|(name, _)| *name == word))
            .fold(0, |bits, (_, bit)| bits | bit)
    };
    let state = bits(
        state,
        &[
            ("ground", Played::GROUND),
            ("water", Played::WATER),
            ("gliding", Played::GLIDING),
            ("sprinting", Played::SPRINTING),
            ("sneaking", Played::SNEAKING),
            ("swimming", Played::SWIMMING),
            ("flying", Played::FLYING),
            ("riding", Played::RIDING),
        ],
    );
    let input = bits(
        keys,
        &[
            ("forward", 1),
            ("backward", 2),
            ("left", 4),
            ("right", 8),
            ("jump", 16),
            ("shift", 32),
            ("sprint", 64),
        ],
    );
    let played = Played {
        offset: (off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt(),
        candidate: 0,
        ground: true,
        off,
        moved: moved.parse().ok()?,
        client: three(client)?,
        state,
        input,
        at: three(at)?,
        velocity: three(velocity)?,
    };
    Some((count.parse().ok()?, played, done))
}

/// The client's and the replay's distance across in a tick.
fn across(p: &Played) -> (f64, f64) {
    (
        p.client[0].hypot(p.client[2]),
        (p.client[0] - p.off[0]).hypot(p.client[2] - p.off[2]),
    )
}

/// Why a tick landed off the replay, as far as the line tells.
fn cause(p: &Played) -> &'static str {
    let (client, replay) = across(p);
    let (faster, off_across, up) = (client - replay, p.off[0].hypot(p.off[2]), p.off[1]);
    let has = |bit: u8| p.state & bit != 0;
    let key = |bit: u8| p.input & bit != 0;
    let level = up.abs() < 0.002;
    if has(Played::RIDING) {
        "riding"
    } else if has(Played::GLIDING) {
        "gliding (elytra): the glide's own drift, fireworks and landings"
    } else if has(Played::FLYING) {
        "flying (creative flight)"
    } else if has(Played::WATER | Played::SWIMMING) {
        "in water: swimming, currents, bubble columns"
    } else if !has(Played::SPRINTING) && key(1) && faster > 0.03 && level {
        if has(Played::GROUND) && (1.15..=1.65).contains(&(client / replay.max(1.0e-9))) {
            "sprint the replay doesn't play: on the ground at about 1.3 times the replay's walk"
        } else {
            "sprint the replay doesn't play: its jump boost and the air ticks after it"
        }
    } else if has(Played::SNEAKING) && faster > 0.03 && level {
        "sneaking faster than the replay sneaks (Swift Sneak)"
    } else if level && off_across >= 0.03 {
        if p.input & 0b1111 == 0 && faster > 0.03 {
            "moved with no direction key: a push, a slide or a knockback the replay doesn't have"
        } else if faster > 0.03 && has(Played::GROUND) {
            "faster on the ground with the same sprint: speed the replay doesn't have (effect, block, push)"
        } else if faster > 0.03 {
            "faster in the air with the same sprint: a takeoff or push the replay missed, carried on"
        } else if faster < -0.03 && client < 0.4 * replay {
            "much slower than the replay: an item use or block the replay doesn't slow for"
        } else if faster < -0.03 {
            "slower than the replay: a sprint or speed the client no longer has"
        } else {
            "same speed, another direction: a turn or strafe a tick apart"
        }
    } else if !level && off_across < 0.03 {
        if (up.abs() - 3.92).abs() < 0.01 {
            "up and down: the replay falls at full speed where the client stands still"
        } else if up > 0.0 && p.client[1].abs() < 0.002 {
            "up and down: the client stands where the replay falls (a block the server doesn't have)"
        } else if up > 0.0 && key(16) && has(Played::GROUND) && (up - p.client[1]).abs() < 0.002 {
            "up and down: a jump the replay didn't make (its ten-tick wait, or no ground)"
        } else {
            "up and down: a jump, step or fall a little apart"
        }
    } else if !level {
        "across and up at once: a step, a jump with a push, a collision played differently"
    } else {
        "within tolerance on each axis"
    }
}

/// One player's part of the log.
#[derive(Default)]
struct Row {
    /// Lines of `prediction` with a tick, and those of unanswered pings.
    prediction: u32,
    unanswered: u32,
    prediction_vl: f32,
    /// Ticks of those lines the rules compiled here call gross.
    gross_ground: u32,
    gross_air: u32,
    /// The replay's count of how far the player has slid ([`is_slide`]), and the second of the
    /// line it was last counted at.
    slid: f64,
    slid_at: Option<i64>,
    /// Those ticks through `Player::flag`, each weighing 1.
    again: Player,
    again_vl: f32,
    again_setbacks: u32,
    again_kicks: u32,
    /// The server's own `blatant` lines: as logged, and their weights through `Player::flag`.
    blatant: u32,
    blatant_moved: u32,
    blatant_vl: f32,
    blatant_setbacks: u32,
    blatant_kicks: u32,
    oracle: Player,
    /// The server's `blatant` lines through the shadow score: their gross ticks, those ticks'
    /// severities added up, its would-be kicks by level and by count, and the first one's time.
    shadow: horizon_anticheat::shadow::Shadow,
    shadow_ticks: u32,
    shadow_weight: f32,
    would_level: u32,
    would_count: u32,
    would_first: Option<String>,
    /// `ground` and `timer`, as logged.
    ground: u32,
    ground_dropped: u32,
    ground_kicks: u32,
    timer: u32,
}

/// Does nothing without `ANTICHEAT_CORPUS_LOG`, the path of the log to read.
#[test]
fn a_live_log_played_through_the_blatant_rules() {
    let Ok(path) = std::env::var("ANTICHEAT_CORPUS_LOG") else {
        return;
    };
    let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
    let since = std::env::var("ANTICHEAT_CORPUS_SINCE").unwrap_or_default();
    let names = |variable: &str| -> Vec<String> {
        std::env::var(variable)
            .map(|v| v.split(',').map(|s| s.trim().to_owned()).collect())
            .unwrap_or_default()
    };
    let config = live();
    let speed = config.blatant.speed;
    let mut rows: BTreeMap<&str, Row> = BTreeMap::new();
    let mut first = None;
    let (mut lines, mut unread) = (0u32, 0u32);
    // The ticks of the server's `blatant` lines, to tell which gross ticks it flagged itself.
    let mut flagged: HashSet<(&str, &str, [u64; 3])> = HashSet::new();
    let mut causes: BTreeMap<&'static str, (u32, HashSet<&str>, Vec<f64>)> = BTreeMap::new();
    // The server's lines against the rules and levels compiled here.
    let (mut confirmed, mut denied, mut borderline) = (0u32, 0u32, 0u32);
    let (mut levels_agree, mut levels_differ, mut sessions) = (0u32, 0u32, 0u32);
    let (mut actions_agree, mut actions_differ) = (0u32, 0u32);
    let mut differing = Vec::new();
    let show = names("ANTICHEAT_CORPUS_SHOW");
    let mut shown: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let at_bits = |p: &Played| p.at.map(f64::to_bits);
    for text in text.lines() {
        let Some(l) = line(text) else {
            unread += u32::from(!text.trim().is_empty());
            continue;
        };
        if l.when < since.as_str() {
            continue;
        }
        lines += 1;
        let start = *first.get_or_insert(l.seconds);
        // `Player::flag` counts a server tick as a twentieth of a second.
        let server_tick = u64::try_from(l.seconds - start).unwrap_or(0) * 20;
        let row = rows.entry(l.name).or_default();
        let played = tick(l.saw);
        match l.check {
            "prediction" => {
                let Some((_, p, _)) = played else {
                    row.unanswered += 1;
                    continue;
                };
                row.prediction += 1;
                row.prediction_vl = row.prediction_vl.max(l.vl);
                let entry = causes.entry(cause(&p)).or_default();
                entry.0 += 1;
                entry.1.insert(l.name);
                entry.2.push(p.offset);
                // The log holds the ticks that landed off, not the ones between them: what came
                // back of a slide is counted by the seconds between two lines.
                let since_slide =
                    (l.seconds - row.slid_at.replace(l.seconds).unwrap_or(l.seconds)).max(0) as f64;
                row.slid = (row.slid - since_slide * 20.0 * SLIDE_BACK).max(0.0);
                let ground = is_gross_ground_speed(&p, speed) && !is_slide(&p, &mut row.slid);
                let air = !ground && is_gross_air_fly(&p, speed);
                row.gross_ground += u32::from(ground);
                row.gross_air += u32::from(air);
                if (ground || air) && show.iter().any(|name| name == l.name) {
                    let kind = if air { "air" } else { "ground" };
                    shown
                        .entry(l.name)
                        .or_default()
                        .push(format!("{kind}: {text}"));
                }
                if ground || air {
                    let v = row.again.flag(&config, Check::Blatant, 1.0, server_tick);
                    row.again_vl = row.again_vl.max(v.vl);
                    row.again_setbacks += u32::from(v.restrict && !v.alert);
                    if v.alert {
                        row.again_kicks += 1;
                        row.again = Player::default();
                    }
                }
            }
            "blatant" => {
                row.blatant += 1;
                row.blatant_vl = row.blatant_vl.max(l.vl);
                let (sent_back, kicked) =
                    (l.saw.ends_with(", sent back"), l.saw.contains(", kicked"));
                row.blatant_setbacks += u32::from(sent_back);
                row.blatant_kicks += u32::from(kicked);
                let weight = match played {
                    Some((count, p, _)) => {
                        flagged.insert((l.when, l.name, at_bits(&p)));
                        let ground = is_gross_ground_speed(&p, speed);
                        let air = is_gross_air_fly(&p, speed);
                        // The line rounds to a thousandth: a tick that close to a threshold may
                        // read as on either side of it.
                        let (client, replay) = across(&p);
                        let near = (client - replay - speed).abs() < 0.0015
                            || (p.off[0].hypot(p.off[2]) - 0.22).abs() < 0.0015;
                        if ground || air {
                            confirmed += 1;
                        } else if near {
                            borderline += 1;
                        } else {
                            denied += 1;
                            differing.push(format!("not gross here: {text}"));
                        }
                        count as f32
                    }
                    None => {
                        // A move `Hub::position_change` refused (a vertical jump, a teleport's
                        // distance): no replayed tick, and it weighs 15 in both counts.
                        row.blatant_moved += 1;
                        let v =
                            row.again
                                .flag(&config, Check::Blatant, MOVED_TOO_QUICKLY, server_tick);
                        row.again_vl = row.again_vl.max(v.vl);
                        row.again_setbacks += u32::from(v.restrict && !v.alert);
                        MOVED_TOO_QUICKLY
                    }
                };
                // The shadow score weighs the line's gross ticks as its worst one (nearly every
                // line holds one), and a refused move as the most a tick weighs.
                let (gross, severity) = match played {
                    Some((count, p, _)) => (count, count as f32 * gross_severity(&p, speed)),
                    None => (1, 5.0),
                };
                row.shadow_ticks += gross;
                row.shadow_weight += severity;
                if let Some(would) = row
                    .shadow
                    .add(&config.blatant, gross, severity, server_tick)
                {
                    row.would_level += u32::from(would.by_level);
                    row.would_count += u32::from(would.by_count);
                    row.would_first.get_or_insert_with(|| l.when.to_owned());
                }
                // The log's seconds are whole: a level may read up to a second's decay apart.
                let within = |vl: f32| (vl - l.vl).abs() <= config.blatant.decay + 0.06;
                let mut v = row
                    .oracle
                    .clone()
                    .flag(&config, Check::Blatant, weight, server_tick);
                if within(v.vl) {
                    row.oracle
                        .flag(&config, Check::Blatant, weight, server_tick);
                } else {
                    // The player came back since (a new session starts from 0), or the log lost
                    // lines: go on from the level the server had.
                    let mut fresh = Player::default();
                    v = fresh.flag(&config, Check::Blatant, weight, server_tick);
                    if within(v.vl) {
                        sessions += 1;
                    } else {
                        levels_differ += 1;
                        differing.push(format!("level {} here: {text}", v.vl));
                        v = fresh.flag(
                            &config,
                            Check::Blatant,
                            (l.vl - v.vl).max(0.0),
                            server_tick,
                        );
                    }
                    row.oracle = fresh;
                }
                levels_agree += u32::from(within(v.vl));
                // A level a second's decay from a threshold may fall on either side of it.
                let near = |threshold: f32| (l.vl - threshold).abs() <= config.blatant.decay + 0.06;
                if (v.restrict && !v.alert) == sent_back && v.alert == kicked {
                    actions_agree += 1;
                } else if near(config.blatant.restrict) || near(config.blatant.alert) {
                    borderline += 1;
                } else {
                    actions_differ += 1;
                    differing.push(format!("action differs here ({v:?}): {text}"));
                }
                if kicked {
                    row.oracle = Player::default();
                    row.again = Player::default();
                    row.shadow = Default::default();
                }
            }
            "ground" => {
                row.ground += 1;
                row.ground_dropped += u32::from(l.saw.ends_with(", claim dropped"));
                row.ground_kicks += u32::from(l.saw.contains(", kicked"));
            }
            "timer" => row.timer += 1,
            _ => {}
        }
    }
    // Gross ticks of `prediction` lines the server's own `blatant` lines don't hold.
    let mut unflagged = 0u32;
    for text in text.lines() {
        let Some(l) = line(text).filter(|l| l.check == "prediction" && l.when >= since.as_str())
        else {
            continue;
        };
        if let Some((_, p, _)) = tick(l.saw)
            && (is_gross_ground_speed(&p, speed) || is_gross_air_fly(&p, speed))
            && !flagged.contains(&(l.when, l.name, at_bits(&p)))
        {
            unflagged += 1;
        }
    }

    let mut report = String::new();
    let _ = writeln!(
        report,
        "{path}: {lines} lines since {since:?} ({unread} not read), {} players",
        rows.len()
    );
    let total = |f: fn(&Row) -> u32| rows.values().map(f).sum::<u32>();
    let _ = writeln!(
        report,
        "prediction: {} ticks and {} of unanswered pings; blatant: {} ({} of refused moves); ground: {}; timer: {}",
        total(|r| r.prediction),
        total(|r| r.unanswered),
        total(|r| r.blatant),
        total(|r| r.blatant_moved),
        total(|r| r.ground),
        total(|r| r.timer),
    );
    let _ = writeln!(
        report,
        "\nthe server's blatant lines against the rules compiled here: {confirmed} gross, {denied} not gross, {borderline} within the log's rounding of a threshold;\nlevels: {levels_agree} agree, {levels_differ} differ, {sessions} start a new session; actions: {actions_agree} agree, {actions_differ} differ;\ngross ticks of prediction lines with no blatant line of the server's: {unflagged}"
    );
    for line in differing.iter().take(12) {
        let _ = writeln!(report, "  {line}");
    }

    let watch = names("ANTICHEAT_CORPUS_WATCH");
    let clean = names("ANTICHEAT_CORPUS_CLEAN");
    let _ = writeln!(
        report,
        "\nplayers the blatant check flagged or acted on, by the server's highest level (logged: the server's own lines; here: the prediction lines' ticks through the rules compiled here, each weighing 1)\n{:<20} {:>7} {:>7} {:>6} | {:>6} {:>6} {:>5} {:>5} | {:>6} {:>4} {:>6} {:>5} {:>5} | {:>6} {:>5} {:>5} {:>5}",
        "player",
        "pred",
        "predVL",
        "pings",
        "logged",
        "maxVL",
        "back",
        "kick",
        "ground",
        "air",
        "maxVL",
        "back",
        "kick",
        "ground",
        "drop",
        "kick",
        "timer"
    );
    let mut order: Vec<(&str, &Row)> = rows.iter().map(|(name, row)| (*name, row)).collect();
    order.sort_by(|a, b| {
        (
            b.1.blatant_kicks,
            b.1.blatant_setbacks,
            b.1.blatant_vl.max(b.1.again_vl),
        )
            .partial_cmp(&(
                a.1.blatant_kicks,
                a.1.blatant_setbacks,
                a.1.blatant_vl.max(a.1.again_vl),
            ))
            .unwrap()
    });
    for (name, row) in &order {
        let listed = row.blatant > 0
            || row.gross_ground + row.gross_air > 0
            || watch.iter().chain(&clean).any(|w| w == name);
        if !listed {
            continue;
        }
        let _ = writeln!(
            report,
            "{:<20} {:>7} {:>7.1} {:>6} | {:>6} {:>6.1} {:>5} {:>5} | {:>6} {:>4} {:>6.1} {:>5} {:>5} | {:>6} {:>5} {:>5} {:>5}",
            name,
            row.prediction,
            row.prediction_vl,
            row.unanswered,
            row.blatant,
            row.blatant_vl,
            row.blatant_setbacks,
            row.blatant_kicks,
            row.gross_ground,
            row.gross_air,
            row.again_vl,
            row.again_setbacks,
            row.again_kicks,
            row.ground,
            row.ground_dropped,
            row.ground_kicks,
            row.timer,
        );
    }
    let _ = writeln!(
        report,
        "\nall players: blatant sent back {} and kicked {} (logged), {} and {} (here); ground dropped {} claims and kicked {}",
        total(|r| r.blatant_setbacks),
        total(|r| r.blatant_kicks),
        total(|r| r.again_setbacks),
        total(|r| r.again_kicks),
        total(|r| r.ground_dropped),
        total(|r| r.ground_kicks),
    );

    let b = &config.blatant;
    let _ = writeln!(
        report,
        "\nthe shadow score (log only) over the server's blatant lines: kick {} at decay {} a second, or {} gross ticks within {} s\n{:<20} {:>6} {:>6} {:>8} | {:>6} {:>5} | {:>5} {:>5}  first would-kick",
        b.shadow_kick,
        b.shadow_decay,
        b.shadow_ticks,
        b.shadow_window_s,
        "player",
        "lines",
        "gross",
        "weight",
        "kicked",
        "here",
        "level",
        "count",
    );
    let mut shadowed: Vec<(&str, &Row)> = rows
        .iter()
        .filter(|(name, r)| r.blatant > 0 || watch.iter().chain(&clean).any(|w| w == *name))
        .map(|(name, row)| (*name, row))
        .collect();
    shadowed.sort_by(|a, b| b.1.shadow_weight.total_cmp(&a.1.shadow_weight));
    for (name, row) in &shadowed {
        let _ = writeln!(
            report,
            "{:<20} {:>6} {:>6} {:>8.1} | {:>6} {:>5} | {:>5} {:>5}  {}",
            name,
            row.blatant,
            row.shadow_ticks,
            row.shadow_weight,
            row.blatant_kicks,
            row.again_kicks,
            row.would_level,
            row.would_count,
            row.would_first.as_deref().unwrap_or("-"),
        );
    }
    let _ = writeln!(
        report,
        "all players: the shadow score would kick {} players, {} times by level and {} by count",
        rows.values()
            .filter(|r| r.would_level + r.would_count > 0)
            .count(),
        total(|r| r.would_level),
        total(|r| r.would_count),
    );

    let ticks = total(|r| r.prediction).max(1);
    let _ = writeln!(
        report,
        "\nwhy prediction ticks landed off the replay ({ticks} ticks)\n{:>7} {:>6} {:>7} {:>7} {:>7}  cause",
        "ticks", "share", "players", "median", "p95"
    );
    let mut by_count: Vec<_> = causes.iter_mut().collect();
    by_count.sort_by_key(|(_, (count, _, _))| std::cmp::Reverse(*count));
    for (cause, (count, players, offsets)) in by_count {
        offsets.sort_by(f64::total_cmp);
        let at = |q: f64| offsets[((offsets.len() - 1) as f64 * q) as usize];
        let _ = writeln!(
            report,
            "{count:>7} {:>5.1}% {:>7} {:>7.3} {:>7.3}  {cause}",
            100.0 * f64::from(*count) / f64::from(ticks),
            players.len(),
            at(0.5),
            at(0.95),
        );
    }
    for (name, lines) in &shown {
        let _ = writeln!(
            report,
            "\n{name}: {} lines the rules call gross",
            lines.len()
        );
        for line in lines.iter().take(60) {
            let _ = writeln!(report, "  {line}");
        }
    }
    println!("{report}");
    if let Ok(to) = std::env::var("ANTICHEAT_CORPUS_REPORT") {
        std::fs::write(to, &report).unwrap();
    }

    assert!(lines > 0, "no line of {path} was read");
    for name in &clean {
        let row = rows.get(name.as_str());
        let acted = row.map_or(0, |r| r.again_setbacks + r.again_kicks);
        assert_eq!(
            acted, 0,
            "{name} is sent back or kicked by the rules compiled here"
        );
    }
}

/// The lines the runner reads, in the forms the hub writes them.
#[test]
fn the_logs_lines_are_read_as_written() {
    let text = "[2026-11-29 06:23:44] Steve failed blatant (VL 12.6): ground speed exceeded replay (1 tick; off -0.452 +0.200 +0.003, moved 0.707, client -0.678 +0.200 +0.005, ground, keys forward jump sprint, at -537.93 64.20 -18.09, velocity -0.124 -0.078 +0.001, dim minecraft:overworld), sent back";
    let l = line(text).unwrap();
    assert_eq!((l.name, l.check, l.vl), ("Steve", "blatant", 12.6));
    let (count, p, done) = tick(l.saw).unwrap();
    assert_eq!((count, done), (1, ", sent back"));
    assert_eq!(p.off, [-0.452, 0.2, 0.003]);
    assert_eq!(p.client, [-0.678, 0.2, 0.005]);
    assert_eq!((p.state, p.input), (Played::GROUND, 1 | 16 | 64));
    assert_eq!(p.at, [-537.93, 64.2, -18.09]);
    assert!(is_gross_ground_speed(&p, 0.25));
    // A day apart, a second apart.
    let later = line("[2026-11-30 06:23:45] Steve failed timer (VL 2.0): 301 ms ahead").unwrap();
    assert_eq!(later.seconds - l.seconds, 86_401);
    assert!(tick(later.saw).is_none());
    let march = line("[2028-03-01 00:00:00] A failed timer (VL 2.0): 301 ms ahead").unwrap();
    let february = line("[2028-02-28 00:00:00] A failed timer (VL 2.0): 301 ms ahead").unwrap();
    assert_eq!(march.seconds - february.seconds, 2 * 86_400);
    // What `Played::describe` writes is what is read back.
    let written = format!(
        "x ({} ticks; {}, dim minecraft:the_nether)",
        3,
        p.describe()
    );
    let (count, read, done) = tick(&written).unwrap();
    assert_eq!(
        (count, read.off, read.client, read.state, read.input, done),
        (3, p.off, p.client, p.state, p.input, "")
    );
    let refused =
        "teleport distance exceeded limit (dx +877.66 dy -5.00 dz +3984.30, 1 pkt), sent back";
    assert!(tick(refused).is_none());
}
