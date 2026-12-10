//! A held turn (riding, sleeping) drops the replay but not its backlog credit: the replay that
//! starts again at the teleport ending it goes on with what was left, so dismounting or waking
//! over and over buys no new one.

use super::fuzz::*;
use super::*;
use crate::lan::prediction::turn::{Turn, turn};

#[test]
fn a_held_turn_keeps_the_spent_credit_for_the_next_replay() {
    let Some(f) = fixture() else {
        return;
    };
    let at = [23.5, 5.0, 3.5];
    let body = PlayerMotion::new(&f.motion, Vec3::new(at[0], at[1], at[2])).unwrap();
    let mut record = Record::default();
    let mut replay = None;
    let still = |_: &mut PlayerMotion, _: Keys, _: bool| Ok(());
    let inputs = |held: bool| Turn {
        held,
        waiting: false,
        position: at,
        tolerance: 0.03,
        blatant_speed: 0.25,
    };
    record.teleported(at, false);
    turn(&mut record, &mut replay, &body, inputs(false), still);
    replay.as_deref_mut().expect("a replay").lag_credit = 68;
    // Mounted (or asleep): the replay goes, the credit stays.
    turn(&mut record, &mut replay, &body, inputs(true), still);
    assert!(replay.is_none());
    // Dismounted: the teleport that ends it starts the replay again, with the credit left.
    record.teleported(at, false);
    turn(&mut record, &mut replay, &body, inputs(false), still);
    assert_eq!(replay.as_deref().expect("a replay").lag_credit, 68);
    // A fresh player, never held, starts with the full 200 ticks at 68.
    let (mut record, mut replay) = (Record::default(), None);
    record.teleported(at, false);
    turn(&mut record, &mut replay, &body, inputs(false), still);
    assert_eq!(replay.as_deref().expect("a replay").lag_credit, 13_600);
}
