//! A glide's turn in the hub ([`Hub::anticheat_glide`]): a line in the anticheat log, not more
//! than one a check in a while (the next tells of the rest), none in a grace window, and no
//! violation level.
use super::*;
use crate::lan::prediction::Over;
use horizon_anticheat::{Check, Config, GraceReason};

#[test]
fn a_glide_off_is_logged_now_and_then_and_counts_for_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("anticheat.log");
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(Config {
        log: log.to_str().unwrap().to_owned(),
        ..Config::default()
    });
    let conn = hub.guests[0].conn;
    let slight = Over {
        ticks: 1,
        worst: 0.5,
        weight: 5.0,
        ..Over::default()
    };
    let gross = Over {
        worst: 3.0,
        gross: 1,
        ..slight
    };
    let glide = |hub: &mut Hub, tick, over: &Over| {
        hub.ticks = tick;
        hub.anticheat_glide(conn, over, "minecraft:overworld", "none");
    };
    // A `prediction` line doesn't hold back `blatant`'s.
    for (tick, over) in [
        (100, &slight),
        (101, &gross),
        (139, &slight),
        (140, &slight),
    ] {
        glide(&mut hub, tick, over);
    }
    hub.ticks = 180;
    hub.anticheat_grace(0, GraceReason::Teleport);
    glide(&mut hub, 180, &slight);
    let level = hub.guests[0]
        .anticheat
        .vl(&Config::default(), Check::Prediction, hub.ticks);
    assert_eq!(level, 0.0);
    assert!(hub.guests[0].left_reason.is_empty());
    hub.anticheat = None;
    let text = std::fs::read_to_string(&log).unwrap();
    let lines = |check: &str| {
        let line = format!(" gliding, would fail {check}: ");
        text.lines()
            .filter(|l| l.contains(&line))
            .collect::<Vec<_>>()
    };
    assert_eq!(lines("blatant").len(), 1, "{text}");
    let prediction = lines("prediction");
    assert_eq!(prediction.len(), 2, "at 100 and 140: {text}");
    assert!(
        prediction[1].contains(" 2 more turns not logged, up to 3.000 blocks off; log only"),
        "{text}"
    );
}
