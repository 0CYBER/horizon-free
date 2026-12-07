//! `ServerPlayer.die`'s `clearFire()`, `setTicksFrozen(0)` and
//! `setSharedFlagOnFire(false)`: a player who dies burning or frozen is put
//! out and thawed at once, not at the respawn (#20793).
use crate::game::native_entity_refs::tests::with_game;
use crate::game::native_item_places::tests::{guest, open_to_lan};
use horizon_client::{lan::hub::guest_body, motion::PlayerMotion};
use horizon_core::geometry::Vec3;

/// The dying guest's body after `guest_die`, from a body with `fire_ticks`
/// and `ticks_frozen` at the death: (fire ticks, frozen ticks, on-fire flag).
fn after_death(fire_ticks: i32, ticks_frozen: i32) -> (i32, i32, bool) {
    let mut seen = None;
    with_game(|game| {
        open_to_lan(game);
        let mut g = guest(1);
        g.loaded = true;
        g.position = [0.5, 70.0, 0.5];
        let mut body = PlayerMotion::new(game.motion, Vec3::new(0.5, 70.0, 0.5)).unwrap();
        body.fire_ticks = fire_ticks;
        body.ticks_frozen = ticks_frozen;
        g.motion = Some(Box::new(body));
        g.health = 0.0;
        game.lan.as_mut().unwrap().hub.guests.push(g);
        game.guest_die(0, 1);
        let g = &game.lan.as_ref().unwrap().hub.guests[0];
        assert!(g.dead, "health 0 kills");
        let m = g.motion.as_deref().expect("the corpse keeps its body");
        seen = Some((m.fire_ticks, m.ticks_frozen, guest_body(g).on_fire));
    });
    seen.unwrap()
}

#[test]
#[ignore = "daily"]
fn dying_puts_out_the_fire_and_thaws_the_body() {
    // Burning and fully frozen (140 ticks) at the death: out and thawed.
    assert_eq!(after_death(120, 140), (0, 0, false));
    // Entity.clearFire is `min(0, remainingFireTicks)`: a fire-immune
    // countdown below zero stays.
    assert_eq!(after_death(-20, 0), (-20, 0, false));
}
