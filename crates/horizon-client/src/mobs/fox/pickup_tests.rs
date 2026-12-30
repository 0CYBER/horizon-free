use super::*;

#[test]
#[ignore = "daily"]
fn carry_crouch_advances_only_after_living_step() {
    assert!(crate::mobs::world::with_test_world(&[], |w, _| {
        let mut world = w.clone();
        world.player = Some(crate::mobs::world::test_player(Vec3::new(1.0, 0.0, 0.0)));
        let w = &world;
        let mut f = test_fox();
        f.ai.target = Some(crate::mobs::Who::Player);
        set_flag(&mut f, CROUCHING, true);
        let mut events = Vec::new();
        assert!(ai_step_until_consumption(&mut f, w, &mut events).is_none());
        assert_eq!(f.anim.v[CROUCH_AMOUNT], 0.0);
        finish_ai_step(&mut f, w, &mut events);
        assert_eq!(f.anim.v[CROUCH_AMOUNT], 0.2);
    }));
}

#[test]
#[ignore = "daily"]
fn carry_no_ai_keeps_sleeping_in_water_and_animates() {
    assert!(crate::mobs::world::with_test_world(&[], |w, _| {
        let mut f = test_fox();
        f.no_ai = true;
        f.fluids.in_water = true;
        set_flag(&mut f, SLEEPING | SITTING | CROUCHING | FACEPLANTED, true);
        let mut events = Vec::new();
        finish_ai_step(&mut f, w, &mut events);
        assert!(flag(&f, SLEEPING));
        assert!(flag(&f, SITTING));
        assert!(events.is_empty());
        assert_eq!(f.anim.v[CROUCH_AMOUNT], 0.2);
    }));
}

/// `Fox.canHoldItem`: an empty mouth takes anything; a full one only swaps its non-food
/// for food, and only once the fox has had ticks since it last ate.
#[test]
fn a_fox_holds_what_its_mouth_has_room_for() {
    let mut f = test_fox();
    assert!(
        can_hold_item(&f, false, false),
        "an empty mouth takes any item"
    );
    f.extra.set_main_hand(Some("minecraft:stick".into()));
    f.extra.ints[TICKS_SINCE_EATEN] = 0;
    assert!(
        !can_hold_item(&f, true, false),
        "no food swap at 0 ticks since eating"
    );
    f.extra.ints[TICKS_SINCE_EATEN] = 1;
    assert!(can_hold_item(&f, true, false), "food replaces a stick");
    assert!(
        !can_hold_item(&f, false, false),
        "a stick does not replace a stick"
    );
    assert!(!can_hold_item(&f, true, true), "food does not replace food");
    took_item(&mut f);
    assert_eq!(
        f.extra.ints[TICKS_SINCE_EATEN], 0,
        "taking an item restarts the clock"
    );
}
