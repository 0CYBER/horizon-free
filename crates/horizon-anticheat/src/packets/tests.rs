//! Expected values come from the vanilla client's rules (see the module docs), not from the code.
use super::*;

fn quiet_over() -> Packets {
    let mut p = Packets::default();
    p.reset();
    for _ in 0..QUIET_TICKS {
        p.tick_end();
    }
    p
}

fn mv(p: &mut Packets, kind: Move, pitch: Option<f32>, flags: u8) -> Vec<Foul> {
    p.moved(kind, Some([0.0, 64.0, 0.0]), pitch, flags, false, false)
}

#[test]
fn pitch_flags_beyond_the_clamp_unless_the_server_set_it() {
    let mut p = Packets::default();
    assert!(mv(&mut p, Move::PosRot, Some(90.0), 0).is_empty());
    assert!(mv(&mut p, Move::PosRot, Some(-90.0), 0).is_empty());
    assert_eq!(mv(&mut p, Move::PosRot, Some(91.0), 0), [Foul::Pitch(91.0)]);
    assert!(
        p.moved(Move::Rot, None, Some(120.0), 0, true, false)
            .is_empty()
    );
    p.tick_end();
    assert_eq!(p.use_item(1, 95.0, false), [Foul::UsePitch(95.0)]);
    assert!(p.use_item(2, 95.0, true).is_empty());
}

#[test]
fn slots_repeat_only_against_what_the_client_sent() {
    let mut p = Packets::default();
    assert!(
        p.carried(4).is_empty(),
        "the server may have put the player there"
    );
    assert!(p.carried(0).is_empty());
    assert_eq!(p.carried(0), [Foul::SlotRepeated(0)]);
    assert_eq!(p.carried(9), [Foul::SlotOutOfRange(9)]);
    assert_eq!(p.carried(-1), [Foul::SlotOutOfRange(-1)]);
    assert!(p.carried(8).is_empty());
}

#[test]
fn positions_are_judged_at_the_world_limit() {
    let mut p = Packets::default();
    let at = |x, z| {
        p.clone()
            .moved(Move::Pos, Some([x, 0.0, z]), None, 0, false, false)
    };
    assert!(at(29_999_999.0, -30_000_000.0).is_empty());
    assert_eq!(at(0.0, 30_000_000.5), [Foul::Position(30_000_000.5)]);
    assert_eq!(
        p.vehicle([-31e6, 1e9, 0.0]),
        Some(Foul::VehiclePosition(-31e6))
    );
    assert_eq!(p.vehicle([1.0, 1e9, 1.0]), None, "height is not judged");
}

#[test]
fn a_move_flag_byte_carries_ground_and_collision_only() {
    let mut p = Packets::default();
    assert!(mv(&mut p, Move::Status, None, 3).is_empty());
    assert_eq!(mv(&mut p, Move::Status, None, 4), [Foul::MoveFlags(4)]);
    assert_eq!(mv(&mut p, Move::Pos, None, 0x81), [Foul::MoveFlags(0x81)]);
}

#[test]
fn sprint_and_keys_must_change() {
    let mut p = quiet_over();
    assert!(p.command(7, 7, 1, 0, false).is_empty());
    assert_eq!(p.command(7, 7, 1, 0, false), [Foul::SprintRepeated(true)]);
    assert!(p.command(7, 7, 2, 0, false).is_empty());
    assert_eq!(p.command(7, 7, 2, 0, false), [Foul::SprintRepeated(false)]);
    assert!(p.input(1).is_empty());
    p.tick_end();
    assert_eq!(p.input(1), [Foul::InputRepeated(1)]);
    p.tick_end();
    assert!(p.input(0).is_empty());
}

#[test]
fn a_reset_forgets_the_baselines_and_is_quiet_for_the_packets_in_flight() {
    let mut p = quiet_over();
    p.command(7, 7, 1, 0, false);
    p.input(5);
    p.reset();
    // The old player's sprint still in flight, then the new player's own: neither is a repeat.
    assert!(p.command(7, 7, 1, 0, false).is_empty());
    assert!(p.command(7, 7, 1, 0, false).is_empty());
    assert!(p.input(5).is_empty());
    for _ in 0..QUIET_TICKS {
        p.tick_end();
    }
    assert!(
        p.command(7, 7, 1, 0, false).is_empty(),
        "the first one after the quiet is the baseline"
    );
    assert_eq!(p.command(7, 7, 1, 0, false), [Foul::SprintRepeated(true)]);
}

#[test]
fn two_key_packets_in_a_tick() {
    let mut p = Packets::default();
    assert!(p.input(1).is_empty());
    assert_eq!(p.input(2), [Foul::TwoInputs]);
    p.tick_end();
    assert!(p.input(3).is_empty());
}

#[test]
fn block_sequences_count_up_from_one() {
    let mut p = quiet_over();
    assert!(p.use_item_on(1).is_empty());
    assert!(p.action(0, [1, 2, 3], 1, 2).is_empty());
    assert!(p.use_item(3, 0.0, false).is_empty());
    assert_eq!(p.use_item_on(3), [Foul::Sequence { got: 3, last: 3 }]);
    assert_eq!(
        p.action(3, [1, 2, 3], 1, 2),
        [Foul::Sequence { got: 2, last: 3 }]
    );
    let mut q = quiet_over();
    assert_eq!(q.use_item_on(0), [Foul::Sequence { got: 0, last: 0 }]);
}

#[test]
fn unpredicted_actions_have_no_sequence_and_fixed_fields() {
    let mut p = quiet_over();
    assert!(p.action(5, [0; 3], 0, 0).is_empty());
    assert!(p.action(2, [4, 4, 4], 1, 0).is_empty());
    assert_eq!(p.action(2, [4, 4, 4], 1, 3), [Foul::SequenceNotZero(3)]);
    assert_eq!(p.action(6, [0, 1, 0], 0, 0), [Foul::FixedFields]);
    assert_eq!(p.action(7, [0; 3], 1, 0), [Foul::FixedFields]);
    // A stab is none of these.
    assert!(p.action(8, [3, 3, 3], 2, 9).is_empty());
}

#[test]
fn digs_stop_where_they_started() {
    let mut p = quiet_over();
    assert!(p.action(0, [1, 1, 1], 1, 1).is_empty());
    assert_eq!(p.action(3, [2, 1, 1], 1, 2), [Foul::DigElsewhere]);
    let mut p = quiet_over();
    assert!(
        p.action(3, [1, 1, 1], 1, 1).is_empty(),
        "a dig from before a respawn"
    );
    assert_eq!(p.action(3, [1, 1, 1], 1, 2), [Foul::StopWithoutDig]);
    assert!(p.action(0, [1, 1, 1], 1, 3).is_empty());
    assert_eq!(p.action(2, [9, 9, 9], 0, 0), [Foul::DigElsewhere]);
    assert!(p.action(0, [1, 1, 1], 1, 4).is_empty());
    assert!(p.action(2, [1, 1, 1], 0, 0).is_empty());
    assert_eq!(
        p.action(3, [1, 1, 1], 1, 5),
        [Foul::StopWithoutDig],
        "a dig that was aborted"
    );
}

#[test]
fn nothing_the_keys_send_follows_the_move() {
    let mut p = Packets::default();
    assert!(p.attack().is_empty());
    assert!(p.interact().is_empty());
    assert!(mv(&mut p, Move::Pos, None, 1).is_empty());
    assert_eq!(p.attack(), [Foul::AfterMove, Foul::AttackAfterUse]);
    assert_eq!(p.interact(), [Foul::AfterMove]);
    assert_eq!(p.carried(2), [Foul::AfterMove]);
    assert_eq!(p.input(1), [Foul::AfterMove]);
    p.tick_end();
    assert!(p.attack().is_empty());
}

#[test]
fn a_rotation_the_server_asked_for_is_not_the_ticks_move() {
    let mut p = Packets::default();
    // handleRotatePlayer answers a server rotation between ticks, then the next tick's keys follow.
    assert!(
        p.moved(Move::Rot, None, Some(10.0), 0, false, false)
            .is_empty()
    );
    assert!(p.attack().is_empty());
    // A passenger's moves are not sendPosition's either.
    let mut p = Packets::default();
    p.moved(Move::Status, None, None, 1, false, true);
    assert!(p.attack().is_empty());
}

#[test]
fn attacks_and_drops_come_before_uses() {
    let mut p = Packets::default();
    assert!(p.action(7, [0; 3], 0, 0).is_empty());
    assert!(p.action(5, [0; 3], 0, 0).is_empty());
    assert!(p.attack().is_empty());
    assert!(p.attack().is_empty());
    assert!(p.use_item_on(1).is_empty());
    assert_eq!(p.attack(), [Foul::AttackAfterUse]);
    assert_eq!(p.action(5, [0; 3], 0, 0), [Foul::DropAfterUse]);
    assert_eq!(p.action(4, [0; 3], 0, 0), [Foul::DropAfterUse]);
    // A release is not one of them.
    assert!(p.action(6, [0; 3], 0, 0).is_empty());
}

#[test]
fn a_use_cannot_follow_the_release_of_the_use_key() {
    let mut p = Packets::default();
    assert!(p.use_item(1, 0.0, false).is_empty());
    p.tick_end();
    assert!(p.action(6, [0; 3], 0, 0).is_empty());
    assert_eq!(p.use_item(2, 0.0, false), [Foul::UseAfterRelease]);
    assert_eq!(p.interact(), [Foul::UseAfterRelease]);
}

#[test]
fn gliding_starts_with_a_fresh_jump_off_the_ground() {
    // aiStep sends the glide, then sendChanges the keys with jump.
    let mut p = quiet_over();
    assert!(p.input(0).is_empty());
    p.tick_end();
    assert!(p.command(1, 1, 6, 0, false).is_empty());
    assert!(p.input(16).is_empty());
    assert_eq!(p.tick_end(), None);
    // No jump after it.
    let mut p = quiet_over();
    p.input(0);
    p.tick_end();
    p.command(1, 1, 6, 0, false);
    assert_eq!(p.tick_end(), Some(Foul::GlideWithoutJump));
}

#[test]
fn gliding_needs_jump_released_and_leaves_the_ground() {
    let mut p = quiet_over();
    p.input(16);
    p.tick_end();
    assert_eq!(p.command(1, 1, 6, 0, false), [Foul::GlideJumpHeld]);
    assert_eq!(
        p.command(1, 1, 6, 0, false),
        [Foul::GlideTwice, Foul::GlideJumpHeld]
    );

    let mut p = quiet_over();
    mv(&mut p, Move::Status, None, 1);
    p.tick_end();
    assert_eq!(p.command(1, 1, 6, 0, false), [Foul::GlideOnGround]);
    // A teleport may have changed what the client stands on; a rider has no ground to report.
    let mut p = quiet_over();
    mv(&mut p, Move::Status, None, 1);
    p.tick_end();
    p.accept_teleport(1, 1, 0.0, 0.0);
    assert!(p.command(1, 1, 6, 0, false).is_empty());
    let mut p = quiet_over();
    mv(&mut p, Move::Status, None, 1);
    p.tick_end();
    assert!(p.command(1, 1, 6, 0, true).is_empty());
}

#[test]
fn command_fields() {
    let mut p = Packets::default();
    assert_eq!(
        p.command(9, 7, 5, 0, false),
        [Foul::CommandEntity { got: 9, own: 7 }]
    );
    assert!(p.command(7, 7, 3, 100, false).is_empty());
    assert!(p.command(7, 7, 3, 0, false).is_empty());
    assert_eq!(p.command(7, 7, 3, 101, false), [Foul::RidingJump(101)]);
    assert_eq!(p.command(7, 7, 3, -1, false), [Foul::RidingJump(-1)]);
    assert_eq!(p.command(7, 7, 4, 50, false), [Foul::CommandData(50)]);
    assert_eq!(p.command(7, 7, 5, 1, false), [Foul::CommandData(1)]);
}

#[test]
fn an_anvil_name_is_at_most_50_java_chars() {
    let mut p = Packets::default();
    assert_eq!(p.rename(&"a".repeat(50)), None);
    assert_eq!(p.rename(&"a".repeat(51)), Some(Foul::AnvilName(51)));
    // One astral character is two Java chars.
    assert_eq!(
        p.rename(&format!("{}😀", "a".repeat(49))),
        Some(Foul::AnvilName(51))
    );
}

#[test]
fn teleports_and_pongs_answer_what_the_server_sent() {
    let mut p = Packets::default();
    assert!(p.accept_teleport(3, 3, 1.0, 1.0).is_empty());
    assert!(
        p.accept_teleport(2, 3, 1.0, 1.0).is_empty(),
        "an older one is answered too"
    );
    assert_eq!(
        p.accept_teleport(4, 3, 1.0, 1.0),
        [Foul::TeleportUnasked(4)]
    );
    assert_eq!(p.accept_teleport(3, 3, 0.0, -31e6), [Foul::Position(-31e6)]);
    assert_eq!(pong(5, Pong::Oldest, false), None);
    assert_eq!(pong(5, Pong::Skipped, false), Some(Foul::PongOutOfOrder(5)));
    assert_eq!(pong(5, Pong::Unknown, false), Some(Foul::PongUnasked(5)));
    assert_eq!(
        pong(5, Pong::Unknown, true),
        None,
        "it may be one the list let go of"
    );
}
